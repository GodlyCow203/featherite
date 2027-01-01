//! Carries out the debugger's orders and reacts to what the program does.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

use crate::{
    condition::{self, Condition},
    eval::{self, Scope},
    jvm::{Connect, Incoming, Jvm, Loaded},
    show::{self, Handle, Handles},
    wire::{cmd, kind, policy, Fault, In, Location, Out, Value},
    Breakpoint, Event, Frame, Step, StopReason, Thread, Variable,
};

const RETRY: Duration = Duration::from_millis(100);
/// How long a program that was started with `suspend=y` waits for breakpoints.
const START_WAIT: Duration = Duration::from_secs(1);
const DISPOSE_ANSWER: Duration = Duration::from_secs(3);
const MAX_FRAMES: usize = 256;
/// Threads looked at to find the one to show after a pause.
const MAX_PAUSED: usize = 200;

pub type Answer<T> = Sender<Result<T, String>>;

pub enum Order {
    SetBreakpoints(Vec<Breakpoint>),
    BreakOnExceptions { caught: bool, uncaught: bool },
    Resume,
    Pause,
    Step(u64, Step),
    Threads(Answer<Vec<Thread>>),
    Frames(u64, Answer<Vec<Frame>>),
    Variables { thread: u64, frame: u64, answer: Answer<Vec<Variable>> },
    Children(u64, Answer<Vec<Variable>>),
    Evaluate { thread: u64, frame: u64, path: String, answer: Answer<Variable> },
    HotSwap(Vec<(String, Vec<u8>)>, Answer<()>),
    Detach,
}

pub enum Message {
    Order(Order),
    Incoming(Incoming),
}

pub struct Outbox {
    pub events: Sender<Event>,
    pub wake: Box<dyn Fn() + Send + Sync>,
}

impl Outbox {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn answer<T>(&self, answer: Answer<T>, result: Result<T, String>) {
        let _ = answer.send(result);
        (self.wake)();
    }
}

pub fn run(port: u16, patience: Duration, inbox: Receiver<Message>, own: Sender<Message>, out: Outbox) {
    let mut waiting = VecDeque::new();
    let failure = match connect(port, patience, &inbox, own, &mut waiting) {
        Ok(Some(jvm)) => Session::new(jvm, &out).run(&inbox, &mut waiting).err(),
        Ok(None) => None,
        Err(problem) => Some(problem),
    };
    // Questions without an answer fail once these are gone.
    drop((inbox, waiting));
    if let Some(problem) = failure {
        out.emit(Event::Failed(problem));
    }
    out.emit(Event::Disconnected);
}

/// Returns nothing if the debugger is detached before the program answers.
fn connect(
    port: u16,
    patience: Duration,
    inbox: &Receiver<Message>,
    own: Sender<Message>,
    waiting: &mut VecDeque<Message>,
) -> Result<Option<Jvm>, String> {
    let end = Instant::now() + patience;
    loop {
        let own = own.clone();
        let incoming = move |i| {
            let _ = own.send(Message::Incoming(i));
        };
        match Jvm::connect(port, incoming) {
            Ok(jvm) => return Ok(Some(jvm)),
            Err(Connect::NotJava) => return Err(format!("The program on port {port} is not a JVM that can be debugged")),
            Err(Connect::NotYet) if Instant::now() >= end => {
                return Err(format!("No program can be debugged on port {port}"));
            }
            Err(Connect::NotYet) => {}
        }
        let retry = Instant::now() + RETRY;
        while let Ok(message) = inbox.recv_timeout(retry.saturating_duration_since(Instant::now())) {
            if matches!(message, Message::Order(Order::Detach)) {
                return Ok(None);
            }
            waiting.push_back(message);
        }
    }
}

/// A breakpoint, and the requests that the JVM has for it. One line can have
/// code in several places: in lambdas, in loops and in copies of `finally`.
struct Point {
    wanted: Breakpoint,
    condition: Option<Result<Condition, String>>,
    /// Request ids and the classes that they are in.
    requests: Vec<(i32, u64)>,
}

/// A top-level class that has breakpoints.
struct Watched {
    /// Report classes that are loaded later.
    requests: Vec<i32>,
    loaded: Vec<Loaded>,
}

#[derive(Default)]
struct HandleTable {
    last: u64,
    handles: HashMap<u64, Handle>,
}

impl Handles for HandleTable {
    fn add(&mut self, handle: Handle) -> u64 {
        // Numbers are never used twice, so an outdated one is always noticed.
        self.last += 1;
        self.handles.insert(self.last, handle);
        self.last
    }
}

/// What a suspending event has stopped.
#[derive(Clone, Copy)]
struct Hold {
    policy: u8,
    thread: u64,
}

enum Happened {
    Start,
    Step,
    Breakpoint(i32),
    Exception { exception: Value, caught_at: u64 },
    Prepared(Loaded),
    Other,
}

struct Session<'a> {
    jvm: Jvm,
    out: &'a Outbox,
    points: Vec<Point>,
    watched: HashMap<String, Watched>,
    exceptions: Option<i32>,
    steps: HashMap<u64, (i32, Step)>,
    /// The start of a program that waits for breakpoints, and until when.
    start: Option<(Hold, Instant)>,
    has_breakpoints: bool,
    held: HashSet<u64>,
    /// How often the whole program was suspended.
    vm_holds: usize,
    /// Frames of stopped threads. Their ids are useless once a thread continues.
    frames: HashMap<u64, Vec<(u64, Location)>>,
    handles: HandleTable,
}

impl<'a> Session<'a> {
    fn new(jvm: Jvm, out: &'a Outbox) -> Self {
        Session {
            jvm,
            out,
            points: Vec::new(),
            watched: HashMap::new(),
            exceptions: None,
            steps: HashMap::new(),
            start: None,
            has_breakpoints: false,
            held: HashSet::new(),
            vm_holds: 0,
            frames: HashMap::new(),
            handles: HandleTable::default(),
        }
    }

    fn run(mut self, inbox: &Receiver<Message>, waiting: &mut VecDeque<Message>) -> Result<(), String> {
        let vm = self.jvm.introduce().map_err(|fault| format!("The JVM can't be debugged: {fault}"))?;
        self.out.emit(Event::Connected { vm });
        loop {
            let message = match (waiting.pop_front(), &self.start) {
                (Some(message), _) => message,
                (None, None) => inbox.recv().map_err(|_| "The debugger has stopped")?,
                (None, Some((_, until))) => match inbox.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        let _ = self.release_start();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
            };
            let result = match message {
                Message::Incoming(Incoming::Closed) => return Ok(()),
                Message::Incoming(Incoming::Event(data)) => self.event(&data),
                Message::Order(Order::Detach) => {
                    self.detach();
                    return Ok(());
                }
                Message::Order(order) => self.order(order),
            };
            match result {
                Ok(()) => {}
                // `Closed` follows, or has already arrived.
                Err(Fault::Lost) => return Ok(()),
                Err(fault) => self.out.emit(Event::Failed(fault.into())),
            }
        }
    }

    fn order(&mut self, order: Order) -> Result<(), Fault> {
        match order {
            Order::SetBreakpoints(all) => {
                let result = self.set_breakpoints(all);
                self.has_breakpoints = true;
                self.release_start()?;
                result?;
            }
            Order::BreakOnExceptions { caught, uncaught } => self.break_on_exceptions(caught, uncaught)?,
            Order::Resume => self.resume()?,
            Order::Pause => self.pause()?,
            Order::Step(thread, step) => self.step(thread, step)?,
            Order::Threads(answer) => {
                let result = self.threads();
                self.out.answer(answer, result.map_err(String::from));
            }
            Order::Frames(thread, answer) => {
                let result = self.read_frames(thread).map(|()| self.describe_frames(thread));
                self.out.answer(answer, result.map_err(String::from));
            }
            Order::Variables { thread, frame, answer } => {
                let result = self.variables(thread, frame);
                self.out.answer(answer, result.map_err(String::from));
            }
            Order::Children(handle, answer) => {
                let result = match self.handles.handles.get(&handle).cloned() {
                    Some(handle) => show::children(&mut self.jvm, &mut self.handles, handle),
                    None => Err(Fault::Vm(30)),
                };
                self.out.answer(answer, result.map_err(String::from));
            }
            Order::Evaluate { thread, frame, path, answer } => {
                let result = self.evaluate(thread, frame, &path);
                self.out.answer(answer, result);
            }
            Order::HotSwap(classes, answer) => {
                let result = self.hot_swap(&classes);
                self.out.answer(answer, result);
            }
            Order::Detach => {}
        }
        Ok(())
    }

    /// Only the thread that caused an event is suspended, never the whole
    /// program. A Minecraft server has a watchdog thread that kills the server
    /// when it seems to hang; other programs have timeouts and connections to
    /// keep alive. Those go on while one thread is looked at.
    fn request(&mut self, kind: u8, modifiers: i32, add: impl FnOnce(Out) -> Out) -> Result<i32, Fault> {
        let out = self.jvm.out().byte(kind).byte(policy::EVENT_THREAD).int(modifiers);
        let data = self.jvm.ask(cmd::SET_EVENT, add(out))?;
        self.jvm.input(&data).int()
    }

    fn clear(&mut self, kind: u8, request: i32) -> Result<(), Fault> {
        let out = self.jvm.out().byte(kind).int(request);
        tolerate(self.jvm.ask(cmd::CLEAR_EVENT, out))
    }

    fn set_breakpoints(&mut self, mut all: Vec<Breakpoint>) -> Result<(), Fault> {
        let mut seen = HashSet::new();
        all.retain(|b| seen.insert(b.clone()));
        let (kept, old): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.points).into_iter().partition(|p| all.contains(&p.wanted));
        self.points = kept;
        for (request, _) in old.into_iter().flat_map(|p| p.requests) {
            self.clear(kind::BREAKPOINT, request)?;
        }
        for wanted in all {
            if self.points.iter().any(|p| p.wanted == wanted) {
                continue;
            }
            let text = wanted.condition.as_deref().filter(|c| !c.trim().is_empty());
            let condition = text.map(condition::parse_condition);
            self.points.push(Point { wanted, condition, requests: Vec::new() });
        }
        self.watch_classes()?;
        for i in 0..self.points.len() {
            let Some(watched) = self.watched.get(&self.points[i].wanted.class) else { continue };
            for class in watched.loaded.clone() {
                self.install(i, &class)?;
            }
            self.report(i);
        }
        Ok(())
    }

    /// Watches exactly the classes that have breakpoints.
    fn watch_classes(&mut self) -> Result<(), Fault> {
        let wanted: HashSet<String> = self.points.iter().map(|p| p.wanted.class.clone()).collect();
        let unwanted: Vec<String> = self.watched.keys().filter(|c| !wanted.contains(*c)).cloned().collect();
        for class in unwanted {
            for request in self.watched.remove(&class).map_or(Vec::new(), |w| w.requests) {
                self.clear(kind::CLASS_PREPARE, request)?;
            }
        }
        let new: Vec<String> = wanted.into_iter().filter(|c| !self.watched.contains_key(c)).collect();
        if new.is_empty() {
            return Ok(());
        }
        for class in &new {
            let name = class.replace('/', ".");
            let mut requests = Vec::new();
            for pattern in [format!("{name}$*"), name] {
                requests.push(self.request(kind::CLASS_PREPARE, 1, |out| out.byte(5).string(&pattern))?);
            }
            self.watched.insert(class.clone(), Watched { requests, loaded: Vec::new() });
        }
        // Asked for after the requests, so that no class is missed in between.
        let found = self.jvm.all_classes(|s| new.iter().any(|top| is_in(s, top)))?;
        for class in found {
            for top in new.iter().filter(|top| is_in(&class.signature, top)) {
                if let Some(watched) = self.watched.get_mut(top) {
                    watched.loaded.push(class.clone());
                }
            }
        }
        Ok(())
    }

    /// Sets a breakpoint in one class, if that class has code on its line.
    fn install(&mut self, point: usize, class: &Loaded) -> Result<(), Fault> {
        if self.points[point].requests.iter().any(|(_, c)| *c == class.id) {
            return Ok(());
        }
        let methods = match self.jvm.methods(class.id) {
            Ok(methods) => methods,
            Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
            // Not ready yet, which an event will tell, or already unloaded.
            Err(_) => return Ok(()),
        };
        let line = self.points[point].wanted.line;
        for method in methods.iter() {
            let lines = self.jvm.lines(class.id, method.id)?;
            let mut before = None;
            for (index, current) in lines.iter() {
                if *current == line && before != Some(line) {
                    let at = Location { tag: class.tag, class: class.id, method: method.id, index: *index };
                    match self.request(kind::BREAKPOINT, 1, |out| out.byte(7).location(at)) {
                        Ok(request) => self.points[point].requests.push((request, class.id)),
                        Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
                        Err(_) => {}
                    }
                }
                before = Some(*current);
            }
        }
        Ok(())
    }

    fn report(&self, point: usize) {
        let Point { wanted, requests, .. } = &self.points[point];
        let ok = !requests.is_empty();
        let top_signature = format!("L{};", wanted.class);
        let is_loaded =
            self.watched.get(&wanted.class).is_some_and(|w| w.loaded.iter().any(|c| c.signature == top_signature));
        if ok || is_loaded {
            self.out.emit(Event::BreakpointSet { class: wanted.class.clone(), line: wanted.line, ok });
        }
    }

    fn prepared(&mut self, class: Loaded) -> Result<(), Fault> {
        for i in 0..self.points.len() {
            let top = &self.points[i].wanted.class;
            if !is_in(&class.signature, top) {
                continue;
            }
            let is_top = show::internal_name(&class.signature) == top;
            if let Some(watched) = self.watched.get_mut(top) {
                if !watched.loaded.contains(&class) {
                    watched.loaded.push(class.clone());
                }
            }
            let was_set = !self.points[i].requests.is_empty();
            self.install(i, &class)?;
            if is_top || !was_set && !self.points[i].requests.is_empty() {
                self.report(i);
            }
        }
        Ok(())
    }

    fn break_on_exceptions(&mut self, caught: bool, uncaught: bool) -> Result<(), Fault> {
        if let Some(request) = self.exceptions.take() {
            self.clear(kind::EXCEPTION, request)?;
        }
        if caught || uncaught {
            let only = |out: Out| out.byte(8).class(0).byte(caught.into()).byte(uncaught.into());
            self.exceptions = Some(self.request(kind::EXCEPTION, 1, only)?);
        }
        Ok(())
    }

    fn event(&mut self, data: &[u8]) -> Result<(), Fault> {
        let mut input = self.jvm.input(data);
        let policy = input.byte()?;
        let mut hold = Hold { policy, thread: 0 };
        let all = read_events(&mut input, &mut hold.thread);
        match self.react(hold, all) {
            Ok(()) => Ok(()),
            Err(Fault::Lost) => Err(Fault::Lost),
            Err(fault) => {
                // Whatever went wrong, the program must not stay stopped
                // without anybody knowing.
                if !self.held.contains(&hold.thread) {
                    self.release(hold)?;
                }
                Err(fault)
            }
        }
    }

    fn react(&mut self, hold: Hold, all: Vec<Happened>) -> Result<(), Fault> {
        let thread = hold.thread;
        let (mut reason, mut problem) = (None, None);
        let mut step_ended = false;
        for happened in all {
            match happened {
                Happened::Start => {
                    self.start = Some((hold, Instant::now() + START_WAIT));
                    return if self.has_breakpoints { self.release_start() } else { Ok(()) };
                }
                Happened::Prepared(class) => self.prepared(class)?,
                Happened::Step => step_ended = true,
                Happened::Breakpoint(request) => match self.should_stop(thread, request) {
                    Ok(true) => reason = Some(StopReason::Breakpoint),
                    Ok(false) => {}
                    Err(text) => {
                        reason = Some(StopReason::Breakpoint);
                        problem = Some(text);
                    }
                },
                Happened::Exception { exception, caught_at } => {
                    self.jvm.count(exception);
                    // Class loading and other parts of the JDK throw and catch
                    // thousands of exceptions that are no concern of the program.
                    if caught_at == 0 || !self.is_internal(caught_at)? {
                        reason = Some(self.exception(exception)?);
                    }
                }
                Happened::Other => {}
            }
        }
        if step_ended && reason.is_none() {
            if let Some((_, step)) = self.steps.get(&thread).copied() {
                self.end_step(thread)?;
                // The class that the JVM makes for a lambda is only glue
                // between the JDK and the lambda's code.
                if self.is_in_lambda_glue(thread)? {
                    self.request_step(thread, step)?;
                } else {
                    reason = Some(StopReason::Step);
                }
            }
        }
        let Some(reason) = reason else {
            self.release(hold)?;
            if !self.is_stopped() {
                self.jvm.release_objects();
            }
            return Ok(());
        };
        self.end_step(thread)?;
        match hold.policy {
            policy::EVENT_THREAD => {
                self.held.insert(thread);
            }
            policy::ALL => self.vm_holds += 1,
            _ => {}
        }
        self.stopped(thread, reason)?;
        if let Some(problem) = problem {
            self.out.emit(Event::Failed(problem));
        }
        Ok(())
    }

    fn stopped(&mut self, thread: u64, reason: StopReason) -> Result<(), Fault> {
        // A stop has to be reported even if its frames can't be read.
        if self.read_frames(thread) == Err(Fault::Lost) {
            return Err(Fault::Lost);
        }
        let frames = self.describe_frames(thread);
        self.out.emit(Event::Stopped { thread, reason, frames });
        Ok(())
    }

    /// Fails if the condition can't be checked.
    fn should_stop(&mut self, thread: u64, request: i32) -> Result<bool, String> {
        // The event of a breakpoint that has just been removed can still arrive.
        let Some(point) = self.points.iter().find(|p| p.requests.iter().any(|(r, _)| *r == request)) else {
            return Ok(false);
        };
        let condition = match &point.condition {
            None => return Ok(true),
            Some(condition) => condition.clone(),
        };
        let text = point.wanted.condition.clone().unwrap_or_default();
        condition
            .and_then(|condition| {
                let (frame, at) = *self.jvm.frames(thread, 1)?.first().ok_or(Fault::Vm(31))?;
                eval::holds(&mut self.jvm, Scope { thread, frame, at }, &condition)
            })
            .map_err(|problem| format!("Stopped because the condition `{text}` can't be checked: {problem}"))
    }

    fn exception(&mut self, exception: Value) -> Result<StopReason, Fault> {
        let Value::Object { id, .. } = exception else { return Err(Fault::Garbled) };
        let class = self.jvm.class_of(id)?;
        let class = show::type_name(&self.jvm.signature(class)?);
        let message = match show::field(&mut self.jvm, id, "detailMessage") {
            Ok(Some((Value::Object { id, .. }, _))) if id != 0 => self.jvm.string(id).ok(),
            _ => None,
        };
        Ok(StopReason::Exception { class, message: message.map(|m| show::shorten_message(&m)) })
    }

    fn is_internal(&mut self, class: u64) -> Result<bool, Fault> {
        let signature = self.jvm.signature(class)?;
        Ok(["Ljava/", "Ljdk/", "Lsun/"].iter().any(|package| signature.starts_with(package)))
    }

    fn is_in_lambda_glue(&mut self, thread: u64) -> Result<bool, Fault> {
        let Some((_, at)) = self.jvm.frames(thread, 1)?.first().copied() else { return Ok(false) };
        Ok(self.jvm.signature(at.class)?.contains("$$Lambda"))
    }

    fn is_stopped(&self) -> bool {
        !self.held.is_empty() || self.vm_holds > 0
    }

    fn resume_thread(&mut self, thread: u64) -> Result<(), Fault> {
        tolerate(self.jvm.ask(cmd::THREAD_RESUME, self.jvm.out().object(thread)))
    }

    fn resume_vm(&mut self) -> Result<(), Fault> {
        tolerate(self.jvm.ask(cmd::RESUME, self.jvm.out()))
    }

    fn release(&mut self, hold: Hold) -> Result<(), Fault> {
        match hold.policy {
            policy::EVENT_THREAD if hold.thread != 0 => self.resume_thread(hold.thread),
            policy::ALL => self.resume_vm(),
            _ => Ok(()),
        }
    }

    fn release_start(&mut self) -> Result<(), Fault> {
        match self.start.take() {
            Some((hold, _)) => self.release(hold),
            None => Ok(()),
        }
    }

    fn resume(&mut self) -> Result<(), Fault> {
        for thread in self.steps.keys().copied().collect::<Vec<_>>() {
            self.end_step(thread)?;
        }
        let was_stopped = self.is_stopped() || self.start.is_some();
        self.release_start()?;
        for thread in std::mem::take(&mut self.held) {
            self.resume_thread(thread)?;
        }
        self.release_pauses()?;
        if was_stopped {
            self.out.emit(Event::Resumed);
        }
        Ok(())
    }

    /// Undoes what has suspended the whole program. Threads that are held on
    /// their own stay stopped, as the JVM counts both.
    fn release_pauses(&mut self) -> Result<(), Fault> {
        for _ in 0..std::mem::take(&mut self.vm_holds) {
            self.resume_vm()?;
        }
        self.frames.retain(|thread, _| self.held.contains(thread));
        if !self.is_stopped() {
            self.handles.handles.clear();
            self.jvm.release_objects();
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<(), Fault> {
        if self.vm_holds > 0 {
            return Ok(());
        }
        self.jvm.ask(cmd::SUSPEND, self.jvm.out())?;
        self.vm_holds = 1;
        let thread = self.interesting_thread()?;
        self.stopped(thread, StopReason::Pause)
    }

    /// Prefers a thread that is in the program's own code.
    fn interesting_thread(&mut self) -> Result<u64, Fault> {
        let mut best = (0, 0);
        for thread in self.jvm.threads()?.into_iter().take(MAX_PAUSED) {
            let frames = match self.jvm.frames(thread, MAX_FRAMES) {
                Ok(frames) => frames,
                Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
                Err(_) => continue,
            };
            let mut own = None;
            for (depth, (_, at)) in frames.iter().enumerate() {
                if !self.is_internal(at.class)? {
                    own = Some(depth);
                    break;
                }
            }
            let score = match own {
                Some(0) => 4,
                Some(_) if self.jvm.thread_name(thread).is_ok_and(|n| n == "main") => 3,
                Some(_) => 2,
                None => 1,
            };
            if score > best.0 {
                best = (score, thread);
            }
        }
        Ok(best.1)
    }

    fn step(&mut self, thread: u64, step: Step) -> Result<(), Fault> {
        if !self.held.contains(&thread) && self.vm_holds == 0 {
            return Err(Fault::Vm(13));
        }
        self.end_step(thread)?;
        self.request_step(thread, step)?;
        if self.held.remove(&thread) {
            self.resume_thread(thread)?;
        }
        self.frames.remove(&thread);
        // After a pause the others have to run too, as the stepping thread may
        // need something from them.
        self.release_pauses()?;
        self.out.emit(Event::Resumed);
        Ok(())
    }

    fn request_step(&mut self, thread: u64, step: Step) -> Result<(), Fault> {
        let depth = match step {
            Step::Into => 0,
            Step::Over => 1,
            Step::Out => 2,
        };
        // The count comes last, as modifiers apply in order: locations in
        // excluded classes must not use it up.
        let request = self.request(kind::STEP, 5, |out| {
            let out = out.byte(10).object(thread).int(1).int(depth);
            let out = ["java.*", "jdk.*", "sun.*"].iter().fold(out, |out, p| out.byte(6).string(p));
            out.byte(1).int(1)
        })?;
        self.steps.insert(thread, (request, step));
        Ok(())
    }

    /// The JVM allows one step per thread, and an unfinished one would stop
    /// the thread later for no visible reason.
    fn end_step(&mut self, thread: u64) -> Result<(), Fault> {
        match self.steps.remove(&thread) {
            Some((request, _)) => self.clear(kind::STEP, request),
            None => Ok(()),
        }
    }

    fn threads(&mut self) -> Result<Vec<Thread>, Fault> {
        let mut ids = self.jvm.threads()?;
        // The JVM does not list virtual threads.
        ids.extend(self.held.iter().filter(|t| !ids.contains(t)).copied().collect::<Vec<_>>());
        let mut threads = Vec::new();
        for id in ids {
            let described = self.jvm.thread_name(id).and_then(|name| Ok((name, self.jvm.is_suspended(id)?)));
            match described {
                Ok((name, suspended)) => {
                    let name = if name.is_empty() { format!("Thread {id}") } else { name };
                    threads.push(Thread { id, name, suspended: suspended || self.held.contains(&id) });
                }
                Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
                // It has ended in the meantime.
                Err(_) => {}
            }
        }
        Ok(threads)
    }

    fn read_frames(&mut self, thread: u64) -> Result<(), Fault> {
        if !self.held.contains(&thread) && self.vm_holds == 0 {
            return Err(Fault::Vm(13));
        }
        let frames = self.jvm.frames(thread, MAX_FRAMES)?;
        self.frames.insert(thread, frames);
        Ok(())
    }

    fn describe_frames(&mut self, thread: u64) -> Vec<Frame> {
        let frames = self.frames.get(&thread).cloned().unwrap_or_default();
        frames.into_iter().map(|(id, at)| self.describe_frame(id, at)).collect()
    }

    fn describe_frame(&mut self, id: u64, at: Location) -> Frame {
        let signature = self.jvm.signature(at.class).unwrap_or_default();
        let methods = self.jvm.methods(at.class).unwrap_or_default();
        let method = methods.iter().find(|m| m.id == at.method);
        Frame {
            id,
            class: show::internal_name(&signature).to_string(),
            // A method that was replaced while it ran has no id anymore.
            method: method.map_or("(replaced method)".into(), |m| m.name.clone()),
            file: self.jvm.source(at.class),
            line: method.and_then(|_| self.jvm.line(at)),
        }
    }

    fn scope(&self, thread: u64, frame: u64) -> Result<Scope, Fault> {
        let frames = self.frames.get(&thread).ok_or(Fault::Vm(30))?;
        let (_, at) = frames.iter().find(|(id, _)| *id == frame).ok_or(Fault::Vm(30))?;
        Ok(Scope { thread, frame, at: *at })
    }

    fn variables(&mut self, thread: u64, frame: u64) -> Result<Vec<Variable>, Fault> {
        let scope = self.scope(thread, frame)?;
        let mut variables = Vec::new();
        let this = self.jvm.this(thread, frame)?;
        if let Value::Object { id, .. } = this {
            if id != 0 {
                let class = self.jvm.class_of(id)?;
                let signature = self.jvm.signature(class)?;
                variables.push(show::variable(&mut self.jvm, &mut self.handles, "this".into(), &signature, Ok(this))?);
            }
        }
        let locals = eval::locals(&mut self.jvm, scope.at)?;
        if locals.is_empty() {
            return Ok(variables);
        }
        let slots: Vec<(i32, u8)> =
            locals.iter().map(|l| (l.slot, l.signature.bytes().next().unwrap_or(b'L'))).collect();
        let values = match self.jvm.frame_values(thread, frame, &slots) {
            Ok(values) => values.into_iter().map(Ok).collect(),
            Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
            // One unreadable variable fails all of them, so ask one by one.
            Err(_) => slots.iter().map(|s| Ok(self.jvm.frame_values(thread, frame, &[*s])?[0])).collect::<Vec<_>>(),
        };
        for (local, value) in locals.into_iter().zip(values) {
            variables.push(show::variable(&mut self.jvm, &mut self.handles, local.name, &local.signature, value)?);
        }
        Ok(variables)
    }

    fn evaluate(&mut self, thread: u64, frame: u64, text: &str) -> Result<Variable, String> {
        let path = condition::parse_path(text)?;
        let scope = self.scope(thread, frame)?;
        let (value, signature) = eval::find(&mut self.jvm, scope, &path)?;
        Ok(show::variable(&mut self.jvm, &mut self.handles, text.trim().into(), &signature, Ok(value))?)
    }

    fn hot_swap(&mut self, classes: &[(String, Vec<u8>)]) -> Result<(), String> {
        let capabilities = self.jvm.ask(cmd::CAPABILITIES_NEW, self.jvm.out());
        if capabilities.is_ok_and(|c| c.get(7) == Some(&0)) {
            return Err("This JVM can't replace the code of running classes".into());
        }
        let (mut out, mut replaced) = (self.jvm.out(), Vec::new());
        for (name, code) in classes {
            // Classes that are not loaded will be read from the new files anyway.
            for class in self.jvm.classes_named(&format!("L{name};"))? {
                out = out.class(class.id).bytes(code);
                replaced.push(class);
            }
        }
        if replaced.is_empty() {
            return Ok(());
        }
        let mut command = self.jvm.out().int(replaced.len() as i32);
        command.data.append(&mut out.data);
        self.jvm.ask(cmd::REDEFINE_CLASSES, command)?;

        // The JVM has removed the breakpoints in these classes.
        for class in &replaced {
            self.jvm.forget_code(class.id);
        }
        for i in 0..self.points.len() {
            let is_replaced = |id: u64| replaced.iter().any(|c| c.id == id);
            let lost: Vec<i32> = self.points[i].requests.iter().filter(|(_, c)| is_replaced(*c)).map(|(r, _)| *r).collect();
            self.points[i].requests.retain(|(_, c)| !is_replaced(*c));
            for request in lost {
                self.clear(kind::BREAKPOINT, request)?;
            }
            let inside: Vec<&Loaded> =
                replaced.iter().filter(|c| is_in(&c.signature, &self.points[i].wanted.class)).collect();
            for class in &inside {
                self.install(i, class)?;
            }
            if !inside.is_empty() {
                self.report(i);
            }
        }
        // Frames that still run old code must not be read with the new tables.
        for thread in self.frames.keys().copied().collect::<Vec<_>>() {
            tolerate(self.read_frames(thread))?;
        }
        Ok(())
    }

    /// `Dispose` removes every request and resumes every thread as often as
    /// needed. Should it fail, closing the connection has the same effect in
    /// OpenJDK, but not necessarily elsewhere.
    fn detach(&mut self) {
        let disposed = self.jvm.ask_within(cmd::DISPOSE, self.jvm.out(), DISPOSE_ANSWER);
        if matches!(disposed, Err(Fault::Vm(_))) {
            let _ = self.jvm.ask(cmd::CLEAR_BREAKPOINTS, self.jvm.out());
            let _ = self.break_on_exceptions(false, false);
            self.points.clear();
            let _ = self.watch_classes();
            let _ = self.release_start();
            for thread in std::mem::take(&mut self.held) {
                let _ = self.end_step(thread);
                let _ = self.resume_thread(thread);
            }
            let _ = self.resume();
        }
    }
}

/// Errors of the JVM about something that no longer matters, such as resuming
/// a thread that has ended.
fn tolerate<T>(result: Result<T, Fault>) -> Result<(), Fault> {
    match result {
        Err(fault @ (Fault::Lost | Fault::Silent)) => Err(fault),
        _ => Ok(()),
    }
}

/// Whether a signature belongs to a top-level class or a class inside it.
fn is_in(signature: &str, top: &str) -> bool {
    let rest = show::internal_name(signature).strip_prefix(top);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('$'))
}

/// Reads as many events as it understands. They all have the same thread.
fn read_events(input: &mut In, thread: &mut u64) -> Vec<Happened> {
    let mut all = Vec::new();
    let count = input.int().unwrap_or(0);
    for _ in 0..count {
        match read_event(input, thread) {
            Ok(happened) => all.push(happened),
            Err(_) => break,
        }
    }
    all
}

fn read_event(input: &mut In, thread: &mut u64) -> Result<Happened, Fault> {
    let kind = input.byte()?;
    let request = input.int()?;
    if kind == kind::VM_DEATH {
        return Ok(Happened::Other);
    }
    if ![kind::VM_START, kind::STEP, kind::BREAKPOINT, kind::EXCEPTION, kind::CLASS_PREPARE].contains(&kind) {
        return Err(Fault::Garbled);
    }
    *thread = input.object()?;
    Ok(match kind {
        kind::VM_START => Happened::Start,
        kind::CLASS_PREPARE => {
            let class = Loaded { tag: input.byte()?, id: input.class()?, signature: input.string()? };
            input.int()?;
            Happened::Prepared(class)
        }
        kind::EXCEPTION => {
            input.location()?;
            let exception = input.value()?;
            Happened::Exception { exception, caught_at: input.location()?.class }
        }
        _ => {
            input.location()?;
            if kind == kind::STEP { Happened::Step } else { Happened::Breakpoint(request) }
        }
    })
}

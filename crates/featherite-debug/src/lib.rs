//! A debugger for Java programs. It talks to the JVM directly through the Java
//! Debug Wire Protocol, which every JVM offers when it is started with
//! `-agentlib:jdwp=transport=dt_socket,server=y,address=127.0.0.1:<port>`.

mod condition;
mod eval;
mod jvm;
mod session;
mod show;
mod wire;

use std::{
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};

use session::{Answer, Message, Order, Outbox};

/// Gradle and a large program can take a while to start.
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Breakpoint {
    /// Internal name of the top-level class, such as `a/b/C`, also for lines
    /// in the classes inside it.
    pub class: String,
    /// From 1.
    pub line: usize,
    /// Comparisons such as `count > 3 && player.name == "Steve"`. Strings are
    /// equal if their text is.
    pub condition: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Valid until the thread continues.
    pub id: u64,
    /// Internal name, such as `a/b/C$Inner`.
    pub class: String,
    pub method: String,
    pub file: Option<String>,
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub name: String,
    /// The declared type, such as `java.util.List`.
    pub ty: String,
    /// Short text.
    pub value: String,
    /// For expanding objects and arrays with [`Debugger::children`]. Valid
    /// until the whole program continues.
    pub children: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: u64,
    pub name: String,
    pub suspended: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StopReason {
    Breakpoint,
    Step,
    /// The class is written like in Java, such as `java.io.IOException`.
    Exception { class: String, message: Option<String> },
    Pause,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected { vm: String },
    /// Several threads can be stopped at once, each with its own event.
    Stopped { thread: u64, reason: StopReason, frames: Vec<Frame> },
    Resumed,
    /// Sent once the class is loaded. A line that only has code in a nested
    /// class is reported as not `ok` at first, and as `ok` when that class is
    /// loaded too.
    BreakpointSet { class: String, line: usize, ok: bool },
    /// Always the last event.
    Disconnected,
    /// Something did not work. The connection is only over if `Disconnected`
    /// follows.
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Over,
    Into,
    Out,
}

/// The connection to one program. Everything happens on a background thread.
///
/// Dropping it removes all breakpoints and lets the program continue.
pub struct Debugger {
    orders: Sender<Message>,
    events: Receiver<Event>,
}

impl Debugger {
    /// Connects to a program on this computer, and tries again for a minute
    /// as it may still be starting. `wake` is called when there is an event or
    /// a reply.
    ///
    /// A program that was started with `suspend=y` continues as soon as the
    /// first breakpoints are set, or after a second.
    pub fn attach(port: u16, wake: impl Fn() + Send + Sync + 'static) -> Debugger {
        Self::attach_within(port, PATIENCE, wake)
    }

    pub fn attach_within(port: u16, patience: Duration, wake: impl Fn() + Send + Sync + 'static) -> Debugger {
        let (orders, inbox) = mpsc::channel();
        let (events_tx, events) = mpsc::channel();
        let own = orders.clone();
        let out = Outbox { events: events_tx, wake: Box::new(wake) };
        thread::spawn(move || session::run(port, patience, inbox, own, out));
        Debugger { orders, events }
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    fn send(&self, order: Order) {
        // Fails only after the connection has ended, which an event tells.
        let _ = self.orders.send(Message::Order(order));
    }

    fn ask<T>(&self, order: impl FnOnce(Answer<T>) -> Order) -> Reply<T> {
        let (tx, rx) = mpsc::channel();
        self.send(order(tx));
        Reply { rx, done: false }
    }

    /// Replaces the whole set.
    pub fn set_breakpoints(&self, all: Vec<Breakpoint>) {
        self.send(Order::SetBreakpoints(all));
    }

    /// Exceptions that the JDK catches itself are never reported.
    pub fn break_on_exceptions(&self, caught: bool, uncaught: bool) {
        self.send(Order::BreakOnExceptions { caught, uncaught });
    }

    /// Lets all stopped threads continue.
    pub fn resume(&self) {
        self.send(Order::Resume);
    }

    /// Stops all threads, unlike breakpoints, which stop only their own.
    pub fn pause(&self) {
        self.send(Order::Pause);
    }

    /// Other threads that are stopped at breakpoints stay stopped.
    pub fn step(&self, thread: u64, step: Step) {
        self.send(Order::Step(thread, step));
    }

    pub fn threads(&self) -> Reply<Vec<Thread>> {
        self.ask(Order::Threads)
    }

    /// The frames of any stopped thread, for switching threads after a pause.
    pub fn frames(&self, thread: u64) -> Reply<Vec<Frame>> {
        self.ask(|answer| Order::Frames(thread, answer))
    }

    pub fn variables(&self, thread: u64, frame: u64) -> Reply<Vec<Variable>> {
        self.ask(|answer| Order::Variables { thread, frame, answer })
    }

    pub fn children(&self, handle: u64) -> Reply<Vec<Variable>> {
        self.ask(|answer| Order::Children(handle, answer))
    }

    /// Reads names, fields and indexes such as `player.items[2].name`, without
    /// calling any methods.
    pub fn evaluate(&self, thread: u64, frame: u64, path: &str) -> Reply<Variable> {
        self.ask(|answer| Order::Evaluate { thread, frame, path: path.into(), answer })
    }

    /// Replaces the code of loaded classes, given by internal name. Either all
    /// are replaced or, if the JVM refuses, none.
    pub fn hot_swap(&self, classes: Vec<(String, Vec<u8>)>) -> Reply<()> {
        self.ask(|answer| Order::HotSwap(classes, answer))
    }

    /// Removes all breakpoints, lets the program continue and disconnects.
    pub fn detach(&self) {
        self.send(Order::Detach);
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.detach();
    }
}

/// An answer that arrives later.
pub struct Reply<T> {
    rx: Receiver<Result<T, String>>,
    done: bool,
}

impl<T> Reply<T> {
    /// Returns the answer once, when it is there.
    pub fn try_get(&mut self) -> Option<Result<T, String>> {
        let answer = match self.rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) if !self.done => Err(wire::Fault::Lost.into()),
            Err(_) => return None,
        };
        self.done = true;
        Some(answer)
    }
}

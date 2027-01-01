//! Debugs a small program in a real JVM:
//! `JAVA_HOME=... cargo test -p featherite-debug --test real -- --ignored`

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread::sleep,
    time::{Duration, Instant},
};

use featherite_debug::{Breakpoint, Debugger, Event, Frame, Reply, Step, StopReason, Variable};

const SOURCE: &str = include_str!("program/Main.java");
const LIMIT: Duration = Duration::from_secs(20);

fn tool(name: &str) -> PathBuf {
    Path::new(&std::env::var_os("JAVA_HOME").expect("JAVA_HOME is set")).join("bin").join(name)
}

#[track_caller]
fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        sleep(Duration::from_millis(2));
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("featherite-debug-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn compile(&self, source: &str, into: &str) -> PathBuf {
        let (file, out) = (self.0.join("Main.java"), self.0.join(into));
        fs::write(&file, source).unwrap();
        let javac = Command::new(tool("javac"))
            .args(["-J-Xmx128m", "-g", "-d"])
            .args([&out, &file])
            .output()
            .unwrap();
        assert!(javac.status.success(), "{}", String::from_utf8_lossy(&javac.stderr));
        out
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Program {
    child: Child,
    input: ChildStdin,
    output: Receiver<String>,
}

impl Program {
    fn start(classes: &Path, suspend: char) -> Program {
        let agent = format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend={suspend},address=127.0.0.1:0");
        let mut child = Command::new(tool("java"))
            .args(["-Xmx128m", "-XX:+UseSerialGC", &agent, "-cp"])
            .arg(classes)
            .arg("demo.Main")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, output) = mpsc::channel();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        std::thread::spawn(move || lines.map_while(Result::ok).try_for_each(|l| tx.send(l)));
        Program { input: child.stdin.take().unwrap(), child, output }
    }

    fn line(&self) -> String {
        self.output.recv_timeout(LIMIT).expect("the program prints a line")
    }

    fn port(&self) -> u16 {
        let line = self.line();
        line.rsplit(' ').next().unwrap().parse().unwrap_or_else(|_| panic!("no port in {line}"))
    }

    fn run(&mut self, what: &str) {
        writeln!(self.input, "{what}").unwrap();
    }

    fn expect(&self, lines: &[&str]) {
        for line in lines {
            assert_eq!(self.line(), *line);
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The line with a marker.
fn at(marker: &str) -> usize {
    let marker = format!("// @{marker}");
    SOURCE.lines().position(|l| l.ends_with(&marker)).unwrap() + 1
}

fn on(line: usize, condition: Option<&str>) -> Breakpoint {
    Breakpoint { class: "demo/Main".into(), line, condition: condition.map(Into::into) }
}

#[track_caller]
fn event(debugger: &mut Debugger) -> Event {
    until("an event", || debugger.poll())
}

#[track_caller]
fn get<T>(mut reply: Reply<T>) -> Result<T, String> {
    until("a reply", || reply.try_get())
}

/// Waits until everything asked for so far is done.
#[track_caller]
fn sync(debugger: &Debugger) {
    get(debugger.threads()).unwrap();
}

/// Sets breakpoints that must all work.
#[track_caller]
fn set(debugger: &mut Debugger, all: Vec<Breakpoint>) {
    let count = all.len();
    debugger.set_breakpoints(all);
    for _ in 0..count {
        let event = event(debugger);
        assert!(matches!(event, Event::BreakpointSet { ok: true, .. }), "{event:?}");
    }
}

#[track_caller]
fn stop(debugger: &mut Debugger) -> (u64, StopReason, Vec<Frame>) {
    match event(debugger) {
        Event::Stopped { thread, reason, frames } => (thread, reason, frames),
        other => panic!("not stopped: {other:?}"),
    }
}

#[track_caller]
fn stop_at(debugger: &mut Debugger, reason: StopReason, marker: &str) -> (u64, Vec<Frame>) {
    let (thread, found, frames) = stop(debugger);
    assert_eq!((found, frames[0].line), (reason, Some(at(marker))), "{frames:?}");
    assert_eq!(frames[0].file.as_deref(), Some("Main.java"));
    (thread, frames)
}

#[track_caller]
fn resume(debugger: &mut Debugger) {
    debugger.resume();
    assert_eq!(event(debugger), Event::Resumed);
}

fn named<'a>(all: &'a [Variable], name: &str) -> &'a Variable {
    all.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no {name} in {all:?}"))
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn debugs_a_real_program() {
    let folder = Folder::new("real");
    let classes = folder.compile(SOURCE, "classes");
    let mut program = Program::start(&classes, 'y');
    let mut debugger = Debugger::attach(program.port(), || {});

    // The program waits for the first breakpoints, although its class is
    // not loaded yet.
    debugger.break_on_exceptions(false, false);
    debugger.set_breakpoints(vec![on(at("loop"), Some("i == 3 && sum >= 3")), on(1, None)]);
    assert!(matches!(event(&mut debugger), Event::Connected { vm } if !vm.is_empty()));
    let expected = |line, ok| Event::BreakpointSet { class: "demo/Main".into(), line, ok };
    assert_eq!(event(&mut debugger), expected(at("loop"), true));
    assert_eq!(event(&mut debugger), expected(1, false));

    program.run("loop");
    let (thread, frames) = stop_at(&mut debugger, StopReason::Breakpoint, "loop");
    assert_eq!((frames[0].class.as_str(), frames[0].method.as_str()), ("demo/Main", "loop"));
    assert_eq!(frames[1].method, "main");
    let frame = frames[0].id;
    let variables = get(debugger.variables(thread, frame)).unwrap();
    assert_eq!(variables.iter().map(|v| (v.name.as_str(), v.value.as_str())).collect::<Vec<_>>(), [("sum", "3"), ("i", "3")]);

    // Other threads go on while this one is stopped.
    let ticks = |debugger: &Debugger| get(debugger.evaluate(thread, frame, "ticks")).unwrap().value.parse::<u64>().unwrap();
    let before = ticks(&debugger);
    until("the other thread goes on", || (ticks(&debugger) > before).then_some(()));
    let threads = get(debugger.threads()).unwrap();
    let suspended = |name: &str| threads.iter().find(|t| t.name == name).unwrap().suspended;
    assert!(suspended("main") && !suspended("ticker"));

    resume(&mut debugger);
    program.expect(&["done loop"]);
    assert_eq!(get(debugger.variables(thread, frame)), Err("The program has continued since then".into()));

    shows_values(&mut debugger, &mut program);
    stops_in_all_kinds_of_classes(&mut debugger, &mut program);
    steps(&mut debugger, &mut program);
    stops_at_exceptions(&mut debugger, &mut program);
    pauses(&mut debugger);
    swaps_code(&mut debugger, &mut program, &folder);

    // Detaching while stopped lets the program finish.
    set(&mut debugger, vec![on(at("steps"), None)]);
    program.run("steps");
    stop_at(&mut debugger, StopReason::Breakpoint, "steps");
    debugger.detach();
    assert_eq!(event(&mut debugger), Event::Disconnected);
    until("the program goes on", || (program.line() == "done steps").then_some(()));
}

fn shows_values(debugger: &mut Debugger, program: &mut Program) {
    set(debugger, vec![on(at("values"), None)]);
    program.run("values");
    let (thread, frames) = stop_at(debugger, StopReason::Breakpoint, "values");
    let frame = frames[0].id;
    let all = get(debugger.variables(thread, frame)).unwrap();
    for (name, ty, value) in [
        ("player", "demo.Main.Player", "Main.Player"),
        ("nobody", "demo.Main.Player", "null"),
        ("numbers", "int[]", "int[250]"),
        ("grid", "int[][]", "int[2][]"),
        ("text", "java.lang.String", r#""line\nbreak""#),
        ("boxed", "java.lang.Integer", "12"),
        ("letter", "java.lang.Character", "'x'"),
        ("fraction", "double", "0.5"),
        ("flag", "boolean", "true"),
        ("hidden", "java.lang.Object", "\"text\""),
        ("color", "demo.Main.Color", "RED"),
        ("map", "java.util.Map", "HashMap (size 2)"),
        ("concurrent", "java.util.Map", "ConcurrentHashMap (size 2)"),
        ("set", "java.util.Set", "HashSet (size 1)"),
        ("wrapped", "java.util.Set", "Collections.UnmodifiableSet (size 3)"),
        ("sorted", "java.util.Map", "TreeMap (size 1)"),
        ("fixed", "java.util.List", "Arrays.ArrayList (size 2)"),
        ("one", "java.util.List", "ImmutableCollections.List12 (size 1)"),
        ("two", "java.util.List", "ImmutableCollections.List12 (size 2)"),
        ("queue", "java.util.ArrayDeque", "ArrayDeque (size 4)"),
        ("runnable", "java.lang.Runnable", "lambda"),
        ("type", "java.lang.Class", "class demo.Main.Player"),
    ] {
        let found = named(&all, name);
        assert_eq!((found.ty.as_str(), found.value.as_str()), (ty, value), "{name}");
    }
    assert!(named(&all, "big").value.chars().count() < 250);

    let open = |v: &Variable| get(debugger.children(v.children.unwrap())).unwrap();
    let player = open(named(&all, "player"));
    assert_eq!(named(&player, "color").value, "GREEN");
    assert_eq!(named(&player, "friend").children.is_some(), true);
    let items = open(named(&player, "items"));
    assert_eq!(items.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(), ["\"sword\"", "\"bow\"", "\"map\""]);
    let pages = open(named(&all, "numbers"));
    assert_eq!(pages.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["[0..99]", "[100..199]", "[200..249]"]);
    let last = open(&pages[2]);
    assert_eq!((last.len(), last[49].name.as_str(), last[49].value.as_str()), (50, "[249]", "5"));

    let value = |path: &str| get(debugger.evaluate(thread, frame, path)).map(|v| v.value);
    assert_eq!(value("player.friend.name").unwrap(), r#""Alex \"A\"""#);
    assert_eq!(value("player.items[2]").unwrap(), "\"map\"");
    assert_eq!(value("numbers[249]").unwrap(), "5");
    assert_eq!(value("grid[1].length").unwrap(), "3");
    assert_eq!(value("total").unwrap(), "7");
    assert!(value("nobody.name").unwrap_err().contains("null"));
    assert!(value("player.items[3]").unwrap_err().contains("3"));
    assert!(value("player.age").unwrap_err().contains("age"));
    assert!(value("missing").unwrap_err().contains("missing"));
    assert!(value("player.levelUp()").unwrap_err().contains("Methods"));
    resume(debugger);
    program.expect(&["values", "done values"]);

    for (condition, stops) in [
        ("player.name == \"Steve\" && player.color == Color.GREEN", true),
        ("player.color == RED", false),
        ("fraction > 0.25 && flag && boxed == 12 && letter == 'x'", true),
        ("nobody == null && player != player.friend", true),
        ("player.level > player.friend.level", false),
        ("player.name == \"steve\"", false),
    ] {
        set(debugger, vec![on(at("values"), Some(condition))]);
        program.run("values");
        if stops {
            stop_at(debugger, StopReason::Breakpoint, "values");
            resume(debugger);
        }
        program.expect(&["values", "done values"]);
        assert_eq!(debugger.poll(), None, "{condition}");
    }
    for condition in ["player.size() > 1", "nobody.name == \"x\"", "player.color == PURPLE"] {
        set(debugger, vec![on(at("values"), Some(condition))]);
        program.run("values");
        stop_at(debugger, StopReason::Breakpoint, "values");
        assert!(matches!(event(debugger), Event::Failed(text) if text.contains(condition)));
        resume(debugger);
        program.expect(&["values", "done values"]);
    }
}

fn stops_in_all_kinds_of_classes(debugger: &mut Debugger, program: &mut Program) {
    set(debugger, vec![on(at("nested"), None)]);
    program.run("nested");
    let (thread, frames) = stop_at(debugger, StopReason::Breakpoint, "nested");
    assert_eq!(frames[0].class, "demo/Main$Player");
    assert_eq!(get(debugger.evaluate(thread, frames[0].id, "level")).unwrap().value, "1");
    assert_eq!(get(debugger.evaluate(thread, frames[0].id, "this.name")).unwrap().value, "\"Alex\"");
    resume(debugger);
    program.expect(&["done nested"]);

    // Classes inside `Main` that were never used are not loaded yet.
    for marker in ["later", "anonymous"] {
        debugger.set_breakpoints(vec![on(at(marker), None)]);
        assert!(matches!(event(debugger), Event::BreakpointSet { ok: false, .. }));
        program.run(marker);
        assert!(matches!(event(debugger), Event::BreakpointSet { ok: true, .. }));
        let (thread, frames) = stop_at(debugger, StopReason::Breakpoint, marker);
        if marker == "anonymous" {
            assert_eq!(get(debugger.evaluate(thread, frames[0].id, "captured")).unwrap().value, "\"seen\"");
            assert_eq!(get(debugger.evaluate(thread, frames[0].id, "total")).unwrap().value, "7");
        }
        resume(debugger);
    }
    program.expect(&["done later", "seen5", "done anonymous"]);

    set(debugger, vec![on(at("lambda"), Some("number >= 2"))]);
    program.run("lambda");
    for shifted in ["12", "13"] {
        let (thread, frames) = stop_at(debugger, StopReason::Breakpoint, "lambda");
        assert_eq!(get(debugger.evaluate(thread, frames[0].id, "shifted")).unwrap().value, shifted);
        resume(debugger);
    }
    program.expect(&["11", "12", "13", "done lambda"]);

    set(debugger, vec![on(at("virtual"), None)]);
    program.run("virtual");
    let (thread, _) = stop_at(debugger, StopReason::Breakpoint, "virtual");
    assert!(get(debugger.threads()).unwrap().iter().any(|t| t.id == thread && t.suspended));
    resume(debugger);
    program.expect(&["virtual", "done virtual"]);
}

fn steps(debugger: &mut Debugger, program: &mut Program) {
    set(debugger, vec![on(at("steps"), None)]);
    program.run("steps");
    let (thread, _) = stop_at(debugger, StopReason::Breakpoint, "steps");
    for (step, marker) in [
        (Step::Over, "step2"),
        (Step::Into, "twice"),
        (Step::Out, "step2"),
        (Step::Over, "step3"),
        // Into the lambda, through the JDK's `forEach`, and out again.
        (Step::Into, "step3"),
        (Step::Out, "step4"),
    ] {
        debugger.step(thread, step);
        assert_eq!(event(debugger), Event::Resumed);
        let (_, frames) = stop_at(debugger, StopReason::Step, marker);
        let in_lambda = frames[0].method.starts_with("lambda$");
        assert_eq!(in_lambda, step == Step::Into && marker == "step3", "{frames:?}");
    }
    resume(debugger);
    program.expect(&["done steps"]);
    debugger.step(thread, Step::Over);
    assert!(matches!(event(debugger), Event::Failed(text) if text.contains("running")));
}

fn stops_at_exceptions(debugger: &mut Debugger, program: &mut Program) {
    debugger.set_breakpoints(vec![]);
    let exception = |class: &str, message: &str| StopReason::Exception { class: class.into(), message: Some(message.into()) };
    debugger.break_on_exceptions(false, true);
    sync(debugger);
    program.run("throw");
    let (_, frames) = stop_at(debugger, exception("java.lang.IllegalStateException", "on purpose"), "thrown");
    assert!(frames[0].method.starts_with("lambda$"));
    resume(debugger);
    program.expect(&["caught", "uncaught", "done throw"]);

    debugger.break_on_exceptions(true, false);
    sync(debugger);
    program.run("throw");
    let (_, reason, frames) = stop(debugger);
    assert_eq!(reason, exception("java.lang.NumberFormatException", "For input string: \"x1\""));
    assert!(frames.iter().any(|f| f.method == "thrown"));
    resume(debugger);
    program.expect(&["caught", "uncaught", "done throw"]);
    debugger.break_on_exceptions(false, false);
}

fn pauses(debugger: &mut Debugger) {
    debugger.pause();
    let (thread, reason, frames) = stop(debugger);
    assert_eq!(reason, StopReason::Pause);
    assert!(frames.iter().any(|f| f.class == "demo/Main"), "{frames:?}");
    let threads = get(debugger.threads()).unwrap();
    assert!(threads.iter().all(|t| t.suspended), "{threads:?}");
    for other in threads.iter().filter(|t| t.name == "main" || t.name == "ticker") {
        let frames = get(debugger.frames(other.id)).unwrap();
        assert!(frames.iter().any(|f| f.class == "demo/Main"));
    }
    // The JDK is compiled without the names of variables.
    let inner = get(debugger.frames(thread)).unwrap();
    for frame in inner {
        get(debugger.variables(thread, frame.id)).unwrap();
    }
    resume(debugger);
    assert!(get(debugger.threads()).unwrap().iter().all(|t| !t.suspended));
    assert!(get(debugger.frames(thread)).is_err());
}

fn swaps_code(debugger: &mut Debugger, program: &mut Program, folder: &Folder) {
    let class = |source: &str, into: &str| {
        let code = fs::read(folder.compile(source, into).join("demo/Main.class")).unwrap();
        vec![("demo/Main".to_string(), code), ("demo/NotLoaded".to_string(), vec![])]
    };
    set(debugger, vec![on(at("greeting"), None)]);
    program.run("greet");
    let (thread, _) = stop_at(debugger, StopReason::Breakpoint, "greeting");

    let new = SOURCE.replace("\"old\"", "\"new\"");
    get(debugger.hot_swap(class(&new, "new"))).unwrap();
    // The breakpoint survives, and the running method keeps its old code.
    assert!(matches!(event(debugger), Event::BreakpointSet { ok: true, .. }));
    let frames = get(debugger.frames(thread)).unwrap();
    assert_eq!(frames[0].method, "(replaced method)");
    resume(debugger);
    program.expect(&["Hello old", "done greet"]);
    program.run("greet");
    stop_at(debugger, StopReason::Breakpoint, "greeting");
    resume(debugger);
    program.expect(&["Hello new", "done greet"]);

    let added = new.replace("static String greeting", "static int added() { return 1; }\n static String greeting");
    let refusal = get(debugger.hot_swap(class(&added, "added"))).unwrap_err();
    assert_eq!(refusal, "The JVM can't add methods to a running class");
    let broken = vec![("demo/Main".to_string(), b"no class".to_vec())];
    assert_eq!(get(debugger.hot_swap(broken)).unwrap_err(), "The class file is damaged");
    program.run("greet");
    stop_at(debugger, StopReason::Breakpoint, "greeting");
    resume(debugger);
    program.expect(&["Hello new", "done greet"]);
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn a_program_survives_its_debugger_and_the_other_way_round() {
    let folder = Folder::new("survival");
    let classes = folder.compile(SOURCE, "classes");
    let mut program = Program::start(&classes, 'n');
    let mut debugger = Debugger::attach(program.port(), || {});
    assert!(matches!(event(&mut debugger), Event::Connected { .. }));
    program.run("loop");
    program.expect(&["done loop"]);
    set(&mut debugger, vec![on(at("loop"), None)]);
    program.run("loop");
    stop_at(&mut debugger, StopReason::Breakpoint, "loop");
    drop(debugger);
    let mut port = None;
    for _ in 0..2 {
        // The JVM waits for the next debugger, maybe before the loop ends.
        let line = program.line();
        match line.strip_prefix("Listening") {
            Some(rest) => port = rest.rsplit(' ').next().unwrap().parse().ok(),
            None => assert_eq!(line, "done loop"),
        }
    }

    let mut debugger = Debugger::attach(port.unwrap(), || {});
    assert!(matches!(event(&mut debugger), Event::Connected { .. }));
    set(&mut debugger, vec![on(at("loop"), None)]);
    program.run("loop");
    let (thread, frames) = stop_at(&mut debugger, StopReason::Breakpoint, "loop");
    program.child.kill().unwrap();
    assert_eq!(event(&mut debugger), Event::Disconnected);
    assert!(get(debugger.variables(thread, frames[0].id)).is_err());
    assert_eq!(debugger.poll(), None);
}

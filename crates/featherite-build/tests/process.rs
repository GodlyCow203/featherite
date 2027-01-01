#![cfg(target_os = "linux")]

use std::{
    env, fs,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

use featherite_build::process::{Event, Process, Stream};

const LIMIT: Duration = Duration::from_secs(20);

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    command
}

struct Console {
    process: Process,
    woken: mpsc::Receiver<()>,
}

impl Console {
    fn start(command: Command) -> Self {
        let (tx, woken) = mpsc::channel();
        Self { process: Process::start(command, move || _ = tx.send(())), woken }
    }

    /// Relies on `wake`, so a missing wake-up fails the test.
    fn next(&mut self) -> Event {
        loop {
            // The second try covers the pause between two batches.
            if let Some(event) = self.process.poll().or_else(|| self.process.poll()) {
                return event;
            }
            self.woken.recv_timeout(LIMIT).expect("the console is woken");
        }
    }

    fn line(&mut self) -> String {
        match self.next() {
            Event::Line { text, .. } => text,
            other => panic!("expected a line, got {other:?}"),
        }
    }

    fn pid(&mut self) -> u32 {
        self.line().trim().parse().expect("a process id")
    }

    fn rest(&mut self) -> (Vec<(Stream, String)>, Option<i32>) {
        let mut lines = Vec::new();
        loop {
            match self.next() {
                Event::Line { stream, text } => lines.push((stream, text)),
                Event::Exited { code } => return (lines, code),
                Event::Failed(e) => panic!("{e}"),
            }
        }
    }
}

/// True for zombies as well, so leaving one behind is noticed.
fn exists(pid: u32) -> bool {
    fs::exists(format!("/proc/{pid}")).unwrap()
}

fn alive(pid: u32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let begin = Instant::now();
    while !done() {
        assert!(begin.elapsed() < LIMIT, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn both_streams_and_the_exit_code_arrive() {
    let mut console = Console::start(sh("echo out; echo err >&2; printf end; exit 3"));
    let (lines, code) = console.rest();
    assert_eq!(code, Some(3));
    assert!(!console.process.is_running());
    let of = |s| lines.iter().filter(|l| l.0 == s).map(|l| l.1.as_str()).collect::<Vec<_>>();
    assert_eq!(of(Stream::Out), ["out", "end"]);
    assert_eq!(of(Stream::Err), ["err"]);
    assert_eq!(console.process.poll(), None);
    assert_eq!(console.process.poll(), None, "nothing follows the end");
}

#[test]
fn a_missing_program_is_reported() {
    let mut console = Console::start(Command::new("/no/such/program"));
    assert!(!console.process.is_running());
    let Event::Failed(message) = console.next() else { panic!() };
    assert!(message.contains("/no/such/program"), "{message}");
    console.process.send_line("ignored");
    console.process.stop();
}

#[test]
fn typed_lines_reach_the_program() {
    let mut console = Console::start(sh("read a; echo \"got $a\"; read b; echo \"and $b\""));
    console.process.send_line("one é");
    assert_eq!(console.line(), "got one é");
    console.process.send_line("two");
    assert_eq!(console.line(), "and two");
    assert_eq!(console.rest().1, Some(0));
}

#[test]
fn a_question_is_shown_before_it_is_answered() {
    let mut console = Console::start(sh("printf 'Name? '; read name; echo \"Hi $name\""));
    assert_eq!(console.line(), "Name? ");
    console.process.send_line("Ada");
    assert_eq!(console.line(), "Hi Ada");
}

#[test]
fn a_program_that_never_reads_does_not_block_typing() {
    let mut console = Console::start(sh("echo ready; exec sleep 60"));
    assert_eq!(console.line(), "ready");
    let text = "x".repeat(1 << 20);
    let begin = Instant::now();
    console.process.send_line(&text);
    console.process.send_line(&text);
    assert!(begin.elapsed() < Duration::from_secs(2));
}

#[test]
fn stop_lets_the_program_clean_up() {
    let script = "trap 'echo saved; exit 7' TERM; echo ready; while :; do sleep 0.05; done";
    let mut console = Console::start(sh(script));
    assert_eq!(console.line(), "ready");
    console.process.stop();
    console.process.stop();
    let (lines, code) = console.rest();
    assert!(lines.iter().any(|l| l.1 == "saved"), "{lines:?}");
    assert_eq!(code, Some(7));
}

#[test]
fn stop_uses_force_in_the_end() {
    let script = "trap '' TERM; echo $$; while :; do sleep 0.2; done";
    let mut console = Console::start(sh(script));
    let pid = console.pid();
    let begin = Instant::now();
    console.process.stop();
    assert!(begin.elapsed() < Duration::from_secs(1), "stop does not wait");
    assert!(console.process.is_running());
    assert_eq!(console.rest().1, None);
    assert!(begin.elapsed() > Duration::from_secs(4), "the program had time to end");
    assert!(!exists(pid));
}

#[test]
fn stop_ends_grandchildren_even_outside_the_group() {
    let script = "sleep 60 & echo $!; setsid sh -c 'echo $$; exec sleep 60' & wait";
    let mut console = Console::start(sh(script));
    let pids = [console.pid(), console.pid()];
    assert!(pids.iter().all(|p| alive(*p)));
    console.process.stop();
    console.rest();
    for pid in pids {
        wait_until("grandchildren end", || !alive(pid));
    }
}

#[test]
fn drop_ends_everything() {
    let script = "echo $$; sh -c 'trap \"\" TERM; echo $$; while :; do sleep 0.2; done' & wait";
    let mut console = Console::start(sh(script));
    let (child, grandchild) = (console.pid(), console.pid());
    drop(console);
    assert!(!exists(child), "ended and reaped");
    assert!(!alive(grandchild));
}

#[test]
fn nothing_stays_when_the_program_ends_by_itself() {
    let mut console = Console::start(sh("sleep 60 & echo $!; exit 0"));
    let pid = console.pid();
    assert_eq!(console.rest().1, Some(0));
    assert!(!alive(pid));
}

#[test]
fn a_million_lines_are_bounded_and_do_not_block() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let mut process = Process::start(sh("seq 1 1000000"), move || {
        counter.fetch_add(1, SeqCst);
    });
    // Nobody polls until the program is done.
    wait_until("the program ends", || !process.is_running());
    assert_eq!(wakes.load(SeqCst), 1);

    let mut lines = Vec::new();
    while let Some(Event::Line { text, .. }) = process.poll() {
        lines.push(text);
    }
    assert!(lines.len() <= 20_001, "{}", lines.len());
    assert_eq!(lines.last().unwrap(), "1000000", "the newest lines are kept");
    let skipped = 1_000_000 - (lines.len() - 1);
    assert!(lines[0].contains(&format!("{skipped} lines skipped")), "{}", lines[0]);
}

#[test]
fn endless_output_does_not_trap_the_reader() {
    let mut console = Console::start(sh("yes"));
    console.line();
    for _ in 0..3 {
        let mut events = 0;
        while console.process.poll().is_some() {
            events += 1;
        }
        assert!(events <= 20_002);
    }
    assert!(console.process.is_running());
}

#[test]
fn long_lines_and_bytes_that_are_no_text() {
    let script = "head -c 300000 /dev/zero | tr '\\0' x; echo; printf 'a\\377b\\n'";
    let (lines, code) = Console::start(sh(script)).rest();
    assert_eq!(code, Some(0));
    let (last, long) = lines.split_last().unwrap();
    assert_eq!(last.1, "a\u{fffd}b");
    assert_eq!(long.iter().map(|l| l.1.len()).sum::<usize>(), 300_000);
}

/// Not a test of its own: `programs_end_when_the_app_crashes` runs it.
#[test]
#[ignore = "helper that crashes on purpose"]
fn crashing_app() {
    if env::var_os("FEATHERITE_CRASH").is_some() {
        let mut console = Console::start(sh("echo $$; exec sleep 60"));
        println!("pid={}", console.pid());
        std::process::abort();
    }
}

#[test]
fn programs_end_when_the_app_crashes() {
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "crashing_app", "--ignored", "--nocapture"])
        .env("FEATHERITE_CRASH", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let (_, pid) = text.split_once("pid=").expect("the helper started a program");
    let pid = pid.lines().next().unwrap().parse().unwrap();
    wait_until("the program ends", || !alive(pid));
}

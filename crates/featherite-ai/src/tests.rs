//! Runs the assistant with a stand-in for `claude`, see `tests/fixtures/bin/claude`.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use crate::{Assistant, Context, Event, Options, OWNER_VARIABLE};

const LIMIT: Duration = Duration::from_secs(20);

struct Project {
    folder: PathBuf,
}

impl Project {
    fn new(act: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("featherite-ai-test-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("act.sh"), act).unwrap();
        Self { folder }
    }

    fn act(&self, act: &str) {
        fs::write(self.folder.join("act.sh"), act).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join(name)).unwrap_or_default()
    }

    fn context(&self) -> Context {
        Context { project: self.folder.clone(), ..Default::default() }
    }

    fn assistant(&self) -> Assistant {
        let mut assistant = Assistant::new(Options::default(), || {});
        assistant.program = Some(fixtures().join("bin/claude"));
        assistant
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn recorded(name: &str) -> String {
    format!("cat '{}'\n", fixtures().join(name).display())
}

const HELLO: &str = r#"
echo '{"type":"system","subtype":"init","session_id":"s1"}'
echo '{"type":"result","subtype":"success","result":"Hello","total_cost_usd":0.5}'
"#;

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "waited too long for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// All events up to the end of the answer.
fn finish(assistant: &mut Assistant) -> Vec<Event> {
    let mut events = vec![];
    until("the answer", || {
        events.extend(std::iter::from_fn(|| assistant.poll()));
        !assistant.is_busy()
    });
    events
}

fn failure(assistant: &mut Assistant) -> String {
    match finish(assistant).pop() {
        Some(Event::Failed(reason)) => reason,
        other => panic!("{other:?}"),
    }
}

fn is_alive(pid: &str) -> bool {
    // A process that has ended but was not collected yet has state Z.
    let status = fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap_or_default();
    status.rsplit(')').next().is_some_and(|s| !s.trim().is_empty() && !s.starts_with(" Z"))
}

#[test]
fn a_recorded_answer_arrives_as_events() {
    let project = Project::new(&recorded("tools.jsonl"));
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    let mut assistant = Assistant::new(Options::default(), move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    assistant.program = Some(fixtures().join("bin/claude"));
    assert!(!assistant.is_busy());
    assistant.ask("Does it work?", &project.context());
    assert!(assistant.is_busy());

    let events = finish(&mut assistant);
    assert!(events.iter().any(|e| matches!(e, Event::ToolDone { name, ok: true, .. } if name == "ide_status")));
    assert!(events.iter().any(|e| matches!(e, Event::ToolDone { name, ok: false, .. } if name == "editor_replace")));
    assert!(matches!(events.last(), Some(Event::Done { cost_usd: Some(c) }) if *c > 0.001));
    assert!(woken.load(Ordering::Relaxed) >= events.len());
    assert_eq!(assistant.poll(), None);
}

#[test]
fn a_conversation_goes_on_with_other_options() {
    let project = Project::new(HELLO);
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    finish(&mut assistant);
    assert!(project.read("stdin.1").contains("but not edit or run"));
    assistant.set_options(Options { may_edit: true, model: Some("opus".into()), ..Options::default() });
    let attached = vec![crate::Attached { title: "A.java, line 3".into(), text: Some("int x;".into()) }];
    assistant.ask("Two", &Context { attached, ..project.context() });
    finish(&mut assistant);
    let arguments = project.read("arguments.2");
    for part in ["--resume=s1", "--model=opus", "Edit,Write"] {
        assert!(arguments.contains(part), "{part} in {arguments}");
    }
    let prompt = project.read("stdin.2");
    assert!(prompt.contains("look and edit, but not run") && prompt.contains("A.java, line 3:\nint x;"), "{prompt}");
}

#[test]
fn the_question_is_sent_through_stdin_only() {
    let project = Project::new(HELLO);
    let mut assistant = project.assistant();
    let context = Context { selection: Some("int secret;".into()), ..project.context() };
    assistant.ask("What is pineapple?", &context);
    finish(&mut assistant);
    let arguments = project.read("arguments.1");
    assert!(arguments.contains("--restricted"));
    assert!(!arguments.contains("pineapple") && !arguments.contains("int secret"));
    let stdin = project.read("stdin.1");
    assert!(stdin.contains("pineapple") && stdin.contains("int secret"));
}

#[test]
fn the_conversation_goes_on_and_costs_are_per_answer() {
    let project = Project::new(HELLO);
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    let first = finish(&mut assistant);
    assert_eq!(first, [Event::Text("Hello".into()), Event::Done { cost_usd: Some(0.5) }]);
    assert!(!project.read("arguments.1").contains("--resume"));

    project.act(&HELLO.replace("0.5", "0.75"));
    assistant.ask("Two", &project.context());
    assert_eq!(finish(&mut assistant).last(), Some(&Event::Done { cost_usd: Some(0.25) }));
    assert!(project.read("arguments.2").contains("--resume=s1\n"));

    // A failed answer can report no cost at all, which must not be charged to the next one.
    project.act(r#"echo '{"type":"result","is_error":true,"result":"no","total_cost_usd":0}'"#);
    assistant.ask("Failing", &project.context());
    failure(&mut assistant);
    project.act(&HELLO.replace("0.5", "1.0"));
    assistant.ask("Again", &project.context());
    assert_eq!(finish(&mut assistant).last(), Some(&Event::Done { cost_usd: Some(0.25) }));

    assistant.reset();
    assistant.ask("Three", &project.context());
    assert_eq!(finish(&mut assistant).last(), Some(&Event::Done { cost_usd: Some(1.0) }));
    assert!(!project.read("arguments.5").contains("--resume"));
}

#[test]
fn another_project_gets_a_new_conversation() {
    let (one, two) = (Project::new(HELLO), Project::new(HELLO));
    let mut assistant = one.assistant();
    assistant.ask("One", &one.context());
    finish(&mut assistant);
    assistant.ask("Two", &two.context());
    finish(&mut assistant);
    assert!(!two.read("arguments.1").contains("--resume"));
}

#[test]
fn a_lost_conversation_starts_over_with_the_same_question() {
    let project = Project::new(HELLO);
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    finish(&mut assistant);

    let lost = "case \"$*\" in *--resume*)\n\
                echo 'No conversation found with session ID: s1' >&2; exit 1;; esac\n";
    project.act(&format!("{lost}{HELLO}"));
    assistant.ask("Two", &project.context());
    let events = finish(&mut assistant);
    assert_eq!(events, [Event::Text("Hello".into()), Event::Done { cost_usd: Some(0.5) }]);
    assert!(project.read("arguments.2").contains("--resume=s1"));
    assert!(!project.read("arguments.3").contains("--resume"));
    assert!(project.read("stdin.3").contains("Two"));
}

#[test]
fn a_running_claude_session_is_not_inherited() {
    let project = Project::new(HELLO);
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    finish(&mut assistant);
    let environment = project.read("environment.1");
    assert!(environment.contains(&format!("{OWNER_VARIABLE}={}", assistant.owner)));
    for name in ["CLAUDECODE=", "CLAUDE_CODE_SESSION_ID=", "CLAUDE_CODE_MESSAGING_TOKEN="] {
        assert!(!environment.lines().any(|line| line.starts_with(name)), "{name}");
    }
}

#[test]
fn problems_are_explained() {
    let project = Project::new(&format!("{}exit 1", recorded("signed-out.jsonl")));
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    assert!(failure(&mut assistant).contains("not signed in"));

    project.act("echo half; echo 'it broke' >&2; exit 7");
    assistant.ask("Two", &project.context());
    let reason = failure(&mut assistant);
    assert!(reason.contains("exit code 7") && reason.contains("it broke"), "{reason}");

    project.act("echo \"error: unknown option '--restricted'\" >&2; exit 1");
    assistant.ask("Three", &project.context());
    assert!(failure(&mut assistant).contains("claude update"));

    assistant.program = Some(project.folder.join("missing"));
    assistant.ask("Four", &project.context());
    assert!(failure(&mut assistant).contains("not installed"));

    let gone = Context { project: project.folder.join("gone"), ..Default::default() };
    assistant.ask("Five", &gone);
    assert!(failure(&mut assistant).contains("does not exist"));
}

#[test]
fn a_process_that_dies_without_reading_the_question_is_noticed() {
    let project = Project::new("exit 3");
    fs::write(project.folder.join("leave-stdin"), "").unwrap();
    let mut assistant = project.assistant();
    assistant.ask(&"long ".repeat(100_000), &project.context());
    assert!(failure(&mut assistant).contains("exit code 3"));
}

/// Starts a helper in a session of its own, as Claude Code does with shell commands.
#[cfg(target_os = "linux")]
const WITH_HELPERS: &str = r#"
echo '{"type":"system","subtype":"init","session_id":"s1"}'
sleep 300 & echo $! > near
setsid sleep 300 & echo $! > far
echo $$ > main
"#;

#[cfg(target_os = "linux")]
fn pids(project: &Project) -> Vec<String> {
    until("the helpers", || project.read("main").ends_with('\n'));
    let pids = ["near", "far", "main"].map(|name| project.read(name));
    assert!(pids.iter().all(|pid| is_alive(pid)));
    pids.into()
}

#[test]
#[cfg(target_os = "linux")]
fn stopping_ends_every_process_and_keeps_the_conversation() {
    let project = Project::new(&format!("{WITH_HELPERS}wait"));
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    let pids = pids(&project);
    let start = Instant::now();
    assistant.stop();
    assert!(start.elapsed() < Duration::from_millis(100), "stop must not block the window");
    assert!(!assistant.is_busy());
    assert_eq!(assistant.poll(), None);
    until("the processes to end", || !pids.iter().any(|pid| is_alive(pid)));

    project.act(HELLO);
    assistant.ask("Two", &project.context());
    assert!(matches!(finish(&mut assistant).last(), Some(Event::Done { .. })));
    assert!(project.read("arguments.2").contains("--resume=s1"));
}

#[test]
#[cfg(target_os = "linux")]
fn dropping_ends_even_a_process_that_ignores_requests() {
    let project = Project::new(&format!("trap '' TERM\n{WITH_HELPERS}while :; do wait; done"));
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    let pids = pids(&project);
    drop(assistant);
    assert!(!pids.iter().any(|pid| is_alive(pid)));
    let zombies = fs::read_dir("/proc").unwrap().flatten().filter(|entry| {
        let stat = fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        let id = pids[2].trim();
        stat.starts_with(&format!("{id} "))
    });
    assert_eq!(zombies.count(), 0, "the process is collected");
}

/// Not a check by itself: the part of the next test that runs in a process of its own.
#[test]
#[cfg(target_os = "linux")]
fn crash_while_answering() {
    let Some(folder) = std::env::var_os("FEATHERITE_TEST_CRASH") else { return };
    let project = Project { folder: folder.into() };
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    until("the process", || project.read("main").ends_with('\n'));
    std::process::abort();
}

#[test]
#[cfg(target_os = "linux")]
fn a_crash_of_the_app_ends_the_process_too() {
    let project = Project::new("echo $$ > main; while :; do sleep 0.05; done");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::crash_while_answering"])
        .env("FEATHERITE_TEST_CRASH", &project.folder)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    assert!(!status.unwrap().success());
    let pid = project.read("main");
    assert!(!pid.is_empty());
    until("the process to end", || !is_alive(&pid));
}

#[test]
#[cfg(target_os = "linux")]
fn what_a_finished_answer_left_running_ends_with_the_assistant() {
    for end in [Assistant::reset as fn(&mut Assistant), |_| {}] {
        // The helper keeps the output open, which must not hold up the answer.
        let project = Project::new(&format!("setsid sleep 300 & echo $! > far\n{HELLO}"));
        let mut assistant = project.assistant();
        assistant.ask("One", &project.context());
        assert!(matches!(finish(&mut assistant).last(), Some(Event::Done { .. })));
        let far = project.read("far");
        assert!(is_alive(&far));
        end(&mut assistant);
        drop(assistant);
        assert!(!is_alive(&far));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_new_question_replaces_the_current_answer() {
    let project = Project::new(&format!("{WITH_HELPERS}wait"));
    let mut assistant = project.assistant();
    assistant.ask("One", &project.context());
    let pids = pids(&project);
    project.act(HELLO);
    assistant.ask("Two", &project.context());
    let events = finish(&mut assistant);
    assert_eq!(events.first(), Some(&Event::Text("Hello".into())));
    assert!(!pids.iter().any(|pid| is_alive(pid)));
}

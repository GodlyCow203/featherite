//! Runs one answer in a `claude` process and makes sure nothing of it is left behind.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        mpsc::{Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    command, failure,
    stream::{session_is_gone, Reader, Update},
    Options,
};

/// Every process started for an answer inherits this variable, which is how stray ones are found.
/// A program that should outlive the assistant must be started without it, and in a process group
/// of its own.
pub const OWNER_VARIABLE: &str = "FEATHERITE_ASSISTANT";

/// How often a quiet process is checked for having died.
const CHECK: Duration = Duration::from_millis(200);
/// Time to save the conversation and exit, after the answer or after being told to stop.
const GRACE_AFTER_RESULT: Duration = Duration::from_secs(5);
const GRACE_AFTER_STOP: Duration = Duration::from_millis(1500);
const STDERR_LIMIT: usize = 4096;

/// Set when the IDE itself was started from a Claude Code session. They tie a new process to
/// that session.
const INHERITED: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
];

pub(crate) struct Job {
    pub program: PathBuf,
    pub options: Options,
    pub project: PathBuf,
    pub prompt: String,
    pub session: Option<String>,
    pub owner: String,
}

pub(crate) enum Signal {
    Stop,
    /// The number tells the output of a first try from that of a second.
    Line(u32, String),
    End(u32),
}

/// Passes on what happens until the answer is complete, has failed or is stopped.
pub(crate) fn run(
    mut job: Job,
    signals: &Receiver<Signal>,
    own: &Sender<Signal>,
    send: impl Fn(Update),
) {
    for attempt in 0.. {
        match answer(&job, attempt, signals, own, &send) {
            Some(Update::SessionGone) if job.session.take().is_some() => send(Update::SessionGone),
            Some(last) => return send(last),
            None => return,
        }
    }
}

/// Returns how the answer ended, or nothing when it was stopped.
fn answer(
    job: &Job,
    attempt: u32,
    signals: &Receiver<Signal>,
    own: &Sender<Signal>,
    send: &impl Fn(Update),
) -> Option<Update> {
    if matches!(signals.try_recv(), Ok(Signal::Stop)) {
        return None;
    }
    let mut child = match start(job) {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Some(Update::GiveUp(failure::NOT_INSTALLED.into()));
        }
        Err(e) => return Some(Update::GiveUp(format!("Claude Code could not be started: {e}"))),
    };
    let errors = connect(&mut child, job, attempt, own);

    let mut reader = Reader::new(&job.project);
    let mut result = None;
    let mut deadline = None;
    loop {
        match signals.recv_timeout(CHECK) {
            Ok(Signal::Stop) => {
                terminate(&mut child, &job.owner);
                return None;
            }
            Ok(Signal::Line(from, line)) if from == attempt => {
                for update in reader.read(&line) {
                    match update {
                        Update::Event(_) | Update::Session(_) => send(update),
                        Update::Result { .. } => {
                            result = Some(update);
                            deadline = Some(Instant::now() + GRACE_AFTER_RESULT);
                        }
                        Update::SessionGone | Update::GiveUp(_) => {
                            terminate(&mut child, &job.owner);
                            return Some(update);
                        }
                    }
                }
            }
            Ok(Signal::End(from)) if from == attempt => break,
            Ok(_) => {}
            // Something it started may still hold the output open.
            Err(RecvTimeoutError::Timeout) if matches!(child.try_wait(), Ok(Some(_))) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if deadline.is_some_and(|d| Instant::now() > d) {
            break;
        }
    }

    let left = deadline.map_or(GRACE_AFTER_STOP, |d| d.saturating_duration_since(Instant::now()));
    let status = wait(&mut child, left);
    if status.is_none() {
        terminate(&mut child, &job.owner);
    }
    Some(result.unwrap_or_else(|| {
        let errors = errors.text();
        if session_is_gone(&errors) {
            Update::SessionGone
        } else {
            Update::GiveUp(failure::died(status.and_then(|s| s.code()), &errors))
        }
    }))
}

fn start(job: &Job) -> io::Result<Child> {
    let mut command = Command::new(&job.program);
    command
        .args(command::arguments(&job.options, &job.project, job.session.as_deref()))
        .current_dir(&job.project)
        .env(OWNER_VARIABLE, &job.owner)
        // Work left running in the background would keep the answer from ending.
        .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
        // Notes Claude keeps for itself lie outside the project.
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in INHERITED {
        command.env_remove(name);
    }
    prepare(&mut command);
    command.spawn()
}

struct Errors {
    tail: Arc<Mutex<Vec<u8>>>,
    reader: thread::JoinHandle<()>,
}

impl Errors {
    fn text(&self) -> String {
        let until = Instant::now() + CHECK;
        while !self.reader.is_finished() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        String::from_utf8_lossy(&self.tail.lock().unwrap()).into_owned()
    }
}

/// Each pipe gets a thread, because a full one would block the process.
fn connect(child: &mut Child, job: &Job, attempt: u32, own: &Sender<Signal>) -> Errors {
    let (mut stdin, prompt) = (child.stdin.take().expect("piped"), job.prompt.clone());
    // Fails if the process is already gone, which is noticed elsewhere.
    thread::spawn(move || _ = stdin.write_all(prompt.as_bytes()));

    let (stdout, own) = (child.stdout.take().expect("piped"), own.clone());
    thread::spawn(move || {
        for line in BufReader::new(stdout).split(b'\n') {
            let Ok(line) = line else { break };
            let line = String::from_utf8_lossy(&line).into_owned();
            if own.send(Signal::Line(attempt, line)).is_err() {
                return;
            }
        }
        let _ = own.send(Signal::End(attempt));
    });

    let mut stderr = child.stderr.take().expect("piped");
    let tail = Arc::new(Mutex::new(vec![]));
    let kept = tail.clone();
    let reader = thread::spawn(move || {
        let mut buffer = [0; 1024];
        while let Ok(n @ 1..) = stderr.read(&mut buffer) {
            let mut kept = kept.lock().unwrap();
            kept.extend_from_slice(&buffer[..n]);
            let extra = kept.len().saturating_sub(STDERR_LIMIT);
            kept.drain(..extra);
        }
    });
    Errors { tail, reader }
}

fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let until = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= until {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Asks the process to exit, so it can save the conversation, then ends whatever is left.
fn terminate(child: &mut Child, owner: &str) {
    ask_to_exit(child);
    wait(child, GRACE_AFTER_STOP);
    end_group(child);
    let _ = child.wait();
    end_strays(owner);
}

#[cfg(unix)]
fn prepare(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id() as libc::pid_t;
        // Safety: only calls that are allowed between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // Covers a crash of the IDE, where nothing else can clean up. The signal comes
                // when the thread that started the process ends, and that thread waits for it.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
}

#[cfg(not(unix))]
fn prepare(_: &mut Command) {}

#[cfg(unix)]
fn signal_group(child: &Child, signal: libc::c_int) {
    // Safety: a plain system call. The group has the id of the process that leads it.
    unsafe { libc::kill(-(child.id() as libc::pid_t), signal) };
}

#[cfg(unix)]
fn ask_to_exit(child: &mut Child) {
    signal_group(child, libc::SIGTERM);
}

#[cfg(unix)]
fn end_group(child: &mut Child) {
    signal_group(child, libc::SIGKILL);
}

#[cfg(not(unix))]
fn ask_to_exit(child: &mut Child) {
    // Windows has no gentle way; this ends the process together with everything it started.
    let tree = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = tree;
}

#[cfg(not(unix))]
fn end_group(child: &mut Child) {
    let _ = child.kill();
}

/// Ends processes that left the group. Claude Code runs every shell command in a group of its own.
#[cfg(target_os = "linux")]
pub(crate) fn end_strays(owner: &str) {
    // One that is just being started can be missed in the first round.
    for _ in 0..5 {
        let strays = strays(owner);
        if strays.is_empty() {
            return;
        }
        for pid in strays {
            // Safety: a plain system call.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn strays(owner: &str) -> Vec<libc::pid_t> {
    let wanted = format!("{OWNER_VARIABLE}={owner}");
    let own = std::process::id() as libc::pid_t;
    let Ok(processes) = std::fs::read_dir("/proc") else { return vec![] };
    processes
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| *pid != own)
        .filter(|pid| {
            let environment = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            environment.split(|b| *b == 0).any(|variable| variable == wanted.as_bytes())
        })
        .collect()
}

/// Elsewhere Claude Code is relied on to end its shell commands when it is asked to exit.
#[cfg(not(target_os = "linux"))]
pub(crate) fn end_strays(_: &str) {}

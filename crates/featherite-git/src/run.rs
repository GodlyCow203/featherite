//! Starts `git`, feeds it input and collects its answer, without ever waiting
//! for a person or longer than the timeout.

use std::{
    ffi::OsStr,
    io::{Read, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// More than anybody can read, and little enough to keep in memory.
const MAX_ANSWER: u64 = 64 << 20;

/// Variables that would point git at another repository or change what paths mean.
const UNWANTED: [&str; 13] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_DIFF_OPTS",
];

pub(crate) struct Git {
    command: Command,
    input: Vec<u8>,
    timeout: Duration,
    name: String,
}

pub(crate) struct Answer {
    pub status: ExitStatus,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

impl Git {
    /// `args` starts with git's own options, if any, followed by the subcommand.
    pub fn new(dir: &Path, options: &[&str], subcommand: &str) -> Self {
        let mut command = Command::new("git");
        command.current_dir(dir).args(options).arg(subcommand);
        for name in UNWANTED {
            command.env_remove(name);
        }
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_PAGER", "cat")
            .env("GIT_EDITOR", "false")
            .env("GIT_SEQUENCE_EDITOR", "false")
            .env("GIT_MERGE_AUTOEDIT", "no")
            // An empty helper leads git to the terminal prompt, which is off.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never")
            // Leaves the user's own ssh command alone, unlike GIT_SSH_COMMAND.
            .env("SSH_ASKPASS", "false")
            .env("SSH_ASKPASS_REQUIRE", "force")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        }
        let name = format!("git {subcommand}");
        Self { command, input: Vec::new(), timeout: Duration::from_secs(60), name }
    }

    /// For commands that only read. They must not start a background helper either.
    pub fn read(dir: &Path, subcommand: &str) -> Self {
        Self::new(dir, &["-c", "core.fsmonitor=false"], subcommand)
    }

    pub fn args<S: AsRef<OsStr>>(mut self, args: impl IntoIterator<Item = S>) -> Self {
        self.command.args(args);
        self
    }

    /// Ends the arguments with paths, which are taken literally.
    pub fn paths(mut self, paths: &[&str]) -> Self {
        self.command.env("GIT_LITERAL_PATHSPECS", "1").arg("--").args(paths);
        self
    }

    /// Like `paths`, for commands that can read any number of them from their input.
    pub fn many_paths<S: AsRef<str>>(mut self, paths: &[S]) -> Self {
        self.command
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        for path in paths {
            self.input.extend(path.as_ref().as_bytes());
            self.input.push(0);
        }
        self
    }

    pub fn input(mut self, input: &str) -> Self {
        self.input = input.as_bytes().to_vec();
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// What git printed, or its own explanation if it failed.
    pub fn run(self) -> Result<Vec<u8>, String> {
        let answer = self.answer()?;
        if answer.status.success() {
            Ok(answer.out)
        } else {
            Err(answer.explanation())
        }
    }

    pub fn text(self) -> Result<String, String> {
        self.run().map(into_text)
    }

    /// Fails only if git could not run to its end.
    pub fn answer(mut self) -> Result<Answer, String> {
        let mut child =
            self.command.spawn().map_err(|e| format!("git could not be started: {e}"))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let input = std::mem::take(&mut self.input);
        // Git may stop reading early; the reason is in its answer then.
        thread::spawn(move || stdin.write_all(&input));
        let (open, closed) = mpsc::channel();
        let out = collect(child.stdout.take().expect("stdout is piped"), open.clone());
        let err = collect(child.stderr.take().expect("stderr is piped"), open);

        let Some(status) = wait(&mut child, self.timeout, &closed) else {
            stop(&mut child, &closed);
            let seconds = self.timeout.as_secs_f32();
            return Err(format!("{} took longer than {seconds} s and was stopped", self.name));
        };
        // Something that git left running can hold the outputs open for long.
        let _ = closed.recv_timeout(Duration::from_millis(500));
        let take = |buffer: &Mutex<Vec<u8>>| std::mem::take(&mut *buffer.lock().unwrap());
        let (out, err) = (take(&out), take(&err));
        if out.len() as u64 > MAX_ANSWER {
            return Err(format!("The answer of {} is too large to show", self.name));
        }
        Ok(Answer { status, out, err })
    }
}

impl Answer {
    /// Git explains most failures on stderr, but a commit without changes on stdout.
    pub fn explanation(&self) -> String {
        let text = self.messages();
        if text.is_empty() {
            format!("git failed without a message ({})", self.status)
        } else {
            text
        }
    }

    pub fn messages(&self) -> String {
        let parts = [&self.err, &self.out].map(|b| String::from_utf8_lossy(b).trim().to_owned());
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

pub(crate) fn into_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn collect(source: impl Read + Send + 'static, open: mpsc::Sender<()>) -> Arc<Mutex<Vec<u8>>> {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let target = buffer.clone();
    thread::spawn(move || {
        let _open = open;
        let mut source = source.take(MAX_ANSWER + 1);
        let mut part = vec![0; 64 << 10];
        while let Ok(n @ 1..) = source.read(&mut part) {
            target.lock().unwrap().extend_from_slice(&part[..n]);
        }
    });
    buffer
}

/// `closed` disconnects when both outputs are closed, which is shortly before the end.
fn wait(child: &mut Child, limit: Duration, closed: &mpsc::Receiver<()>) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        if closed.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Disconnected) {
            thread::sleep(Duration::from_micros(500));
        }
    }
}

/// Asks git and everything it started to end, so that it removes its lock
/// files, and forces it if that does not help.
fn stop(child: &mut Child, closed: &mpsc::Receiver<()>) {
    #[cfg(not(unix))]
    let _ = closed;
    #[cfg(unix)]
    {
        let group = -(child.id() as i32);
        // SAFETY: plain system calls. The child has not been waited for, so its
        // id, which is also the id of its process group, still belongs to it.
        unsafe { libc::kill(group, libc::SIGTERM) };
        if wait(child, Duration::from_secs(2), closed).is_some() {
            return;
        }
        unsafe { libc::kill(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Runs a shell command as a git alias, which needs no repository.
    fn alias(script: &str) -> Git {
        let option = format!("alias.try=!{script}");
        let mut git = Git::new(&std::env::temp_dir(), &["-c", &option], "try");
        git.command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
        git
    }

    #[test]
    fn returns_the_output_or_the_reason() {
        assert_eq!(alias("echo fine; echo noise >&2").text().unwrap(), "fine\n");
        assert_eq!(alias("echo part; echo broken >&2; exit 3").text().unwrap_err(), "broken\npart");
        assert!(alias("exit 3").text().unwrap_err().contains("without a message"));
    }

    #[test]
    fn passes_long_input_while_reading() {
        let input = "0123456789".repeat(100_000);
        assert_eq!(alias("cat").input(&input).text().unwrap(), input);
    }

    #[test]
    fn stops_what_takes_too_long() {
        let started = Instant::now();
        let error = alias("sleep 30").timeout(Duration::from_millis(200)).run().unwrap_err();
        assert_eq!(error, "git try took longer than 0.2 s and was stopped");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn does_not_wait_for_programs_left_in_the_background() {
        let started = Instant::now();
        assert_eq!(alias("echo done; sleep 15 &").text().unwrap(), "done\n");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn refuses_endless_output() {
        assert!(alias("yes").run().unwrap_err().contains("too large"));
    }

    #[test]
    fn nothing_can_ask_or_open_an_editor() {
        let script = "echo \"$GIT_TERMINAL_PROMPT|$GIT_ASKPASS|$SSH_ASKPASS_REQUIRE|$GIT_EDITOR\"";
        assert_eq!(alias(script).text().unwrap(), "0||force|false\n");
    }
}

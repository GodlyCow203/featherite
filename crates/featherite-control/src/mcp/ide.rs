//! Finds, starts and asks the IDE, and explains what is wrong if it can't.

use std::{
    fs::{self, File, OpenOptions},
    io,
    net::Shutdown,
    os::unix::{
        fs::{FileExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use crate::{
    client::{self, Connection, Error, SHORT},
    log,
    paths::{private_folder, Dirs},
    CommandSpec,
};

/// Tools that work without a running IDE.
pub const OWN_TOOLS: [&str; 3] = ["ide_status", "ide_logs", "ide_start"];

/// Longer than the IDE's own limits, so its explanation arrives first.
const CALL_TIME: Duration = Duration::from_secs(330);
const START_TIME: Duration = Duration::from_secs(20);

pub struct Ide {
    dirs: Dirs,
    project: PathBuf,
    program: PathBuf,
    session: Mutex<Option<Session>>,
    starting: Mutex<()>,
}

/// A connection that stays open, so both sides notice when the other goes away.
struct Session {
    commands: Arc<Vec<CommandSpec>>,
    stream: UnixStream,
    alive: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[derive(Debug, PartialEq)]
enum State {
    NotRunning,
    NotAnswering,
    Running,
}

pub enum Failure {
    /// The IDE runs and has no such command.
    UnknownCommand,
    Failed(String),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Ide {
    pub fn new(dirs: Dirs, project: &Path, program: PathBuf) -> io::Result<Self> {
        let project = project.canonicalize()?;
        let (session, starting) = (Mutex::new(None), Mutex::new(()));
        Ok(Self { dirs, project, program, session, starting })
    }

    /// The commands of the connected IDE, without trying to connect.
    pub fn commands(&self) -> Option<Arc<Vec<CommandSpec>>> {
        let session = lock(&self.session);
        session.as_ref().filter(|s| s.alive.load(Ordering::SeqCst)).map(|s| s.commands.clone())
    }

    /// Connects if needed. `gone` runs on another thread once the IDE goes away.
    pub fn connect(&self, gone: impl FnOnce() + Send + 'static) -> Option<Arc<Vec<CommandSpec>>> {
        let mut session = lock(&self.session);
        if let Some(s) = session.as_ref().filter(|s| s.alive.load(Ordering::SeqCst)) {
            return Some(s.commands.clone());
        }
        *session = None;
        let mut connection = Connection::open(&self.dirs, &self.project).ok()??;
        let mut answer = connection.ask("session", SHORT).ok()?;
        let commands = Arc::new(serde_json::from_value(answer["commands"].take()).ok()?);
        let alive = Arc::new(AtomicBool::new(true));
        let stream = connection.stream.try_clone().ok()?;
        let for_thread = alive.clone();
        thread::spawn(move || {
            connection.wait_for_end();
            for_thread.store(false, Ordering::SeqCst);
            gone();
        });
        *session = Some(Session { commands: Arc::clone(&commands), stream, alive });
        Some(commands)
    }

    pub fn disconnect(&self) {
        *lock(&self.session) = None;
    }

    fn state(&self) -> State {
        let asked = match Connection::open(&self.dirs, &self.project) {
            Ok(None) => return State::NotRunning,
            Ok(Some(mut connection)) => connection.ask("ping", SHORT),
            Err(e) => Err(Error::Silent(e)),
        };
        if asked.is_ok() {
            State::Running
        } else {
            State::NotAnswering
        }
    }

    pub fn status(&self) -> Value {
        let (state, hint) = match self.state() {
            State::Running => ("running", "Its commands are available as tools."),
            State::NotAnswering => (
                "not answering",
                "The process exists, but its window does not react. It may be frozen or busy. \
                 See ide_logs. If it stays like this, end the process and use ide_start.",
            ),
            State::NotRunning => ("not running", "See ide_logs if it crashed. Use ide_start to start it."),
        };
        let pid = (state != "not running").then(|| client::pid(&self.dirs, &self.project)).flatten();
        json!({
            "state": state,
            "project": self.project.to_string_lossy(),
            "pid": pid,
            "last_crash": log::last_crash(&self.dirs, &self.project),
            "hint": hint,
        })
    }

    pub fn logs(&self, lines: usize) -> Result<String, String> {
        log::recent_in(&self.dirs, &self.project, lines).map_err(|e| format!("Can't read the log: {e}"))
    }

    /// `register` gets the connection, so that the call can be cancelled.
    pub fn call(
        &self,
        commands: Option<Arc<Vec<CommandSpec>>>,
        tool: &str,
        args: &Value,
        register: impl FnOnce(UnixStream),
    ) -> Result<Value, Failure> {
        let fail = |text: &str| Err(Failure::Failed(text.to_owned()));
        let id = super::command_id(tool);
        if commands.is_some_and(|c| !c.iter().any(|spec| spec.id == id)) {
            return Err(Failure::UnknownCommand);
        }
        let silent = "Featherite is not answering. Use ide_status and ide_logs to find out why";
        let mut connection = match Connection::open(&self.dirs, &self.project) {
            Ok(Some(connection)) => connection,
            Ok(None) => {
                return fail(
                    "Featherite is not running for this project. Use ide_start to start it, \
                     or ide_logs to see why it stopped",
                )
            }
            Err(_) => return fail(silent),
        };
        // Notices a process that is stopped as a whole without the long wait.
        if connection.ask("about", SHORT).is_err() {
            return fail(silent);
        }
        if let Ok(stream) = connection.stream.try_clone() {
            register(stream);
        }
        connection.call(&id, args, CALL_TIME).map_err(|e| {
            Failure::Failed(match e {
                Error::Refused(text) => text,
                Error::Silent(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    silent.into()
                }
                Error::Silent(_) => "The connection to Featherite ended during this command, so it is \
                                     unknown if it was done. Use ide_status and ide_logs"
                    .into(),
            })
        })
    }

    pub fn start(&self) -> Result<String, String> {
        // Two requests at once must not start two windows.
        let _guard = lock(&self.starting);
        match self.state() {
            State::Running => return Ok("Featherite is already running for this project".into()),
            State::NotAnswering => {
                let pid = client::pid(&self.dirs, &self.project);
                let pid = pid.map_or(String::new(), |p| format!(" (process {p})"));
                return Err(format!(
                    "Featherite is already open{pid}, but it is not answering. \
                     End that process first, then start it again"
                ));
            }
            State::NotRunning => {}
        }
        self.launch().map_err(|e| format!("Can't start {}: {e}", self.program.display()))?
    }

    fn launch(&self) -> io::Result<Result<String, String>> {
        let errors = self.unnamed_file()?;
        let mut child = Command::new(still_there(&self.program))
            .arg(&self.project)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(errors.try_clone()?)
            // Ctrl+C in the terminal of the AI client must not close the IDE.
            .process_group(0)
            // The built-in assistant ends every process that carries its mark,
            // and the window has to outlive the assistant.
            .env_remove("FEATHERITE_ASSISTANT")
            .spawn()?;
        let pid = child.id();
        let end = Instant::now() + START_TIME;
        while Instant::now() < end {
            if let Some(status) = child.try_wait()? {
                let mut text = vec![0; 4000];
                let length = errors.read_at(&mut text, 0)?;
                let text = String::from_utf8_lossy(&text[..length]);
                return Ok(Err(format!("Featherite stopped right away ({status}). {}", text.trim())));
            }
            if self.state() == State::Running {
                thread::spawn(move || child.wait());
                return Ok(Ok(format!("Featherite is running (process {pid})")));
            }
            thread::sleep(Duration::from_millis(50));
        }
        thread::spawn(move || child.wait());
        Ok(Err(format!("Featherite was started (process {pid}), but it is not answering yet. Use ide_status")))
    }

    /// Catches why a start failed. It has no name, because error output may
    /// quote code and should not stay on the disk.
    fn unnamed_file(&self) -> io::Result<File> {
        private_folder(&self.dirs.runtime)?;
        let path = self.dirs.runtime.join(format!("start-{}", process::id()));
        let _ = fs::remove_file(&path);
        let mut options = OpenOptions::new();
        let file = options.read(true).append(true).create_new(true).mode(0o600).open(&path)?;
        fs::remove_file(&path)?;
        Ok(file)
    }
}

/// Linux adds " (deleted)" to the path of a program that was replaced by an
/// update while it ran. The new version is then at the old path.
fn still_there(program: &Path) -> PathBuf {
    let path = program.to_string_lossy();
    match path.strip_suffix(" (deleted)") {
        Some(old) if !program.exists() => PathBuf::from(old),
        _ => program.to_owned(),
    }
}

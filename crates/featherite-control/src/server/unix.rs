use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions, Permissions, TryLockError},
    io::{self, BufReader, Write},
    net::Shutdown,
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Condvar, Mutex, PoisonError,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{json, Value};

use super::{lock, Call, Limits, Slot, LIMITS, TICK};
use crate::{
    log, mcp,
    paths::{private_folder, Dirs},
    wire::{read_line, Line},
    CommandSpec,
};

const MAX_REQUEST: usize = 8 * 1024 * 1024;
const MAX_ANSWER: usize = 32 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 32;
const WRITE_TIME: Duration = Duration::from_secs(10);
/// How long closing the IDE may wait for answers that are being sent.
const CLOSE_TIME: Duration = Duration::from_millis(500);

/// Listens for commands from AI clients on its own threads.
pub struct Server {
    shared: Arc<Shared>,
    calls: Receiver<Call>,
    socket: PathBuf,
    accepting: Option<JoinHandle<()>>,
    /// The system releases this lock even if the IDE crashes.
    _lock: File,
}

struct Shared {
    project: PathBuf,
    specs: Vec<CommandSpec>,
    wake: Box<dyn Fn() + Send + Sync>,
    limits: Limits,
    closing: AtomicBool,
    sessions: AtomicUsize,
    /// Counts the calls to `poll`, which shows that the UI is alive.
    polls: Mutex<u64>,
    polled: Condvar,
    open: Mutex<HashMap<u64, UnixStream>>,
}

impl Server {
    /// Fails with `AddrInUse` if another running instance has this project open.
    pub fn start(
        project: &Path,
        specs: Vec<CommandSpec>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start_in(&Dirs::from_env()?, project, specs, Box::new(wake), LIMITS)
    }

    fn start_in(
        dirs: &Dirs,
        project: &Path,
        specs: Vec<CommandSpec>,
        wake: Box<dyn Fn() + Send + Sync>,
        limits: Limits,
    ) -> io::Result<Self> {
        check(&specs).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        private_folder(&dirs.runtime)?;
        let socket = dirs.socket(project)?;
        let lock = take_lock(&dirs.lock(project)?, &socket)?;
        let listener = listen(&socket)?;
        let shared = Arc::new(Shared {
            project: project.canonicalize()?,
            specs,
            wake,
            limits,
            closing: AtomicBool::new(false),
            sessions: AtomicUsize::new(0),
            polls: Mutex::new(0),
            polled: Condvar::new(),
            open: Mutex::new(HashMap::new()),
        });
        let (tx, calls) = mpsc::channel();
        let for_thread = shared.clone();
        let accepting = thread::Builder::new()
            .name("control".into())
            .spawn(move || accept(&listener, &for_thread, &tx))?;
        Ok(Self { shared, calls, socket, accepting: Some(accepting), _lock: lock })
    }

    #[cfg(test)]
    pub fn start_for_test(dirs: &Dirs, project: &Path, specs: Vec<CommandSpec>) -> io::Result<Self> {
        Self::start_in(dirs, project, specs, Box::new(|| {}), LIMITS)
    }

    /// The next command to run. Call this from the UI thread in every frame,
    /// also because it shows that the UI is not frozen.
    pub fn poll(&self) -> Option<Call> {
        *lock(&self.shared.polls) += 1;
        self.shared.polled.notify_all();
        self.calls.try_iter().find(|call| call.slot.take())
    }

    /// How many AI clients are connected.
    pub fn clients(&self) -> usize {
        self.shared.sessions.load(Ordering::Relaxed)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        // Wakes the accepting thread, which then sees `closing`.
        let woken = UnixStream::connect(&self.socket).is_ok();
        if let Some(thread) = self.accepting.take().filter(|_| woken) {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.socket);

        // Answers that are ready still go out, such as the one for "quit".
        let shutdown = |how| {
            for stream in lock(&self.shared.open).values() {
                let _ = stream.shutdown(how);
            }
        };
        shutdown(Shutdown::Read);
        let end = Instant::now() + CLOSE_TIME;
        while !lock(&self.shared.open).is_empty() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        shutdown(Shutdown::Both);
    }
}

fn check(specs: &[CommandSpec]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for spec in specs {
        mcp::tool_name(&spec.id)
            .ok_or_else(|| format!("{:?} can't be used as a command id", spec.id))?;
        if !seen.insert(&spec.id) {
            return Err(format!("There are two commands with the id {}", spec.id));
        }
        if !spec.params.is_object() {
            return Err(format!("The params of {} must be a JSON Schema object", spec.id));
        }
    }
    Ok(())
}

fn in_use() -> io::Error {
    let message = "another running Featherite already has this project open";
    io::Error::new(io::ErrorKind::AddrInUse, message)
}

fn take_lock(path: &Path, socket: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true).mode(0o600);
    let mut file = options.open(path)?;
    // An instance that is just closing stops listening before it gives up the lock.
    let end = Instant::now() + 2 * CLOSE_TIME;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(e),
        }
        if UnixStream::connect(socket).is_ok() || Instant::now() >= end {
            return Err(in_use());
        }
        thread::sleep(Duration::from_millis(5));
    }
    // Lets a client name the process even if it is frozen.
    file.set_len(0)?;
    write!(file, "{}", process::id())?;
    Ok(file)
}

fn listen(socket: &Path) -> io::Result<UnixListener> {
    // With the lock taken, an existing socket is left over from a crash. This
    // also covers a lock file that someone deleted while its owner was running.
    if UnixStream::connect(socket).is_ok() {
        return Err(in_use());
    }
    match fs::remove_file(socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn accept(listener: &UnixListener, shared: &Arc<Shared>, calls: &Sender<Call>) {
    for (key, stream) in (0..).zip(listener.incoming()) {
        if shared.closing.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else {
            // For example too many open files, which may pass.
            thread::sleep(TICK);
            continue;
        };
        if let Err(e) = serve(key, stream, shared, calls) {
            log::write("warn", &format!("Can't serve an AI client: {e}"));
        }
    }
}

fn serve(key: u64, mut stream: UnixStream, shared: &Arc<Shared>, calls: &Sender<Call>) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let reading = stream.try_clone()?;
    let to_close = stream.try_clone()?;
    {
        let mut open = lock(&shared.open);
        if open.len() >= MAX_CONNECTIONS {
            return send(&mut stream, &Value::Null, Err("Too many connections".into()));
        }
        open.insert(key, to_close);
    }
    let mut connection = Connection {
        key,
        stream,
        shared: shared.clone(),
        calls: calls.clone(),
        left: Arc::new(AtomicBool::new(false)),
        session: false,
    };
    let left = connection.left.clone();
    // At most one waiting line, so a client can't fill the memory.
    let (tx, lines) = mpsc::sync_channel(1);
    thread::Builder::new().name("control reader".into()).spawn(move || {
        let mut reader = BufReader::new(reading);
        while let Ok(line) = read_line(&mut reader, MAX_REQUEST) {
            if line == Line::End || tx.send(line).is_err() {
                break;
            }
        }
        left.store(true, Ordering::SeqCst);
    })?;
    thread::Builder::new().name("control client".into()).spawn(move || {
        for line in lines {
            if connection.handle(line).is_err() {
                break;
            }
        }
    })?;
    Ok(())
}

fn send(stream: &mut UnixStream, id: &Value, result: Result<Value, String>) -> io::Result<()> {
    let line = |result| match result {
        Ok(value) => json!({ "id": id, "ok": value }).to_string(),
        Err(error) => json!({ "id": id, "error": error }).to_string(),
    };
    let mut text = line(result);
    if text.len() > MAX_ANSWER {
        text = line(Err("The answer is too large. Ask for less".into()));
    }
    text.push('\n');
    stream.write_all(text.as_bytes())
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    id: Value,
    op: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    args: Value,
}

struct Connection {
    key: u64,
    stream: UnixStream,
    shared: Arc<Shared>,
    calls: Sender<Call>,
    left: Arc<AtomicBool>,
    session: bool,
}

impl Connection {
    fn handle(&mut self, line: Line) -> io::Result<()> {
        let request = match line {
            Line::Text(text) => serde_json::from_str::<Request>(&text).map_err(|e| e.to_string()),
            Line::Bad(why) => Err(why.into()),
            Line::End => return Ok(()),
        };
        match request {
            Ok(request) => {
                let id = request.id.clone();
                let result = self.answer(request);
                send(&mut self.stream, &id, result)
            }
            Err(why) => send(&mut self.stream, &Value::Null, Err(format!("Bad request: {why}"))),
        }
    }

    fn answer(&mut self, request: Request) -> Result<Value, String> {
        match request.op.as_str() {
            "about" => Ok(json!({
                "pid": process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "project": self.shared.project.to_string_lossy(),
            })),
            "session" => {
                if !self.session {
                    self.session = true;
                    self.shared.sessions.fetch_add(1, Ordering::Relaxed);
                    log::write("info", "An AI client connected");
                    (self.shared.wake)();
                }
                Ok(json!({ "pid": process::id(), "commands": self.shared.specs }))
            }
            "ping" => self.ping(),
            "call" => self.call(request.command, request.args),
            _ => Err("Unknown operation".into()),
        }
    }

    fn ping(&self) -> Result<Value, String> {
        let (before, end) = (*lock(&self.shared.polls), Instant::now() + self.shared.limits.ping);
        (self.shared.wake)();
        let mut polls = lock(&self.shared.polls);
        while *polls == before {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("The IDE window is not answering".into());
            }
            let waited = self.shared.polled.wait_timeout(polls, left);
            polls = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        Ok(Value::Null)
    }

    fn call(&self, id: String, args: Value) -> Result<Value, String> {
        if !self.shared.specs.iter().any(|s| s.id == id) {
            return Err(format!("There is no command {id}"));
        }
        let args = match args {
            Value::Null => json!({}),
            Value::Object(_) => args,
            _ => return Err("The arguments must be a JSON object".into()),
        };
        let (slot, started) = (Slot::new(), Instant::now());
        let call = Call { id: id.clone(), args, slot: slot.clone() };
        self.calls.send(call).map_err(|_| "The IDE is closing")?;
        (self.shared.wake)();
        let result = slot.wait(&self.shared.limits, || self.left.load(Ordering::SeqCst));
        // No arguments, results or error texts here: they can contain code.
        let outcome = if result.is_ok() { "done" } else { "failed" };
        log::write("info", &format!("AI command {id} {outcome} in {} ms", started.elapsed().as_millis()));
        result
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // The reader thread holds a clone, so dropping alone would not close it.
        let _ = self.stream.shutdown(Shutdown::Both);
        lock(&self.shared.open).remove(&self.key);
        if self.session {
            self.shared.sessions.fetch_sub(1, Ordering::Relaxed);
            log::write("info", "An AI client left");
            (self.shared.wake)();
        }
    }
}

#[cfg(test)]
mod tests;

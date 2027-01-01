//! The IDE's side of the socket.
//!
//! Every request and answer is one line of JSON:
//! `{"id": 1, "op": "call", "command": "file.open", "args": {}}` is answered with
//! `{"id": 1, "ok": ...}` or `{"id": 1, "error": "..."}`. Other operations are
//! `about`, `ping` (answered by the UI thread) and `session` (sends the command
//! list and counts as a connected client until it closes).

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde_json::Value;

#[cfg(unix)]
pub use unix::Server;
#[cfg(not(unix))]
pub use unsupported::Server;

/// How often a waiting thread checks if the client left.
const TICK: Duration = Duration::from_millis(50);

/// A command the UI should run. Dropped without a reply, it answers with an error.
pub struct Call {
    pub id: String,
    pub args: Value,
    slot: Arc<Slot>,
}

impl Call {
    pub fn reply(self, result: Result<Value, String>) {
        self.slot.finish(result);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.slot.finish(Err("The IDE dropped this command without an answer".into()));
    }
}

enum Phase {
    Queued(Instant),
    Taken(Instant),
    Done(Option<Result<Value, String>>),
    /// Nobody waits for the answer. If it was still queued, it must not run.
    Abandoned,
}

struct Slot {
    phase: Mutex<Phase>,
    changed: Condvar,
}

#[derive(Clone, Copy)]
struct Limits {
    /// For the UI to answer a ping.
    ping: Duration,
    /// For the UI to start a command.
    pickup: Duration,
    /// For the UI to finish a command. Long, because it may ask the user first.
    answer: Duration,
}

const LIMITS: Limits = Limits {
    ping: Duration::from_millis(1500),
    pickup: Duration::from_secs(10),
    answer: Duration::from_secs(300),
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Slot {
    fn new() -> Arc<Self> {
        let phase = Mutex::new(Phase::Queued(Instant::now()));
        Arc::new(Self { phase, changed: Condvar::new() })
    }

    /// False if the client gave up before the UI came to this command.
    fn take(&self) -> bool {
        let mut phase = lock(&self.phase);
        let queued = matches!(*phase, Phase::Queued(_));
        if queued {
            *phase = Phase::Taken(Instant::now());
        }
        queued
    }

    fn finish(&self, result: Result<Value, String>) {
        let mut phase = lock(&self.phase);
        if matches!(*phase, Phase::Queued(_) | Phase::Taken(_)) {
            *phase = Phase::Done(Some(result));
            self.changed.notify_all();
        }
    }

    fn wait(&self, limits: &Limits, client_left: impl Fn() -> bool) -> Result<Value, String> {
        let mut phase = lock(&self.phase);
        loop {
            let (deadline, late) = match &mut *phase {
                Phase::Done(result) => {
                    return result.take().unwrap_or_else(|| Err("Already answered".into()))
                }
                Phase::Abandoned => return Err("The command was given up".into()),
                Phase::Queued(since) => (
                    *since + limits.pickup,
                    "The IDE is not answering, so the command was not run",
                ),
                Phase::Taken(since) => (
                    *since + limits.answer,
                    "The IDE started the command but did not finish it in time. It may still finish",
                ),
            };
            let now = Instant::now();
            let error = if now >= deadline {
                late
            } else if client_left() {
                "The connection was closed"
            } else {
                let time = TICK.min(deadline - now);
                let waited = self.changed.wait_timeout(phase, time);
                phase = waited.unwrap_or_else(PoisonError::into_inner).0;
                continue;
            };
            *phase = Phase::Abandoned;
            return Err(error.into());
        }
    }
}

#[cfg(unix)]
mod unix;

#[cfg(not(unix))]
mod unsupported {
    use std::{io, path::Path};

    use super::Call;
    use crate::CommandSpec;

    /// The control server. Only available on Unix so far.
    pub struct Server(std::convert::Infallible);

    impl Server {
        pub fn start(
            _project: &Path,
            _specs: Vec<CommandSpec>,
            _wake: impl Fn() + Send + Sync + 'static,
        ) -> io::Result<Self> {
            let message = "AI control needs Unix sockets and is not available on this system yet";
            Err(io::Error::new(io::ErrorKind::Unsupported, message))
        }

        pub fn poll(&self) -> Option<Call> {
            match self.0 {}
        }

        pub fn clients(&self) -> usize {
            match self.0 {}
        }
    }
}

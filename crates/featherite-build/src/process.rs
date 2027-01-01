//! Runs a program and collects its output without ever blocking the window.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

use crate::group::{self, Marker, Signal};

/// Output that waits for the window. Beyond this, the oldest lines go.
const MAX_LINES: usize = 20_000;
const MAX_BYTES: usize = 8 << 20;
/// Longer lines arrive in pieces.
const MAX_LINE: usize = 32 << 10;
/// Text without a line end, such as a question, is shown after this time.
const PROMPT_DELAY: Duration = Duration::from_millis(500);
/// Time to save and exit after `stop`.
const STOP_PATIENCE: Duration = Duration::from_secs(8);
/// The same when the window closes, which has to wait for it.
const DROP_PATIENCE: Duration = Duration::from_secs(3);
/// Time for what the program left running after it ended.
const LEFTOVER_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Line { stream: Stream, text: String },
    /// Always the last event. There is no code if a signal ended the process.
    Exited { code: Option<i32> },
    /// The process could not be started.
    Failed(String),
}

#[derive(Default)]
struct State {
    lines: VecDeque<(Stream, String)>,
    bytes: usize,
    dropped: usize,
    end: Option<Event>,
    /// `wake` was called and nobody has polled since.
    woken: bool,
    running: bool,
    stopping: bool,
    /// The process id, until the process is reaped.
    leader: Option<u32>,
    readers: usize,
    /// Output that comes later is ignored.
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    marker: Marker,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// A running program. Dropping it ends the program and everything it started,
/// which can take a few seconds if the program doesn't want to end.
pub struct Process {
    shared: Arc<Shared>,
    batch: VecDeque<Event>,
    in_batch: bool,
    input: Sender<String>,
}

impl Process {
    /// `wake` is called from other threads when there is something to poll,
    /// once until the next poll.
    pub fn start(command: Command, wake: impl Fn() + Send + Sync + 'static) -> Process {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { running: true, ..State::default() }),
            changed: Condvar::new(),
            marker: Marker::new(),
            wake: Box::new(wake),
        });
        let (input, typed) = mpsc::channel();
        let (started, wait) = mpsc::channel::<()>();
        let worker = shared.clone();
        thread::spawn(move || supervise(command, &worker, typed, started));
        // Ends when the process runs or has failed, so `stop` can rely on it.
        let _ = wait.recv();
        Process { shared, batch: VecDeque::new(), in_batch: false, input }
    }

    /// Never blocks. Returns `None` now and then even if the program writes
    /// faster than the caller reads, so a loop until `None` always ends;
    /// `wake` has been called again in that case.
    pub fn poll(&mut self) -> Option<Event> {
        if let Some(event) = self.batch.pop_front() {
            return Some(event);
        }
        if std::mem::take(&mut self.in_batch) {
            return None;
        }
        let mut state = self.shared.lock();
        state.woken = false;
        state.bytes = 0;
        let dropped = std::mem::take(&mut state.dropped);
        let lines = std::mem::take(&mut state.lines);
        let end = state.end.take();
        drop(state);
        if dropped > 0 {
            let text = format!("[{dropped} lines skipped: the program writes too fast]");
            self.batch.push_back(Event::Line { stream: Stream::Err, text });
        }
        self.batch.extend(lines.into_iter().map(|(stream, text)| Event::Line { stream, text }));
        self.batch.extend(end);
        self.in_batch = !self.batch.is_empty();
        self.batch.pop_front()
    }

    /// Types a line into the program. Does nothing once it has ended.
    pub fn send_line(&mut self, text: &str) {
        let _ = self.input.send(format!("{text}\n"));
    }

    /// Asks the program to end and returns at once. It is ended by force if
    /// it is still there after a few seconds.
    pub fn stop(&mut self) {
        let mut state = self.shared.lock();
        if !state.running || std::mem::replace(&mut state.stopping, true) {
            return;
        }
        drop(state);
        let shared = self.shared.clone();
        thread::spawn(move || shared.end(STOP_PATIENCE));
    }

    /// False as soon as the program has ended, even if the last events have
    /// not been polled yet.
    pub fn is_running(&self) -> bool {
        self.shared.lock().running
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.is_running() {
            self.shared.end(DROP_PATIENCE);
            self.shared.wait_for_end(Duration::from_secs(2));
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, patience: Duration) {
        self.signal(Signal::End);
        if !self.wait_for_end(patience) {
            self.signal(Signal::Kill);
        }
    }

    fn signal(&self, signal: Signal) {
        let Some(leader) = self.lock().leader else { return };
        let others = group::others(leader, &self.marker);
        // The lock keeps the process from being reaped, so its id is valid.
        let state = self.lock();
        if state.leader.is_some() {
            group::signal_group(leader, signal);
            others.iter().for_each(|pid| group::signal_process(*pid, signal));
        }
    }

    fn wait_for_end(&self, patience: Duration) -> bool {
        let wait = self.changed.wait_timeout_while(self.lock(), patience, |s| s.running);
        !wait.unwrap_or_else(PoisonError::into_inner).0.running
    }

    /// Returns false if nobody wants more output.
    fn push(&self, stream: Stream, lines: Vec<String>) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        for line in lines {
            state.bytes += line.len();
            state.lines.push_back((stream, line));
            while state.lines.len() > MAX_LINES || state.bytes > MAX_BYTES {
                let Some((_, old)) = state.lines.pop_front() else { break };
                state.bytes -= old.len();
                state.dropped += 1;
            }
        }
        self.wake(state);
        true
    }

    fn finish(&self, end: Event) {
        let mut state = self.lock();
        state.end = Some(end);
        state.running = false;
        state.closed = true;
        self.changed.notify_all();
        self.wake(state);
    }

    fn wake(&self, mut state: MutexGuard<State>) {
        let first = !std::mem::replace(&mut state.woken, true);
        drop(state);
        if first {
            (self.wake)();
        }
    }
}

/// Owns the process from start to end.
fn supervise(mut command: Command, shared: &Arc<Shared>, typed: Receiver<String>, started: Sender<()>) {
    group::prepare(&mut command, &shared.marker);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            let program = command.get_program().to_string_lossy();
            return shared.finish(Event::Failed(format!("Could not start {program}: {e}")));
        }
    };
    let mut state = shared.lock();
    state.leader = Some(child.id());
    state.readers = 2;
    drop(state);
    drop(started);

    if let Some(mut stdin) = child.stdin.take() {
        // Has its own thread because a program that doesn't read blocks it.
        thread::spawn(move || {
            while let Ok(text) = typed.recv() {
                if stdin.write_all(text.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    read_in_background(out.expect("the pipe was asked for"), Stream::Out, shared);
    read_in_background(err.expect("the pipe was asked for"), Stream::Err, shared);

    group::wait_without_reaping(child.id());
    end_leftovers(child.id(), shared);
    let code = reap(&mut child, shared);

    // A process that could not be found may still hold the pipes open.
    let wait = shared.changed.wait_timeout_while(shared.lock(), Duration::from_secs(1), |s| s.readers > 0);
    drop(wait);
    shared.finish(Event::Exited { code });
}

/// The program itself has ended; what it started must end too.
fn end_leftovers(leader: u32, shared: &Shared) {
    let begin = Instant::now();
    let mut asked = false;
    loop {
        let others = group::others(leader, &shared.marker);
        // The second limit is for processes that even a kill can't end.
        if others.is_empty() || begin.elapsed() > LEFTOVER_PATIENCE * 2 {
            break;
        }
        let signal = if begin.elapsed() > LEFTOVER_PATIENCE { Signal::Kill } else { Signal::End };
        if signal == Signal::Kill || !std::mem::replace(&mut asked, true) {
            others.iter().for_each(|pid| group::signal_process(*pid, signal));
        }
        thread::sleep(Duration::from_millis(30));
    }
    #[cfg(unix)]
    group::signal_group(leader, Signal::Kill);
}

fn reap(child: &mut Child, shared: &Shared) -> Option<i32> {
    #[cfg(unix)]
    let mut state = shared.lock();
    let code = child.wait().ok().and_then(|status| status.code());
    // Elsewhere the wait above is the long one and must not hold the lock.
    #[cfg(not(unix))]
    let mut state = shared.lock();
    state.leader = None;
    code
}

#[cfg(unix)]
trait Pipe: Read + Send + std::os::fd::AsRawFd + 'static {}
#[cfg(unix)]
impl<T: Read + Send + std::os::fd::AsRawFd + 'static> Pipe for T {}
#[cfg(not(unix))]
trait Pipe: Read + Send + 'static {}
#[cfg(not(unix))]
impl<T: Read + Send + 'static> Pipe for T {}

fn read_in_background(pipe: impl Pipe, stream: Stream, shared: &Arc<Shared>) {
    let shared = shared.clone();
    thread::spawn(move || {
        read_lines(pipe, stream, &shared);
        shared.lock().readers -= 1;
        shared.changed.notify_all();
    });
}

fn read_lines(mut pipe: impl Pipe, stream: Stream, shared: &Shared) {
    let mut chunk = vec![0; 64 << 10];
    let mut splitter = Splitter::default();
    loop {
        if !splitter.rest.is_empty() && !group::readable(&pipe, PROMPT_DELAY) {
            if !shared.push(stream, splitter.flush()) {
                return;
            }
            continue;
        }
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let lines = splitter.add(&chunk[..n]);
                if !lines.is_empty() && !shared.push(stream, lines) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let last = splitter.flush();
    if !last.is_empty() {
        shared.push(stream, last);
    }
}

/// Cuts bytes into lines.
#[derive(Default)]
struct Splitter {
    rest: Vec<u8>,
    /// The start of the current line has already been handed out.
    flushed: bool,
}

impl Splitter {
    fn add(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut parts = bytes.split(|b| *b == b'\n').peekable();
        while let Some(part) = parts.next() {
            self.rest.extend_from_slice(part);
            let complete = parts.peek().is_some();
            while self.rest.len() > MAX_LINE {
                let is_inside = |i: &usize| self.rest[*i] & 0xC0 == 0x80;
                let cut = (MAX_LINE - 3..=MAX_LINE).rev().find(|i| !is_inside(i)).unwrap_or(MAX_LINE);
                lines.push(String::from_utf8_lossy(&self.rest[..cut]).into_owned());
                self.rest.drain(..cut);
            }
            if complete {
                let line = self.rest.strip_suffix(b"\r").unwrap_or(&self.rest);
                if !(self.flushed && line.is_empty()) {
                    lines.push(String::from_utf8_lossy(line).into_owned());
                }
                self.rest.clear();
                self.flushed = false;
            }
        }
        lines
    }

    fn flush(&mut self) -> Vec<String> {
        if self.rest.is_empty() {
            return Vec::new();
        }
        self.flushed = true;
        let rest = std::mem::take(&mut self.rest);
        vec![String::from_utf8_lossy(&rest).into_owned()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_any_chunk_size() {
        let text = "one\r\n\ntwo é\nlast";
        for size in 1..text.len() {
            let mut splitter = Splitter::default();
            let mut lines: Vec<String> =
                text.as_bytes().chunks(size).flat_map(|c| splitter.add(c)).collect();
            lines.extend(splitter.flush());
            assert_eq!(lines, ["one", "", "two é", "last"], "chunks of {size}");
        }
    }

    #[test]
    fn a_shown_question_does_not_leave_an_empty_line() {
        let mut splitter = Splitter::default();
        assert!(splitter.add(b"Name? ").is_empty());
        assert_eq!(splitter.flush(), ["Name? "]);
        assert_eq!(splitter.add(b"\nHi\n\n"), ["Hi", ""]);
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        let text = format!("a{}", "é".repeat(MAX_LINE));
        let mut splitter = Splitter::default();
        let mut lines = splitter.add(text.as_bytes());
        lines.extend(splitter.add(b"\n"));
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.len() <= MAX_LINE));
        assert_eq!(lines.concat(), text);
    }

    #[test]
    fn invalid_text_is_replaced() {
        assert_eq!(Splitter::default().add(b"a\xffb\n"), ["a\u{fffd}b"]);
    }
}

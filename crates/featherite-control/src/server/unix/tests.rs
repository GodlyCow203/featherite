use std::{
    io::{BufRead, Write},
    sync::atomic::AtomicU32,
};

use super::*;
use crate::{
    testing::{spec, until, Temp},
    Risk,
};

const QUICK: Duration = Duration::from_millis(40);

struct Client(BufReader<UnixStream>);

impl Client {
    fn new(temp: &Temp) -> Self {
        let stream = UnixStream::connect(temp.dirs().socket(&temp.project()).unwrap()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        Self(BufReader::new(stream))
    }

    fn send(&mut self, line: &str) {
        self.0.get_mut().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    fn ask(&mut self, line: &str) -> Value {
        self.send(line);
        self.receive()
    }
}

fn start(temp: &Temp, limits: Limits) -> Server {
    let specs = vec![spec("file.open", Risk::Read), spec("app.quit", Risk::Run)];
    Server::start_in(&temp.dirs(), &temp.project(), specs, Box::new(|| {}), limits).unwrap()
}

fn counting_wake() -> (Box<dyn Fn() + Send + Sync>, Arc<AtomicU32>) {
    let woken = Arc::new(AtomicU32::new(0));
    let count = woken.clone();
    let wake = move || {
        count.fetch_add(1, Ordering::SeqCst);
    };
    (Box::new(wake), woken)
}

fn next_call(server: &Server) -> Call {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(call) = server.poll() {
            return call;
        }
        assert!(Instant::now() < end, "no call arrived");
        thread::sleep(Duration::from_millis(1));
    }
}

const OPEN: &str = r#"{"id":7,"op":"call","command":"file.open","args":{"path":"A.java"}}"#;

#[test]
fn the_ui_answers_commands() {
    let temp = Temp::new();
    let server = start(&temp, LIMITS);
    let mut client = Client::new(&temp);
    client.send(OPEN);
    let call = next_call(&server);
    assert_eq!((call.id.as_str(), &call.args), ("file.open", &json!({ "path": "A.java" })));
    call.reply(Ok(json!([1, 2])));
    assert_eq!(client.receive(), json!({ "id": 7, "ok": [1, 2] }));

    client.send(OPEN);
    next_call(&server).reply(Err("No such file".into()));
    assert_eq!(client.receive(), json!({ "id": 7, "error": "No such file" }));

    client.send(OPEN);
    drop(next_call(&server));
    assert!(client.receive()["error"].as_str().unwrap().contains("without an answer"));

    client.send(OPEN);
    next_call(&server).reply(Ok("x".repeat(MAX_ANSWER).into()));
    assert!(client.receive()["error"].as_str().unwrap().contains("too large"));
}

#[test]
fn only_this_user_can_connect() {
    let temp = Temp::new();
    let _server = start(&temp, LIMITS);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let socket = temp.dirs().socket(&temp.project()).unwrap();
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);
}

#[test]
fn a_frozen_ui_never_runs_old_commands() {
    let temp = Temp::new();
    let server = start(&temp, Limits { ping: QUICK, pickup: QUICK, ..LIMITS });
    let mut client = Client::new(&temp);
    assert!(client.ask(r#"{"op":"ping"}"#)["error"].is_string());
    assert!(client.ask(OPEN)["error"].as_str().unwrap().contains("was not run"));
    assert!(server.poll().is_none(), "the command was given up");
}

#[test]
fn a_command_that_never_ends_gets_an_error() {
    let temp = Temp::new();
    let server = start(&temp, Limits { answer: QUICK, ..LIMITS });
    let mut client = Client::new(&temp);
    client.send(OPEN);
    let call = next_call(&server);
    assert!(client.receive()["error"].as_str().unwrap().contains("did not finish"));
    call.reply(Ok(Value::Null));
    assert!(client.ask(r#"{"id":"b","op":"about"}"#)["ok"]["pid"].is_number());
}

#[test]
fn a_command_is_skipped_if_its_client_left() {
    let temp = Temp::new();
    let (wake, woken) = counting_wake();
    let specs = vec![spec("file.open", Risk::Read)];
    let server = Server::start_in(&temp.dirs(), &temp.project(), specs, wake, LIMITS).unwrap();
    let mut client = Client::new(&temp);
    client.send(OPEN);
    until("the command is queued", || woken.load(Ordering::SeqCst) > 0);
    drop(client);
    until("the connection is closed", || lock(&server.shared.open).is_empty());
    assert!(server.poll().is_none());
}

#[test]
fn pings_wait_for_the_ui() {
    let temp = Temp::new();
    let (wake, woken) = counting_wake();
    let server = Server::start_in(&temp.dirs(), &temp.project(), vec![], wake, LIMITS).unwrap();
    let mut client = Client::new(&temp);
    client.send(r#"{"id":1,"op":"ping"}"#);
    until("the UI is woken", || woken.load(Ordering::SeqCst) > 0);
    assert!(server.poll().is_none());
    assert_eq!(client.receive(), json!({ "id": 1, "ok": null }));
}

#[test]
fn counts_sessions() {
    let temp = Temp::new();
    let server = start(&temp, LIMITS);
    let (mut a, mut b) = (Client::new(&temp), Client::new(&temp));
    assert_eq!(a.ask(r#"{"op":"session"}"#)["ok"]["commands"][0]["id"], "file.open");
    a.ask(r#"{"op":"session"}"#);
    b.ask(r#"{"op":"about"}"#);
    assert_eq!(server.clients(), 1);
    drop(a);
    until("the client is gone", || server.clients() == 0);
}

#[test]
fn bad_input_gets_an_error_and_the_connection_stays() {
    let temp = Temp::new();
    let _server = start(&temp, LIMITS);
    let mut client = Client::new(&temp);
    let huge = format!(r#"{{"op":"{}"}}"#, "x".repeat(MAX_REQUEST));
    for line in [
        "not json",
        "[]",
        r#"{"op":"dance"}"#,
        r#"{"op":"call","command":"rm"}"#,
        r#"{"op":"call","command":"file.open","args":[1]}"#,
        &huge,
    ] {
        assert!(client.ask(line)["error"].is_string());
    }
    assert!(client.ask(r#"{"op":"about"}"#)["ok"].is_object());
}

#[test]
fn refuses_more_connections_than_the_limit() {
    let temp = Temp::new();
    let server = start(&temp, LIMITS);
    let clients: Vec<_> = (0..MAX_CONNECTIONS).map(|_| Client::new(&temp)).collect();
    assert!(Client::new(&temp).receive()["error"].as_str().unwrap().contains("Too many"));
    drop(clients);
    until("there is room again", || lock(&server.shared.open).is_empty());
    assert!(Client::new(&temp).ask(r#"{"op":"about"}"#)["ok"].is_object());
}

#[test]
fn a_live_socket_is_kept_and_a_stale_one_replaced() {
    let temp = Temp::new();
    let (dirs, project) = (temp.dirs(), temp.project());
    let again = || Server::start_in(&dirs, &project, vec![], Box::new(|| {}), LIMITS);
    let socket = dirs.socket(&project).unwrap();

    let first = start(&temp, LIMITS);
    assert_eq!(again().err().unwrap().kind(), io::ErrorKind::AddrInUse);
    // Even if its lock file was deleted.
    fs::remove_file(dirs.lock(&project).unwrap()).unwrap();
    assert_eq!(again().err().unwrap().kind(), io::ErrorKind::AddrInUse);
    assert!(Client::new(&temp).ask(r#"{"op":"about"}"#)["ok"].is_object());
    drop(first);
    assert!(!socket.exists());

    // A crash leaves the file, but nobody listens.
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let _second = again().unwrap();
    assert!(Client::new(&temp).ask(r#"{"op":"about"}"#)["ok"].is_object());
}

#[test]
fn a_new_instance_waits_for_one_that_is_closing() {
    let temp = Temp::new();
    let old = start(&temp, LIMITS);
    // The state in the middle of closing: no socket, but the lock is still held.
    fs::remove_file(temp.dirs().socket(&temp.project()).unwrap()).unwrap();
    thread::scope(|scope| {
        let new = scope.spawn(|| Server::start_for_test(&temp.dirs(), &temp.project(), vec![]));
        thread::sleep(Duration::from_millis(30));
        let Server { _lock: held, .. } = &old;
        held.unlock().unwrap();
        assert!(new.join().unwrap().is_ok());
    });
    // `old` would remove a socket that is no longer its own.
    std::mem::forget(old);
}

#[test]
fn closing_still_sends_answers_and_ends_connections() {
    let temp = Temp::new();
    let server = start(&temp, LIMITS);
    let (mut client, mut waiting) = (Client::new(&temp), Client::new(&temp));
    client.send(r#"{"id":1,"op":"call","command":"app.quit"}"#);
    let quit = next_call(&server);
    waiting.send(OPEN);
    let open = next_call(&server);
    quit.reply(Ok("Bye".into()));
    drop(server);
    assert_eq!(client.receive()["ok"], "Bye");
    assert_eq!(client.receive(), Value::Null, "the connection is closed");
    assert!(waiting.receive()["error"].is_string());
    drop(open);
}

#[test]
fn rejects_commands_that_cannot_become_tools() {
    let temp = Temp::new();
    let mut no_schema = spec("a.b", Risk::Read);
    no_schema.params = Value::Null;
    for specs in [
        vec![spec("a b", Risk::Read)],
        vec![spec("ide.status", Risk::Read)],
        vec![spec("a.b", Risk::Read), spec("a.b", Risk::Run)],
        vec![no_schema],
    ] {
        let result = Server::start_for_test(&temp.dirs(), &temp.project(), specs);
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidInput);
    }
}

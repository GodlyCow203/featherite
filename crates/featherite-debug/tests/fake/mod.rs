//! A fake JVM with one thread, which is in the method `run` of `a.Main`. It
//! uses odd id sizes, sends its packets in small pieces, and refuses to show
//! frames while its thread is running.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

const FIELD: usize = 2;
const METHOD: usize = 4;
const OBJECT: usize = 8;
const CLASS: usize = 5;
const FRAME: usize = 3;

pub const THREAD: u64 = 0x1122334455667788;
pub const MAIN: u64 = 0x0a0b0c0d0e;
pub const INNER: u64 = 3;
pub const TEXT: u64 = 50;
pub const NUMBERS: u64 = 51;
const OBJECT_CLASS: u64 = 1;
const INTS: u64 = 5;
const RUN: u64 = 0x01020304;
const INNER_RUN: u64 = 7;

/// What to do instead of answering a command.
#[derive(Clone)]
pub enum Trouble {
    Error(u16),
    /// Send this data.
    Data(Vec<u8>),
    /// Announce far too much data, and send it.
    Huge,
    /// Send half a packet and hang up.
    Die,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub id: i32,
    pub kind: u8,
    pub policy: u8,
    /// From the number of modifiers on.
    pub modifiers: Vec<u8>,
}

#[derive(Default)]
pub struct State {
    pub log: Vec<((u8, u8), Vec<u8>)>,
    pub requests: Vec<Request>,
    pub suspended: i32,
    pub trouble: HashMap<(u8, u8), Trouble>,
    pub inner_is_loaded: bool,
    pub array_length: i32,
    last_request: i32,
}

pub struct Fake {
    pub port: u16,
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stream: Mutex<Option<TcpStream>>,
}

pub fn id(n: u64, size: usize) -> Vec<u8> {
    n.to_be_bytes()[8 - size..].to_vec()
}

pub fn int(n: i32) -> Vec<u8> {
    n.to_be_bytes().to_vec()
}

pub fn string(s: &str) -> Vec<u8> {
    [int(s.len() as i32), s.into()].concat()
}

pub fn location(class: u64, method: u64, index: u64) -> Vec<u8> {
    [vec![1], id(class, CLASS), id(method, METHOD), id(index, 8)].concat()
}

pub fn in_run(index: u64) -> Vec<u8> {
    location(MAIN, RUN, index)
}

fn object(tag: u8, n: u64) -> Vec<u8> {
    [vec![tag], id(n, OBJECT)].concat()
}

impl Fake {
    pub fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Self::serve(listener)
    }

    pub fn serve(listener: TcpListener) -> Fake {
        let port = listener.local_addr().unwrap().port();
        let state = State { array_length: 3, ..State::default() };
        let shared = Arc::new(Shared { state: Mutex::new(state), changed: Condvar::new(), stream: Mutex::new(None) });
        let own = shared.clone();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_nodelay(true).unwrap();
            let mut greeting = [0; 14];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(&greeting, b"JDWP-Handshake");
            stream.write_all(b"JDWP-").unwrap();
            stream.write_all(b"Handshake").unwrap();
            *own.stream.lock().unwrap() = Some(stream.try_clone().unwrap());
            while let Some(()) = own.answer(&mut stream) {}
            // Without this, the copy for events would keep the connection open.
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        Fake { port, shared }
    }

    pub fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.shared.state.lock().unwrap())
    }

    /// Waits until the debugger has done something.
    #[track_caller]
    pub fn wait(&self, check: impl Fn(&State) -> bool) {
        let state = self.shared.state.lock().unwrap();
        let (_state, result) =
            self.shared.changed.wait_timeout_while(state, Duration::from_secs(10), |s| !check(s)).unwrap();
        assert!(!result.timed_out());
    }

    pub fn requests(&self, kind: u8) -> Vec<Request> {
        self.change(|s| s.requests.iter().filter(|r| r.kind == kind).cloned().collect())
    }

    /// Sends events that suspend like `policy` says.
    pub fn events(&self, policy: u8, events: &[Vec<u8>]) {
        if policy > 0 {
            self.change(|s| s.suspended += 1);
        }
        let data = [vec![policy], int(events.len() as i32), events.concat()].concat();
        let header = [int(data.len() as i32 + 11), int(9), vec![0, 64, 100]].concat();
        let mut stream = self.shared.stream.lock().unwrap();
        send(stream.as_mut().unwrap(), &[header, data].concat());
    }

    pub fn located(&self, kind: u8, request: i32, at: Vec<u8>) -> Vec<u8> {
        [vec![kind], int(request), id(THREAD, OBJECT), at].concat()
    }

    pub fn hit(&self, request: i32) {
        self.events(1, &[self.located(2, request, in_run(4))]);
    }

    pub fn load_inner(&self) {
        self.change(|s| s.inner_is_loaded = true);
        let class = [vec![1], id(INNER, CLASS), string("La/Main$Inner;"), int(3)].concat();
        self.events(1, &[[vec![8], int(1), id(THREAD, OBJECT), class].concat()]);
    }
}

fn send(stream: &mut TcpStream, packet: &[u8]) {
    for piece in packet.chunks(7) {
        // The debugger may have hung up, which the tests check elsewhere.
        let _ = stream.write_all(piece);
    }
}

impl Shared {
    fn answer(&self, stream: &mut TcpStream) -> Option<()> {
        let mut header = [0; 11];
        stream.read_exact(&mut header).ok()?;
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let mut data = vec![0; length - 11];
        stream.read_exact(&mut data).ok()?;
        let command = (header[9], header[10]);
        let (trouble, result) = {
            let mut state = self.state.lock().unwrap();
            let trouble = state.trouble.get(&command).cloned();
            let result = match &trouble {
                Some(Trouble::Error(code)) => Err(*code),
                Some(Trouble::Data(data)) => Ok(data.clone()),
                _ => state.reply(command, &data),
            };
            state.log.push((command, data));
            (trouble, result)
        };
        let (code, body) = match result {
            Ok(body) => (0, body),
            Err(code) => (code, Vec::new()),
        };
        // Events use the same connection from other threads.
        let guard = self.stream.lock().unwrap();
        let start = |length: u32| [&length.to_be_bytes(), &header[4..8], &[0x80], &u16::to_be_bytes(code)].concat();
        match trouble {
            Some(Trouble::Huge) => {
                let length = 40 << 20;
                stream.write_all(&start(length + 11)).ok()?;
                let piece = vec![b'x'; 1 << 20];
                for _ in 0..40 {
                    stream.write_all(&piece).ok()?;
                }
            }
            Some(Trouble::Die) => {
                let _ = stream.write_all(&start(100));
                let _ = stream.write_all(b"half");
                return None;
            }
            _ => send(stream, &[start(body.len() as u32 + 11), body].concat()),
        }
        drop(guard);
        self.changed.notify_all();
        (command != (1, 6) || code != 0).then_some(())
    }
}

impl State {
    fn reply(&mut self, command: (u8, u8), data: &[u8]) -> Result<Vec<u8>, u16> {
        let class = || data[..CLASS].iter().fold(0, |id, b| id << 8 | u64::from(*b));
        let object_id = || data[..OBJECT].iter().fold(0, |id, b| id << 8 | u64::from(*b));
        let int_at = |at: usize| i32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        let list = |items: &[Vec<u8>]| Ok([int(items.len() as i32), items.concat()].concat());
        Ok(match command {
            (1, 1) => [string("about"), int(21), int(0), string("25"), string("Fake")].concat(),
            (1, 2) if data == string("La/Main;") => return list(&[[vec![1], id(MAIN, CLASS), int(7)].concat()]),
            (1, 2) => int(0),
            (1, 3) => {
                let class = |n, name: &str| [vec![1], id(n, CLASS), string(name), int(7)].concat();
                let mut all = vec![class(OBJECT_CLASS, "Ljava/lang/Object;"), class(MAIN, "La/Main;"), class(99, "La/Mainframe;")];
                if self.inner_is_loaded {
                    all.push(class(INNER, "La/Main$Inner;"));
                }
                return list(&all);
            }
            (1, 4) => return list(&[id(THREAD, OBJECT)]),
            (1, 7) => [FIELD, METHOD, OBJECT, CLASS, FRAME].map(|n| int(n as i32)).concat(),
            (1, 6 | 14 | 18) | (15, 2 | 3) => {
                if command == (15, 2) {
                    self.requests.retain(|r| r.id != int_at(1));
                }
                Vec::new()
            }
            (1, 8) => {
                self.suspended += 1;
                Vec::new()
            }
            (1, 9) | (11, 3) => {
                self.suspended -= 1;
                Vec::new()
            }
            (1, 17) => vec![1; 32],
            (2, 1) => string(match class() {
                OBJECT_CLASS => "Ljava/lang/Object;",
                MAIN => "La/Main;",
                INNER => "La/Main$Inner;",
                INTS => "[I",
                _ => return Err(21),
            }),
            (2, 4) => match class() {
                MAIN => {
                    let field = |n, name: &str, ty: &str, flags| [id(n, FIELD), string(name), string(ty), int(flags)].concat();
                    return list(&[field(1, "title", "Ljava/lang/String;", 0), field(2, "TOTAL", "J", 8)]);
                }
                _ => int(0),
            },
            (2, 5) => match class() {
                MAIN => return list(&[[id(RUN, METHOD), string("run"), string("(JLjava/lang/String;[I)V"), int(1)].concat()]),
                INNER => return list(&[[id(INNER_RUN, METHOD), string("run"), string("()V"), int(1)].concat()]),
                _ => int(0),
            },
            (2, 6) => [int(1), vec![b'J'], id(1 << 40, 8)].concat(),
            (2, 7) => string("Main.java"),
            (2, 10) => int(0),
            (3, 1) => id(if class() == OBJECT_CLASS { 0 } else { OBJECT_CLASS }, CLASS),
            (6, 1) => {
                let lines: &[(u64, i32)] = if class() == MAIN { &[(0, 5), (4, 6), (6, 6), (8, 5)] } else { &[(0, 20)] };
                let lines: Vec<_> = lines.iter().map(|(index, line)| [id(*index, 8), int(*line)].concat()).collect();
                return list(&lines).map(|lines| [id(0, 8), id(9, 8), lines].concat());
            }
            (6, 2) => {
                let variable = |start, name: &str, ty: &str, length, slot| {
                    [id(start, 8), string(name), string(ty), int(length), int(slot)].concat()
                };
                let all = [
                    variable(0, "this", "La/Main;", 9, 0),
                    variable(0, "count", "J", 9, 1),
                    variable(0, "text", "Ljava/lang/String;", 9, 3),
                    variable(0, "numbers", "[I", 9, 4),
                    variable(8, "later", "I", 1, 5),
                ];
                return list(&all).map(|all| [int(5), all].concat());
            }
            (9, 1) => [vec![1], id(if object_id() == NUMBERS { INTS } else { MAIN }, CLASS)].concat(),
            (9, 2) => [int(1), object(b's', TEXT)].concat(),
            (10, 1) => string("hello"),
            (11, 1) => string("main"),
            (11, 4) => [int(1), int(i32::from(self.suspended > 0))].concat(),
            (11 | 16, _) if self.suspended == 0 => return Err(13),
            (11, 7) => int(1),
            (11, 6) => [int(1), id(77, FRAME), in_run(4)].concat(),
            (13, 1) => int(self.array_length),
            (13, 2) => {
                let (start, count) = (int_at(OBJECT), int_at(OBJECT + 4));
                if start + count > self.array_length {
                    return Err(504);
                }
                [vec![b'I'], int(count), (start..start + count).flat_map(int).collect()].concat()
            }
            (15, 1) => {
                self.last_request += 1;
                let id = 100 + self.last_request;
                self.requests.push(Request { id, kind: data[0], policy: data[1], modifiers: data[2..].into() });
                int(id)
            }
            (16, 1) => {
                let slots = data[OBJECT + FRAME + 4..].chunks(5).map(|slot| match slot[3] {
                    1 => [vec![b'J'], id(4, 8)].concat(),
                    3 => object(b's', TEXT),
                    4 => object(b'[', NUMBERS),
                    _ => panic!("slot {} has no value", slot[3]),
                });
                return list(&slots.collect::<Vec<_>>());
            }
            (16, 3) => object(b'L', 40),
            _ => return Err(99),
        })
    }
}

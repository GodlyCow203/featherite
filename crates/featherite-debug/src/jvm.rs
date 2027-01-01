//! The connection to a JVM, and what is known about its classes.

use std::{
    collections::HashMap,
    io::{BufReader, Read, Write},
    net::TcpStream,
    rc::Rc,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use crate::wire::{self, cmd, Command, Fault, In, Location, Out, Packet, Sizes, Value, HANDSHAKE};

/// Redefining many classes can take seconds in a busy program.
const ANSWER: Duration = Duration::from_secs(20);
const HANDSHAKE_ANSWER: Duration = Duration::from_secs(5);
/// Longer chains of superclasses do not exist in real programs.
const MAX_SUPERCLASSES: usize = 200;

pub struct Field {
    pub id: u64,
    pub name: String,
    pub signature: String,
    pub is_static: bool,
}

pub struct Method {
    pub id: u64,
    pub name: String,
    pub signature: String,
    pub is_static: bool,
}

#[derive(Clone)]
pub struct Local {
    pub name: String,
    pub signature: String,
    pub start: u64,
    pub length: u64,
    pub slot: i32,
}

impl Local {
    pub fn is_visible(&self, index: u64) -> bool {
        index.checked_sub(self.start).is_some_and(|after| after < self.length)
    }
}

/// A loaded class. Several class loaders can each load one of the same name.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub tag: u8,
    pub id: u64,
    pub signature: String,
}

pub enum Connect {
    /// Nothing answers yet, or it hung up.
    NotYet,
    NotJava,
}

/// What the thread that reads the connection reports.
pub enum Incoming {
    Event(Vec<u8>),
    Closed,
}

pub struct Jvm {
    stream: TcpStream,
    replies: Receiver<(u32, Result<Vec<u8>, Fault>)>,
    last_id: u32,
    sizes: Sizes,
    /// How often the JVM has sent each object, which it wants to know before
    /// it can forget the id.
    received: HashMap<u64, i32>,
    signatures: HashMap<u64, Rc<str>>,
    sources: HashMap<u64, Option<String>>,
    parents: HashMap<u64, u64>,
    interfaces: HashMap<u64, Rc<[u64]>>,
    fields: HashMap<u64, Rc<[Field]>>,
    methods: HashMap<u64, Rc<[Method]>>,
    lines: HashMap<(u64, u64), Rc<[(u64, usize)]>>,
    locals: HashMap<(u64, u64), Result<Rc<[Local]>, Fault>>,
}

/// The thread that reads the connection only ends when it is closed.
impl Drop for Jvm {
    fn drop(&mut self) {
        self.close();
    }
}

impl Jvm {
    /// Only returns once the JVM has answered. `incoming` is called from
    /// another thread.
    pub fn connect(port: u16, incoming: impl Fn(Incoming) + Send + 'static) -> Result<Jvm, Connect> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|_| Connect::NotYet)?;
        // While nothing listens, the system can pick this very port for our
        // end, and the connection then leads back to itself.
        if stream.local_addr().ok() == stream.peer_addr().ok() {
            return Err(Connect::NotYet);
        }
        let mut answer = [0; HANDSHAKE.len()];
        let greeting = stream
            .set_read_timeout(Some(HANDSHAKE_ANSWER))
            .and_then(|()| stream.set_write_timeout(Some(ANSWER)))
            .and_then(|()| stream.set_nodelay(true))
            .and_then(|()| stream.write_all(HANDSHAKE))
            .and_then(|()| stream.read_exact(&mut answer));
        match greeting {
            Ok(()) if answer == *HANDSHAKE => {}
            Ok(()) => return Err(Connect::NotJava),
            Err(_) => return Err(Connect::NotYet),
        }
        let input = stream.set_read_timeout(None).and_then(|()| stream.try_clone()).map_err(|_| Connect::NotYet)?;
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || read(input, tx, incoming));
        Ok(Jvm {
            stream,
            replies,
            last_id: 0,
            sizes: Sizes::LARGEST,
            received: HashMap::new(),
            signatures: HashMap::new(),
            sources: HashMap::new(),
            parents: HashMap::new(),
            interfaces: HashMap::new(),
            fields: HashMap::new(),
            methods: HashMap::new(),
            lines: HashMap::new(),
            locals: HashMap::new(),
        })
    }

    /// Reads the id sizes, which everything else needs, and the JVM's name.
    pub fn introduce(&mut self) -> Result<String, Fault> {
        let sizes = self.ask(cmd::ID_SIZES, self.out())?;
        self.sizes = Sizes::read(&sizes)?;
        let data = self.ask(cmd::VERSION, self.out())?;
        let mut input = self.input(&data);
        input.string()?;
        (input.int()?, input.int()?);
        let (version, name) = (input.string()?, input.string()?);
        Ok(format!("{name} {version}"))
    }

    pub fn out(&self) -> Out {
        Out::new(self.sizes)
    }

    pub fn input<'a>(&self, data: &'a [u8]) -> In<'a> {
        In::new(data, self.sizes)
    }

    pub fn ask(&mut self, command: Command, out: Out) -> Result<Vec<u8>, Fault> {
        self.ask_within(command, out, ANSWER)
    }

    pub fn ask_within(&mut self, command: Command, out: Out, time: Duration) -> Result<Vec<u8>, Fault> {
        self.last_id = self.last_id.wrapping_add(1);
        let packet = wire::write_command(self.last_id, command, &out.data);
        if self.stream.write_all(&packet).is_err() {
            // Half a packet may be out, so nothing sent after it would be understood.
            self.close();
            return Err(Fault::Lost);
        }
        let end = Instant::now() + time;
        loop {
            match self.replies.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok((id, result)) if id == self.last_id => return result,
                // The late answer to a question that was given up.
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Err(Fault::Silent),
                Err(RecvTimeoutError::Disconnected) => return Err(Fault::Lost),
            }
        }
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    /// Notes that an object was received, so that `release_objects` can count
    /// it. Threads are left out, as their ids are needed for the whole session.
    pub fn count(&mut self, value: Value) {
        if let Value::Object { tag, id } = value {
            if id != 0 && tag != b't' {
                *self.received.entry(id).or_default() += 1;
            }
        }
    }

    /// Lets the JVM forget the objects it has sent. Without this, a condition
    /// that is checked millions of times would fill the program's memory.
    pub fn release_objects(&mut self) {
        let received = std::mem::take(&mut self.received);
        if received.is_empty() {
            return;
        }
        let mut out = self.out().int(received.len() as i32);
        for (id, count) in received {
            out = out.object(id).int(count);
        }
        let _ = self.ask(cmd::DISPOSE_OBJECTS, out);
    }

    /// Forgets what was known about a class that gets new code.
    pub fn forget_code(&mut self, class: u64) {
        self.methods.remove(&class);
        self.sources.remove(&class);
        self.lines.retain(|(c, _), _| *c != class);
        self.locals.retain(|(c, _), _| *c != class);
    }

    pub fn classes_named(&mut self, signature: &str) -> Result<Vec<Loaded>, Fault> {
        let data = self.ask(cmd::CLASSES_BY_SIGNATURE, self.out().string(signature))?;
        self.input(&data).list(|i| {
            let class = Loaded { tag: i.byte()?, id: i.class()?, signature: signature.into() };
            i.int()?;
            Ok(class)
        })
    }

    pub fn all_classes(&mut self, wanted: impl Fn(&str) -> bool) -> Result<Vec<Loaded>, Fault> {
        let data = self.ask(cmd::ALL_CLASSES, self.out())?;
        let all = self.input(&data).list(|i| {
            let class = Loaded { tag: i.byte()?, id: i.class()?, signature: i.string()? };
            i.int()?;
            Ok(wanted(&class.signature).then_some(class))
        })?;
        Ok(all.into_iter().flatten().collect())
    }

    pub fn signature(&mut self, class: u64) -> Result<Rc<str>, Fault> {
        if let Some(known) = self.signatures.get(&class) {
            return Ok(known.clone());
        }
        let data = self.ask(cmd::SIGNATURE, self.out().class(class))?;
        let signature: Rc<str> = self.input(&data).string()?.into();
        self.signatures.insert(class, signature.clone());
        Ok(signature)
    }

    pub fn source(&mut self, class: u64) -> Option<String> {
        if let Some(known) = self.sources.get(&class) {
            return known.clone();
        }
        let data = self.ask(cmd::SOURCE_FILE, self.out().class(class));
        let source = data.and_then(|d| self.input(&d).string()).ok();
        self.sources.insert(class, source.clone());
        source
    }

    /// The class and its superclasses, starting with the class.
    pub fn superclasses(&mut self, class: u64) -> Result<Vec<u64>, Fault> {
        let mut all = vec![class];
        let mut current = class;
        while all.len() < MAX_SUPERCLASSES {
            let parent = match self.parents.get(&current) {
                Some(parent) => *parent,
                None => {
                    let parent = match self.ask(cmd::SUPERCLASS, self.out().class(current)) {
                        Ok(data) => self.input(&data).class()?,
                        // Interfaces have no superclass to ask for.
                        Err(Fault::Vm(21)) => 0,
                        Err(fault) => return Err(fault),
                    };
                    self.parents.insert(current, parent);
                    parent
                }
            };
            if parent == 0 {
                break;
            }
            all.push(parent);
            current = parent;
        }
        Ok(all)
    }

    pub fn interfaces(&mut self, class: u64) -> Result<Rc<[u64]>, Fault> {
        if let Some(known) = self.interfaces.get(&class) {
            return Ok(known.clone());
        }
        let data = self.ask(cmd::INTERFACES, self.out().class(class))?;
        let interfaces: Rc<[u64]> = self.input(&data).list(In::class)?.into();
        self.interfaces.insert(class, interfaces.clone());
        Ok(interfaces)
    }

    pub fn fields(&mut self, class: u64) -> Result<Rc<[Field]>, Fault> {
        if let Some(known) = self.fields.get(&class) {
            return Ok(known.clone());
        }
        let data = self.ask(cmd::FIELDS, self.out().class(class))?;
        let fields: Rc<[Field]> = self
            .input(&data)
            .list(|i| {
                let (id, name, signature) = (i.field()?, i.string()?, i.string()?);
                Ok(Field { id, name, signature, is_static: is_static(i.int()?) })
            })?
            .into();
        self.fields.insert(class, fields.clone());
        Ok(fields)
    }

    pub fn methods(&mut self, class: u64) -> Result<Rc<[Method]>, Fault> {
        if let Some(known) = self.methods.get(&class) {
            return Ok(known.clone());
        }
        let data = self.ask(cmd::METHODS, self.out().class(class))?;
        let methods: Rc<[Method]> = self
            .input(&data)
            .list(|i| {
                let (id, name, signature) = (i.method()?, i.string()?, i.string()?);
                Ok(Method { id, name, signature, is_static: is_static(i.int()?) })
            })?
            .into();
        self.methods.insert(class, methods.clone());
        Ok(methods)
    }

    /// Code indexes and the lines that start there, in order.
    pub fn lines(&mut self, class: u64, method: u64) -> Result<Rc<[(u64, usize)]>, Fault> {
        if let Some(known) = self.lines.get(&(class, method)) {
            return Ok(known.clone());
        }
        let lines = match self.ask(cmd::LINE_TABLE, self.out().class(class).method(method)) {
            Ok(data) => {
                let mut input = self.input(&data);
                (input.long()?, input.long()?);
                let mut lines = input.list(|i| Ok((i.long()? as u64, i.int()?.max(0) as usize)))?;
                lines.sort();
                lines
            }
            Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
            // Native and abstract methods, or a class without line numbers.
            Err(_) => Vec::new(),
        };
        let lines: Rc<[_]> = lines.into();
        self.lines.insert((class, method), lines.clone());
        Ok(lines)
    }

    pub fn line(&mut self, at: Location) -> Option<usize> {
        let lines = self.lines(at.class, at.method).ok()?;
        let after = lines.partition_point(|(index, _)| *index <= at.index);
        Some(lines[after.checked_sub(1)?].1).filter(|line| *line > 0)
    }

    /// All variables of a method, wherever they are visible in it.
    pub fn locals(&mut self, class: u64, method: u64) -> Result<Rc<[Local]>, Fault> {
        if let Some(known) = self.locals.get(&(class, method)) {
            return known.clone();
        }
        let locals = self.read_locals(class, method);
        if !matches!(locals, Err(Fault::Lost | Fault::Silent)) {
            self.locals.insert((class, method), locals.clone());
        }
        locals
    }

    fn read_locals(&mut self, class: u64, method: u64) -> Result<Rc<[Local]>, Fault> {
        let data = self.ask(cmd::VARIABLE_TABLE, self.out().class(class).method(method))?;
        let mut input = self.input(&data);
        input.int()?;
        let locals = input.list(|i| {
            let (start, name, signature) = (i.long()? as u64, i.string()?, i.string()?);
            Ok(Local { name, signature, start, length: u64::from(i.int()? as u32), slot: i.int()? })
        })?;
        Ok(locals.into())
    }

    pub fn class_of(&mut self, object: u64) -> Result<u64, Fault> {
        let data = self.ask(cmd::OBJECT_TYPE, self.out().object(object))?;
        let mut input = self.input(&data);
        input.byte()?;
        input.class()
    }

    fn read_values(&mut self, data: &[u8], expected: usize) -> Result<Vec<Value>, Fault> {
        let values = self.input(data).list(In::value)?;
        values.iter().for_each(|v| self.count(*v));
        if values.len() == expected { Ok(values) } else { Err(Fault::Garbled) }
    }

    pub fn field_values(&mut self, object: u64, fields: &[u64]) -> Result<Vec<Value>, Fault> {
        let out = self.out().object(object).int(fields.len() as i32);
        let data = self.ask(cmd::OBJECT_VALUES, fields.iter().fold(out, |out, f| out.field(*f)))?;
        self.read_values(&data, fields.len())
    }

    pub fn static_value(&mut self, class: u64, field: u64) -> Result<Value, Fault> {
        let data = self.ask(cmd::STATIC_VALUES, self.out().class(class).int(1).field(field))?;
        Ok(self.read_values(&data, 1)?[0])
    }

    /// `slots` are slots and the first character of their type's signature.
    pub fn frame_values(&mut self, thread: u64, frame: u64, slots: &[(i32, u8)]) -> Result<Vec<Value>, Fault> {
        let out = self.out().object(thread).frame(frame).int(slots.len() as i32);
        let out = slots.iter().fold(out, |out, (slot, tag)| out.int(*slot).byte(*tag));
        let data = self.ask(cmd::FRAME_VALUES, out)?;
        self.read_values(&data, slots.len())
    }

    /// The null object in static methods.
    pub fn this(&mut self, thread: u64, frame: u64) -> Result<Value, Fault> {
        let data = self.ask(cmd::THIS_OBJECT, self.out().object(thread).frame(frame))?;
        let this = self.input(&data).value()?;
        self.count(this);
        Ok(this)
    }

    pub fn string(&mut self, object: u64) -> Result<String, Fault> {
        let data = self.ask(cmd::STRING_VALUE, self.out().object(object))?;
        self.input(&data).string()
    }

    pub fn array_length(&mut self, array: u64) -> Result<usize, Fault> {
        let data = self.ask(cmd::ARRAY_LENGTH, self.out().object(array))?;
        usize::try_from(self.input(&data).int()?).map_err(|_| Fault::Garbled)
    }

    pub fn array_values(&mut self, array: u64, start: usize, count: usize) -> Result<Vec<Value>, Fault> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let data = self.ask(cmd::ARRAY_VALUES, self.out().object(array).int(start as i32).int(count as i32))?;
        let mut input = self.input(&data);
        let tag = input.byte()?;
        let primitive = b"ZBCSIJFD".contains(&tag);
        let values = input.list(|i| if primitive { i.untagged(tag) } else { i.value() })?;
        values.iter().for_each(|v| self.count(*v));
        if values.len() == count { Ok(values) } else { Err(Fault::Garbled) }
    }

    pub fn class_behind(&mut self, class_object: u64) -> Result<u64, Fault> {
        let data = self.ask(cmd::REFLECTED_TYPE, self.out().object(class_object))?;
        let mut input = self.input(&data);
        input.byte()?;
        input.class()
    }

    pub fn threads(&mut self) -> Result<Vec<u64>, Fault> {
        let data = self.ask(cmd::ALL_THREADS, self.out())?;
        self.input(&data).list(In::object)
    }

    pub fn thread_name(&mut self, thread: u64) -> Result<String, Fault> {
        let data = self.ask(cmd::THREAD_NAME, self.out().object(thread))?;
        self.input(&data).string()
    }

    pub fn is_suspended(&mut self, thread: u64) -> Result<bool, Fault> {
        let data = self.ask(cmd::THREAD_STATUS, self.out().object(thread))?;
        let mut input = self.input(&data);
        input.int()?;
        Ok(input.int()? & 1 != 0)
    }

    /// The innermost frames of a suspended thread.
    pub fn frames(&mut self, thread: u64, limit: usize) -> Result<Vec<(u64, Location)>, Fault> {
        let data = self.ask(cmd::FRAME_COUNT, self.out().object(thread))?;
        let count = self.input(&data).int()?.clamp(0, limit as i32);
        if count == 0 {
            return Ok(Vec::new());
        }
        let data = self.ask(cmd::FRAMES, self.out().object(thread).int(0).int(count))?;
        self.input(&data).list(|i| Ok((i.frame()?, i.location()?)))
    }
}

fn is_static(modifiers: i32) -> bool {
    modifiers & 8 != 0
}

fn read(input: TcpStream, replies: Sender<(u32, Result<Vec<u8>, Fault>)>, incoming: impl Fn(Incoming)) {
    let mut input = BufReader::new(input);
    while let Ok(packet) = wire::read_packet(&mut input) {
        match packet {
            Packet::Reply { id, result } => {
                if replies.send((id, result)).is_err() {
                    break;
                }
            }
            Packet::Command { command: cmd::COMPOSITE, data } => incoming(Incoming::Event(data)),
            Packet::Command { .. } => {}
        }
    }
    let _ = input.get_ref().shutdown(std::net::Shutdown::Both);
    incoming(Incoming::Closed);
}

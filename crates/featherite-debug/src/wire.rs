//! Packets and data types of the Java Debug Wire Protocol.
//! <https://docs.oracle.com/en/java/javase/25/docs/specs/jdwp/jdwp-protocol.html>

use std::{
    fmt,
    io::{self, Read},
};

pub const HANDSHAKE: &[u8; 14] = b"JDWP-Handshake";
const HEADER: u32 = 11;
const IS_REPLY: u8 = 0x80;
/// The largest normal reply lists every loaded class, which takes a few
/// megabytes in a big program.
const MAX_DATA: u32 = 32 << 20;

/// A command set and the command in it.
pub type Command = (u8, u8);

pub mod cmd {
    use super::Command;

    pub const VERSION: Command = (1, 1);
    pub const CLASSES_BY_SIGNATURE: Command = (1, 2);
    pub const ALL_CLASSES: Command = (1, 3);
    pub const ALL_THREADS: Command = (1, 4);
    pub const DISPOSE: Command = (1, 6);
    pub const ID_SIZES: Command = (1, 7);
    pub const SUSPEND: Command = (1, 8);
    pub const RESUME: Command = (1, 9);
    pub const DISPOSE_OBJECTS: Command = (1, 14);
    pub const CAPABILITIES_NEW: Command = (1, 17);
    pub const REDEFINE_CLASSES: Command = (1, 18);
    pub const SIGNATURE: Command = (2, 1);
    pub const FIELDS: Command = (2, 4);
    pub const METHODS: Command = (2, 5);
    pub const STATIC_VALUES: Command = (2, 6);
    pub const SOURCE_FILE: Command = (2, 7);
    pub const INTERFACES: Command = (2, 10);
    pub const SUPERCLASS: Command = (3, 1);
    pub const LINE_TABLE: Command = (6, 1);
    pub const VARIABLE_TABLE: Command = (6, 2);
    pub const OBJECT_TYPE: Command = (9, 1);
    pub const OBJECT_VALUES: Command = (9, 2);
    pub const STRING_VALUE: Command = (10, 1);
    pub const THREAD_NAME: Command = (11, 1);
    pub const THREAD_RESUME: Command = (11, 3);
    pub const THREAD_STATUS: Command = (11, 4);
    pub const FRAMES: Command = (11, 6);
    pub const FRAME_COUNT: Command = (11, 7);
    pub const ARRAY_LENGTH: Command = (13, 1);
    pub const ARRAY_VALUES: Command = (13, 2);
    pub const SET_EVENT: Command = (15, 1);
    pub const CLEAR_EVENT: Command = (15, 2);
    pub const CLEAR_BREAKPOINTS: Command = (15, 3);
    pub const FRAME_VALUES: Command = (16, 1);
    pub const THIS_OBJECT: Command = (16, 3);
    pub const REFLECTED_TYPE: Command = (17, 1);
    pub const COMPOSITE: Command = (64, 100);
}

pub mod kind {
    pub const STEP: u8 = 1;
    pub const BREAKPOINT: u8 = 2;
    pub const EXCEPTION: u8 = 4;
    pub const CLASS_PREPARE: u8 = 8;
    pub const VM_START: u8 = 90;
    pub const VM_DEATH: u8 = 99;
}

pub mod policy {
    pub const EVENT_THREAD: u8 = 1;
    pub const ALL: u8 = 2;
}

/// Why a command has no usable answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Vm(u16),
    /// The connection is gone.
    Lost,
    Silent,
    Garbled,
    TooLarge,
}

impl Fault {
    pub const ABSENT_INFORMATION: Fault = Fault::Vm(101);
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let text = match self {
            Fault::Lost => "The program is no longer connected",
            Fault::Silent => "The JVM did not answer in time",
            Fault::Garbled => "The JVM sent an answer that makes no sense",
            Fault::TooLarge => "The answer of the JVM is too large",
            Fault::Vm(code) => match code {
                10 | 15 => "The thread no longer exists",
                13 => "The thread is running",
                20 => "The object no longer exists",
                21 => "The class no longer exists",
                22 => "The class is not ready yet",
                23 => "The method no longer exists",
                30 | 31 => "The program has continued since then",
                32 => "The JVM can't look into this method",
                34 | 35 => "The variable has no value here",
                60 => "The class file is damaged",
                61 => "The class would inherit from itself",
                62 => "The JVM's verifier rejected the class",
                63 => "The JVM can't add methods to a running class",
                64 => "The JVM can't add, remove or change fields of a running class",
                66 => "The JVM can't change the superclass or interfaces of a running class",
                67 => "The JVM can't remove methods from a running class",
                68 => "The class was compiled for a newer Java version than the program runs on",
                69 => "The class file contains a class with another name",
                70 => "The JVM can't change the modifiers of a running class",
                71 => "The JVM can't change the modifiers of methods in a running class",
                72 => "The JVM can't change the nested classes, permitted subclasses or record parts of a running class",
                99 => "The JVM does not support this",
                101 => "The class was compiled without this information",
                110 => "The program is out of memory",
                112 => "The program has ended",
                503 | 504 => "The index is outside the array",
                _ => return write!(f, "The JVM reported error {code}"),
            },
        };
        f.write_str(text)
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> String {
        fault.to_string()
    }
}

/// How many bytes the JVM uses for each type of id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes {
    pub field: usize,
    pub method: usize,
    pub object: usize,
    pub class: usize,
    pub frame: usize,
}

impl Sizes {
    pub const LARGEST: Sizes = Sizes { field: 8, method: 8, object: 8, class: 8, frame: 8 };

    pub fn read(data: &[u8]) -> Result<Sizes, Fault> {
        let mut input = In::new(data, Sizes::LARGEST);
        let mut size = || match input.int()? {
            n @ 1..=8 => Ok(n as usize),
            _ => Err(Fault::Garbled),
        };
        Ok(Sizes { field: size()?, method: size()?, object: size()?, class: size()?, frame: size()? })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    /// 1 for classes, 2 for interfaces.
    pub tag: u8,
    pub class: u64,
    pub method: u64,
    pub index: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Void,
    Bool(bool),
    Char(u16),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Object { tag: u8, id: u64 },
}

/// Builds the data of a command.
pub struct Out {
    pub data: Vec<u8>,
    sizes: Sizes,
}

impl Out {
    pub fn new(sizes: Sizes) -> Out {
        Out { data: Vec::new(), sizes }
    }

    fn id(mut self, id: u64, size: usize) -> Self {
        self.data.extend(&id.to_be_bytes()[8 - size..]);
        self
    }

    pub fn object(self, id: u64) -> Self {
        let size = self.sizes.object;
        self.id(id, size)
    }

    pub fn class(self, id: u64) -> Self {
        let size = self.sizes.class;
        self.id(id, size)
    }

    pub fn method(self, id: u64) -> Self {
        let size = self.sizes.method;
        self.id(id, size)
    }

    pub fn field(self, id: u64) -> Self {
        let size = self.sizes.field;
        self.id(id, size)
    }

    pub fn frame(self, id: u64) -> Self {
        let size = self.sizes.frame;
        self.id(id, size)
    }

    pub fn byte(mut self, n: u8) -> Self {
        self.data.push(n);
        self
    }

    pub fn int(mut self, n: i32) -> Self {
        self.data.extend(n.to_be_bytes());
        self
    }

    pub fn bytes(mut self, bytes: &[u8]) -> Self {
        self = self.int(bytes.len() as i32);
        self.data.extend(bytes);
        self
    }

    pub fn string(self, text: &str) -> Self {
        self.bytes(text.as_bytes())
    }

    pub fn location(mut self, at: Location) -> Self {
        self = self.byte(at.tag).class(at.class).method(at.method);
        self.data.extend(at.index.to_be_bytes());
        self
    }
}

/// Reads the data of a reply or event. Counts in the data are never used to
/// reserve memory: reading simply fails once the data ends.
pub struct In<'a> {
    data: &'a [u8],
    sizes: Sizes,
}

impl<'a> In<'a> {
    pub fn new(data: &'a [u8], sizes: Sizes) -> In<'a> {
        In { data, sizes }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Fault> {
        let (taken, rest) = self.data.split_at_checked(count).ok_or(Fault::Garbled)?;
        self.data = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Fault> {
        Ok(self.take(N)?.try_into().expect("take returns the requested length"))
    }

    fn id(&mut self, size: usize) -> Result<u64, Fault> {
        Ok(self.take(size)?.iter().fold(0, |id, b| id << 8 | u64::from(*b)))
    }

    pub fn object(&mut self) -> Result<u64, Fault> {
        self.id(self.sizes.object)
    }

    pub fn class(&mut self) -> Result<u64, Fault> {
        self.id(self.sizes.class)
    }

    pub fn method(&mut self) -> Result<u64, Fault> {
        self.id(self.sizes.method)
    }

    pub fn field(&mut self) -> Result<u64, Fault> {
        self.id(self.sizes.field)
    }

    pub fn frame(&mut self) -> Result<u64, Fault> {
        self.id(self.sizes.frame)
    }

    pub fn byte(&mut self) -> Result<u8, Fault> {
        Ok(self.take(1)?[0])
    }

    pub fn int(&mut self) -> Result<i32, Fault> {
        self.array().map(i32::from_be_bytes)
    }

    pub fn long(&mut self) -> Result<i64, Fault> {
        self.array().map(i64::from_be_bytes)
    }

    pub fn string(&mut self) -> Result<String, Fault> {
        let length = usize::try_from(self.int()?).map_err(|_| Fault::Garbled)?;
        Ok(String::from_utf8_lossy(self.take(length)?).into_owned())
    }

    pub fn location(&mut self) -> Result<Location, Fault> {
        Ok(Location {
            tag: self.byte()?,
            class: self.class()?,
            method: self.method()?,
            index: self.long()? as u64,
        })
    }

    pub fn value(&mut self) -> Result<Value, Fault> {
        let tag = self.byte()?;
        self.untagged(tag)
    }

    pub fn untagged(&mut self, tag: u8) -> Result<Value, Fault> {
        Ok(match tag {
            b'V' => Value::Void,
            b'Z' => Value::Bool(self.byte()? != 0),
            b'B' => Value::Byte(self.byte()? as i8),
            b'C' => Value::Char(u16::from_be_bytes(self.array()?)),
            b'S' => Value::Short(i16::from_be_bytes(self.array()?)),
            b'I' => Value::Int(self.int()?),
            b'J' => Value::Long(self.long()?),
            b'F' => Value::Float(f32::from_be_bytes(self.array()?)),
            b'D' => Value::Double(f64::from_be_bytes(self.array()?)),
            b'[' | b'L' | b's' | b't' | b'g' | b'l' | b'c' => Value::Object { tag, id: self.object()? },
            _ => return Err(Fault::Garbled),
        })
    }

    /// Reads as many items as the count in front of them says.
    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T, Fault>) -> Result<Vec<T>, Fault> {
        let count = self.int()?;
        let mut items = Vec::new();
        for _ in 0..count {
            items.push(item(self)?);
        }
        Ok(items)
    }
}

#[derive(Debug, PartialEq)]
pub enum Packet {
    Command { command: Command, data: Vec<u8> },
    Reply { id: u32, result: Result<Vec<u8>, Fault> },
}

pub fn write_command(id: u32, command: Command, data: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEADER as usize + data.len());
    packet.extend((HEADER + data.len() as u32).to_be_bytes());
    packet.extend(id.to_be_bytes());
    packet.extend([0, command.0, command.1]);
    packet.extend(data);
    packet
}

pub fn read_packet(input: &mut impl Read) -> io::Result<Packet> {
    let mut header = [0; HEADER as usize];
    input.read_exact(&mut header)?;
    let int = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
    let length = int(0).checked_sub(HEADER).ok_or(io::ErrorKind::InvalidData)?;
    // Data that is too large is read and thrown away, so that the packets
    // after it still make sense.
    let fits = length <= MAX_DATA;
    let mut body = input.take(length.into());
    let mut data = Vec::new();
    let read = if fits { body.read_to_end(&mut data)? as u64 } else { io::copy(&mut body, &mut io::sink())? };
    if read < length.into() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if header[8] & IS_REPLY == 0 {
        return Ok(Packet::Command { command: (header[9], header[10]), data });
    }
    let result = match u16::from_be_bytes([header[9], header[10]]) {
        0 if fits => Ok(data),
        0 => Err(Fault::TooLarge),
        code => Err(Fault::Vm(code)),
    };
    Ok(Packet::Reply { id: int(4), result })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ODD: Sizes = Sizes { field: 2, method: 3, object: 8, class: 5, frame: 4 };

    /// Returns one byte at a time.
    struct Slow<'a>(&'a [u8]);

    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let count = buf.len().min(1);
            self.0.read(&mut buf[..count])
        }
    }

    #[test]
    fn packets_arrive_in_pieces() {
        let mut bytes = write_command(7, cmd::COMPOSITE, b"hello");
        bytes.extend([0, 0, 0, 13, 0, 0, 0, 9, 0x80, 0, 0, 1, 2]);
        bytes.extend([0, 0, 0, 11, 0, 0, 0, 10, 0x80, 0, 20]);
        let mut input = Slow(&bytes);
        assert_eq!(read_packet(&mut input).unwrap(), Packet::Command { command: cmd::COMPOSITE, data: b"hello".into() });
        assert_eq!(read_packet(&mut input).unwrap(), Packet::Reply { id: 9, result: Ok(vec![1, 2]) });
        assert_eq!(read_packet(&mut input).unwrap(), Packet::Reply { id: 10, result: Err(Fault::Vm(20)) });
        assert_eq!(read_packet(&mut input).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn cut_off_and_impossible_packets_are_errors() {
        let bytes = write_command(1, cmd::VERSION, b"data");
        assert!(read_packet(&mut &bytes[..bytes.len() - 1]).is_err());
        assert!(read_packet(&mut &[0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0][..]).is_err());
    }

    #[test]
    fn oversized_replies_are_skipped() {
        let length = MAX_DATA + 1;
        let mut header = (length + HEADER).to_be_bytes().to_vec();
        header.extend([0, 0, 0, 1, 0x80, 0, 0]);
        let next = [0, 0, 0, 11, 0, 0, 0, 2, 0x80, 0, 0];
        let mut input = header.chain(io::repeat(0).take(length.into())).chain(&next[..]);
        assert_eq!(read_packet(&mut input).unwrap(), Packet::Reply { id: 1, result: Err(Fault::TooLarge) });
        assert_eq!(read_packet(&mut input).unwrap(), Packet::Reply { id: 2, result: Ok(vec![]) });
    }

    #[test]
    fn ids_use_the_sizes_of_the_jvm() {
        let at = Location { tag: 1, class: 0x0102030405, method: 0x060708, index: 9 };
        let out = Out::new(ODD).location(at).field(0x0a0b).frame(1).object(u64::MAX);
        assert_eq!(out.data.len(), 1 + 5 + 3 + 8 + 2 + 4 + 8);
        let mut input = In::new(&out.data, ODD);
        assert_eq!(input.location(), Ok(at));
        assert_eq!((input.field(), input.frame(), input.object()), (Ok(0x0a0b), Ok(1), Ok(u64::MAX)));
        assert_eq!(input.byte(), Err(Fault::Garbled));
    }

    #[test]
    fn impossible_id_sizes_are_refused() {
        let sizes = |n| Out::new(ODD).int(n).int(8).int(8).int(8).int(8).data;
        assert!(Sizes::read(&sizes(8)).is_ok());
        for n in [0, 9, -1] {
            assert_eq!(Sizes::read(&sizes(n)), Err(Fault::Garbled));
        }
    }

    #[test]
    fn wrong_counts_and_lengths_do_not_reserve_memory() {
        let data = Out::new(ODD).int(i32::MAX).int(5).data;
        assert_eq!(In::new(&data, ODD).list(In::int), Err(Fault::Garbled));
        assert_eq!(In::new(&data, ODD).string(), Err(Fault::Garbled));
        assert_eq!(In::new(&(-1i32).to_be_bytes(), ODD).string(), Err(Fault::Garbled));
    }

    #[test]
    fn values_of_every_type() {
        let mut data = vec![b'Z', 1, b'B', 0xff, b'C', 0, 65, b'S', 0xff, 0xfe];
        data.push(b'D');
        data.extend(1.5f64.to_be_bytes());
        data.extend([b's', 0, 0, 0, 0, 0, 0, 0, 3, b'V', b'?']);
        let mut input = In::new(&data, ODD);
        let expected = [
            Value::Bool(true),
            Value::Byte(-1),
            Value::Char(65),
            Value::Short(-2),
            Value::Double(1.5),
            Value::Object { tag: b's', id: 3 },
            Value::Void,
        ];
        for value in expected {
            assert_eq!(input.value(), Ok(value));
        }
        assert_eq!(input.value(), Err(Fault::Garbled));
    }
}

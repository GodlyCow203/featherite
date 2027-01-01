//! The MCP process's side of the socket.

use std::{
    fs,
    io::{self, BufReader, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

use serde_json::{json, Value};

use crate::{
    paths::Dirs,
    wire::{read_line, Line},
};

const MAX_ANSWER: usize = 64 * 1024 * 1024;
/// For answers that don't need the UI thread.
pub const SHORT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub enum Error {
    /// The IDE answered with this error.
    Refused(String),
    /// No answer came.
    Silent(io::Error),
}

pub struct Connection {
    pub stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Connection {
    /// `None` if no IDE has this project open.
    pub fn open(dirs: &Dirs, project: &Path) -> io::Result<Option<Self>> {
        use io::ErrorKind::{ConnectionRefused, NotFound};
        let stream = match UnixStream::connect(dirs.socket(project)?) {
            Err(e) if matches!(e.kind(), NotFound | ConnectionRefused) => return Ok(None),
            stream => stream?,
        };
        stream.set_write_timeout(Some(SHORT))?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Some(Self { stream, reader }))
    }

    pub fn ask(&mut self, op: &str, time: Duration) -> Result<Value, Error> {
        self.request(&json!({ "op": op }), time)
    }

    pub fn call(&mut self, command: &str, args: &Value, time: Duration) -> Result<Value, Error> {
        self.request(&json!({ "op": "call", "command": command, "args": args }), time)
    }

    fn request(&mut self, request: &Value, time: Duration) -> Result<Value, Error> {
        let line = self.exchange(request, time).map_err(Error::Silent)?;
        let mut answer: Value = serde_json::from_str(&line)
            .map_err(|e| Error::Silent(io::Error::new(io::ErrorKind::InvalidData, e)))?;
        match answer.get("error").and_then(Value::as_str) {
            Some(error) => Err(Error::Refused(error.to_owned())),
            None => Ok(answer["ok"].take()),
        }
    }

    fn exchange(&mut self, request: &Value, time: Duration) -> io::Result<String> {
        self.stream.set_read_timeout(Some(time))?;
        self.stream.write_all(format!("{request}\n").as_bytes())?;
        match read_line(&mut self.reader, MAX_ANSWER)? {
            Line::Text(text) => Ok(text),
            Line::Bad(why) => Err(io::Error::new(io::ErrorKind::InvalidData, why)),
            Line::End => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// Blocks until the IDE closes the connection.
    pub fn wait_for_end(mut self) {
        if self.stream.set_read_timeout(None).is_ok() {
            while matches!(read_line(&mut self.reader, MAX_ANSWER), Ok(Line::Text(_) | Line::Bad(_))) {}
        }
    }
}

/// The process that holds the project, known even if it is frozen.
pub fn pid(dirs: &Dirs, project: &Path) -> Option<u32> {
    fs::read_to_string(dirs.lock(project).ok()?).ok()?.parse().ok()
}

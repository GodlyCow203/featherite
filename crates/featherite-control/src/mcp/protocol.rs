//! JSON-RPC 2.0 over lines, as the MCP specification describes it for stdio.
//!
//! Since 2026-07-28 every request carries its protocol version and there is no
//! handshake. Older clients start with `initialize`. Both kinds work here.

use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Map, Value};

use super::{
    ide::{Failure, Ide},
    tool_name,
};
use crate::{
    paths::Dirs,
    wire::{read_line, Line},
    CommandSpec, Risk,
};

const MODERN: &str = "2026-07-28";
/// Newest first. 2025-03-26 is left out, because it requires batches.
const WITH_HANDSHAKE: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";
const SUBSCRIPTION_KEY: &str = "io.modelcontextprotocol/subscriptionId";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const UNKNOWN_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;
const UNSUPPORTED_VERSION: i32 = -32022;

const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const MAX_RUNNING: usize = 16;
/// For requests that still run when the client closes stdin.
const CLOSE_TIME: Duration = Duration::from_secs(2);

const INSTRUCTIONS: &str = "Controls Featherite, a Java IDE, for one project. The ide_* tools also \
work when the IDE is closed, frozen or crashed: start with ide_status, read ide_logs if something is \
wrong, and use ide_start to open it. While it runs, each of its commands is a tool.";

pub fn run_stdio(project: &Path) -> io::Result<()> {
    let ide = Ide::new(Dirs::from_env()?, project, env::current_exe()?)?;
    serve(ide, io::stdin().lock(), Box::new(io::stdout()))
}

pub fn serve(ide: Ide, mut input: impl BufRead, output: Box<dyn Write + Send>) -> io::Result<()> {
    let out = Out { writer: output, handshake: false, ready: false, listeners: Vec::new(), listed: None };
    let server = Arc::new(Server { ide, out: Mutex::new(out), running: Mutex::default() });
    let result = loop {
        match read_line(&mut input, MAX_MESSAGE) {
            Ok(Line::Text(text)) if text.trim().is_empty() => {}
            Ok(Line::Text(text)) => server.receive(&text),
            Ok(Line::Bad(why)) => lock(&server.out).error(None, INVALID_REQUEST, why, None),
            Ok(Line::End) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    server.close();
    result
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Server {
    ide: Ide,
    out: Mutex<Out>,
    /// Requests in progress by id. Cancelling removes them.
    running: Mutex<HashMap<String, Option<UnixStream>>>,
}

struct Out {
    writer: Box<dyn Write + Send>,
    /// The client opened with `initialize`.
    handshake: bool,
    /// The client finished the handshake, and may be sent notifications.
    ready: bool,
    /// Ids of `subscriptions/listen` requests that want tool list changes.
    listeners: Vec<Value>,
    /// The commands the client knows about.
    listed: Option<Vec<CommandSpec>>,
}

impl Out {
    fn send(&mut self, message: &Value) {
        // If stdout is closed, stdin ends soon too, and that stops the server.
        let _ = self.writer.write_all(format!("{message}\n").as_bytes());
        let _ = self.writer.flush();
    }

    fn error(&mut self, id: Option<&Value>, code: i32, message: &str, data: Option<Value>) {
        let mut error = json!({ "code": code, "message": message });
        if let Some(data) = data {
            error["data"] = data;
        }
        let mut answer = json!({ "jsonrpc": "2.0", "error": error });
        if let Some(id) = id {
            answer["id"] = id.clone();
        }
        self.send(&answer);
    }

    fn result(&mut self, request: &Request, mut result: Value) {
        if request.modern {
            result["resultType"] = "complete".into();
            result["_meta"][SERVER_KEY] = server_info();
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": request.id, "result": result }));
    }
}

struct Request {
    id: Value,
    method: String,
    params: Map<String, Value>,
    /// Sent in the style without a handshake.
    modern: bool,
}

/// A JSON-RPC error.
struct Refusal(i32, String);

impl Server {
    fn receive(self: &Arc<Self>, text: &str) {
        let refuse = |id: Option<&Value>, code, why: &str| lock(&self.out).error(id, code, why, None);
        let Ok(mut message) = serde_json::from_str::<Value>(text) else {
            return refuse(None, PARSE_ERROR, "This is not valid JSON");
        };
        let id = message.get("id").filter(|id| id.is_string() || id.is_i64() || id.is_u64()).cloned();
        let Some(method) = message.get("method").and_then(Value::as_str).map(str::to_owned) else {
            let is_answer = message.get("result").or(message.get("error")).is_some();
            if !is_answer {
                refuse(id.as_ref(), INVALID_REQUEST, "This is not a JSON-RPC request");
            }
            return;
        };
        let params = match message.get_mut("params").map(Value::take) {
            None => Some(Map::new()),
            Some(Value::Object(params)) => Some(params),
            Some(_) => None,
        };
        if message["jsonrpc"] != "2.0" {
            return refuse(id.as_ref(), INVALID_REQUEST, "Only JSON-RPC 2.0 is supported");
        }
        if message.get("id").is_none() {
            return self.notification(&method, &params.unwrap_or_default());
        }
        let Some(id) = id else {
            return refuse(None, INVALID_REQUEST, "The id must be a string or an integer");
        };
        let Some(params) = params else {
            return refuse(Some(&id), INVALID_PARAMS, "The params must be an object");
        };
        let mut request = Request { id, method, params, modern: false };
        match request.params.get("_meta").and_then(|m| m.get(VERSION_KEY)).cloned() {
            Some(version) if version != MODERN => {
                let data = json!({ "supported": [MODERN], "requested": version });
                let why = "Unsupported protocol version";
                lock(&self.out).error(Some(&request.id), UNSUPPORTED_VERSION, why, Some(data));
                return;
            }
            Some(_) if !request.params["_meta"][CAPABILITIES_KEY].is_object() => {
                let why = format!("_meta needs {CAPABILITIES_KEY}");
                return refuse(Some(&request.id), INVALID_PARAMS, &why);
            }
            Some(_) => request.modern = true,
            None => {}
        }
        self.request(request);
    }

    fn notification(&self, method: &str, params: &Map<String, Value>) {
        match method {
            "notifications/initialized" => {
                let mut out = lock(&self.out);
                out.ready = out.handshake;
            }
            "notifications/cancelled" => {
                let Some(id) = params.get("requestId") else { return };
                // The IDE sees the closed connection and skips the command if it can.
                if let Some(Some(stream)) = lock(&self.running).remove(&id.to_string()) {
                    let _ = stream.shutdown(Shutdown::Both);
                }
                lock(&self.out).listeners.retain(|l| l != id);
            }
            _ => {}
        }
    }

    fn request(self: &Arc<Self>, request: Request) {
        let mut out = lock(&self.out);
        let id = request.id.clone();
        match request.method.as_str() {
            "initialize" if !request.modern => {
                let wanted = request.params.get("protocolVersion").and_then(Value::as_str);
                let version = WITH_HANDSHAKE.into_iter().find(|v| Some(*v) == wanted);
                out.handshake = true;
                let result = json!({
                    "protocolVersion": version.unwrap_or(WITH_HANDSHAKE[0]),
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": server_info(),
                    "instructions": INSTRUCTIONS,
                });
                out.result(&request, result);
            }
            "ping" if !request.modern => out.result(&request, json!({})),
            _ if !request.modern && !out.handshake => {
                let why = format!("_meta needs {VERSION_KEY}, or the client must send initialize first");
                out.error(Some(&id), INVALID_PARAMS, &why, None);
            }
            "server/discover" if request.modern => {
                let result = json!({
                    "supportedVersions": [MODERN],
                    "capabilities": { "tools": { "listChanged": true } },
                    "instructions": INSTRUCTIONS,
                    "ttlMs": 3_600_000,
                    "cacheScope": "public",
                });
                out.result(&request, result);
            }
            "subscriptions/listen" if request.modern => {
                let wanted = request.params.get("notifications").and_then(|n| n.get("toolsListChanged"));
                let agreed = wanted == Some(&Value::Bool(true));
                let filter = if agreed { json!({ "toolsListChanged": true }) } else { json!({}) };
                out.send(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/subscriptions/acknowledged",
                    "params": { "_meta": { SUBSCRIPTION_KEY: id }, "notifications": filter },
                }));
                // Kept even without a filter, to answer it at the end.
                out.listeners.push(id);
            }
            "tools/list" | "tools/call" => {
                drop(out);
                self.in_background(request);
            }
            _ => out.error(Some(&id), UNKNOWN_METHOD, "Unknown method", None),
        }
    }

    /// Asking the IDE can take long, and cancelling must work meanwhile.
    fn in_background(self: &Arc<Self>, request: Request) {
        let key = request.id.to_string();
        let problem = {
            let mut running = lock(&self.running);
            if running.contains_key(&key) {
                Some((INVALID_REQUEST, "A request with this id is still running"))
            } else if running.len() >= MAX_RUNNING {
                Some((INTERNAL_ERROR, "Too many requests at once"))
            } else {
                running.insert(key.clone(), None);
                None
            }
        };
        if let Some((code, why)) = problem {
            return lock(&self.out).error(Some(&request.id), code, why, None);
        }
        let server = self.clone();
        thread::spawn(move || {
            if request.method == "tools/list" {
                let commands = server.connect();
                if server.finish(&key) {
                    let mut out = lock(&server.out);
                    let commands = commands.map_or_else(Vec::new, |c| c.to_vec());
                    let result = json!({
                        "tools": tools(&commands),
                        // The list changes whenever the IDE opens or closes.
                        "ttlMs": 0,
                        "cacheScope": "private",
                    });
                    out.listed = Some(commands);
                    out.result(&request, result);
                }
                return;
            }
            let result = server.call_tool(&key, &request.params);
            // Before the answer, so that the client can list the tools again
            // when it reads in the answer that the IDE is running now.
            server.announce_changes();
            if server.finish(&key) {
                let mut out = lock(&server.out);
                match result {
                    Ok(result) => out.result(&request, result),
                    Err(Refusal(code, why)) => out.error(Some(&request.id), code, &why, None),
                }
            }
        });
    }

    /// False if the request was cancelled and must not be answered.
    fn finish(&self, key: &str) -> bool {
        lock(&self.running).remove(key).is_some()
    }

    fn connect(self: &Arc<Self>) -> Option<Arc<Vec<CommandSpec>>> {
        let server = self.clone();
        self.ide.connect(move || server.announce_changes())
    }

    fn announce_changes(&self) {
        let mut out = lock(&self.out);
        let current = self.ide.commands().map_or_else(Vec::new, |c| c.to_vec());
        if out.listed.as_ref().is_none_or(|listed| *listed == current) {
            return;
        }
        out.listed = Some(current);
        let method = "notifications/tools/list_changed";
        if out.ready {
            out.send(&json!({ "jsonrpc": "2.0", "method": method }));
        }
        for id in out.listeners.clone() {
            let params = json!({ "_meta": { SUBSCRIPTION_KEY: id } });
            out.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        }
    }

    fn call_tool(self: &Arc<Self>, key: &str, params: &Map<String, Value>) -> Result<Value, Refusal> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err(Refusal(INVALID_PARAMS, "The name of the tool is missing".into()));
        };
        let none = json!({});
        let args = params.get("arguments").unwrap_or(&none);
        if !args.is_object() {
            return Err(Refusal(INVALID_PARAMS, "The arguments must be an object".into()));
        }
        let result = match name {
            "ide_status" => {
                self.connect();
                Ok(self.ide.status())
            }
            "ide_logs" => match args.get("lines").map_or(Some(200), Value::as_u64) {
                Some(lines @ 1..=2000) => self.ide.logs(lines as usize).map(Value::from),
                _ => Err("lines must be a number from 1 to 2000".into()),
            },
            "ide_start" => {
                let started = self.ide.start().map(Value::from);
                self.connect();
                started
            }
            _ => {
                let register = |stream: UnixStream| match lock(&self.running).get_mut(key) {
                    Some(place) => *place = Some(stream),
                    None => {
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                };
                match self.ide.call(self.connect(), name, args, register) {
                    Err(Failure::UnknownCommand) => {
                        return Err(Refusal(INVALID_PARAMS, format!("Unknown tool: {name}")))
                    }
                    Err(Failure::Failed(text)) => Err(text),
                    Ok(value) => Ok(value),
                }
            }
        };
        Ok(match result {
            Ok(value) => json!({ "content": content(value), "isError": false }),
            Err(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
        })
    }

    fn close(&self) {
        let end = Instant::now() + CLOSE_TIME;
        while !lock(&self.running).is_empty() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        for (_, stream) in lock(&self.running).drain() {
            if let Some(stream) = stream {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        let mut out = lock(&self.out);
        out.listed = None;
        for id in std::mem::take(&mut out.listeners) {
            let result = json!({ "_meta": { SUBSCRIPTION_KEY: id } });
            let request = Request { id, method: String::new(), params: Map::new(), modern: true };
            out.result(&request, result);
        }
        drop(out);
        self.ide.disconnect();
    }
}

fn server_info() -> Value {
    json!({ "name": "featherite", "title": "Featherite", "version": env!("CARGO_PKG_VERSION") })
}

fn content(mut value: Value) -> Value {
    let image = value.as_object_mut().and_then(|object| object.remove("image_png_base64"));
    let Some(Value::String(data)) = image else {
        let text = match value {
            Value::Null => "Done".into(),
            Value::String(text) => text,
            other => other.to_string(),
        };
        return json!([{ "type": "text", "text": text }]);
    };
    let image = json!({ "type": "image", "data": data, "mimeType": "image/png" });
    if value.as_object().is_some_and(Map::is_empty) {
        json!([image])
    } else {
        json!([image, { "type": "text", "text": value.to_string() }])
    }
}

fn tools(commands: &[CommandSpec]) -> Value {
    let nothing = json!({ "type": "object", "additionalProperties": false });
    let lines = json!({
        "type": "object",
        "properties": {
            "lines": {
                "type": "integer", "minimum": 1, "maximum": 2000,
                "description": "How many of the newest log lines to return. 200 if left out.",
            },
        },
        "additionalProperties": false,
    });
    let own = [
        (
            "ide_status",
            "IDE status",
            "Tells if Featherite is running, not running or not answering for this project. \
             Works even if the IDE is closed or frozen.",
            &nothing,
            Risk::Read,
        ),
        (
            "ide_logs",
            "IDE logs",
            "Returns the recent log and the last crash report. Works even if the IDE is closed, \
             frozen or crashed.",
            &lines,
            Risk::Read,
        ),
        (
            "ide_start",
            "Start the IDE",
            "Opens Featherite with this project in its own window and waits until it is ready.",
            &nothing,
            Risk::Edit,
        ),
    ];
    let own = own.map(|(name, title, text, schema, risk)| tool(name, title, text, schema, risk));
    let commands = commands.iter().filter_map(|c| {
        Some(tool(&tool_name(&c.id)?, &c.title, &c.description, &c.params, c.risk))
    });
    own.into_iter().chain(commands).collect()
}

fn tool(name: &str, title: &str, description: &str, params: &Value, risk: Risk) -> Value {
    let mut schema = params.clone();
    schema["type"] = "object".into();
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "title": title,
            "readOnlyHint": risk == Risk::Read,
            "destructiveHint": risk == Risk::Run,
            "openWorldHint": risk == Risk::Run,
        },
    })
}

#[cfg(test)]
mod tests;

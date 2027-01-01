use std::{io::BufReader, thread::JoinHandle};

use super::*;
use crate::testing::{FakeIde, Temp};

struct Client {
    input: UnixStream,
    output: BufReader<UnixStream>,
    serving: Option<JoinHandle<io::Result<()>>>,
    last_id: u64,
}

impl Client {
    fn new(temp: &Temp) -> Self {
        let (input, server_input) = UnixStream::pair().unwrap();
        let (output, server_output) = UnixStream::pair().unwrap();
        output.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let ide = Ide::new(temp.dirs(), &temp.project(), "/nonexistent/featherite".into()).unwrap();
        let serving =
            thread::spawn(move || serve(ide, BufReader::new(server_input), Box::new(server_output)));
        Self { input, output: BufReader::new(output), serving: Some(serving), last_id: 0 }
    }

    /// A client that did the handshake of older versions.
    fn with_handshake(temp: &Temp) -> Self {
        let mut client = Self::new(temp);
        let params = json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {} });
        client.ask("initialize", params);
        client.write(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
        client
    }

    fn write(&mut self, line: &str) {
        self.input.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let message: Value = serde_json::from_str(&line).expect("every line is JSON");
        assert_eq!(message["jsonrpc"], "2.0");
        message
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.last_id += 1;
        let id = self.last_id;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string());
        id
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let answer = self.read();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    fn ask_modern(&mut self, method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {} });
        self.ask(method, params)
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.ask("tools/call", json!({ "name": tool, "arguments": args }))["result"].take()
    }

    fn tool_names(&mut self) -> Vec<String> {
        let list = self.ask("tools/list", json!({}));
        let tools = list["result"]["tools"].as_array().unwrap();
        tools.iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.input.shutdown(Shutdown::Write);
        let ended = self.serving.take().unwrap().join();
        if !thread::panicking() {
            ended.unwrap().unwrap();
        }
    }
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn older_clients_negotiate_a_version() {
    let temp = Temp::new();
    for (wanted, given) in [
        ("2025-11-25", "2025-11-25"),
        ("2024-11-05", "2024-11-05"),
        ("2025-03-26", "2025-11-25"),
        ("2099-01-01", "2025-11-25"),
    ] {
        let mut client = Client::new(&temp);
        let early = client.ask("tools/list", json!({}));
        assert_eq!(early["error"]["code"], INVALID_PARAMS);
        assert!(client.ask("ping", json!({}))["result"].is_object());
        let result = client.ask("initialize", json!({ "protocolVersion": wanted }))["result"].take();
        assert_eq!(result["protocolVersion"], given);
        assert_eq!(result["capabilities"]["tools"]["listChanged"], true);
        assert_eq!(result["serverInfo"]["name"], "featherite");
        assert!(result.get("resultType").is_none());
    }
}

#[test]
fn current_clients_need_no_handshake() {
    let temp = Temp::new();
    let _ide = FakeIde::start(&temp.dirs(), temp.project());
    let mut client = Client::new(&temp);
    let found = client.ask_modern("server/discover", json!({}))["result"].take();
    assert_eq!(found["supportedVersions"], json!([MODERN]));
    assert_eq!(found["resultType"], "complete");
    assert_eq!(found["_meta"][SERVER_KEY]["name"], "featherite");
    assert!(found["ttlMs"].is_u64() && found["cacheScope"].is_string());

    let list = client.ask_modern("tools/list", json!({}))["result"].take();
    assert_eq!((&list["resultType"], &list["ttlMs"]), (&json!("complete"), &json!(0)));
    let params = json!({ "name": "file_open", "arguments": { "path": "A" } });
    let result = client.ask_modern("tools/call", params)["result"].take();
    assert_eq!((&result["resultType"], text(&result)), (&json!("complete"), r#"{"path":"A"}"#));

    let old = json!({ "_meta": { VERSION_KEY: "1900-01-01", CAPABILITIES_KEY: {} } });
    let error = client.ask("tools/list", old)["error"].take();
    assert_eq!(error["code"], UNSUPPORTED_VERSION);
    assert_eq!(error["data"], json!({ "supported": [MODERN], "requested": "1900-01-01" }));
    let incomplete = client.ask("tools/list", json!({ "_meta": { VERSION_KEY: MODERN } }));
    assert_eq!(incomplete["error"]["code"], INVALID_PARAMS);
    assert_eq!(client.ask_modern("resources/list", json!({}))["error"]["code"], UNKNOWN_METHOD);
}

#[test]
fn commands_become_tools() {
    let temp = Temp::new();
    let _ide = FakeIde::start(&temp.dirs(), temp.project());
    let mut client = Client::with_handshake(&temp);
    let list = client.ask("tools/list", json!({}))["result"]["tools"].take();
    let find = |name: &str| {
        list.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("no {name}"))
    };
    let open = find("file_open");
    assert_eq!(open["title"], "Title of file.open");
    assert_eq!(open["inputSchema"]["type"], "object", "added if the command left it out");
    assert_eq!(open["inputSchema"]["properties"]["path"]["type"], "string");
    let hints = |name| {
        let a = &find(name)["annotations"];
        (a["readOnlyHint"].as_bool().unwrap(), a["destructiveHint"].as_bool().unwrap())
    };
    assert_eq!(hints("file_open"), (true, false));
    assert_eq!(hints("file_save__all"), (false, false));
    assert_eq!(hints("build_run"), (false, true));
    assert_eq!(hints("ide_status"), (true, false));

    let image = client.call("view_screenshot", json!({}));
    assert_eq!(
        image["content"],
        json!([{ "type": "image", "data": "iVBORw0=", "mimeType": "image/png" }])
    );
    let failed = client.call("file_save__all", json!({}));
    assert_eq!((&failed["isError"], text(&failed)), (&json!(true), "The disk is full"));

    let unknown = client.ask("tools/call", json!({ "name": "file_eat" }));
    assert_eq!(unknown["error"]["code"], INVALID_PARAMS);
    let wrong = client.ask("tools/call", json!({ "name": "file_open", "arguments": [] }));
    assert_eq!(wrong["error"]["code"], INVALID_PARAMS);
}

#[test]
fn helps_without_an_ide() {
    let temp = Temp::new();
    let mut client = Client::with_handshake(&temp);
    assert_eq!(client.tool_names(), ["ide_status", "ide_logs", "ide_start"]);
    let status: Value = serde_json::from_str(text(&client.call("ide_status", json!({})))).unwrap();
    assert_eq!((&status["state"], &status["pid"]), (&json!("not running"), &Value::Null));
    assert!(text(&client.call("ide_logs", json!({}))).contains("Nothing logged yet"));
    for result in [
        client.call("ide_logs", json!({ "lines": -1 })),
        client.call("ide_start", json!({})),
        client.call("file_open", json!({})),
    ] {
        assert_eq!(result["isError"], true, "{result}");
    }
}

#[test]
fn follows_an_ide_that_opens_and_closes() {
    let temp = Temp::new();
    let mut client = Client::with_handshake(&temp);
    assert_eq!(client.tool_names().len(), 3);

    let changed = json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" });
    for _ in 0..2 {
        let ide = FakeIde::start(&temp.dirs(), temp.project());
        let id = client.send("tools/call", json!({ "name": "file_open", "arguments": {} }));
        assert_eq!(client.read(), changed);
        let answer = client.read();
        assert_eq!((&answer["id"], &answer["result"]["isError"]), (&json!(id), &json!(false)));
        assert_eq!(client.tool_names().len(), 7);
        drop(ide);
        assert_eq!(client.read(), changed);
        assert_eq!(client.tool_names().len(), 3);
    }
}

#[test]
fn subscriptions_get_changes_until_they_end() {
    let temp = Temp::new();
    let mut client = Client::new(&temp);
    client.ask_modern("tools/list", json!({}));
    let meta = json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {} });
    let filter = json!({ "toolsListChanged": true, "promptsListChanged": true });
    let listen = json!({ "_meta": meta, "notifications": filter });
    let (kept, cancelled) =
        (client.send("subscriptions/listen", listen.clone()), client.send("subscriptions/listen", listen));
    for id in [kept, cancelled] {
        let ack = client.read();
        assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
        assert_eq!(ack["params"]["_meta"][SUBSCRIPTION_KEY], id);
        assert_eq!(ack["params"]["notifications"], json!({ "toolsListChanged": true }));
    }
    let cancel = json!({ "requestId": cancelled });
    client.write(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": cancel }).to_string());

    let _ide = FakeIde::start(&temp.dirs(), temp.project());
    client.send("tools/call", json!({ "_meta": meta, "name": "ide_status" }));
    let change = client.read();
    assert_eq!(change["method"], "notifications/tools/list_changed");
    assert_eq!(change["params"]["_meta"][SUBSCRIPTION_KEY], kept);
    assert!(text(&client.read()["result"]).contains(r#""state":"running""#));

    client.input.shutdown(Shutdown::Write).unwrap();
    let end = client.read();
    assert_eq!((&end["id"], &end["result"]["resultType"]), (&json!(kept), &json!("complete")));
}

#[test]
fn a_cancelled_command_gets_no_answer_and_blocks_nothing() {
    let temp = Temp::new();
    let _ide = FakeIde::start(&temp.dirs(), temp.project());
    let mut client = Client::with_handshake(&temp);
    // This one is never answered by the fake IDE.
    let slow = client.send("tools/call", json!({ "name": "build_run", "arguments": {} }));
    assert!(client.ask("ping", json!({}))["result"].is_object());
    let same = json!({ "jsonrpc": "2.0", "id": slow, "method": "tools/list" });
    client.write(&same.to_string());
    assert_eq!(client.read()["error"]["code"], INVALID_REQUEST);

    let cancel = json!({ "requestId": slow });
    client.write(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": cancel }).to_string());
    assert_eq!(client.call("file_open", json!({}))["isError"], false);
    client.input.shutdown(Shutdown::Write).unwrap();
    let mut rest = String::new();
    client.output.read_line(&mut rest).unwrap();
    assert_eq!(rest, "");
}

#[test]
fn survives_bad_messages() {
    let temp = Temp::new();
    let mut client = Client::with_handshake(&temp);
    for (line, code) in [
        ("{oops", PARSE_ERROR),
        ("[]", INVALID_REQUEST),
        ("5", INVALID_REQUEST),
        (r#"{"jsonrpc":"2.0","id":1}"#, INVALID_REQUEST),
        (r#"{"id":1,"method":"ping"}"#, INVALID_REQUEST),
        (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, INVALID_REQUEST),
        (r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#, INVALID_PARAMS),
        (r#"{"jsonrpc":"2.0","id":1,"method":"dance"}"#, UNKNOWN_METHOD),
        (r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#, INVALID_PARAMS),
        (&"x".repeat(MAX_MESSAGE + 1), INVALID_REQUEST),
    ] {
        client.write(line);
        assert_eq!(client.read()["error"]["code"], code, "{:.80}", line);
    }
    // Answers and unknown notifications are ignored.
    client.write(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
    client.write(r#"{"jsonrpc":"2.0","method":"notifications/dance"}"#);
    client.write("");
    assert!(client.ask("ping", json!({}))["result"].is_object());
}

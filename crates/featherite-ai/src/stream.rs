//! Reads the events that `claude --output-format stream-json` prints, one JSON object per line.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{failure, prompt::one_line, Event, SERVER};

/// Claude Code tries again about ten times, which takes minutes without a network.
const ATTEMPTS_WITHOUT_NETWORK: u64 = 4;

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    Event(Event),
    Session(String),
    /// The end of the answer, with the cost of the whole conversation so far.
    Result { error: Option<String>, total_cost: Option<f64> },
    /// The conversation to continue no longer exists.
    SessionGone,
    /// Waiting any longer makes no sense.
    GiveUp(String),
}

pub(crate) struct Reader {
    project: PathBuf,
    tools: HashMap<String, String>,
    error_kind: Option<String>,
    wrote_text: bool,
}

impl Reader {
    pub fn new(project: &Path) -> Self {
        Self {
            project: project.to_owned(),
            tools: HashMap::new(),
            error_kind: None,
            wrote_text: false,
        }
    }

    /// Lines and events that are not known are ignored, so newer versions keep working.
    pub fn read(&mut self, line: &str) -> Vec<Update> {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return vec![] };
        // Set on what subagents do, which is not part of the answer.
        if message["parent_tool_use_id"].is_string() {
            return vec![];
        }
        match message["type"].as_str() {
            Some("system") => self.system(&message),
            Some("stream_event") => self.partial(&message["event"]).into_iter().collect(),
            Some("assistant") => {
                if let Some(kind) = message["error"].as_str() {
                    self.error_kind = Some(kind.to_owned());
                }
                blocks(&message).filter_map(|block| self.tool(block)).collect()
            }
            Some("user") => blocks(&message).filter_map(|block| self.tool_done(block)).collect(),
            Some("result") => self.result(&message),
            _ => vec![],
        }
    }

    fn system(&self, message: &Value) -> Vec<Update> {
        match message["subtype"].as_str() {
            Some("init") => {
                let id = message["session_id"].as_str().map(|id| Update::Session(id.to_owned()));
                let model = message["model"].as_str().map(|m| Update::Event(Event::Model(m.to_owned())));
                id.into_iter().chain(model).collect()
            }
            Some("api_retry")
                if message["error_status"].is_null()
                    && message["no_response"].is_null()
                    && message["attempt"].as_u64() >= Some(ATTEMPTS_WITHOUT_NETWORK) =>
            {
                vec![Update::GiveUp(failure::NO_NETWORK.into())]
            }
            _ => vec![],
        }
    }

    fn partial(&mut self, event: &Value) -> Option<Update> {
        match event["type"].as_str()? {
            // Text before and after a tool call arrives as separate blocks.
            "content_block_start" if event["content_block"]["type"] == "text" => {
                self.wrote_text.then(|| Update::Event(Event::Text("\n\n".into())))
            }
            "content_block_start" if event["content_block"]["type"] == "thinking" => {
                Some(Update::Event(Event::Thinking(String::new())))
            }
            "content_block_delta" if event["delta"]["type"] == "thinking_delta" => {
                let text = event["delta"]["thinking"].as_str()?;
                Some(Update::Event(Event::Thinking(text.to_owned())))
            }
            "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                let text = event["delta"]["text"].as_str().filter(|t| !t.is_empty())?;
                self.wrote_text = true;
                Some(Update::Event(Event::Text(text.to_owned())))
            }
            _ => None,
        }
    }

    fn tool(&mut self, block: &Value) -> Option<Update> {
        if block["type"] != "tool_use" {
            return None;
        }
        let name = short_name(block["name"].as_str()?).to_owned();
        let id = block["id"].as_str()?.to_owned();
        self.tools.insert(id.clone(), name.clone());
        let summary = summary(&block["input"], &self.project);
        Some(Update::Event(Event::Tool { id, name, summary }))
    }

    fn tool_done(&mut self, block: &Value) -> Option<Update> {
        if block["type"] != "tool_result" {
            return None;
        }
        let id = block["tool_use_id"].as_str()?.to_owned();
        let name = self.tools.remove(&id)?;
        let ok = block["is_error"] != true;
        Some(Update::Event(Event::ToolDone { id, name, ok, output: output(&block["content"]) }))
    }

    fn result(&mut self, message: &Value) -> Vec<Update> {
        let errors = message["errors"].as_array().into_iter().flatten().filter_map(Value::as_str);
        let errors = errors.collect::<Vec<_>>().join("\n");
        let text = message["result"].as_str().unwrap_or(&errors);
        let total_cost = message["total_cost_usd"].as_f64();
        let subtype = message["subtype"].as_str().unwrap_or("success");
        if message["is_error"] == true || subtype != "success" {
            if session_is_gone(text) {
                return vec![Update::SessionGone];
            }
            let text = if text.is_empty() { subtype } else { text };
            let error = Some(failure::explain(self.error_kind.as_deref(), text));
            return vec![Update::Result { error, total_cost }];
        }
        let mut updates = vec![];
        if !self.wrote_text && !text.is_empty() {
            self.wrote_text = true;
            updates.push(Update::Event(Event::Text(text.to_owned())));
        }
        updates.push(Update::Result { error: None, total_cost });
        updates
    }
}

/// What a tool gave back, as text, cut where it gets long.
fn output(content: &Value) -> String {
    const LIMIT: usize = 4000;
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    };
    match text.char_indices().nth(LIMIT) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// `claude-opus-5-6-20270101` as `Opus 5.6`. Other names stay as they are.
pub fn model_label(model: &str) -> String {
    let Some(rest) = model.strip_prefix("claude-") else { return model.to_owned() };
    let rest = rest.split('[').next().unwrap_or(rest);
    let is_number = |p: &&str| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = rest.split('-').collect();
    let version: Vec<&str> = parts.iter().copied().filter(is_number).collect();
    let words = parts.iter().filter(|p| p.chars().all(|c| c.is_ascii_alphabetic()) && !p.is_empty());
    let mut names: Vec<String> = words.map(|w| w[..1].to_uppercase() + &w[1..]).collect();
    if !version.is_empty() {
        names.push(version.join("."));
    }
    names.join(" ")
}

pub(crate) fn session_is_gone(text: &str) -> bool {
    text.contains("No conversation found with session ID")
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message["message"]["content"].as_array().into_iter().flatten()
}

/// Claude Code calls the tools of an MCP server `mcp__<server>__<tool>`.
fn short_name(name: &str) -> &str {
    let own = name.strip_prefix("mcp__").and_then(|n| n.strip_prefix(SERVER));
    own.and_then(|n| n.strip_prefix("__")).unwrap_or(name)
}

fn summary(input: &Value, project: &Path) -> String {
    const TELLING: [&str; 9] =
        ["file_path", "path", "file", "command", "pattern", "query", "name", "task", "text"];
    let Some(input) = input.as_object() else { return String::new() };
    let telling = TELLING.iter().find_map(|key| input.get(*key)?.as_str());
    let Some(text) = telling.or_else(|| input.values().find_map(Value::as_str)) else {
        return String::new();
    };
    let inside = Path::new(text).strip_prefix(project).ok().and_then(Path::to_str);
    one_line(inside.filter(|p| !p.is_empty()).unwrap_or(text), 120)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(lines: &str) -> Vec<Update> {
        let mut reader = Reader::new(Path::new("/project"));
        let mut all: Vec<Update> = lines.lines().flat_map(|line| reader.read(line)).collect();
        // Looked at in a test of their own.
        for update in &mut all {
            match update {
                Update::Event(Event::Tool { id, .. }) => id.clear(),
                Update::Event(Event::ToolDone { id, output, .. }) => {
                    id.clear();
                    output.clear();
                }
                _ => {}
            }
        }
        all
    }

    fn tool(name: &str, summary: &str) -> Update {
        Update::Event(Event::Tool { id: String::new(), name: name.into(), summary: summary.into() })
    }

    fn done(name: &str, ok: bool) -> Update {
        Update::Event(Event::ToolDone { id: String::new(), name: name.into(), ok, output: String::new() })
    }

    fn text_of(updates: &[Update]) -> String {
        let text = updates.iter().filter_map(|u| match u {
            Update::Event(Event::Text(text)) => Some(text.as_str()),
            _ => None,
        });
        text.collect()
    }

    #[test]
    fn model_thoughts_and_results_arrive() {
        let mut reader = Reader::new(Path::new("/project"));
        let lines = include_str!("../tests/fixtures/tools.jsonl").lines();
        let all: Vec<Update> = lines.flat_map(|line| reader.read(line)).collect();
        assert!(all.contains(&Update::Event(Event::Model("claude-haiku-5-5".into()))));
        let first = all.iter().find_map(|u| match u {
            Update::Event(Event::ToolDone { id, output, .. }) => Some((id.as_str(), output.as_str())),
            _ => None,
        });
        assert_eq!(first, Some(("tool-1", "1\tThe secret word is pineapple.\n2\t")));
        let thinks = r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"thinking"}}}
{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"Hm"}}}"#;
        let thoughts: Vec<Update> = thinks.lines().flat_map(|line| reader.read(line)).collect();
        assert_eq!(thoughts, ["", "Hm"].map(|t| Update::Event(Event::Thinking(t.into()))));
    }

    #[test]
    fn models_have_short_names() {
        for (model, label) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("claude-haiku-5-5-20261001", "Haiku 5.5"),
            ("claude-fable-5-2[1m]", "Fable 5.2"),
            ("claude-sonnet-6", "Sonnet 6"),
            ("something-else", "something-else"),
            ("claude-", ""),
        ] {
            assert_eq!(model_label(model), label);
        }
    }

    #[test]
    fn reads_a_recorded_answer_with_allowed_and_denied_tools() {
        let updates = read_all(include_str!("../tests/fixtures/tools.jsonl"));
        assert_eq!(updates[0], Update::Session("session-1".into()));
        let tools: Vec<_> = updates
            .iter()
            .filter(|u| matches!(u, Update::Event(Event::Tool { .. } | Event::ToolDone { .. })))
            .collect();
        assert_eq!(
            tools,
            [
                &tool("Read", "note.txt"),
                &done("Read", true),
                &tool("Read", "//outside.txt"),
                &done("Read", false),
                &tool("ide_status", ""),
                &done("ide_status", true),
                &tool("ide_logs", ""),
                &done("ide_logs", false),
                &tool("editor_replace", ""),
                &done("editor_replace", false),
            ]
        );
        let text = text_of(&updates);
        assert!(text.starts_with("- Read on note.txt: worked"));
        assert_eq!(text.matches("ide_status").count(), 1, "the text arrives once");
        let Some(Update::Result { error: None, total_cost: Some(cost) }) = updates.last() else {
            panic!("{:?}", updates.last())
        };
        assert!((cost - 0.00171857).abs() < 1e-9);
    }

    #[test]
    fn reads_a_recorded_answer_that_continues_a_conversation() {
        let updates = read_all(include_str!("../tests/fixtures/resumed.jsonl"));
        assert!(updates.contains(&tool("Edit", "new.txt")));
        assert!(updates.contains(&done("Write", false)));
        assert!(text_of(&updates).starts_with("Secret word: pineapple."));
    }

    #[test]
    fn reads_a_recorded_refusal_when_signed_out() {
        let updates = read_all(include_str!("../tests/fixtures/signed-out.jsonl"));
        let Some(Update::Result { error: Some(error), .. }) = updates.last() else { panic!() };
        assert!(error.contains("not signed in"));
        assert_eq!(text_of(&updates), "", "the error is not shown as an answer too");
    }

    #[test]
    fn unknown_events_and_broken_lines_are_ignored() {
        let lines = r#"
{"type":"from_the_future","text":"x"}
{"type":"system","subtype":"new"}
{"type":"stream_event","event":{"type":"new"}}
{"type":"assistant","message":{"content":[{"type":"new"}]}}
{"type":"user","message":{"content":"plain"}}
{"type":
[1]
7"#;
        assert_eq!(read_all(lines), []);
    }

    #[test]
    fn work_of_subagents_is_left_out() {
        let line = r#"{"type":"assistant","parent_tool_use_id":"t","message":{"content":[{"type":"tool_use","id":"a","name":"Read","input":{}}]}}"#;
        assert_eq!(read_all(line), []);
    }

    #[test]
    fn separate_pieces_of_text_get_a_gap() {
        let start = r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text","text":""}}}"#;
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi."}}}"#;
        let updates = read_all(&[start, delta, start, delta].join("\n"));
        assert_eq!(text_of(&updates), "Hi.\n\nHi.");
    }

    #[test]
    fn a_result_without_streamed_text_still_shows() {
        let updates = read_all(r#"{"type":"result","subtype":"success","result":"Hello"}"#);
        assert_eq!(text_of(&updates), "Hello");
    }

    #[test]
    fn failed_results_without_text_use_their_errors() {
        let line = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: x"]}"#;
        assert_eq!(read_all(line), [Update::SessionGone]);
        let line = r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#;
        let updates = read_all(line);
        let [Update::Result { error: Some(error), .. }] = &updates[..] else { panic!() };
        assert!(error.contains("error_max_turns"));
    }

    #[test]
    fn gives_up_when_the_network_stays_away() {
        let retry = |attempt: u64, status: &str| {
            format!(r#"{{"type":"system","subtype":"api_retry","attempt":{attempt},"error_status":{status},"error":"unknown"}}"#)
        };
        assert_eq!(read_all(&retry(3, "null")), []);
        assert_eq!(read_all(&retry(9, "529")), []);
        assert!(matches!(read_all(&retry(4, "null"))[..], [Update::GiveUp(_)]));
    }

    #[test]
    fn summaries_are_short_and_relative_to_the_project() {
        let of = |input: &str| {
            summary(&serde_json::from_str(input).unwrap(), Path::new("/project"))
        };
        assert_eq!(of(r#"{"old":"a","file_path":"/project/src/A.java"}"#), "src/A.java");
        assert_eq!(of(r#"{"command":"ls\nrm x"}"#), "ls rm x");
        assert_eq!(of(r#"{"path":"/project"}"#), "/project");
        assert_eq!(of(r#"{"line":4}"#), "");
        assert_eq!(of(&format!(r#"{{"other":"{}"}}"#, "é".repeat(500))).chars().count(), 121);
    }
}

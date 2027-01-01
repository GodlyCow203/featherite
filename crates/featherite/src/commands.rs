//! Every feature as a command with a name and JSON arguments. An AI that is
//! connected to the IDE uses this list, so a feature that is missing here is
//! one it can't use.

use std::path::{Path, PathBuf};

use featherite_control::CommandSpec;
pub use featherite_control::Risk;
use serde_json::{json, Map, Value};

use crate::{app::App, document::Document};

/// What a connected AI may do. The user picks this in the top bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Look,
    Edit,
    Run,
}

impl Access {
    pub const ALL: [Self; 3] = [Self::Look, Self::Edit, Self::Run];

    pub fn label(self) -> &'static str {
        match self {
            Self::Look => "AI can look",
            Self::Edit => "AI can edit",
            Self::Run => "AI can edit and run",
        }
    }

    pub fn allows(self, risk: Risk) -> bool {
        match risk {
            Risk::Read => true,
            Risk::Edit => self != Self::Look,
            Risk::Run => self == Self::Run,
        }
    }
}

pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Name, JSON type, whether it is required, and what it means.
    pub params: &'static [(&'static str, &'static str, bool, &'static str)],
    pub risk: Risk,
    run: fn(&mut App, &Args) -> Result<Value, String>,
}

impl Command {
    pub fn schema(&self) -> Value {
        let properties: Map<String, Value> = self
            .params
            .iter()
            .map(|(name, ty, _, text)| ((*name).to_owned(), json!({"type": ty, "description": text})))
            .collect();
        let required: Vec<_> = self.params.iter().filter(|p| p.2).map(|p| p.0).collect();
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        })
    }
}

const PATH: (&str, &str, bool, &str) =
    ("path", "string", false, "File inside the project. The open file if left out");

pub const COMMANDS: &[Command] = &[
    Command {
        id: "editor.state",
        title: "Editor state",
        description: "Open files, cursor position, selected text, syntax errors and the last status message",
        params: &[],
        risk: Risk::Read,
        run: |app, _| Ok(state(app)),
    },
    Command {
        id: "file.open",
        title: "Open file",
        description: "Open a file and show it to the user, optionally at a line",
        params: &[
            ("path", "string", true, "File inside the project"),
            ("line", "integer", false, "Line, counted from 1"),
            ("column", "integer", false, "Column, counted from 1"),
        ],
        risk: Risk::Read,
        run: |app, args| {
            let index = open(app, args)?;
            if let Some(line) = args.number("line")? {
                let column = args.number("column")?.unwrap_or(1);
                app.docs[index].go_to(line.saturating_sub(1), column.saturating_sub(1), 0);
            }
            Ok(json!({"open": relative(app, &app.docs[index].path)}))
        },
    },
    Command {
        id: "file.read",
        title: "Read file",
        description: "Text of a file including unsaved changes, with the line numbers it covers",
        params: &[
            PATH,
            ("from", "integer", false, "First line, counted from 1"),
            ("to", "integer", false, "Last line"),
        ],
        risk: Risk::Read,
        run: |app, args| {
            let index = open(app, args)?;
            let b = &app.docs[index].buffer;
            let from = args.number("from")?.unwrap_or(1).max(1);
            let to = args.number("to")?.unwrap_or(usize::MAX).min(b.len_lines());
            if from > to {
                return Err(format!("The file has {} lines", b.len_lines()));
            }
            let text = b.rope().slice(b.line_start(from - 1)..b.line_end(to - 1)).to_string();
            Ok(json!({"from": from, "to": to, "lines": b.len_lines(), "text": text}))
        },
    },
    Command {
        id: "file.save",
        title: "Save file",
        description: "Save a file to disk",
        params: &[PATH],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            save(app, index)?;
            Ok(json!({"saved": true}))
        },
    },
    Command {
        id: "file.save_all",
        title: "Save all files",
        description: "Save every file with unsaved changes",
        params: &[],
        risk: Risk::Edit,
        run: |app, _| {
            let changed: Vec<usize> =
                (0..app.docs.len()).filter(|i| app.docs[*i].buffer.is_modified()).collect();
            for index in &changed {
                save(app, *index)?;
            }
            Ok(json!({"saved": changed.len()}))
        },
    },
    Command {
        id: "file.close",
        title: "Close file",
        description: "Close a tab. Files with unsaved changes have to be saved first",
        params: &[PATH],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            if app.docs[index].buffer.is_modified() {
                return Err("The file has unsaved changes. Save it or undo them first".into());
            }
            app.close(index);
            Ok(json!({"closed": true}))
        },
    },
    Command {
        id: "editor.replace",
        title: "Replace text",
        description: "Replace a piece of text that occurs exactly once in a file. The user sees the change and can undo it. Nothing is saved yet",
        params: &[
            PATH,
            ("old_text", "string", true, "Exact text to replace, with enough around it to be unique"),
            ("new_text", "string", true, "Text to put there"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            let (old, new) = (args.text("old_text")?, args.text("new_text")?);
            let doc = &mut app.docs[index];
            let all = doc.buffer.rope().to_string();
            let found = if old.is_empty() { 0 } else { all.matches(old).count() };
            if found != 1 {
                return Err(format!("old_text occurs {found} times instead of once"));
            }
            let start = all[..all.find(old).unwrap()].chars().count();
            doc.select(start, start + old.chars().count());
            doc.insert(new);
            Ok(after_edit(doc))
        },
    },
    Command {
        id: "editor.insert",
        title: "Insert text",
        description: "Replace the selection, or insert at the cursor if nothing is selected",
        params: &[PATH, ("text", "string", true, "Text to insert")],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            app.docs[index].insert(args.text("text")?);
            Ok(after_edit(&mut app.docs[index]))
        },
    },
    Command {
        id: "editor.select",
        title: "Select lines",
        description: "Select whole lines, which also scrolls to them",
        params: &[
            PATH,
            ("from", "integer", true, "First line, counted from 1"),
            ("to", "integer", false, "Last line. The same as from if left out"),
        ],
        risk: Risk::Read,
        run: |app, args| {
            let index = open(app, args)?;
            let from = args.number("from")?.ok_or("from is missing")?;
            let to = args.number("to")?.unwrap_or(from);
            let doc = &mut app.docs[index];
            if from == 0 || from > to || to > doc.buffer.len_lines() {
                return Err(format!("Lines have to be between 1 and {}", doc.buffer.len_lines()));
            }
            doc.select(doc.buffer.line_start(from - 1), doc.buffer.line_end(to - 1));
            Ok(json!({"selected": doc.selected_text()}))
        },
    },
    Command {
        id: "editor.undo",
        title: "Undo",
        description: "Undo the last change in a file",
        params: &[PATH],
        risk: Risk::Edit,
        run: undo,
    },
    Command {
        id: "editor.redo",
        title: "Redo",
        description: "Redo the last undone change in a file",
        params: &[PATH],
        risk: Risk::Edit,
        run: redo,
    },
    Command {
        id: "editor.toggle_comment",
        title: "Toggle comment",
        description: "Comment the selected lines in or out",
        params: &[PATH],
        risk: Risk::Edit,
        run: toggle_comment,
    },
    Command {
        id: "editor.duplicate",
        title: "Duplicate",
        description: "Repeat the selection or the current line",
        params: &[PATH],
        risk: Risk::Edit,
        run: duplicate,
    },
    Command {
        id: "editor.indent",
        title: "Indent",
        description: "Indent the selected lines",
        params: &[PATH],
        risk: Risk::Edit,
        run: indent,
    },
    Command {
        id: "editor.outdent",
        title: "Outdent",
        description: "Move the selected lines one level back",
        params: &[PATH],
        risk: Risk::Edit,
        run: outdent,
    },
];

macro_rules! document_edits {
    ($($name:ident),*) => { $( fn $name(app: &mut App, args: &Args) -> Result<Value, String> {
        let index = open(app, args)?;
        app.docs[index].$name();
        Ok(after_edit(&mut app.docs[index]))
    } )* };
}
document_edits!(undo, redo, toggle_comment, duplicate, indent, outdent);

pub struct Args(Map<String, Value>);

impl Args {
    fn text(&self, name: &str) -> Result<&str, String> {
        self.optional_text(name)?.ok_or_else(|| format!("{name} is missing"))
    }

    fn optional_text(&self, name: &str) -> Result<Option<&str>, String> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => Err(format!("{name} has to be text")),
        }
    }

    fn number(&self, name: &str) -> Result<Option<usize>, String> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => {
                let number = v.as_u64().and_then(|n| usize::try_from(n).ok());
                number.map(Some).ok_or_else(|| format!("{name} has to be a whole number"))
            }
        }
    }
}

/// The list that connected AIs get to see.
pub fn specs() -> Vec<CommandSpec> {
    let spec = |c: &Command| CommandSpec {
        id: c.id.to_owned(),
        title: c.title.to_owned(),
        description: c.description.to_owned(),
        params: c.schema(),
        risk: c.risk,
    };
    COMMANDS.iter().map(spec).collect()
}

/// Runs a command for an AI, if the user allows that kind of command.
pub fn run_for_ai(app: &mut App, id: &str, args: Value) -> Result<Value, String> {
    let risk = COMMANDS.iter().find(|c| c.id == id).map(|c| c.risk);
    if risk.is_some_and(|r| !app.access.allows(r)) {
        let now = app.access.label();
        return Err(format!("The user has set this to \"{now}\". Ask them to change it in the top bar"));
    }
    run(app, id, args)
}

/// Runs a command by name.
pub fn run(app: &mut App, id: &str, args: Value) -> Result<Value, String> {
    let command =
        COMMANDS.iter().find(|c| c.id == id).ok_or_else(|| format!("There is no command {id}"))?;
    let args = match args {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        _ => return Err("Arguments have to be a JSON object".into()),
    };
    if let Some(unknown) = args.keys().find(|k| !command.params.iter().any(|p| p.0 == *k)) {
        return Err(format!("{id} has no argument {unknown}"));
    }
    (command.run)(app, &Args(args))
}

/// Finds a file and refuses everything outside the project, also by way of
/// `..` or a link.
fn project_file(root: &Path, path: &str) -> Result<PathBuf, String> {
    let full = root.join(path);
    let real = full.canonicalize().map_err(|e| format!("Can't open {path}: {e}"))?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !real.starts_with(&root) {
        return Err(format!("{path} is outside the project"));
    }
    Ok(full)
}

/// Opens the file from the `path` argument, or takes the one in front.
fn open(app: &mut App, args: &Args) -> Result<usize, String> {
    let Some(path) = args.optional_text("path")? else {
        return if app.docs.is_empty() { Err("No file is open".into()) } else { Ok(app.active) };
    };
    let path = project_file(&app.root.path, path)?;
    app.open(&path);
    let index = app.docs.iter().position(|d| d.path == path);
    index.ok_or_else(|| app.message.clone().unwrap_or_else(|| "Can't open the file".into()))
}

fn save(app: &mut App, index: usize) -> Result<(), String> {
    if app.save(index) {
        return Ok(());
    }
    Err(app.message.clone().unwrap_or_else(|| "Can't save the file".into()))
}

fn relative(app: &App, path: &Path) -> String {
    path.strip_prefix(&app.root.path).unwrap_or(path).to_string_lossy().into_owned()
}

fn errors(doc: &Document) -> Vec<Value> {
    let rope = doc.buffer.rope();
    let line = |byte: usize| rope.byte_to_line(byte.min(rope.len_bytes())) + 1;
    let all = doc.errors().iter();
    all.map(|e| json!({"line": line(e.range.start), "message": e.message})).collect()
}

fn after_edit(doc: &mut Document) -> Value {
    doc.refresh_syntax();
    json!({"unsaved": doc.buffer.is_modified(), "syntax_errors": errors(doc)})
}

fn state(app: &App) -> Value {
    let files: Vec<Value> = app
        .docs
        .iter()
        .map(|d| json!({"path": relative(app, &d.path), "unsaved": d.buffer.is_modified()}))
        .collect();
    let front = app.docs.get(app.active).map(|d| {
        let (line, column) = d.buffer.line_col(d.head);
        json!({
            "path": relative(app, &d.path),
            "line": line + 1,
            "column": column + 1,
            "selected": d.selected_text(),
            "syntax_errors": errors(d),
        })
    });
    json!({
        "project": app.root.path,
        "open_files": files,
        "front": front,
        "message": app.message,
    })
}

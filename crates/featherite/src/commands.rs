//! Every feature as a command with a name and JSON arguments. An AI that is
//! connected to the IDE uses this list, so a feature that is missing here is
//! one it can't use.

use std::path::{Path, PathBuf};

mod more;
pub use more::dock;
#[cfg(test)]
pub use more::risk_of;

use featherite_build::diagnostics::Severity;
use featherite_control::{Call, CommandSpec};
pub use featherite_control::Risk;
use featherite_debug::{Reply, Step, Variable};
use featherite_git::{Change, Repo};
use serde_json::{json, Map, Value};

use crate::{app::App, document::Document};

/// What a connected AI may do. The user picks this in the top bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

    /// For places where it is clear that this is about the AI.
    pub fn short(self) -> &'static str {
        match self {
            Self::Look => "Can look",
            Self::Edit => "Can edit",
            Self::Run => "Can edit and run",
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

type OnWindow = fn(&mut App, &Args) -> Result<Value, String>;
type OnGit = fn(&Repo, &Args) -> Result<Value, String>;

pub struct Command<F = OnWindow> {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Name, JSON type, whether it is required, and what it means.
    pub params: &'static [(&'static str, &'static str, bool, &'static str)],
    pub risk: Risk,
    run: F,
}

impl<F> Command<F> {
    pub fn schema(&self) -> Value {
        let properties: Map<String, Value> = self
            .params
            .iter()
            .map(|(name, ty, _, text)| {
                let mut schema = json!({"type": ty, "description": text});
                if *ty == "array" {
                    schema["items"] = json!({"type": "string"});
                }
                ((*name).to_owned(), schema)
            })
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
        id: "file.create",
        title: "Create file",
        description: "Create a new file with text, including missing folders, and show it. Fails if it exists",
        params: &[
            ("path", "string", true, "Path inside the project, such as src/main/java/a/B.java"),
            ("text", "string", true, "Content of the file"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let root = app.root.path.clone();
            let path = crate::new_file::create(&root, &root, crate::new_file::Kind::File, args.text("path")?)?;
            std::fs::write(&path, args.text("text")?).map_err(|e| e.to_string())?;
            app.root.refresh();
            app.open(&path);
            Ok(json!({"created": relative(app, &path)}))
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
        id: "file.problems",
        title: "Problems in file",
        description: "Errors, warnings and typos in a file. checked is false while the file is still being checked, then ask again",
        params: &[PATH],
        risk: Risk::Read,
        run: |app, args| {
            let index = open(app, args)?;
            let doc = &app.docs[index];
            let line = |at: usize| doc.buffer.line_col(at.min(doc.buffer.len_chars())).0 + 1;
            let found: Vec<Value> = doc
                .findings()
                .iter()
                .map(|f| json!({"kind": format!("{:?}", f.kind), "line": line(f.range.start), "message": f.message,
                    "details": f.details, "fixes": f.fixes.iter().map(|x| &x.title).collect::<Vec<_>>()}))
                .collect();
            Ok(json!({"checked": doc.is_checked(), "problems": found}))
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
        description: "Replace a piece of text that occurs exactly once in a file. The user sees the change and can undo it. It is saved shortly after if the user has automatic saving on, otherwise use file.save",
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
        run: |app, args| {
            let index = open(app, args)?;
            if app.docs[index].comment_marks().is_none() {
                return Err("This type of file has no comments".into());
            }
            toggle_comment(app, args)
        },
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
        id: "code.format",
        title: "Format code",
        description: "Format a Java file. Refuses files with syntax errors",
        params: &[PATH],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            let doc = &mut app.docs[index];
            if !doc.is_java() || doc.is_read_only() {
                return Err("Only Java files of the project can be formatted".into());
            }
            if !doc.errors().is_empty() {
                return Err("The file has syntax errors".into());
            }
            Ok(json!({"changed": doc.format()}))
        },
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
    Command {
        id: "run.list",
        title: "List run configurations",
        description: "Builds, tests, programs and servers that can be started, and what runs now",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let runner = app.runner.as_ref().ok_or(STARTING)?;
            let names: Vec<&str> = runner.configs.iter().map(|c| c.name.as_str()).collect();
            Ok(json!({"configurations": names, "state": runner.state(), "running": runner.is_running()}))
        },
    },
    Command {
        id: "run.start",
        title: "Run",
        description: "Save all files and start a run configuration. Ends what runs now. Read run.output for the result",
        params: &[("name", "string", true, "Name from run.list")],
        risk: Risk::Run,
        run: |app, args| {
            let name = args.text("name")?;
            let runner = app.runner.as_ref().ok_or(STARTING)?;
            let index = runner.configs.iter().position(|c| c.name == name);
            let index = index.ok_or_else(|| format!("There is no run configuration {name}"))?;
            app.run(|runner, jars| runner.start(index, jars, None))?;
            Ok(json!({"started": name}))
        },
    },
    Command {
        id: "run.gradle",
        title: "Run Gradle tasks or Maven goals",
        description: "Save all files and run Gradle tasks such as build, or Maven goals such as package, whichever builds the project. Read run.output for the result",
        params: &[("tasks", "array", true, "Task names")],
        risk: Risk::Run,
        run: |app, args| {
            let tasks = args.texts("tasks")?;
            if let Some(option) = tasks.iter().find(|t| t.starts_with('-')) {
                return Err(format!("{option} is an option, not a task"));
            }
            app.run(|runner, _| runner.start_gradle(tasks))?;
            Ok(json!({"started": true}))
        },
    },
    Command {
        id: "run.again",
        title: "Rerun",
        description: "Save all files and run the last configuration or Gradle task once more",
        params: &[],
        risk: Risk::Run,
        run: |app, _| {
            app.run(|runner, _| runner.again())?;
            Ok(json!({"started": true}))
        },
    },
    Command {
        id: "run.stop",
        title: "Stop",
        description: "Stop the running program",
        params: &[],
        risk: Risk::Run,
        run: |app, _| {
            app.runner.as_mut().ok_or(STARTING)?.stop();
            Ok(json!({"stopping": true}))
        },
    },
    Command {
        id: "run.input",
        title: "Send input",
        description: "Send a line to the running program, such as a server command",
        params: &[("text", "string", true, "The line")],
        risk: Risk::Run,
        run: |app, args| {
            let runner = app.runner.as_mut().ok_or(STARTING)?;
            if !runner.is_running() {
                return Err("Nothing is running".into());
            }
            runner.send_line(args.text("text")?);
            Ok(json!({"sent": true}))
        },
    },
    Command {
        id: "run.output",
        title: "Read console",
        description: "Last lines of the console, and whether the program is still running",
        params: &[("lines", "integer", false, "How many lines, 100 if left out")],
        risk: Risk::Read,
        run: |app, args| {
            let lines = args.number("lines")?.unwrap_or(100).min(5_000);
            let runner = app.runner.as_ref().ok_or(STARTING)?;
            Ok(json!({"state": runner.state(), "running": runner.is_running(), "output": runner.text(lines)}))
        },
    },
    Command {
        id: "run.problems",
        title: "Build problems",
        description: "Compiler errors and warnings from the last run",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let runner = app.runner.as_ref().ok_or(STARTING)?;
            let problems: Vec<Value> = runner
                .problems
                .iter()
                .map(|p| {
                    json!({
                        "path": relative(app, &p.path), "line": p.line, "column": p.column,
                        "error": p.severity == Severity::Error, "message": p.message,
                        "explanation": featherite_build::explain::explain(&p.message),
                    })
                })
                .collect();
            Ok(json!({"problems": problems}))
        },
    },
    Command {
        id: "terminal.send",
        title: "Type into terminal",
        description: "Type a line into the terminal of the IDE and press Enter. The user sees it. Read terminal.read afterwards",
        params: &[("text", "string", true, "The line")],
        risk: Risk::Run,
        run: |app, args| {
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            app.open_terminal(&ctx);
            let terminal = app.terminal.as_mut().filter(|t| !t.ended).ok_or("The terminal is not running")?;
            let text = args.text("text")?;
            if text.contains(char::is_control) {
                return Err("Send one line of plain text".into());
            }
            terminal.send(format!("{text}\r").as_bytes());
            Ok(json!({"sent": true}))
        },
    },
    Command {
        id: "terminal.read",
        title: "Read terminal",
        description: "What the terminal of the IDE shows now",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let terminal = app.terminal.as_ref().ok_or("No terminal is open")?;
            Ok(json!({"running": !terminal.ended, "text": terminal.text()}))
        },
    },
    Command {
        id: "usages.find",
        title: "Find usages",
        description: "Find everything that uses a class, method, field or variable. Read usages.read afterwards",
        params: &[
            PATH,
            ("line", "integer", true, "Line where the name is, counted from 1"),
            ("name", "string", true, "The name, as it is written in that line"),
        ],
        risk: Risk::Read,
        run: |app, args| {
            put_cursor_on_name(app, args)?;
            app.find_usages();
            Ok(json!({"searching": true}))
        },
    },
    Command {
        id: "usages.read",
        title: "Read usages",
        description: "What usages.find found. Uncertain ones have the name but may mean something else",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            const MOST: usize = 300;
            let usages = app.usages.as_ref().ok_or("Nothing was searched for")?;
            let Some(rows) = &usages.rows else { return Ok(json!({"searching": true})) };
            let list: Vec<Value> = rows
                .iter()
                .take(MOST)
                .map(|r| json!({"path": relative(app, &r.path), "line": r.line + 1, "text": r.text, "uncertain": r.maybe}))
                .collect();
            Ok(json!({"searching": false, "name": usages.name, "count": rows.len(), "usages": list}))
        },
    },
    Command {
        id: "code.rename",
        title: "Rename in code",
        description: "Rename a class, method, field or variable and everything that uses it. Refuses if that is not safe. Read code.rename_result afterwards",
        params: &[
            PATH,
            ("line", "integer", true, "Line where the name is, counted from 1"),
            ("name", "string", true, "The name, as it is written in that line"),
            ("new_name", "string", true, "The new name"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let new = args.text("new_name")?.to_owned();
            put_cursor_on_name(app, args)?;
            app.rename_result = None;
            app.start_rename();
            let dialog = app.rename.as_mut().ok_or("Only names in Java files of the project can be renamed")?;
            (dialog.name, dialog.by_ai) = (new, true);
            app.run_rename();
            Ok(json!({"renaming": true}))
        },
    },
    Command {
        id: "code.rename_result",
        title: "Read result of renaming",
        description: "Whether code.rename worked, and why not",
        params: &[],
        risk: Risk::Read,
        run: |app, _| match &app.rename_result {
            None => Ok(json!({"renaming": app.rename.is_some()})),
            Some(result) => Ok(json!({"renaming": false, "done": result.is_ok(), "text": result.as_ref().unwrap_or_else(|e| e)})),
        },
    },
    Command {
        id: "debug.start",
        title: "Debug",
        description: "Save all files and start a run configuration that stops at breakpoints",
        params: &[("name", "string", true, "Name from run.list")],
        risk: Risk::Run,
        run: |app, args| {
            let name = args.text("name")?;
            let runner = app.runner.as_ref().ok_or(STARTING)?;
            let index = runner.configs.iter().position(|c| c.name == name);
            let index = index.ok_or_else(|| format!("There is no run configuration {name}"))?;
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            app.debug(index, &ctx)?;
            Ok(json!({"started": name}))
        },
    },
    Command {
        id: "debug.breakpoint",
        title: "Set breakpoint",
        description: "Set or remove a breakpoint",
        params: &[
            PATH,
            ("line", "integer", true, "Line, counted from 1"),
            ("on", "boolean", false, "false removes it"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            let line = args.number("line")?.ok_or("line is missing")?;
            let doc = &app.docs[index];
            if line == 0 || line > doc.buffer.len_lines() || !doc.is_java() {
                return Err("That is not a line of a Java file".into());
            }
            let lines = app.breakpoints.entry(doc.path.clone()).or_default();
            if args.0.get("on").and_then(Value::as_bool).unwrap_or(true) {
                lines.insert(line - 1);
            } else {
                lines.remove(&(line - 1));
            }
            Ok(json!({"lines": lines.iter().map(|l| l + 1).collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "debug.state",
        title: "Debugger state",
        description: "Whether the debugged program runs or stopped, its stack and the variables there",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let Some(session) = &app.debug else { return Ok(json!({"state": "Nothing is being debugged"})) };
            let frames = session.stopped.iter().flat_map(|s| &s.frames);
            let frames: Vec<Value> = frames
                .map(|f| json!({"class": f.class, "method": f.method, "line": f.line}))
                .collect();
            let variables: Vec<Value> = session
                .variables()
                .iter()
                .map(|v| json!({"name": v.name, "type": v.ty, "value": v.value}))
                .collect();
            Ok(json!({
                "state": session.state, "stopped": session.stopped.is_some(),
                "stack": frames, "variables": variables,
            }))
        },
    },
    Command {
        id: "debug.step",
        title: "Step",
        description: "Let the stopped program go on: over, into, out or continue. Read debug.state afterwards",
        params: &[("how", "string", true, "over, into, out or continue")],
        risk: Risk::Run,
        run: |app, args| {
            let session = app.debug.as_ref().filter(|s| s.stopped.is_some());
            let session = session.ok_or("The program is not stopped")?;
            match args.text("how")? {
                "over" => session.step(Step::Over),
                "into" => session.step(Step::Into),
                "out" => session.step(Step::Out),
                "continue" => session.debugger.resume(),
                other => return Err(format!("{other} is not over, into, out or continue")),
            }
            Ok(json!({"done": true}))
        },
    },
];

const STARTING: &str = "The window is still starting";

const PATHS: (&str, &str, bool, &str) =
    ("paths", "array", true, "Files as git.status lists them, relative to the repository");

/// A call whose answer takes a moment.
pub struct Waiting {
    call: Call,
    answer: more::Later,
}

/// Looks whether calls that take longer are done.
pub fn answer_waiting(app: &mut App) {
    for mut w in std::mem::take(&mut app.waiting) {
        match (w.answer)(app) {
            Some(result) => w.call.reply(result),
            None => app.waiting.push(w),
        }
    }
}

/// These run on the git thread, as git can take a while.
pub const GIT_COMMANDS: &[Command<OnGit>] = &[
    Command {
        id: "git.status",
        title: "Git status",
        description: "Branch, commits ahead and behind, and changed files",
        params: &[],
        risk: Risk::Read,
        run: |repo, _| {
            let s = repo.status()?;
            let word = |c: &Option<Change>| c.as_ref().map(change_word);
            let files: Vec<Value> = s
                .files
                .iter()
                .map(|f| json!({"path": f.path, "staged": word(&f.staged), "unstaged": word(&f.unstaged)}))
                .collect();
            Ok(json!({
                "repository": repo.root(), "branch": s.branch, "upstream": s.upstream,
                "ahead": s.ahead, "behind": s.behind, "files": files
            }))
        },
    },
    Command {
        id: "git.diff",
        title: "Git diff",
        description: "Changes of one file as a diff",
        params: &[
            ("path", "string", true, "File as git.status lists it"),
            ("staged", "boolean", false, "Show staged changes instead of unstaged ones"),
        ],
        risk: Risk::Read,
        run: |repo, args| {
            let staged = args.0.get("staged").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({"diff": repo.diff(args.text("path")?, staged)?}))
        },
    },
    Command {
        id: "git.log",
        title: "Git history",
        description: "Latest commits of the project or of one file",
        params: &[
            ("path", "string", false, "Only commits that changed this file"),
            ("limit", "integer", false, "How many, 20 if left out"),
        ],
        risk: Risk::Read,
        run: |repo, args| {
            let limit = args.number("limit")?.unwrap_or(20).min(500);
            let commits = repo.log(args.optional_text("path")?, limit)?;
            let commits: Vec<Value> = commits
                .iter()
                .map(|c| json!({"id": c.id, "author": c.author, "time": c.time, "subject": c.subject}))
                .collect();
            Ok(json!({"commits": commits}))
        },
    },
    Command {
        id: "git.show",
        title: "Show commit",
        description: "Message and changes of a commit",
        params: &[("id", "string", true, "Commit id")],
        risk: Risk::Read,
        run: |repo, args| Ok(json!({"commit": repo.show(args.text("id")?)?})),
    },
    Command {
        id: "git.branches",
        title: "Branches",
        description: "Names of the local branches",
        params: &[],
        risk: Risk::Read,
        run: |repo, _| Ok(json!({"branches": repo.branches()?})),
    },
    Command {
        id: "git.stage",
        title: "Stage files",
        description: "Include files in the next commit",
        params: &[PATHS],
        risk: Risk::Edit,
        run: |repo, args| repo.stage(&args.texts("paths")?).map(|()| json!({"staged": true})),
    },
    Command {
        id: "git.unstage",
        title: "Unstage files",
        description: "Leave files out of the next commit. The files stay as they are",
        params: &[PATHS],
        risk: Risk::Edit,
        run: |repo, args| repo.unstage(&args.texts("paths")?).map(|()| json!({"unstaged": true})),
    },
    Command {
        id: "git.commit",
        title: "Commit",
        description: "Commit the staged files. Only when the user asked for a commit",
        params: &[("message", "string", true, "Commit message, used exactly as given")],
        risk: Risk::Edit,
        run: |repo, args| Ok(json!({"id": repo.commit(args.text("message")?)?})),
    },
    Command {
        id: "git.create_branch",
        title: "Create branch",
        description: "Create a branch at the current commit without switching to it",
        params: &[("name", "string", true, "Name of the new branch")],
        risk: Risk::Edit,
        run: |repo, args| repo.create_branch(args.text("name")?).map(|()| json!({"created": true})),
    },
    Command {
        id: "git.switch",
        title: "Switch branch",
        description: "Switch to another local branch",
        params: &[("name", "string", true, "Name of the branch")],
        risk: Risk::Run,
        run: |repo, args| repo.switch(args.text("name")?).map(|()| json!({"switched": true})),
    },
    Command {
        id: "git.remote_branches",
        title: "Branches on the server",
        description: "Names of the branches that exist on the server and not here",
        params: &[],
        risk: Risk::Read,
        run: |repo, _| Ok(json!({"branches": repo.remote_branches()?})),
    },
    Command {
        id: "git.switch_to_remote",
        title: "Get branch from the server",
        description: "Create a local branch from one in git.remote_branches and switch to it",
        params: &[("name", "string", true, "Name from git.remote_branches")],
        risk: Risk::Run,
        run: |repo, args| repo.switch_to_remote(args.text("name")?).map(|()| json!({"switched": true})),
    },
    Command {
        id: "git.discard",
        title: "Discard changes",
        description: "Undo the unstaged changes of files. A copy is kept and its folder is returned",
        params: &[PATHS],
        risk: Risk::Run,
        run: |repo, args| Ok(json!({"copy": repo.discard(&args.texts("paths")?)?})),
    },
    Command {
        id: "git.pull",
        title: "Pull",
        description: "Get new commits, if that works without a merge",
        params: &[],
        risk: Risk::Run,
        run: |repo, _| Ok(json!({"result": repo.pull()?})),
    },
    Command {
        id: "git.push",
        title: "Push",
        description: "Upload commits to the server. Only when the user asked for it",
        params: &[],
        risk: Risk::Run,
        run: |repo, _| Ok(json!({"result": repo.push()?})),
    },
];

fn change_word(change: &Change) -> &'static str {
    match change {
        Change::Added => "added",
        Change::Modified => "modified",
        Change::Deleted => "deleted",
        Change::Renamed { .. } => "renamed",
        Change::Untracked => "untracked",
        Change::Conflicted => "conflicted",
    }
}

/// Moves the cursor to `name` in `line`, as the user would.
fn put_cursor_on_name(app: &mut App, args: &Args) -> Result<(), String> {
    let index = open(app, args)?;
    let line = args.number("line")?.ok_or("line is missing")?;
    let name = args.text("name")?;
    let doc = &mut app.docs[index];
    if line == 0 || line > doc.buffer.len_lines() {
        return Err(format!("The file has {} lines", doc.buffer.len_lines()));
    }
    let text = doc.buffer.line(line - 1).to_string();
    let is_part = |c: Option<char>| c.is_some_and(featherite_text::motion::is_ident);
    let whole = |at: &usize| {
        !is_part(text[..*at].chars().next_back()) && !is_part(text[at + name.len()..].chars().next())
    };
    let at = text.match_indices(name).map(|m| m.0).find(whole);
    let at = at.filter(|_| !name.is_empty()).ok_or("The name is not in that line")?;
    doc.move_to(doc.buffer.line_start(line - 1) + text[..at].chars().count(), false);
    Ok(())
}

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

    fn texts(&self, name: &str) -> Result<Vec<String>, String> {
        let list = self.0.get(name).and_then(Value::as_array).filter(|l| !l.is_empty());
        let texts = list.and_then(|l| l.iter().map(|v| v.as_str().map(str::to_owned)).collect());
        texts.ok_or_else(|| format!("{name} has to be a list of texts"))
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

impl<F> Command<F> {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            id: self.id.to_owned(),
            title: self.title.to_owned(),
            description: self.description.to_owned(),
            params: self.schema(),
            risk: self.risk,
        }
    }

    /// Checks the shape of the arguments against `params`.
    fn args(&self, args: Value) -> Result<Args, String> {
        let args = match args {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            _ => return Err("Arguments have to be a JSON object".into()),
        };
        match args.keys().find(|k| !self.params.iter().any(|p| p.0 == *k)) {
            Some(unknown) => Err(format!("{} has no argument {unknown}", self.id)),
            None => Ok(Args(args)),
        }
    }
}

/// Commands that are done at once.
pub fn all() -> impl Iterator<Item = &'static Command> {
    COMMANDS.iter().chain(more::COMMANDS)
}

/// The list that connected AIs get to see.
pub fn specs() -> Vec<CommandSpec> {
    let git = GIT_COMMANDS.iter().map(Command::spec);
    let later = more::LATER.iter().map(Command::spec);
    all().map(Command::spec).chain(git).chain(later).collect()
}

fn check_access(app: &App, risk: Risk) -> Result<(), String> {
    if app.access.allows(risk) {
        return Ok(());
    }
    let now = app.access.label();
    Err(format!("The user has set this to \"{now}\". ai.ask_access shows them a button for it"))
}

/// Answers a call from an AI, now or once a background thread is done.
pub fn answer_ai(app: &mut App, call: Call) {
    if let Some(command) = more::LATER.iter().find(|c| c.id == call.id) {
        let args = check_access(app, command.risk).and_then(|()| command.args(call.args.clone()));
        return match args.and_then(|args| (command.run)(app, &args)) {
            Ok(answer) => app.waiting.push(Waiting { call, answer }),
            Err(e) => call.reply(Err(e)),
        };
    }
    let Some(command) = GIT_COMMANDS.iter().find(|c| c.id == call.id) else {
        let result = run_for_ai(app, &call.id, call.args.clone());
        return call.reply(result);
    };
    let args = check_access(app, command.risk).and_then(|()| command.args(call.args.clone()));
    match (args, &mut app.git) {
        (Err(e), _) => call.reply(Err(e)),
        (_, None) => call.reply(Err("This project is not in a git repository".into())),
        (Ok(args), Some(git)) => git.quietly(move |repo| call.reply((command.run)(repo, &args))),
    }
}

/// Runs a command for an AI, if the user allows that kind of command.
pub fn run_for_ai(app: &mut App, id: &str, args: Value) -> Result<Value, String> {
    let risk = all().find(|c| c.id == id).map(|c| c.risk);
    if let Some(risk) = risk {
        check_access(app, risk)?;
    }
    run(app, id, args)
}

/// Runs a command by name.
pub fn run(app: &mut App, id: &str, args: Value) -> Result<Value, String> {
    let command =
        all().find(|c| c.id == id).ok_or_else(|| format!("There is no command {id}"))?;
    let args = command.args(args)?;
    (command.run)(app, &args)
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
        if app.docs.get(app.active).is_some_and(Document::is_read_only) {
            return Err("A library class is open. Name a file of the project with path".into());
        }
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

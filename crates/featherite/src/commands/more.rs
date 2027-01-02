//! Commands for everything that is not about the text of a file: all actions
//! of the menus, files and folders, settings, plugins and panels.

use crate::{dock::Dock, file_copy, keys, main_menu::Item, plugins, rename, search, settings};

use super::*;

/// What the user has to allow before an AI can use an action. Every action
/// has to be listed here, so none can be forgotten.
pub fn risk_of(item: Item) -> Risk {
    match item {
        // Dialogs only open. What happens then is up to the user.
        Item::NewFile | Item::NewProject | Item::OpenProject | Item::NewBranch | Item::GoToFile | Item::Settings
        | Item::Plugins | Item::Find | Item::QuickFix | Item::Parameters | Item::NextProblem | Item::PreviousProblem
        | Item::Structure | Item::GoToLine | Item::Rename | Item::Declaration | Item::Usages | Item::Back
        | Item::Forward | Item::SearchProject | Item::AskAi | Item::Suggest | Item::NextTab | Item::PreviousTab
        | Item::Larger | Item::Smaller | Item::UsualSize => Risk::Read,
        Item::Save | Item::SaveAll | Item::CloseTab | Item::Undo | Item::Redo | Item::Comment | Item::Duplicate
        | Item::DeleteLine | Item::LineUp | Item::LineDown | Item::Format | Item::TidyImports => Risk::Edit,
        Item::Run | Item::Rerun | Item::Debug | Item::Stop | Item::ReloadGradle | Item::StepOver | Item::StepInto
        | Item::StepOut | Item::Continue => Risk::Run,
    }
}

fn needs(risk: Risk) -> &'static str {
    match risk {
        Risk::Read => "action.show",
        Risk::Edit => "action.edit",
        Risk::Run => "action.run",
    }
}

fn act(app: &mut App, args: &Args, risk: Risk) -> Result<Value, String> {
    let name = args.text("name")?;
    let item = keys::all().map(|a| a.0).find(|i| keys::id(*i) == name);
    let item = item.ok_or_else(|| format!("There is no action {name}. action.list names all of them"))?;
    if risk_of(item) != risk {
        return Err(format!("Use {} for {name}", needs(risk_of(item))));
    }
    let ctx = app.ctx.clone().ok_or(STARTING)?;
    app.message = None;
    app.choose(item, &ctx);
    ctx.request_repaint();
    Ok(json!({"done": name, "message": app.message}))
}

const ACTION: (&str, &str, bool, &str) = ("name", "string", true, "Name from action.list, such as NextProblem");

/// A file or folder that already exists, but not the project itself or what
/// belongs to Git.
fn entry(app: &App, args: &Args) -> Result<PathBuf, String> {
    let path = project_file(&app.root.path, args.text("path")?)?;
    let inside = path.strip_prefix(&app.root.path).unwrap_or(&path);
    if inside.as_os_str().is_empty() || path.canonicalize().ok() == app.root.path.canonicalize().ok() {
        return Err("This is the project itself".into());
    }
    if inside.components().any(|c| c.as_os_str() == ".git") {
        return Err("Files of Git can't be changed this way".into());
    }
    Ok(path)
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: "action.list",
        title: "List actions",
        description: "Every action of the IDE's menus and shortcuts, with its keys and the command that does it",
        params: &[],
        risk: Risk::Read,
        run: |_, _| {
            let all = keys::all().map(|(item, name, _)| {
                json!({"name": keys::id(*item), "about": name, "keys": keys::text(*item), "use": needs(risk_of(*item))})
            });
            Ok(json!({"actions": all.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "action.show",
        title: "Do an action that only shows something",
        description: "Actions such as Structure, Back, NextProblem or Settings. Dialogs that open are for the user",
        params: &[ACTION],
        risk: Risk::Read,
        run: |app, args| act(app, args, Risk::Read),
    },
    Command {
        id: "action.edit",
        title: "Do an action that changes files",
        description: "Actions such as DeleteLine, LineUp or TidyImports, in the open file",
        params: &[ACTION],
        risk: Risk::Edit,
        run: |app, args| act(app, args, Risk::Edit),
    },
    Command {
        id: "action.run",
        title: "Do an action that runs something",
        description: "Actions such as Run, Debug or ReloadGradle, which loads the libraries of a Gradle or Maven project",
        params: &[ACTION],
        risk: Risk::Run,
        run: |app, args| act(app, args, Risk::Run),
    },
    Command {
        id: "ai.ask_access",
        title: "Ask the user for permission",
        description: "Shows the user a button that allows you to edit, or to edit and run. End your answer after this. Your next question tells you what they chose",
        params: &[
            ("level", "string", true, "edit or run"),
            ("reason", "string", true, "What you want to do with it, in one short sentence"),
        ],
        risk: Risk::Read,
        run: |app, args| {
            let wanted = match args.text("level")? {
                "edit" => Access::Edit,
                "run" => Access::Run,
                other => return Err(format!("{other} is not edit or run")),
            };
            if app.access.allows(if wanted == Access::Run { Risk::Run } else { Risk::Edit }) {
                return Ok(json!({"allowed": true}));
            }
            app.assistant.request_access(wanted, args.text("reason")?);
            Ok(json!({"allowed": false, "asked": true}))
        },
    },
    Command {
        id: "view.show",
        title: "Show a panel",
        description: "Show one of the panels: files, changes, terminal, console, debugger, problems, usages, build or ai",
        params: &[("panel", "string", true, "Name of the panel")],
        risk: Risk::Read,
        run: |app, args| {
            let panel = args.text("panel")?;
            app.open_panel(panel)?;
            Ok(json!({"shown": panel}))
        },
    },
    Command {
        id: "code.structure",
        title: "Structure of a file",
        description: "Classes, methods and fields of a Java file with their lines",
        params: &[PATH],
        risk: Risk::Read,
        run: |app, args| {
            let index = open(app, args)?;
            let doc = &app.docs[index];
            let items = doc.structure().into_iter().map(|(name, kind, depth, at)| {
                json!({"name": name, "kind": format!("{kind:?}"), "depth": depth, "line": doc.buffer.line_col(at).0 + 1})
            });
            Ok(json!({"structure": items.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "code.definition",
        title: "Go to declaration",
        description: "Show where a name is declared, also in libraries. Read editor.state a moment later to see where that is",
        params: &[PATH, LINE, NAME],
        risk: Risk::Read,
        run: |app, args| {
            put_cursor_on_name(app, args)?;
            app.docs[app.active].wants_definition = true;
            Ok(json!({"searching": true}))
        },
    },
    Command {
        id: "code.fix",
        title: "Apply a quick fix",
        description: "Solve a problem with one of the fixes that file.problems lists for it",
        params: &[PATH, ("line", "integer", true, "Line of the problem"), ("fix", "string", true, "The fix, as it is listed")],
        risk: Risk::Edit,
        run: |app, args| {
            let index = open(app, args)?;
            let (line, title) = (args.number("line")?.ok_or("line is missing")?, args.text("fix")?);
            let doc = &mut app.docs[index];
            if !doc.is_checked() {
                return Err("The file is still being checked. Try again in a moment".into());
            }
            let here = doc.findings().iter().filter(|f| doc.buffer.line_col(f.range.start).0 + 1 == line);
            let fix = here.flat_map(|f| &f.fixes).find(|f| f.title == title).cloned();
            let fix = fix.ok_or("There is no such fix in that line. Read file.problems again")?;
            doc.apply_fix(&fix);
            Ok(after_edit(doc))
        },
    },
    Command {
        id: "file.kinds",
        title: "List kinds of files",
        description: "Files that installed plugins can create, for file.create_from",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let all = app.plugins.new_files().into_iter().map(|k| json!({"kind": k.name, "about": k.about, "place": k.path, "needs_name": k.path.is_none()}));
            Ok(json!({"kinds": all.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "file.create_from",
        title: "Create file from a plugin",
        description: "Create a file of a kind from file.kinds, and show it",
        params: &[
            ("kind", "string", true, "Kind from file.kinds"),
            ("folder", "string", false, "Folder inside the project, for kinds that need a name"),
            ("name", "string", false, "Name of the class"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let wanted = args.text("kind")?;
            let kind = app.plugins.new_files().into_iter().find(|k| k.name == wanted).ok_or_else(|| format!("{wanted} is not in file.kinds"))?;
            let root = app.root.path.clone();
            let folder = root.join(args.text("folder").unwrap_or_default());
            let path = crate::new_file::create_from(&root, &folder, &kind, args.text("name").unwrap_or_default())?;
            app.root.refresh();
            app.open(&path);
            Ok(json!({"created": relative(app, &path)}))
        },
    },
    Command {
        id: "file.create_folder",
        title: "Create folder",
        description: "Create a folder, including the ones around it",
        params: &[("path", "string", true, "Path inside the project")],
        risk: Risk::Edit,
        run: |app, args| {
            let root = app.root.path.clone();
            let path = crate::new_file::create(&root, &root, crate::new_file::Kind::Folder, args.text("path")?)?;
            app.root.refresh();
            Ok(json!({"created": relative(app, &path)}))
        },
    },
    Command {
        id: "file.copy",
        title: "Copy file or folder",
        description: "Copy into a folder. Java classes get the package of their new place, and a number if the name is taken",
        params: &[
            ("path", "string", true, "File or folder inside the project"),
            ("folder", "string", true, "Where the copy goes. The same folder makes a duplicate"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let (from, folder) = (entry(app, args)?, project_file(&app.root.path, args.text("folder")?)?);
            if !folder.is_dir() {
                return Err("folder is not a folder".into());
            }
            let copy = file_copy::copy_into(&from, &folder)?;
            app.root.refresh();
            app.after_files_changed();
            Ok(json!({"created": relative(app, &copy)}))
        },
    },
    Command {
        id: "file.rename",
        title: "Rename file or folder",
        description: "Rename a file. A Java class is renamed in all code that uses it. Read code.rename_result afterwards",
        params: &[
            ("path", "string", true, "File or folder inside the project"),
            ("new_name", "string", true, "New name with its ending, without a folder"),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let path = entry(app, args)?;
            let old = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let mut dialog = rename::Dialog::new(old, Some(path));
            (dialog.name, dialog.by_ai) = (args.text("new_name")?.to_owned(), true);
            app.rename_result = None;
            app.rename = Some(dialog);
            app.run_rename();
            // Some names are refused at once.
            if let Some(problem) = app.rename.as_ref().and_then(|d| d.problem.clone()) {
                app.rename = None;
                return Err(problem);
            }
            Ok(json!({"renaming": app.rename.is_some()}))
        },
    },
    Command {
        id: "file.trash",
        title: "Move to trash",
        description: "Move a file or folder to the trash. file.restore or the user can bring it back",
        params: &[("path", "string", true, "File or folder inside the project")],
        risk: Risk::Edit,
        run: |app, args| {
            let path = entry(app, args)?;
            app.move_to_trash(&path)?;
            Ok(json!({"trashed": relative(app, &path)}))
        },
    },
    Command {
        id: "file.restore",
        title: "Restore from trash",
        description: "Bring back what was moved to the trash last in this window",
        params: &[],
        risk: Risk::Edit,
        run: |app, _| {
            let last = app.last_trashed().ok_or("Nothing was moved to the trash")?;
            app.restore_from_trash(last);
            Ok(json!({"message": app.message}))
        },
    },
    Command {
        id: "settings.read",
        title: "Read settings",
        description: "All settings of the IDE with their values",
        params: &[],
        risk: Risk::Read,
        run: |app, _| serde_json::to_value(&app.settings).map_err(|e| e.to_string()),
    },
    Command {
        id: "settings.change",
        title: "Change a setting",
        description: "Change one setting, such as theme, code_size or auto_save. What an AI may do can only be changed by the user",
        params: &[
            ("name", "string", true, "Name from settings.read"),
            ("value", "string", true, "The new value as JSON, such as true, 14 or \"Midnight\""),
        ],
        risk: Risk::Edit,
        run: |app, args| {
            let name = args.text("name")?;
            if name == "ai_access" {
                return Err("Only the user can change what an AI may do".into());
            }
            // These name programs that are started later.
            if matches!(name, "shell" | "jdk") {
                check_access(app, Risk::Run)?;
            }
            let text = args.text("value")?;
            let value = serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
            let mut all = serde_json::to_value(&app.settings).map_err(|e| e.to_string())?;
            let place = all.get_mut(name).ok_or_else(|| format!("There is no setting {name}"))?;
            *place = value;
            let new = serde_json::from_value(all).map_err(|e| format!("{name} can't be {text}: {e}"))?;
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            app.change_settings(settings::in_range(new), &ctx);
            let now = serde_json::to_value(&app.settings).map_err(|e| e.to_string())?;
            Ok(json!({name: now[name]}))
        },
    },
    Command {
        id: "plugins.list",
        title: "List plugins",
        description: "Plugins of the marketplace, and whether they are installed",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let all = plugins::offers().into_iter().map(|o| {
                json!({"id": o.id, "name": o.name, "version": o.version, "about": o.description, "installed": app.plugins.has(&o.id)})
            });
            Ok(json!({"plugins": all.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "plugins.remove",
        title: "Remove plugin",
        description: "Remove an installed plugin",
        params: &[("id", "string", true, "Id from plugins.list")],
        risk: Risk::Run,
        run: |app, args| {
            app.plugins.remove(args.text("id")?)?;
            app.plugins_changed();
            Ok(json!({"removed": true}))
        },
    },
    Command {
        id: "build.tasks",
        title: "List build tasks",
        description: "Known Gradle tasks or Maven goals, for run.gradle. Empty until the project was loaded once",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let build = app.gradle.as_ref().ok_or("This project uses neither Gradle nor Maven")?;
            let tasks = build.tasks().iter().map(|t| json!({"name": t.name, "group": t.group, "about": t.description}));
            Ok(json!({"tool": build.name, "tasks": tasks.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "build.additions",
        title: "List additions to the build",
        description: "What installed plugins can add to the build script, such as a task that runs a test server",
        params: &[],
        risk: Risk::Read,
        run: |app, _| {
            let offers = app.gradle.iter().flat_map(|g| &g.offers);
            let all = offers.map(|(a, values)| json!({"name": a.name, "about": a.description, "values": values}));
            Ok(json!({"additions": all.collect::<Vec<_>>()}))
        },
    },
    Command {
        id: "build.add",
        title: "Add to the build",
        description: "Add something from build.additions to the build script",
        params: &[("name", "string", true, "Name from build.additions")],
        risk: Risk::Edit,
        run: |app, args| {
            let name = args.text("name")?;
            let found = app.gradle.iter().flat_map(|g| &g.offers).find(|(a, _)| a.name == name).cloned();
            let (addition, values) = found.ok_or_else(|| format!("{name} is not in build.additions"))?;
            app.extend_build(&addition, &values)?;
            Ok(json!({"message": app.message}))
        },
    },
];

const LINE: (&str, &str, bool, &str) = ("line", "integer", true, "Line where the name is, counted from 1");
const NAME: (&str, &str, bool, &str) = ("name", "string", true, "The name, as it is written in that line");

type Answer = Option<Result<Value, String>>;
/// Looked at in every frame until it has an answer.
pub type Later = Box<dyn FnMut(&mut App) -> Answer>;

/// These take a moment, but the window goes on meanwhile.
pub const LATER: &[Command<fn(&mut App, &Args) -> Result<Later, String>>] = &[
    Command {
        id: "debug.evaluate",
        title: "Evaluate",
        description: "Value of a variable where the program stopped, such as player.items[2].name. Calls no methods",
        params: &[("path", "string", true, "Names, fields and indexes")],
        risk: Risk::Read,
        run: |app, args| {
            let session = app.debug.as_ref().ok_or("Nothing is being debugged")?;
            let stopped = session.stopped.as_ref().ok_or("The program is not stopped")?;
            let frame = session.current().ok_or("There is no stack frame")?;
            let mut reply: Reply<Variable> = session.debugger.evaluate(stopped.thread, frame.id, args.text("path")?);
            let value = |v: Variable| json!({"name": v.name, "type": v.ty, "value": v.value});
            Ok(Box::new(move |_| reply.try_get().map(|r| r.map(value))))
        },
    },
    Command {
        id: "search.text",
        title: "Search the project",
        description: "Find text in all files of the project. At most 300 places are listed",
        params: &[("text", "string", true, "What to find"), ("match_case", "boolean", false, "Only the same capital letters")],
        risk: Risk::Read,
        run: |app, args| {
            const MOST: usize = 300;
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            let exact = args.0.get("match_case").and_then(Value::as_bool).unwrap_or(false);
            let found = search::ProjectSearch::start(&app.root.path, args.text("text")?, exact, move || ctx.request_repaint());
            let mut found = found.ok_or("text is empty")?;
            Ok(Box::new(move |app| {
                found.poll();
                if found.running {
                    return None;
                }
                let line = |h: &search::Hit| json!({"path": relative(app, &h.path), "line": h.line + 1, "text": h.text.trim()});
                let list: Vec<Value> = found.hits.iter().take(MOST).map(line).collect();
                Some(Ok(json!({"count": found.hits.len(), "places": list})))
            }))
        },
    },
    Command {
        id: "file.list",
        title: "List files",
        description: "Files of the project, without generated ones. With a query, those whose path fits it, the best first",
        params: &[("query", "string", false, "Some letters of the name, such as pjl for PlayerJoinListener")],
        risk: Risk::Read,
        run: |app, args| {
            const MOST: usize = 1000;
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            let query = args.optional_text("query")?.unwrap_or_default().to_owned();
            let files = search::list_files(&app.root.path, move || ctx.request_repaint());
            Ok(Box::new(move |_| {
                let mut all: Vec<(i32, String)> = files
                    .try_recv()
                    .ok()?
                    .into_iter()
                    .filter_map(|f| Some((if query.is_empty() { 0 } else { search::fuzzy_score(&query, &f)? }, f)))
                    .collect();
                all.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                let count = all.len();
                let list: Vec<String> = all.into_iter().take(MOST).map(|f| f.1).collect();
                Some(Ok(json!({"count": count, "files": list})))
            }))
        },
    },
    Command {
        id: "code.describe",
        title: "Describe a name",
        description: "Declaration and documentation of a class, method, field or variable, also from libraries",
        params: &[PATH, LINE, NAME],
        risk: Risk::Read,
        run: |app, args| {
            put_cursor_on_name(app, args)?;
            let doc = app.docs.get(app.active).filter(|d| d.is_java()).ok_or("Only names in Java files have a description")?;
            let (path, at, revision) = (doc.path.clone(), doc.head, doc.buffer.revision());
            app.engine.as_ref().ok_or(STARTING)?.describe(&path, doc.buffer.rope(), at, revision);
            app.described = None;
            Ok(Box::new(move |app| {
                let (_, info) = app.described.take_if(|d| d.0 == (path.clone(), revision, at))?;
                let info = info.map(|i| json!({"declaration": i.declaration, "about": i.about, "from": i.from}));
                Some(info.ok_or_else(|| "Nothing is known about this name".into()))
            }))
        },
    },
    Command {
        id: "plugins.install",
        title: "Install plugin",
        description: "Install a plugin of the marketplace. Only when the user asked for it",
        params: &[("id", "string", true, "Id from plugins.list")],
        risk: Risk::Run,
        run: |app, args| {
            let id = args.text("id")?;
            let offer = plugins::offers().into_iter().find(|o| o.id == id).ok_or("There is no such plugin")?;
            let ctx = app.ctx.clone().ok_or(STARTING)?;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(plugins::fetch(&offer));
                ctx.request_repaint();
            });
            Ok(Box::new(move |app| {
                let result = rx.try_recv().ok()?.and_then(|text| app.plugins.add(&text));
                app.plugins_changed();
                Some(result.map(|()| json!({"installed": true})))
            }))
        },
    },
];

/// Panels by the name that `view.show` takes.
pub fn dock(name: &str) -> Option<Dock> {
    Dock::ALL.iter().find(|d| d.2.eq_ignore_ascii_case(name)).map(|d| d.0)
}

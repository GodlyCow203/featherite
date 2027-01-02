//! Drives the whole window off-screen: real clicks, real keys, real drawing.

use std::{
    fs,
    path::{Path, PathBuf},
};

use eframe::egui::{Event, Key, Modifiers};
use egui_kittest::{kittest::Queryable, Harness};

use serde_json::{json, Value};

use crate::{
    app::App,
    commands::{self, Access},
    icons::Icon,
    libraries::Libraries,
    main_menu::Item,
    theme,
};

const GREETER: &str = "src/main/java/dev/sample/Greeter.java";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter")
}

/// A copy of the sample project that a test may change. Removed on drop.
struct TempProject(PathBuf);

impl TempProject {
    fn new(test: &str) -> Self {
        // The last part is visible in snapshots, so it is always the same.
        let unique = format!("featherite-ui-{test}-{}", std::process::id());
        let root = std::env::temp_dir().join(unique).join("greeter");
        copy_dir(&fixture(), &root);
        Self(root)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn window(root: &Path, files: &[&str]) -> Harness<'static, App> {
    let files: Vec<PathBuf> = files.iter().map(|f| root.join(f)).collect();
    let mut app = App::new(root.to_owned(), &files, Libraries::default());
    // Tests decide themselves when something is saved.
    app.settings.auto_save = false;
    let mut harness = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(
            |ui, app: &mut App| {
                app.serve_ai();
                app.show(ui);
            },
            app,
        );
    harness.run_steps(4);
    wait_for(&mut harness, "the engine", |w| w.state().has_message());
    harness
}

fn type_text(w: &mut Harness<'_, App>, text: &str) {
    for c in text.chars() {
        w.event(Event::Text(c.to_string()));
    }
    w.run_steps(3);
}

fn press(w: &mut Harness<'_, App>, modifiers: Modifiers, key: Key) {
    w.key_press_modifiers(modifiers, key);
    w.run_steps(3);
}

#[test]
fn window_looks_right() {
    let mut w = window(&fixture(), &["src/main/java/dev/sample/Main.java", GREETER]);
    w.snapshot("main_window");
}

#[test]
fn clicking_a_file_in_the_tree_opens_it() {
    let mut w = window(&fixture(), &[GREETER]);
    w.get_by_label("Main.java").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("Main.java"));
}

#[test]
fn typing_and_saving_reaches_the_disk() {
    let project = TempProject::new("save");
    let mut w = window(&project.0, &[GREETER]);
    type_text(&mut w, "// hi ");
    assert!(w.state().has_unsaved());
    assert!(project.read(GREETER).starts_with("package"));
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert!(project.read(GREETER).starts_with("// hi package"));
    assert!(!w.state().has_unsaved());
}

#[test]
fn undo_and_redo_keys_work() {
    let project = TempProject::new("undo");
    let mut w = window(&project.0, &[GREETER]);
    type_text(&mut w, "abc");
    press(&mut w, Modifiers::COMMAND, Key::Z);
    assert!(!w.state().has_unsaved());
    press(&mut w, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    assert!(w.state().has_unsaved());
}

#[test]
fn closing_an_edited_tab_asks_first() {
    let project = TempProject::new("close");
    let mut w = window(&project.0, &[GREETER]);
    type_text(&mut w, "x");
    press(&mut w, Modifiers::COMMAND, Key::W);
    w.get_by_label("Cancel").click();
    w.run_steps(3);
    assert!(w.state().has_unsaved(), "cancel keeps the tab and its edits");

    press(&mut w, Modifiers::COMMAND, Key::W);
    w.get_by_label("Don't save").click();
    w.run_steps(3);
    assert_eq!(w.state().active_title(), None);
    assert!(project.read(GREETER).starts_with("package"));
}

#[test]
fn keys_do_not_edit_the_file_behind_a_dialog() {
    let project = TempProject::new("dialog");
    let mut w = window(&project.0, &[GREETER]);
    type_text(&mut w, "x");
    press(&mut w, Modifiers::COMMAND, Key::W);
    type_text(&mut w, "zzz");
    w.get_by_label("Save").click();
    w.run_steps(3);
    assert!(project.read(GREETER).starts_with("xpackage"));
}

/// Lets background threads finish, for up to five seconds.
fn wait_for(w: &mut Harness<'_, App>, what: &str, ready: impl Fn(&Harness<'_, App>) -> bool) {
    for _ in 0..250 {
        w.run_steps(1);
        if ready(w) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn quick_open_finds_a_file_by_a_few_letters() {
    let mut w = window(&fixture(), &[GREETER]);
    press(&mut w, Modifiers::COMMAND, Key::P);
    type_text(&mut w, "cfg");
    wait_for(&mut w, "config.yml", |w| w.query_by_label("config.yml").is_some());
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert_eq!(w.state().active_title().as_deref(), Some("config.yml"));
}

#[test]
fn find_steps_through_matches() {
    let mut w = window(&fixture(), &[GREETER]);
    press(&mut w, Modifiers::COMMAND, Key::F);
    type_text(&mut w, "max_guests");
    assert!(w.query_by_label("2 matches").is_some());
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert_eq!(w.state().active_selection().as_deref(), Some("MAX_GUESTS"));
    w.snapshot("find_bar");
    press(&mut w, Modifiers::NONE, Key::Escape);
    assert!(w.query_by_label("2 matches").is_none());
    assert!(!w.state().has_unsaved());
}

#[test]
fn project_search_opens_the_chosen_result() {
    let mut w = window(&fixture(), &[GREETER]);
    press(&mut w, Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    type_text(&mut w, "Grace");
    wait_for(&mut w, "a result", |w| w.query_by_label("Main.java:7").is_some());
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert!(w.query_by_label("Find in project").is_none(), "the box is gone");
    assert_eq!(w.state().active_title().as_deref(), Some("Main.java"));
    assert_eq!(w.state().active_selection().as_deref(), Some("Grace"));
    w.snapshot("search_opened");
}

const MAIN: &str = "src/main/java/dev/sample/Main.java";

#[test]
fn completion_pops_up_while_typing_and_inserts() {
    let project = TempProject::new("complete");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after(".greetAll();");
    press(&mut w, Modifiers::NONE, Key::Enter);
    type_text(&mut w, "Greeter g = null; g.gr");
    wait_for(&mut w, "suggestions", |w| w.query_by_label("greetAll()").is_some());
    w.snapshot("completion");
    press(&mut w, Modifiers::NONE, Key::Enter);
    let line = w.state().active_line().unwrap();
    assert_eq!(line.trim(), "Greeter g = null; g.greetAll()");
    assert!(w.query_by_label("greetAll()").is_none(), "the popup is gone");
}

#[test]
fn escape_closes_suggestions_without_changing_text() {
    let project = TempProject::new("escape");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after(".greetAll();");
    type_text(&mut w, " Gree");
    wait_for(&mut w, "suggestions", |w| w.query_by_label("Greeter").is_some());
    press(&mut w, Modifiers::NONE, Key::Escape);
    assert!(w.query_by_label("Greeter").is_none());
    assert!(w.state().active_line().unwrap().ends_with(" Gree"));
}

#[test]
fn go_to_definition_and_back() {
    let mut w = window(&fixture(), &[MAIN]);
    w.state_mut().put_cursor_after(".greet");
    press(&mut w, Modifiers::NONE, Key::F12);
    wait_for(&mut w, "the declaration", |w| {
        w.state().active_title().as_deref() == Some("Greeter.java")
    });
    assert_eq!(w.state().active_line().unwrap().trim(), "public void greetAll() {");
    press(&mut w, Modifiers::ALT, Key::ArrowLeft);
    assert_eq!(w.state().active_title().as_deref(), Some("Main.java"));
    assert!(w.state().active_line().unwrap().contains(".greetAll()"));
}

fn command(w: &mut Harness<'_, App>, id: &str, args: Value) -> Result<Value, String> {
    let result = commands::run(w.state_mut(), id, args);
    w.run_steps(2);
    result
}

#[test]
fn commands_edit_save_and_undo_like_a_user() {
    let project = TempProject::new("commands");
    let mut w = window(&project.0, &[]);
    command(&mut w, "file.open", json!({"path": GREETER, "line": 7})).unwrap();
    let edit = json!({"old_text": "MAX_GUESTS = 20", "new_text": "MAX_GUESTS = 30"});
    let result = command(&mut w, "editor.replace", edit).unwrap();
    assert_eq!(result, json!({"unsaved": true, "syntax_errors": []}));
    assert!(project.read(GREETER).contains("= 20"), "nothing is saved yet");
    let refused = command(&mut w, "file.close", json!({})).unwrap_err();
    assert!(refused.contains("unsaved"));
    command(&mut w, "file.save", json!({})).unwrap();
    assert!(project.read(GREETER).contains("= 30"));
    command(&mut w, "editor.undo", json!({})).unwrap();
    let text = command(&mut w, "file.read", json!({"from": 8, "to": 8})).unwrap();
    assert_eq!(text["text"], "    private static final int MAX_GUESTS = 20;");
}

#[test]
fn commands_report_state_and_syntax_errors() {
    let project = TempProject::new("state");
    let mut w = window(&project.0, &[MAIN]);
    let edit = json!({"old_text": ".greetAll();", "new_text": ".greetAll()"});
    let result = command(&mut w, "editor.replace", edit).unwrap();
    assert_eq!(result["syntax_errors"][0]["line"], 7);
    command(&mut w, "editor.select", json!({"from": 1})).unwrap();
    let state = command(&mut w, "editor.state", Value::Null).unwrap();
    assert_eq!(state["front"]["selected"], "package dev.sample;");
    assert_eq!(state["open_files"], json!([{"path": MAIN, "unsaved": true}]));
}

#[test]
fn commands_refuse_bad_input() {
    let project = TempProject::new("refuse");
    fs::write(project.0.parent().unwrap().join("secret.txt"), "x").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    for (id, args, reason) in [
        ("file.open", json!({"path": "../secret.txt"}), "outside the project"),
        ("file.open", json!({"path": "nope.java"}), "Can't open"),
        ("file.read", json!({"from": "one"}), "whole number"),
        ("file.read", json!({"lines": 1}), "no argument lines"),
        ("editor.replace", json!({"old_text": "a", "new_text": ""}), "instead of once"),
        ("editor.select", json!({"from": 999}), "between 1 and"),
        ("no.such", json!({}), "no command"),
    ] {
        let refused = command(&mut w, id, args).unwrap_err();
        assert!(refused.contains(reason), "{id}: {refused}");
    }
    assert!(!w.state().has_unsaved());
}

#[test]
fn every_command_describes_itself() {
    let specs = commands::specs();
    for (i, c) in specs.iter().enumerate() {
        assert!(specs[..i].iter().all(|o| o.id != c.id), "{} is listed twice", c.id);
    }
    for c in commands::all() {
        assert!(!c.title.is_empty() && !c.description.is_empty());
        assert_eq!(c.schema()["type"], "object");
        if c.id.starts_with("editor.") && c.params.iter().any(|p| p.0.ends_with("text")) {
            assert_eq!(c.risk, commands::Risk::Edit);
        }
    }
}

#[test]
fn empty_window_shows_the_way_to_a_file() {
    let mut w = window(&fixture(), &[]);
    w.snapshot("empty_window");
    w.get_by_label("Find a file or something to do").click();
    w.run_steps(3);
    wait_for(&mut w, "the file list", |w| w.query_by_label("config.yml").is_some());
}

#[test]
fn ai_only_does_what_the_user_allows() {
    let project = TempProject::new("access");
    let mut w = window(&project.0, &[MAIN]);
    let mut ai = |id: &str, args: Value| commands::run_for_ai(w.state_mut(), id, args);
    assert!(ai("file.read", json!({})).is_ok());
    let refused = ai("editor.insert", json!({"text": "x"})).unwrap_err();
    assert!(refused.contains("AI can look"), "{refused}");
    w.state_mut().access = Access::Edit;
    commands::run_for_ai(w.state_mut(), "editor.insert", json!({"text": "x"})).unwrap();
    assert!(w.state().has_unsaved());
}

#[test]
fn access_levels_build_on_each_other() {
    use commands::Risk;
    let allowed = |a: Access| [Risk::Read, Risk::Edit, Risk::Run].map(|r| a.allows(r));
    assert_eq!(allowed(Access::Look), [true, false, false]);
    assert_eq!(allowed(Access::Edit), [true, true, false]);
    assert_eq!(allowed(Access::Run), [true, true, true]);
}

#[test]
fn a_real_connection_can_be_opened_and_closed() {
    let project = TempProject::new("connect");
    let mut w = window(&project.0, &[MAIN]);
    let ctx = w.ctx.clone();
    w.state_mut().accept_ai(&ctx);
    w.run_steps(3);
    w.state_mut().assistant.open = true;
    w.run_steps(3);
    assert!(w.query_by_label("AI can look").is_some() || w.query_by_value("AI can look").is_some());
    w.snapshot("ai_access");
}

#[test]
fn assistant_panel_shows_a_conversation() {
    use featherite_ai::Event;
    let mut w = window(&fixture(), &[GREETER]);
    let answer = "The list is limited to **20** guests by `MAX_GUESTS` in `src/main/java/dev/sample/Greeter.java:8`:\n\n```java\nguests.stream().limit(MAX_GUESTS)\n```\n- Raise the constant, or\n- remove the `limit` call.";
    let tool = |id: &str, name: &str, summary: &str| Event::Tool { id: id.into(), name: name.into(), summary: summary.into() };
    let done = |id: &str, ok| Event::ToolDone { id: id.into(), name: String::new(), ok, output: "12 lines".into() };
    let events = vec![
        Event::Model("claude-opus-5-6".into()),
        Event::Thinking("The user wants to know about the limit.".into()),
        tool("1", "file_read", "Greeter.java"),
        done("1", true),
        Event::Text("Let me look who calls it.".into()),
        tool("2", "search_text", "greetAll"),
        tool("3", "usages_find", "greetAll"),
        done("2", true),
        done("3", false),
        Event::Text(answer.into()),
        Event::Done { cost_usd: None },
    ];
    w.state_mut().assistant.show_events("Why are only some guests greeted?", events);
    w.run_steps(4);
    w.snapshot("assistant");
    assert!(w.query_by_label("Model: Opus 5.6").is_some(), "the model that answered");
    w.get_by_label("2 steps, 1 did not work").click();
    w.run_steps(3);
    assert!(w.query_by_label("Searched for greetAll").is_some());
    w.get_by_label("New chat").click();
    w.run_steps(4);
    w.snapshot("assistant_empty");
    w.get_by_label("Earlier chats").click();
    w.run_steps(4);
    w.get_by_label("Why are only some guests greeted?").click();
    w.run_steps(4);
    assert!(w.query_by_label("2 steps, 1 did not work").is_some());
}

#[test]
fn an_error_can_be_handed_to_the_assistant() {
    let project = TempProject::new("ask");
    let mut w = window(&project.0, &[MAIN]);
    let edit = json!({"old_text": ".greetAll();", "new_text": ".greetAll()"});
    command(&mut w, "editor.replace", edit).unwrap();
    w.run_steps(2);
    let buttons: Vec<_> = w.get_all_by_label("Ask AI").collect();
    assert_eq!(buttons.len(), 2, "one in the top bar, one next to the error");
    buttons[1].click();
    w.run_steps(3);
    assert!(w.state().assistant.open);
    assert!(w.query_by_label("New chat").is_some());
}

/// A repository with everything committed, separate from the user's settings.
fn commit_all(project: &TempProject) {
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
        &["config", "commit.gpgsign", "false"],
        &["config", "core.hooksPath", "/dev/null"],
        &["add", "."],
        &["commit", "-qm", "First"],
    ] {
        let done = std::process::Command::new("git").args(args).current_dir(&project.0).status();
        assert!(done.unwrap().success(), "git {args:?}");
    }
}

#[test]
fn changes_can_be_reviewed_and_committed() {
    let project = TempProject::new("git");
    commit_all(&project);
    let mut w = window(&project.0, &[GREETER]);
    let ctx = w.ctx.clone();
    w.state_mut().use_git(&ctx);
    let edit = json!({"old_text": "MAX_GUESTS = 20;", "new_text": "MAX_GUESTS = 30;\n    private int greeted;"});
    command(&mut w, "editor.replace", edit).unwrap();
    command(&mut w, "file.save", json!({})).unwrap();
    wait_for(&mut w, "the change", |w| w.query_by_label("Changes 1").is_some());
    w.get_by_label("Changes 1").click();
    w.run_steps(3);
    w.get_by_label("Include Greeter.java").click();
    wait_for(&mut w, "the staged file", |w| w.query_by_label("Commit 1 file").is_some());
    w.get_by_role(eframe::egui::Role::MultilineTextInput).focus();
    w.run_steps(2);
    type_text(&mut w, "Greet more guests");
    wait_for(&mut w, "git", |w| !w.state().git.as_ref().unwrap().is_busy());
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    w.run_steps(1);
    w.snapshot("changes");
    w.get_by_label("Commit 1 file").click();
    wait_for(&mut w, "the commit", |w| w.query_by_label("Committed").is_some());
    // The button in the side bar has no count any more, like the panel title.
    wait_for(&mut w, "a clean state", |w| w.query_all_by_label("Changes").count() == 2);
    let log = w.state().git.as_ref().unwrap().repo.log(None, 5).unwrap();
    assert_eq!(log[0].subject, "Greet more guests");
    assert_eq!(log.len(), 2);
}

#[test]
fn failed_builds_lead_to_the_error() {
    let project = TempProject::new("build");
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().access = Access::Look;
    let refused = commands::run_for_ai(w.state_mut(), "run.gradle", json!({"tasks": ["build"]}));
    assert!(refused.is_err(), "an AI that may only look can't start programs");
    let file = project.0.join(MAIN);
    let script = format!(
        "echo '> Task :compileJava'; printf '%s:7: error: cannot find symbol\\n        new Greeter(List.of());\\n            ^\\n  symbol:   class Greeter\\n  location: class Main\\n' '{}' >&2; exit 1",
        file.display()
    );
    w.state_mut().runner.as_mut().unwrap().run_script("build", &script);
    wait_for(&mut w, "the error", |w| w.query_by_label("Main.java:7").is_some());
    w.snapshot("problems");
    w.get_by_label("Main.java:7").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("Main.java"));
    assert!(w.state().active_line().unwrap().contains("new Greeter"));
    let problems = command(&mut w, "run.problems", json!({})).unwrap();
    assert_eq!(problems["problems"][0]["path"], MAIN);
}

#[test]
fn console_shows_what_a_program_prints() {
    let mut w = window(&fixture(), &[GREETER]);
    wait_for(&mut w, "run configurations", |w| {
        !w.state().runner.as_ref().unwrap().configs.is_empty()
    });
    // Output and errors are separate streams, so their order needs the pause.
    let script = "printf '\\033[32mHello, Ada!\\033[0m\\nHello, Grace!\\n'; sleep 0.3; printf 'Exception in thread \"main\" java.lang.IllegalStateException: no guests\\n\\tat dev.sample.Greeter.greetAll(Greeter.java:23)\\n' >&2; exit 1";
    w.state_mut().runner.as_mut().unwrap().run_script("Main", script);
    wait_for(&mut w, "the end", |w| w.query_by_label("Main failed with exit code 1").is_some());
    w.snapshot("console");
    let output = command(&mut w, "run.output", json!({})).unwrap();
    assert!(output["output"].as_str().unwrap().contains("Hello, Grace!"));
}

#[test]
fn clicking_beside_a_line_number_sets_a_breakpoint() {
    use eframe::egui::{pos2, PointerButton};
    let mut w = window(&fixture(), &[GREETER]);
    let click = |w: &mut Harness<'_, App>| {
        for pressed in [true, false] {
            let pos = pos2(385.0, 250.0);
            w.event(Event::PointerMoved(pos));
            let button = PointerButton::Primary;
            w.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
            w.run_steps(2);
        }
    };
    let lines = |w: &Harness<'_, App>| -> Vec<usize> {
        w.state().breakpoints.values().flatten().copied().collect()
    };
    click(&mut w);
    assert_eq!(lines(&w).len(), 1);
    w.snapshot("breakpoint");
    click(&mut w);
    assert!(lines(&w).is_empty());
}

/// Debugs the sample project. Run with `cargo test -- --ignored`.
#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn debugs_a_real_program() {
    let project = TempProject::new("debug");
    fs::remove_file(project.0.join("build.gradle")).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    wait_for(&mut w, "run configurations", |w| {
        !w.state().runner.as_ref().unwrap().configs.is_empty()
    });
    command(&mut w, "debug.breakpoint", json!({"line": 24})).unwrap();
    let list = command(&mut w, "run.list", json!({})).unwrap();
    command(&mut w, "debug.start", json!({"name": list["configurations"][0]})).unwrap();
    wait_for(&mut w, "the breakpoint", |w| {
        w.state().debug.as_ref().is_some_and(|d| !d.variables().is_empty())
    });
    let state = command(&mut w, "debug.state", json!({})).unwrap();
    assert_eq!(state["stack"][0]["line"], 24);
    let variables = state["variables"].as_array().unwrap();
    assert!(variables.iter().any(|v| v["name"] == "guest" && v["value"] == "\"Ada\""), "{state}");
    if let Ok(image) = w.render() {
        image.save(std::env::temp_dir().join("featherite-debugger.png")).unwrap();
    }
    command(&mut w, "debug.breakpoint", json!({"line": 24, "on": false})).unwrap();
    command(&mut w, "debug.step", json!({"how": "continue"})).unwrap();
    wait_for(&mut w, "the end", |w| !w.state().runner.as_ref().unwrap().is_running());
    let output = command(&mut w, "run.output", json!({})).unwrap();
    assert!(output["output"].as_str().unwrap().contains("Hello, Grace!"), "{output}");
}

#[test]
fn start_screen_lists_filters_and_opens_projects() {
    use crate::start::{Action, Start};
    let recent = ["/home/you/plugins/Greeter", "/home/you/plugins/Homes"].map(PathBuf::from);
    let found = ["/home/you/plugins/Warps", "/home/you/mods/Snow"].map(PathBuf::from);
    let state = (Start::with_projects(recent.to_vec(), found.to_vec()), None);
    let mut w = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(
            |ui, state: &mut (Start, Option<PathBuf>)| {
                let frame = eframe::egui::Frame::new().fill(theme::panel());
                let panel = eframe::egui::CentralPanel::no_frame().frame(frame);
                if let Action::Open(chosen) = panel.show(ui, |ui| state.0.show(ui)).inner {
                    state.1 = Some(chosen);
                }
            },
            state,
        );
    w.run_steps(3);
    w.snapshot("start");
    w.get_by_label("Remove Homes from the list").click();
    w.run_steps(3);
    assert!(w.query_by_label("Homes").is_none());
    for c in "war".chars() {
        w.event(Event::Text(c.to_string()));
    }
    w.run_steps(3);
    assert!(w.query_by_label("Greeter").is_none(), "the filter has the focus from the start");
    w.get_by_label("Warps").click();
    w.run_steps(3);
    assert_eq!(w.state().1.as_deref(), Some(Path::new("/home/you/plugins/Warps")));
}

#[test]
fn completion_works_through_an_input_method() {
    let project = TempProject::new("ime");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after(".greetAll();");
    for c in " Gree".chars() {
        w.event(Event::Ime(eframe::egui::ImeEvent::Commit(c.to_string())));
        w.run_steps(1);
    }
    wait_for(&mut w, "suggestions", |w| w.query_by_label("Greeter").is_some());
}

#[test]
fn settings_change_the_window_at_once() {
    let mut w = window(&fixture(), &[GREETER]);
    press(&mut w, Modifiers::COMMAND | Modifiers::ALT, Key::S);
    w.snapshot("settings");
    w.get_by_label("Shortcuts").click();
    w.run_steps(3);
    assert!(w.query_by_label("Go to declaration").is_some());
    w.get_by_label("Appearance").click();
    w.run_steps(3);
    w.get_by_label("Theme: Graphite (dark)").click();
    w.run_steps(3);
    w.get_by_label("Paper (white)").click();
    w.run_steps(3);
    assert_eq!(w.state().settings.theme, theme::ThemeName::Paper);
    w.get_by_label("Close settings").click();
    w.run_steps(3);
    w.snapshot("theme_paper");
    press(&mut w, Modifiers::COMMAND | Modifiers::ALT, Key::S);
    w.get_by_label("Theme: Paper (white)").click();
    w.run_steps(3);
    w.get_by_label("Midnight (darker)").click();
    w.run_steps(2);
    w.get_by_label("Close settings").click();
    w.run_steps(3);
    w.snapshot("theme_midnight");
}

#[test]
fn gradle_panel_lists_tasks_and_shares_its_side() {
    let project = TempProject::new("gradle");
    let mut w = window(&project.0, &[GREETER]);
    let tasks = [
        ("Build", "assemble"),
        ("Build", "build"),
        ("Build", "clean"),
        ("Verification", "check"),
        ("Verification", "test"),
        ("Help", "dependencies"),
    ];
    w.state_mut().gradle = Some(crate::gradle_panel::GradlePanel::with_tasks(&tasks));
    w.run_steps(8);
    assert!(w.query_by_label("assemble").is_some());
    w.snapshot("gradle");
    w.get_by_label("Ask AI").click();
    w.run_steps(4);
    assert!(w.query_by_label("assemble").is_none(), "only one panel fits on the right");
}

#[test]
fn main_menu_reaches_features_without_shortcuts() {
    let mut w = window(&fixture(), &[MAIN]);
    w.get_by_label("Main menu").click();
    w.run_steps(4);
    w.get_by_label_contains("Navigate").click();
    w.run_steps(4);
    w.snapshot("menu");
    w.get_by_label_contains("Search the project").click();
    w.run_steps(4);
    assert!(w.query_by_label("Find in project").is_some());
}

#[test]
fn problems_are_counted_listed_and_visited() {
    let project = TempProject::new("errors");
    let mut w = window(&project.0, &[MAIN]);
    let code = "Greeter g = null;\n        g.greetAll();\n        try { g = null; } catch (Exception e) { }";
    let edit = json!({"old_text": "new Greeter(List.of(\"Ada\", \"Grace\")).greetAll();", "new_text": code});
    command(&mut w, "editor.replace", edit).unwrap();
    w.state_mut().put_cursor_after("package");
    wait_for(&mut w, "the checks", |w| w.query_by_label("3 warnings").is_some());
    // The null value, the empty catch block and the import that nobody needs now.
    w.get_by_label("3 warnings").click();
    w.run_steps(3);
    w.snapshot("inspection");
    w.get_by_label_contains("'greetAll' may throw NullPointerException").click();
    w.run_steps(3);
    assert!(w.state().active_line().unwrap().contains("g.greetAll();"));
    let found = command(&mut w, "file.problems", json!({})).unwrap();
    let lines: Vec<_> =
        found["problems"].as_array().unwrap().iter().map(|p| p["line"].as_u64().unwrap()).collect();
    assert_eq!(lines, [3, 8, 9]);
}

#[test]
fn library_classes_open_from_the_tree_and_the_wheel() {
    use eframe::egui::PointerButton;
    let project = TempProject::new("library");
    let source = "class Use { void f(fixture.Sample s) { s.group(null, 1); } }";
    fs::write(project.0.join("Use.java"), source).unwrap();
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let jar = crates.join("featherite-java/tests/fixtures/sample.jar");
    let libraries = Libraries { jars: vec![jar], ..Libraries::default() };
    let app = App::new(project.0.clone(), &[project.0.join("Use.java")], libraries);
    let mut w = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the libraries", |w| w.query_by_label("External Libraries").is_some());
    w.get_by_label("External Libraries").click();
    w.run_steps(3);
    w.get_by_label("sample").click();
    wait_for(&mut w, "the package", |w| w.query_by_label("fixture").is_some());
    w.get_by_label("fixture").click();
    w.run_steps(3);
    w.get_by_label("Sample").click();
    wait_for(&mut w, "the class", |w| w.state().active_title().as_deref() == Some("Sample.java"));
    w.run_steps(3);
    w.snapshot("library_class");
    type_text(&mut w, "x");
    assert!(!w.state().has_unsaved());

    press(&mut w, Modifiers::COMMAND, Key::W);
    // A package opens where it is among the libraries.
    w.get_by_label("fixture").click();
    w.get_by_label("External Libraries").click();
    w.run_steps(3);
    assert!(w.query_by_label("fixture").is_none());
    w.state_mut().put_cursor_after("f(fixt");
    w.state_mut().ask_for_definition();
    wait_for(&mut w, "the package", |w| w.query_by_label("Sample").is_some());
    w.run_steps(3);
    w.snapshot("library_package");
    w.state_mut().put_cursor_after("s.gro");
    w.run_steps(3);
    let pos = w.state().active_caret().expect("the cursor is drawn").center();
    w.event(Event::PointerMoved(pos));
    w.run_steps(2);
    for pressed in [true, false] {
        let button = PointerButton::Middle;
        let modifiers = Modifiers::COMMAND;
        w.event_modifiers(Event::PointerButton { pos, button, pressed, modifiers }, modifiers);
    }
    wait_for(&mut w, "the method", |w| {
        w.state().active_line().is_some_and(|l| l.contains(" group("))
    });
    assert_eq!(w.state().active_title().as_deref(), Some("Sample.java"));
}

/// Draws a real project the way a maximized window on a 4K screen shows it.
/// FEATHERITE_PROJECT=folder FEATHERITE_FILE=src/A.java FEATHERITE_PICTURE=out.png \
///     cargo test -p featherite real_size -- --ignored
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_FILE and FEATHERITE_PICTURE"]
fn real_size_picture() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let root = PathBuf::from(var("FEATHERITE_PROJECT"));
    let theme_name = match std::env::var("FEATHERITE_THEME").as_deref() {
        Ok("Paper") => theme::ThemeName::Paper,
        Ok("Graphite") => theme::ThemeName::Graphite,
        _ => theme::ThemeName::Midnight,
    };
    let app = App::new(root.clone(), &[root.join(var("FEATHERITE_FILE"))], Libraries::find(&root, None));
    // The README has a smaller window, so that its text can be read.
    let small = std::env::var_os("FEATHERITE_SMALL").is_some();
    let mut w = Harness::builder()
        .with_size(if small { [1180.0, 720.0] } else { [2560.0, 1400.0] })
        .with_pixels_per_point(if small { 2.0 } else { 1.5 })
        .with_context_setup(move |ctx| {
            theme::apply(ctx);
            theme::set(ctx, theme_name);
        })
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    let ctx = w.ctx.clone();
    w.state_mut().use_git(&ctx);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    let file = var("FEATHERITE_FILE");
    wait_for(&mut w, "the badges", |w| w.state().icon_of(&file) != Icon::Java);
    if std::env::var_os("FEATHERITE_RUN").is_some() {
        let script = "echo '> Task :compileJava'; echo '> Task :processResources UP-TO-DATE'; echo '> Task :classes'; echo '> Task :jar'; echo; printf '\\033[32mBUILD SUCCESSFUL\\033[0m in 2s\\n'; echo '4 actionable tasks: 3 executed, 1 up-to-date'";
        w.state_mut().runner.as_mut().unwrap().run_script("build", script);
        w.state_mut().show_panel(crate::dock::Dock::Console);
        wait_for(&mut w, "the end", |w| w.query_by_label("build finished").is_some());
    }
    if let Ok(text) = std::env::var("FEATHERITE_TYPE") {
        // Typed after the first part, such as `.stream()` and `.s`.
        let (after, typed) = text.split_once('|').expect("there is a | in FEATHERITE_TYPE");
        w.state_mut().put_cursor_after(after);
        
        w.run_steps(3);
        type_text(&mut w, typed);
        wait_for(&mut w, "suggestions", |w| w.state().popup_is_open());
    }
    w.run_steps(20);
    w.render().unwrap().save(var("FEATHERITE_PICTURE")).unwrap();
}

#[test]
fn files_can_be_searched_above_the_tree() {
    let mut w = window(&fixture(), &[GREETER]);
    w.get_by_role(eframe::egui::Role::TextInput).focus();
    w.run_steps(2);
    type_text(&mut w, "cfg");
    wait_for(&mut w, "config.yml", |w| w.query_by_label("config.yml").is_some());
    assert!(w.query_by_label("External Libraries").is_none());
    w.snapshot("project_search");
    w.get_by_label("config.yml").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("config.yml"));
    assert!(w.query_by_label("build.gradle").is_some(), "the tree is back");
}

#[test]
fn java_files_show_a_cup_until_gradle_is_loaded() {
    let root = fixture();
    let libraries = Libraries { needs_gradle: true, ..Libraries::default() };
    let app = App::new(root.clone(), &[root.join(GREETER)], libraries);
    let mut w = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    w.run_steps(3);
    assert!(w.query_by_label("Load Gradle project").is_some());
    assert_eq!(w.state().icon_of(GREETER), Icon::Java);
    w.snapshot("gradle_not_loaded");
}

#[test]
fn java_files_show_their_kind_once_loaded() {
    let mut w = window(&fixture(), &[GREETER]);
    wait_for(&mut w, "the badges", |w| w.state().icon_of(GREETER) == Icon::Class);
    w.run_steps(2);
    w.snapshot("gradle_loaded");
}

#[cfg(unix)]
#[test]
fn gradle_tasks_can_be_run_again_from_the_toolbar() {
    use std::os::unix::fs::PermissionsExt;
    let project = TempProject::new("rerun");
    // Stands in for Gradle, and counts how often it was started.
    let wrapper = project.0.join("gradlew");
    fs::write(&wrapper, "#!/bin/sh\necho x >> runs\necho BUILD SUCCESSFUL\n").unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    assert!(w.query_by_label_contains("Rerun").is_none(), "nothing has run yet");
    command(&mut w, "run.gradle", json!({"tasks": ["build"]})).unwrap();
    wait_for(&mut w, "the first run", |w| w.query_by_label("build finished").is_some());
    assert!(w.query_by_label("Run configuration: build").is_some());
    w.snapshot("rerun");
    w.get_by_label("Rerun build (Ctrl+Shift+R)").click();
    w.run_steps(2);
    wait_for(&mut w, "the second run", |w| {
        w.query_by_label("build finished").is_some() && project.read("runs").lines().count() == 2
    });
}

#[test]
fn files_save_themselves_after_a_pause_and_when_left() {
    let project = TempProject::new("autosave");
    let mut w = window(&project.0, &[MAIN, GREETER]);
    w.state_mut().settings.auto_save = true;
    type_text(&mut w, "// a ");
    assert!(w.state().has_unsaved(), "not while typing");
    wait_for(&mut w, "the pause", |w| !w.state().has_unsaved());
    assert!(project.read(GREETER).starts_with("// a package"));

    type_text(&mut w, "// b ");
    w.event(Event::WindowFocused(false));
    w.run_steps(2);
    assert!(project.read(GREETER).starts_with("// a // b package"));

    type_text(&mut w, "// c ");
    press(&mut w, Modifiers::COMMAND, Key::W);
    assert!(project.read(GREETER).starts_with("// a // b // c package"));
    assert!(w.query_by_label("Cancel").is_none(), "there is nothing to ask");
}

#[test]
fn saving_never_silently_replaces_the_work_of_another_program() {
    let project = TempProject::new("conflict");
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().settings.auto_save = true;
    let write = |text: &str| {
        // Some file systems only keep whole steps of time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(project.0.join(GREETER), text).unwrap();
    };
    write("class Theirs {}");
    w.event(Event::WindowFocused(true));
    w.run_steps(3);
    assert_eq!(w.state().active_line().as_deref(), Some("class Theirs {}"), "nothing was lost here");

    type_text(&mut w, "x");
    write("class Newer {}");
    w.event(Event::WindowFocused(false));
    w.run_steps(3);
    assert_eq!(project.read(GREETER), "class Newer {}");
    w.snapshot("conflict");
    w.get_by_label("Load the other one").click();
    w.run_steps(3);
    assert_eq!(w.state().active_line().as_deref(), Some("class Newer {}"));

    type_text(&mut w, "y");
    write("class Last {}");
    w.event(Event::WindowFocused(false));
    w.run_steps(3);
    w.get_by_label("Keep my version").click();
    w.run_steps(3);
    assert!(project.read(GREETER).contains("Newer"), "the user decided");
    assert!(w.query_by_label("Keep my version").is_none());
}

#[test]
fn search_opens_in_the_middle_and_follows_the_keys() {
    let mut w = window(&fixture(), &[GREETER]);
    w.get_by_label("Search in all files (Ctrl+Shift+F)").click();
    w.run_steps(4);
    let title = w.get_by_label("Find in project").rect();
    assert!(title.left() > 150.0 && title.top() < 200.0, "{title:?}");
    type_text(&mut w, "guests");
    wait_for(&mut w, "results", |w| w.query_by_label("Greeter.java:10").is_some());
    press(&mut w, Modifiers::NONE, Key::ArrowDown);
    w.snapshot("search");
    press(&mut w, Modifiers::NONE, Key::Escape);
    assert!(w.query_by_label("Find in project").is_none());
    assert!(!w.state().has_unsaved(), "nothing was typed into the file");
}

#[test]
fn yaml_has_colours_and_a_syntax_check() {
    let project = TempProject::new("yaml");
    let text = "# Settings of the greeter\ngreeting: \"Hello\"\nlimit: 20\nenabled: true\nworlds:\n  - world\n  - world_nether\nprefix: %player%\n";
    let file = "src/main/resources/config.yml";
    fs::write(project.0.join(file), text).unwrap();
    let mut w = window(&project.0, &[file]);
    w.run_steps(2);
    w.get_by_label("1 error").click();
    w.run_steps(3);
    assert!(w.query_by_label("A value that starts with '%' needs quotes around it").is_some());
    w.snapshot("yaml");
}

#[test]
fn the_bottom_panel_keeps_its_height_between_tools() {
    use crate::dock::Dock;
    use eframe::egui::{pos2, PointerButton};
    let mut w = window(&fixture(), &[GREETER]);
    w.state_mut().show_panel(Dock::Console);
    w.run_steps(3);
    let before = w.get_all_by_label("Hide").map(|n| n.rect().top()).fold(0.0, f32::max);
    // Drag the edge above the title up by 120.
    let (from, to) = (pos2(600.0, before - 6.0), pos2(600.0, before - 126.0));
    w.event(Event::PointerMoved(from));
    w.run_steps(2);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    w.event(button(from, true));
    w.run_steps(2);
    w.event(Event::PointerMoved(to));
    w.run_steps(2);
    w.event(button(to, false));
    w.run_steps(3);
    let height = |w: &Harness<'_, App>| {
        w.get_all_by_label("Hide").map(|n| n.rect().top()).fold(0.0, f32::max)
    };
    let larger = height(&w);
    assert!(larger < before - 80.0, "dragging works: {before} to {larger}");
    for dock in [Dock::Terminal, Dock::Debugger, Dock::Problems, Dock::Console] {
        w.state_mut().show_panel(dock);
        w.run_steps(3);
        assert!((height(&w) - larger).abs() < 2.0, "{dock:?} changed the height");
    }
}

/// Installs the bundled Minecraft plugin into a folder of its own.
fn minecraft_plugin(project: &TempProject) -> crate::plugins::Store {
    use crate::plugins::{fetch, offers, Store};
    let mut store = Store::at(project.0.parent().unwrap().join("plugins"));
    store.add(&fetch(&offers()[0]).unwrap()).unwrap();
    store
}

#[test]
fn plugins_are_installed_from_the_marketplace() {
    let project = TempProject::new("market");
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().plugins = crate::plugins::Store::at(project.0.parent().unwrap().join("plugins"));
    w.get_by_label("Plugins").click();
    w.run_steps(3);
    w.snapshot("marketplace");
    w.get_by_label("Lombok plugin").click();
    w.run_steps(3);
    w.snapshot("marketplace_details");
    w.get_by_label("Minecraft plugins plugin").click();
    w.run_steps(3);
    w.get_by_label("Install").click();
    wait_for(&mut w, "the installation", |w| w.query_by_label("Remove").is_some());
    assert!(w.query_by_label("Installed 1").is_some());
    w.get_by_label("Remove").click();
    w.run_steps(3);
    assert!(w.query_by_label("Install").is_some());
}

#[test]
fn plugin_yml_gets_suggestions_and_checks() {
    let project = TempProject::new("pluginyml");
    let file = "src/main/resources/plugin.yml";
    fs::write(project.0.join(file), "name: Greeter\nversion: 1\nmain: dev.sample.Nope\n").unwrap();
    let mut w = window(&project.0, &[file]);
    let store = minecraft_plugin(&project);
    w.state_mut().use_plugins(store);
    wait_for(&mut w, "the wrong class", |w| w.query_by_label("1 error").is_some());
    w.get_by_label("1 error").click();
    w.run_steps(3);
    assert!(w.query_by_label("There is no class dev.sample.Nope in this project").is_some());
    w.state_mut().put_cursor_after("Nope\n");
    w.run_steps(2);
    type_text(&mut w, "api");
    assert!(w.query_by_label("api-version").is_some());
    w.snapshot("plugin_yml");
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert_eq!(w.state().active_line().as_deref(), Some("api-version: "));
}

#[test]
fn a_test_server_can_be_added_to_the_build() {
    let project = TempProject::new("server");
    let script = "plugins {\n    java\n}\n\ndependencies {\n    compileOnly(\"io.papermc.paper:paper-api:1\")\n}\n";
    fs::remove_file(project.0.join("build.gradle")).unwrap();
    fs::write(project.0.join("build.gradle.kts"), script).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    let store = minecraft_plugin(&project);
    w.state_mut().use_plugins(store);
    w.get_by_label("Gradle").click();
    w.run_steps(4);
    w.snapshot("test_server");
    w.get_by_label("Add to build script").click();
    w.run_steps(4);
    assert!(project.read("build.gradle.kts").contains("xyz.jpenilla.run-paper"));
    assert_eq!(w.state().active_title().as_deref(), Some("build.gradle.kts"), "the change is shown");
    assert!(w.query_by_label("Add to build script").is_none());
    command(&mut w, "editor.undo", json!({})).unwrap();
    command(&mut w, "file.save", json!({})).unwrap();
    assert_eq!(project.read("build.gradle.kts"), script, "and can be undone");
}

#[test]
fn files_are_created_from_the_project_panel() {
    let project = TempProject::new("newfile");
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("New file (Alt+Insert)").click();
    w.run_steps(3);
    type_text(&mut w, "Guest");
    for _ in 0..3 {
        press(&mut w, Modifiers::NONE, Key::ArrowDown);
    }
    w.snapshot("new_file");
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(3);
    assert_eq!(w.state().active_title().as_deref(), Some("Guest.java"));
    let source = project.read("src/main/java/dev/sample/Guest.java");
    assert_eq!(source, "package dev.sample;\n\npublic record Guest() {\n}\n");
    // Once in the tree and once in the path at the bottom.
    assert_eq!(w.query_all_by_label("Guest.java").count(), 2);
}

#[test]
fn the_tree_has_a_menu_for_files() {
    let project = TempProject::new("treemenu");
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("Main.java").click_secondary();
    w.run_steps(4);
    w.get_by_label("Move to trash").click();
    w.run_steps(4);
    w.get_by_label("Cancel").click();
    w.run_steps(3);
    assert!(project.0.join(MAIN).is_file(), "nothing happens without a yes");
}

#[test]
fn modules_are_suggested_in_gradle_settings() {
    let project = TempProject::new("modules");
    fs::create_dir_all(project.0.join("core/src")).unwrap();
    fs::write(project.0.join("settings.gradle.kts"), "include()\n").unwrap();
    let mut w = window(&project.0, &["settings.gradle.kts"]);
    w.state_mut().put_cursor_after("include(");
    w.run_steps(2);
    type_text(&mut w, "\"");
    assert!(w.query_by_label("core").is_some());
    w.snapshot("gradle_modules");
    type_text(&mut w, "co");
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert_eq!(w.state().active_line().as_deref(), Some("include(\"core\")"));
}

#[test]
fn the_terminal_runs_commands_and_keeps_its_shortcuts() {
    let project = TempProject::new("terminal");
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("Terminal").click();
    w.run_steps(4);
    let shows = |w: &Harness<'_, App>, text: &str| {
        w.state().terminal.as_ref().is_some_and(|t| t.text().contains(text))
    };
    wait_for(&mut w, "the prompt", |w| shows(w, "$"));
    type_text(&mut w, "ls; printf '\\033[32mgreen\\033[0m \\033[1;34mblue\\033[0m\\n'");
    press(&mut w, Modifiers::NONE, Key::Enter);
    wait_for(&mut w, "the output", |w| shows(w, "green blue") && shows(w, "build.gradle"));
    w.snapshot("terminal");
    assert!(!w.state().has_unsaved(), "nothing went into the file");
    press(&mut w, Modifiers::COMMAND, Key::W);
    assert_eq!(w.state().active_title().as_deref(), Some("Greeter.java"), "Ctrl+W is for the shell");
    type_text(&mut w, "exit");
    press(&mut w, Modifiers::NONE, Key::Enter);
    wait_for(&mut w, "the end", |w| w.query_by_label("The shell has ended.").is_some());
    w.get_by_label("Start again").click();
    wait_for(&mut w, "a new shell", |w| shows(w, "$") && !shows(w, "green"));
}

fn copied(w: &Harness<'_, App>) -> Option<String> {
    w.output().platform_output.commands.iter().find_map(|c| match c {
        eframe::egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn the_right_mouse_button_copies_the_selection() {
    let project = TempProject::new("menu");
    let mut w = window(&project.0, &[GREETER]);
    command(&mut w, "editor.select", json!({"from": 7})).unwrap();
    w.run_steps(3);
    assert_eq!(w.state().active_selection().as_deref(), Some("public final class Greeter {"));
    let caret = w.state().active_caret().unwrap();
    let at = caret.center() - eframe::egui::vec2(12.0, 0.0);
    w.hover_at(at);
    for pressed in [true, false] {
        let button = eframe::egui::PointerButton::Secondary;
        w.event(eframe::egui::Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
        w.run_steps(1);
    }
    w.run_steps(3);
    assert_eq!(w.state().active_selection().as_deref(), Some("public final class Greeter {"), "still selected");
    w.snapshot("editor_menu");
    w.get_by_label_contains("Copy").click();
    w.step();
    let mut text = copied(&w);
    for _ in 0..3 {
        if text.is_none() {
            w.step();
            text = copied(&w);
        }
    }
    assert_eq!(text.as_deref(), Some("public final class Greeter {"));
    w.run_steps(2);
    type_text(&mut w, "Host");
    assert_eq!(w.state().active_line().as_deref(), Some("Host"), "typing goes on");
}

#[test]
fn arabic_is_shown_and_typed_from_right_to_left() {
    let project = TempProject::new("arabic");
    let file = "src/main/resources/ar.yml";
    fs::create_dir_all(project.0.join("src/main/resources")).unwrap();
    let text = "# رسائل الخادم\nwelcome: \"مرحبا بك يا {player} في الخادم!\"\nbye: إلى اللقاء (قريبا)\nyear: سنة ٢٠٢٤\nname: \n";
    fs::write(project.0.join(file), text).unwrap();
    let mut w = window(&project.0, &[file]);
    w.state_mut().put_cursor_after("name: ");
    w.run_steps(2);
    type_text(&mut w, "سلام");
    let end = w.state().active_caret().unwrap().left();
    press(&mut w, Modifiers::NONE, Key::ArrowRight);
    w.run_steps(1);
    assert!(w.state().active_caret().unwrap().left() > end, "right goes to the right");
    press(&mut w, Modifiers::NONE, Key::ArrowLeft);
    press(&mut w, Modifiers::NONE, Key::Backspace);
    assert_eq!(w.state().active_line().as_deref(), Some("name: سلا"));
    w.snapshot("arabic");
}

#[test]
fn an_arabic_readme_starts_on_the_right_word() {
    let project = TempProject::new("arabicreadme");
    fs::write(project.0.join("README.md"), "# خادم Paper سريع\n\nاستخدم `java` ثم شغل Paper على الخادم.\n").unwrap();
    let mut w = window(&project.0, &["README.md"]);
    w.run_steps(2);
    w.snapshot("arabic_readme");
}

fn usages_are_ready(w: &Harness<'_, App>) -> bool {
    w.state().usages.as_ref().is_some_and(|u| u.rows.is_some())
}

#[test]
fn usages_are_listed_and_opened() {
    let project = TempProject::new("usages");
    let mut w = window(&project.0, &[GREETER]);
    assert!(w.query_by_label("Usages").is_none(), "only after a search");
    w.state_mut().put_cursor_after("public void greet");
    w.run_steps(2);
    press(&mut w, Modifiers::ALT, Key::F7);
    wait_for(&mut w, "the usages", usages_are_ready);
    w.run_steps(2);
    assert!(w.query_by_label("greetAll(): 1 usage in 1 file").is_some());
    w.get_by_label("Main.java:7").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("Main.java"));
    assert_eq!(w.state().active_selection().as_deref(), Some("greetAll"));
    w.snapshot("usages");
    // Going back leads to where the search began.
    press(&mut w, Modifiers::ALT, Key::ArrowLeft);
    w.run_steps(2);
    assert_eq!(w.state().active_title().as_deref(), Some("Greeter.java"));
}

#[test]
fn going_to_a_declaration_from_itself_finds_usages() {
    let project = TempProject::new("usagesdecl");
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().put_cursor_after("private static final int MAX");
    w.run_steps(2);
    press(&mut w, Modifiers::COMMAND, Key::B);
    wait_for(&mut w, "the usages", usages_are_ready);
    w.run_steps(1);
    assert!(w.query_by_label("MAX_GUESTS: 1 usage in 1 file").is_some());
}

#[test]
fn an_ai_finds_usages_in_text_that_is_not_saved() {
    let project = TempProject::new("usagesai");
    let mut w = window(&project.0, &[MAIN]);
    let edit = json!({"old_text": ".greetAll();", "new_text": ".greetAll();\n        new Greeter(List.of()).greetAll();"});
    command(&mut w, "editor.replace", edit).unwrap();
    command(&mut w, "usages.find", json!({"path": MAIN, "line": 8, "name": "greetAll"})).unwrap();
    wait_for(&mut w, "the usages", usages_are_ready);
    let found = command(&mut w, "usages.read", json!({})).unwrap();
    assert_eq!((&found["name"], &found["count"]), (&json!("greetAll()"), &json!(2)));
    assert_eq!(found["usages"][1]["line"], 8);
    let wrong = command(&mut w, "usages.find", json!({"path": MAIN, "line": 8, "name": "greet"}));
    assert!(wrong.is_err(), "only whole names");
}

/// How long it takes and what it finds in a real project:
///
///     FEATHERITE_PROJECT=... FEATHERITE_FILE=... FEATHERITE_NAME=... \
///     cargo test --release -p featherite usages_in_a_real -- --ignored --nocapture
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_FILE and FEATHERITE_NAME"]
fn usages_in_a_real_project() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let root = PathBuf::from(var("FEATHERITE_PROJECT"));
    let app = App::new(root.clone(), &[root.join(var("FEATHERITE_FILE"))], Libraries::find(&root, None));
    let mut w = Harness::builder()
        .with_context_setup(|ctx| theme::apply(ctx))
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    for name in var("FEATHERITE_NAME").split(',') {
        w.state_mut().put_cursor_after(name);
        let start = std::time::Instant::now();
        w.state_mut().find_usages();
        while !usages_are_ready(&w) {
            w.step();
        }
        let rows = w.state().usages.as_ref().and_then(|u| u.rows.as_ref()).unwrap();
        let maybe = rows.iter().filter(|r| r.maybe).count();
        let files = crate::usages::Usages::files(rows);
        println!("{name}: {} usages in {files} files, {maybe} uncertain, {:?}", rows.len(), start.elapsed());
    }
}

#[cfg(unix)]
#[test]
fn a_failed_gradle_load_stays_visible() {
    let project = TempProject::new("gradlefail");
    fs::write(project.0.join("gradlew"), "#!/bin/sh\necho '* What went wrong:' >&2\necho 'Plugin x was not found' >&2\nexit 1\n").unwrap();
    let libraries = Libraries { needs_gradle: true, ..Libraries::default() };
    let app = App::new(project.0.clone(), &[project.0.join(GREETER)], libraries);
    let mut w = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    w.get_by_label("Load Gradle project").click();
    let text = "Gradle could not load this project: Plugin x was not found";
    wait_for(&mut w, "the reason", |w| w.query_by_label(text).is_some());
    assert!(w.query_by_label("Load Gradle project").is_some(), "it can be tried again");
}

/// A Java file with many lines, some of them wider than the window.
fn long_file(name: &str) -> (TempProject, &'static str) {
    let project = TempProject::new(name);
    let file = "src/main/java/dev/sample/Long.java";
    let wide = "x".repeat(200);
    let lines: String = (1..=200).map(|i| format!("    // line {i} {wide}\n")).collect();
    fs::write(project.0.join(file), format!("class Long {{\n{lines}}}\n")).unwrap();
    (project, file)
}

/// Presses the button at the first place and holds it at the last one.
fn drag(w: &mut Harness<'_, App>, places: &[(f32, f32)], steps: usize) {
    let spot = |(x, y): (f32, f32)| eframe::egui::pos2(x, y);
    w.event(eframe::egui::Event::PointerMoved(spot(places[0])));
    w.run_steps(1);
    hold(w, places[0], true);
    for place in &places[1..] {
        w.event(eframe::egui::Event::PointerMoved(spot(*place)));
        w.run_steps(1);
    }
    w.run_steps(steps);
}

fn hold(w: &mut Harness<'_, App>, (x, y): (f32, f32), pressed: bool) {
    let button = eframe::egui::PointerButton::Primary;
    w.event(eframe::egui::Event::PointerButton {
        pos: eframe::egui::pos2(x, y),
        button,
        pressed,
        modifiers: Modifiers::NONE,
    });
    w.run_steps(1);
}

#[test]
fn selecting_goes_on_below_the_window() {
    let (project, file) = long_file("dragdown");
    let mut w = window(&project.0, &[file]);
    drag(&mut w, &[(600.0, 300.0), (600.0, 400.0), (600.0, 690.0)], 60);
    let lines = w.state().active_selection().unwrap().lines().count();
    assert!(lines > 60, "only {lines} lines");
    // And back up again, without letting go.
    drag_on(&mut w, (600.0, 20.0), 120);
    assert!(w.state().active_selection().unwrap().contains("line 1 "));
}

#[test]
fn selecting_goes_on_over_the_line_numbers() {
    let (project, file) = long_file("dragleft");
    let mut w = window(&project.0, &[file]);
    drag(&mut w, &[(600.0, 300.0), (500.0, 250.0), (400.0, 200.0)], 2);
    let text = w.state().active_selection().unwrap();
    assert!(text.starts_with("    // line"), "{text}");
    assert!((3..=8).contains(&text.lines().count()), "{}", text.lines().count());
}

#[test]
fn selecting_goes_on_beside_the_window() {
    let (project, file) = long_file("dragright");
    let mut w = window(&project.0, &[file]);
    drag(&mut w, &[(600.0, 300.0), (800.0, 300.0), (1090.0, 300.0)], 120);
    let text = w.state().active_selection().unwrap();
    assert!(text.len() > 150, "only {} letters", text.len());
    drag_on(&mut w, (390.0, 300.0), 120);
    let text = w.state().active_selection().unwrap();
    assert!(text.starts_with("    // line"), "{text}");
}

fn drag_on(w: &mut Harness<'_, App>, (x, y): (f32, f32), steps: usize) {
    w.event(eframe::egui::Event::PointerMoved(eframe::egui::pos2(x, y)));
    w.run_steps(steps);
}

#[test]
fn signs_are_only_joined_when_wanted() {
    let project = TempProject::new("ligatures");
    let file = "src/main/java/dev/sample/Signs.java";
    let code = "class Signs {\n    boolean f(int a, int b) {\n        Runnable r = () -> {};\n        return a != b && a == b || a >= b || a <= b;\n    }\n}\n";
    fs::write(project.0.join(file), code).unwrap();
    let mut w = window(&project.0, &[file]);
    wait_for(&mut w, "the engine", |w| w.state().has_message() && w.state().active_is_checked());
    w.run_steps(3);
    w.snapshot("signs");
    let plain = w.render().unwrap();
    let ctx = w.ctx.clone();
    theme::set_ligatures(&ctx, true);
    w.run_steps(3);
    // The same letters can differ by a rounding step after fonts are loaded.
    let differs = |w: &mut Harness<'_, App>| {
        let now = w.render().unwrap();
        now.as_raw().iter().zip(plain.as_raw()).any(|(a, b)| a.abs_diff(*b) > 8)
    };
    assert!(differs(&mut w), "the setting changes how they look");
    theme::set_ligatures(&ctx, false);
    w.run_steps(3);
    assert!(!differs(&mut w), "and back");
}

#[test]
fn the_editor_follows_its_settings() {
    let project = TempProject::new("look");
    let mut w = window(&project.0, &[GREETER]);
    wait_for(&mut w, "the engine", |w| w.state().has_message() && w.state().active_is_checked());
    let text_at = w.state().active_caret().unwrap().left();
    let settings = &mut w.state_mut().settings;
    settings.line_numbers = false;
    settings.show_spaces = true;
    settings.cursor_width = 4.0;
    w.run_steps(3);
    assert!(w.state().active_caret().unwrap().left() < text_at, "there is more room for code");
    w.snapshot("editor_settings");
}

#[test]
fn enter_can_be_kept_for_new_lines() {
    let project = TempProject::new("enter");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().settings.enter_accepts = false;
    w.state_mut().put_cursor_after(".greetAll();");
    type_text(&mut w, " Gree");
    wait_for(&mut w, "suggestions", |w| w.query_by_label("Greeter").is_some());
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(2);
    assert_eq!(w.state().active_line().as_deref().map(str::trim), Some(""), "a new line");
}

#[test]
fn files_are_cleaned_up_when_saved() {
    let project = TempProject::new("tidy");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().settings.trim_spaces = true;
    w.state_mut().settings.final_newline = true;
    command(&mut w, "editor.replace", json!({"old_text": "import java.util.List;", "new_text": "import java.util.List;   "})).unwrap();
    press(&mut w, Modifiers::COMMAND, Key::Home);
    command(&mut w, "file.save", json!({})).unwrap();
    let saved = project.read(MAIN);
    assert!(saved.contains("import java.util.List;\n") && saved.ends_with("}\n"), "{saved}");
    assert!(!w.state().has_unsaved());
}

#[test]
fn a_single_setting_can_be_reset() {
    let mut w = window(&fixture(), &[GREETER]);
    w.state_mut().settings.cursor_blink = true;
    press(&mut w, Modifiers::COMMAND | Modifiers::ALT, Key::S);
    w.get_by_label("Editor").click();
    w.run_steps(3);
    w.snapshot("settings_editor");
    w.get_by_role_and_label(eframe::egui::Role::TextInput, "Search settings").focus();
    w.run_steps(2);
    type_text(&mut w, "cursor");
    w.run_steps(3);
    w.snapshot("settings_changed");
    assert!(w.query_by_label("Reset Cursor width").is_none(), "only for changed ones");
    w.get_by_label("Reset Blinking cursor").click();
    w.run_steps(3);
    assert!(!w.state().settings.cursor_blink);
}

#[test]
fn shortcuts_can_be_changed() {
    let project = TempProject::new("keys");
    let mut w = window(&project.0, &[GREETER]);
    let open = |w: &mut Harness<'_, App>| {
        press(w, Modifiers::COMMAND | Modifiers::ALT, Key::S);
        w.get_by_label("Shortcuts").click();
        w.run_steps(3);
    };
    open(&mut w);
    w.get_by_label("Go to file: Ctrl+P").click();
    w.run_steps(2);
    press(&mut w, Modifiers::NONE, Key::K);
    assert!(w.query_by_label_contains("K can't be used").is_some());
    press(&mut w, Modifiers::COMMAND, Key::F);
    w.run_steps(2);
    w.snapshot("shortcuts");
    w.get_by_label("Use it here").click();
    w.run_steps(2);
    assert!(w.query_by_label("Go to file: Ctrl+F").is_some());
    assert!(w.query_by_label_contains("Find in the file: ").is_none(), "it has no keys now");
    press(&mut w, Modifiers::NONE, Key::Escape);
    w.run_steps(2);
    press(&mut w, Modifiers::COMMAND, Key::P);
    assert!(w.state().palette.is_none(), "the old keys do nothing");
    press(&mut w, Modifiers::COMMAND, Key::F);
    w.run_steps(1);
    assert!(w.state().palette.is_some());
    press(&mut w, Modifiers::NONE, Key::Escape);
    open(&mut w);
    w.get_by_label("Reset Go to file").click();
    w.run_steps(2);
    w.get_by_label("Go to file: Ctrl+P").click();
    w.run_steps(2);
    press(&mut w, Modifiers::NONE, Key::Backspace);
    w.run_steps(2);
    assert!(w.query_by_label_contains("Go to file: ").is_none());
    crate::keys::set(&Default::default());
}

#[test]
fn editing_keys_can_be_changed_and_type_nothing() {
    let project = TempProject::new("editkeys");
    let mut w = window(&project.0, &[MAIN]);
    let mut changes = crate::keys::Changes::new();
    let new = crate::keys::Keys::parse("Alt+J").unwrap();
    crate::keys::change(&mut changes, Item::Duplicate, &[new]);
    crate::keys::set(&changes);
    w.state_mut().put_cursor_after("import java.util.List");
    w.run_steps(2);
    press(&mut w, Modifiers::COMMAND, Key::D);
    assert!(!w.state().has_unsaved());
    // Both arrive together, unlike with `event`.
    let key = Event::Key { key: Key::J, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::ALT };
    w.input_mut().events.extend([key, Event::Text("j".into())]);
    w.run_steps(2);
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert_eq!(project.read(MAIN).matches("import java.util.List;\n").count(), 2);
    crate::keys::set(&Default::default());
}

#[test]
fn a_class_is_renamed_everywhere_and_back() {
    let project = TempProject::new("rename");
    let yml = "src/main/resources/plugin.yml";
    fs::create_dir_all(project.0.join("src/main/resources")).unwrap();
    fs::write(project.0.join(yml), "main: dev.sample.Greeter\n").unwrap();
    let (greeter, main) = (project.read(GREETER), project.read(MAIN));
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().put_cursor_after("public final class Gree");
    w.run_steps(2);
    press(&mut w, Modifiers::SHIFT, Key::F6);
    w.run_steps(2);
    w.snapshot("rename");
    type_text(&mut w, "class");
    press(&mut w, Modifiers::NONE, Key::Enter);
    wait_for(&mut w, "the reason", |w| w.state().rename.as_ref().is_some_and(|d| d.problem.is_some()));
    for _ in 0..5 {
        press(&mut w, Modifiers::NONE, Key::Backspace);
    }
    type_text(&mut w, "Host");
    press(&mut w, Modifiers::NONE, Key::Enter);
    wait_for(&mut w, "the new name", |w| w.state().active_title().as_deref() == Some("Host.java"));
    w.run_steps(3);
    w.snapshot("renamed");
    let host = project.read("src/main/java/dev/sample/Host.java");
    assert!(host.contains("class Host {") && host.contains("public Host("), "{host}");
    assert!(!project.0.join(GREETER).exists());
    assert!(project.read(MAIN).contains("new Host("), "a closed file");
    assert_eq!(project.read(yml), "main: dev.sample.Host\n");
    assert!(!w.state().has_unsaved());
    press(&mut w, Modifiers::COMMAND, Key::Z);
    w.run_steps(3);
    assert_eq!(w.state().active_title().as_deref(), Some("Greeter.java"));
    assert_eq!((project.read(GREETER), project.read(MAIN)), (greeter, main));
    assert_eq!(project.read(yml), "main: dev.sample.Greeter\n");
}

#[test]
fn files_are_renamed_from_the_tree() {
    let project = TempProject::new("renamefile");
    let mut w = window(&project.0, &[MAIN]);
    for (file, new, there) in [("Greeter.java", "Host", "src/main/java/dev/sample/Host.java"), ("build.gradle", "b", "b.gradle")] {
        w.get_by_label(file).click_secondary();
        w.run_steps(4);
        w.get_by_label("Rename").click();
        w.run_steps(4);
        type_text(&mut w, new);
        press(&mut w, Modifiers::NONE, Key::Enter);
        wait_for(&mut w, "the new file", |_| project.0.join(there).is_file());
        w.run_steps(3);
        assert!(w.state().rename.is_none());
    }
    assert!(project.read(MAIN).contains("new Host("));
}

#[test]
fn an_ai_can_rename() {
    let project = TempProject::new("renameai");
    let mut w = window(&project.0, &[GREETER]);
    let ask = |new: &str| json!({"path": GREETER, "line": 21, "name": "greetAll", "new_name": new});
    command(&mut w, "code.rename", ask("toString")).unwrap();
    wait_for(&mut w, "the answer", |w| w.state().rename_result.is_some());
    assert_eq!(command(&mut w, "code.rename_result", json!({})).unwrap()["done"], false);
    assert!(w.state().rename.is_none(), "no window stays open");
    command(&mut w, "code.rename", ask("welcome")).unwrap();
    wait_for(&mut w, "the answer", |w| w.state().rename_result.is_some());
    let result = command(&mut w, "code.rename_result", json!({})).unwrap();
    assert_eq!(result["text"], "Renamed greetAll to welcome: 2 places in 2 files");
    assert!(project.read(MAIN).contains(".welcome();"));
}

/// Renames things in a copy of a real project, one after the other:
///
///     FEATHERITE_PROJECT=... FEATHERITE_RENAME="src/A.java|class A|B;..." \
///     cargo test --release -p featherite renames_in_a_real -- --ignored --nocapture
#[test]
#[ignore = "needs a copy of a project in FEATHERITE_PROJECT, and FEATHERITE_RENAME"]
fn renames_in_a_real_project() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let root = PathBuf::from(var("FEATHERITE_PROJECT"));
    for rename in var("FEATHERITE_RENAME").split(';') {
        let [file, after, new] = rename.split('|').collect::<Vec<_>>()[..] else { panic!("{rename}") };
        let app = App::new(root.clone(), &[root.join(file)], Libraries::find(&root, None));
        let mut w = Harness::builder()
            .with_context_setup(theme::apply)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app);
        wait_for(&mut w, "the engine", |w| w.state().has_message());
        w.state_mut().put_cursor_after(after);
        w.state_mut().start_rename();
        let start = std::time::Instant::now();
        let dialog = w.state_mut().rename.as_mut().unwrap();
        (dialog.name, dialog.by_ai) = (new.to_owned(), true);
        w.state_mut().run_rename();
        while w.state().rename_result.is_none() {
            w.step();
        }
        println!("{:?} in {:?}", w.state().rename_result.as_ref().unwrap(), start.elapsed());
    }
}

/// Moves the mouse onto text that follows `text`, and lets it rest there.
fn rest_after(w: &mut Harness<'_, App>, text: &str) {
    w.state_mut().put_cursor_after(text);
    w.run_steps(3);
    let at = w.state().active_caret().unwrap().center() + eframe::egui::vec2(3.0, 0.0);
    w.hover_at(at);
    w.run_steps(40);
}

#[test]
fn the_mouse_explains_names() {
    let project = TempProject::new("hint");
    let mut w = window(&project.0, &[MAIN]);
    rest_after(&mut w, ".greet");
    wait_for(&mut w, "the hint", |w| w.query_by_label_contains("Greeter.greetAll").is_some());
    w.hover_at(eframe::egui::pos2(200.0, 500.0));
    w.run_steps(5);
    rest_after(&mut w, "new Gree");
    wait_for(&mut w, "the description", |w| w.query_by_label_contains("Greets everyone on a guest list").is_some());
    w.run_steps(10);
    w.snapshot("hint");
    w.hover_at(eframe::egui::pos2(200.0, 500.0));
    w.run_steps(5);
    assert!(w.query_by_label_contains("Greeter.greetAll").is_none());
    w.state_mut().settings.hints = false;
    rest_after(&mut w, ".greet");
    w.run_steps(40);
    assert!(w.query_by_label_contains("Greeter.greetAll").is_none());
}

#[test]
fn problems_can_be_fixed_where_the_mouse_is() {
    let project = TempProject::new("hintfix");
    fs::write(project.0.join(MAIN), "package dev.sample;\n\nimport java.util.Map;\n\npublic class Main {\n}\n").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    rest_after(&mut w, "import java.util.M");
    wait_for(&mut w, "the fix", |w| w.query_by_label("Remove the import").is_some());
    w.snapshot("hint_problem");
    w.get_by_label("Remove the import").click();
    w.run_steps(4);
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert!(!project.read(MAIN).contains("import"), "{}", project.read(MAIN));
}

#[test]
fn shift_twice_finds_files_and_actions() {
    let project = TempProject::new("twice");
    let mut w = window(&project.0, &[GREETER]);
    let shift = |w: &mut Harness<'_, App>| {
        // Together, as the clock of the tests jumps with every event.
        let key = |pressed| Event::Key { key: Key::ShiftLeft, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        w.input_mut().events.extend([key(true), key(false)]);
        w.run_steps(1);
    };
    shift(&mut w);
    type_text(&mut w, "A");
    shift(&mut w);
    assert!(w.state().palette.is_none(), "that was a capital letter");
    w.run_steps(60);
    shift(&mut w);
    shift(&mut w);
    assert!(w.state().palette.is_some());
    type_text(&mut w, "main");
    wait_for(&mut w, "the file", |w| w.query_all_by_label("Main.java").count() > 1);
    w.snapshot("palette");
    for _ in 0..4 {
        press(&mut w, Modifiers::NONE, Key::Backspace);
    }
    type_text(&mut w, ">settings");
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(2);
    assert!(w.query_by_label("Search settings").is_some());
}

#[test]
fn tabs_can_be_moved_and_have_a_menu() {
    let project = TempProject::new("tabs");
    let mut w = window(&project.0, &[MAIN, GREETER, "build.gradle"]);
    let place = |w: &Harness<'_, App>, name: &str| w.get_by_label(name).rect().center();
    let (from, to) = (place(&w, "build.gradle tab"), place(&w, "Main.java tab"));
    drag(&mut w, &[(from.x, from.y), (to.x + 60.0, to.y), (to.x - 30.0, to.y)], 3);
    hold(&mut w, (to.x - 30.0, to.y), false);
    w.run_steps(2);
    assert!(place(&w, "build.gradle tab").x < place(&w, "Main.java tab").x);
    assert_eq!(w.state().active_title().as_deref(), Some("build.gradle"));
    w.get_by_label("Greeter.java tab").click_secondary();
    w.run_steps(4);
    w.snapshot("tab_menu");
    w.get_by_label("Close others").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("Greeter.java"));
    assert!(w.query_by_label("Main.java tab").is_none());
}

#[test]
fn messages_appear_in_the_corner_and_can_undo() {
    let project = TempProject::new("notice");
    let mut w = window(&project.0, &[GREETER]);
    let ask = json!({"path": GREETER, "line": 21, "name": "greetAll", "new_name": "welcome"});
    command(&mut w, "code.rename", ask).unwrap();
    wait_for(&mut w, "the message", |w| w.query_by_label("Undo").is_some());
    w.get_by_label("Undo").click();
    w.run_steps(4);
    assert!(project.read(MAIN).contains(".greetAll()"));
    w.hover_at(eframe::egui::pos2(200.0, 400.0));
    for _ in 0..40 {
        w.run_steps(20);
    }
    assert!(w.query_by_label_contains("is called").is_none(), "it goes away by itself");
}

#[test]
fn pictures_open_in_a_tab() {
    let project = TempProject::new("picture");
    fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/art/icon.png"), project.0.join("icon.png")).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("icon.png").click();
    w.run_steps(4);
    assert_eq!(w.state().active_title().as_deref(), Some("icon.png"));
    assert!(w.query_by_label("Picture").is_some());
    w.snapshot("picture");
    w.get_by_label("Larger").click();
    w.run_steps(3);
    assert!(w.query_by_label("300 %").is_some() || w.query_by_label("150 %").is_some());
    press(&mut w, Modifiers::COMMAND, Key::S);
    press(&mut w, Modifiers::COMMAND, Key::F);
    type_text(&mut w, "x");
    assert!(!w.state().has_unsaved());
    let same = fs::read(project.0.join("icon.png")).unwrap();
    assert_eq!(same, include_bytes!("../../../assets/art/icon.png"), "it is never written");
}

#[test]
fn a_jar_is_explained_in_the_middle() {
    let project = TempProject::new("jar");
    fs::write(project.0.join("library.jar"), b"PK\x03\x04\x00").unwrap();
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("library.jar").click();
    w.run_steps(4);
    assert!(w.query_by_label("library.jar can't be opened").is_some());
    w.snapshot("refused");
    w.get_by_label("OK").click();
    w.run_steps(3);
    assert!(w.query_by_label("library.jar can't be opened").is_none());
    assert_eq!(w.state().active_title().as_deref(), Some("Greeter.java"));
    let answer = command(&mut w, "file.open", json!({"path": "library.jar"})).unwrap_err();
    assert!(answer.contains("archive"), "{answer}");
}

#[test]
fn a_jump_ends_in_the_middle_of_the_window() {
    let project = TempProject::new("jump");
    let body: String = (1..=150).map(|i| format!("    void m{i}() {{\n    }}\n")).collect();
    let calls = "    void start() {\n        m100();\n        m2();\n    }\n";
    let file = "src/main/java/dev/sample/Long.java";
    fs::write(project.0.join(file), format!("class Long {{\n{calls}{body}}}\n")).unwrap();
    let mut w = window(&project.0, &[file]);
    for (call, name) in [("        m10", "m100"), ("        m", "m100")] {
        w.state_mut().put_cursor_after(call);
        w.run_steps(20);
        press(&mut w, Modifiers::COMMAND, Key::B);
        wait_for(&mut w, "the method", |w| w.state().active_line().is_some_and(|l| l == format!("    void {name}() {{")));
        w.run_steps(4);
        let y = w.state().active_caret().unwrap().center().y;
        assert!((280.0..450.0).contains(&y), "{name} is at {y} of 700");
    }
    // A place at the top of a file can't be in the middle.
    press(&mut w, Modifiers::ALT, Key::ArrowLeft);
    w.run_steps(4);
    assert!(w.state().active_caret().unwrap().center().y < 300.0);
}

#[test]
fn projects_are_switched_in_this_window() {
    let project = TempProject::new("switch");
    let mut w = window(&project.0, &[MAIN]);
    w.get_by_label("Project: greeter").click();
    w.run_steps(6);
    w.hover_at(w.get_by_label("Switch to Homes").rect().center());
    w.run_steps(4);
    w.snapshot("project_menu");
    w.state_mut().settings.auto_save = true;
    command(&mut w, "editor.insert", json!({"line": 1, "text": "// kept"})).ok();
    w.get_by_label("Switch to Homes").click();
    w.run_steps(3);
    assert_eq!(w.state().switch_to.as_deref(), Some(Path::new("/home/you/plugins/Homes")));
    assert!(!w.state().has_unsaved(), "saved before leaving");
}

#[test]
fn unsaved_files_are_asked_about_before_switching() {
    let project = TempProject::new("switchask");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().settings.auto_save = false;
    type_text(&mut w, "// new");
    w.get_by_label("Project: greeter").click();
    w.run_steps(6);
    w.get_by_label("Switch to Warps").click();
    w.run_steps(4);
    assert!(w.state().switch_to.is_none());
    w.get_by_label("Save").click();
    w.run_steps(4);
    assert!(w.state().switch_to.is_some() && project.read(MAIN).starts_with("// new"));
}

#[test]
fn a_new_project_starts_from_the_project_menu() {
    let project = TempProject::new("newfrommenu");
    let mut w = window(&project.0, &[MAIN]);
    w.get_by_label("Project: greeter").click();
    w.run_steps(6);
    w.get_by_label("New project").click();
    w.run_steps(4);
    assert!(w.query_by_label("Create project").is_some());
    w.get_by_label("Spring Boot").click();
    w.run_steps(3);
    w.snapshot("new_project");
    w.get_by_role_and_label(eframe::egui::Role::Switch, "HTML pages").click();
    w.run_steps(3);
    w.get_by_label("Cancel").click();
    w.run_steps(3);
    assert!(w.query_by_label("Create project").is_none());
}

#[test]
fn branches_are_created_and_switched() {
    let project = TempProject::new("branches");
    commit_all(&project);
    let mut w = window(&project.0, &[MAIN]);
    let ctx = w.ctx.clone();
    w.state_mut().use_git(&ctx);
    wait_for(&mut w, "the branch", |w| w.query_by_label("Git branch: main").is_some());
    let old = project.read(MAIN);
    w.get_by_label("Git branch: main").click();
    w.run_steps(5);
    w.get_by_label("Git: New branch").click();
    w.run_steps(4);
    type_text(&mut w, "feature/big warps");
    press(&mut w, Modifiers::NONE, Key::Enter);
    wait_for(&mut w, "the new branch", |w| w.query_by_label("Git branch: feature/big-warps").is_some());
    w.state_mut().put_cursor_after("public class Main {");
    type_text(&mut w, " // new");
    press(&mut w, Modifiers::COMMAND, Key::S);
    for args in [&["add", "."][..], &["commit", "-qm", "Second"]] {
        assert!(std::process::Command::new("git").args(args).current_dir(&project.0).status().unwrap().success());
    }
    w.get_by_label("Git branch: feature/big-warps").click();
    w.run_steps(5);
    w.snapshot("branches");
    w.get_by_label("Git: main").click();
    wait_for(&mut w, "the old branch", |w| w.query_by_label("Git branch: main").is_some());
    w.run_steps(3);
    assert_eq!(project.read(MAIN), old);
    w.state_mut().put_cursor_after("public class Main {");
    assert_eq!(w.state().active_line().as_deref(), Some("public class Main {"), "the open file changed too");
}

#[test]
fn gradle_output_has_colours() {
    let project = TempProject::new("colours");
    let mut w = window(&project.0, &[GREETER]);
    let script = "echo '> Task :compileJava'; echo '> Task :processResources UP-TO-DATE'; echo 'src/A.java:3: warning: [removal] old() is old'; echo 'MainTest > greets() PASSED'; echo; echo 'BUILD SUCCESSFUL in 2s'; echo '4 actionable tasks: 3 executed, 1 up-to-date'";
    w.state_mut().runner.as_mut().unwrap().run_script("build", script);
    w.state_mut().show_panel(crate::dock::Dock::Console);
    wait_for(&mut w, "the end", |w| w.query_by_label("build finished").is_some());
    w.run_steps(3);
    w.snapshot("gradle_colours");
}

#[test]
fn typing_goes_on_after_a_dialog() {
    let project = TempProject::new("focus");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after("public class Ma");
    for (modifiers, key) in [(Modifiers::SHIFT, Key::F6), (Modifiers::COMMAND | Modifiers::ALT, Key::S), (Modifiers::COMMAND, Key::P), (Modifiers::ALT, Key::Insert)] {
        press(&mut w, modifiers, key);
        w.run_steps(3);
        press(&mut w, Modifiers::NONE, Key::Escape);
        w.run_steps(3);
        type_text(&mut w, "x");
    }
    assert_eq!(w.state().active_line().as_deref(), Some("public class Maxxxxin {"));
}

#[test]
fn minecraft_data_and_bytes_can_be_read() {
    let project = TempProject::new("nbt");
    // {Data: {LevelName: "Hill", Time: 24000L}}
    let data = b"\x0a\0\0\x0a\0\x04Data\x08\0\x09LevelName\0\x04Hill\x04\0\x04Time\0\0\0\0\0\0\x5d\xc0\0\0";
    fs::write(project.0.join("level.dat"), data).unwrap();
    fs::write(project.0.join("x.bin"), [1, 2, 0, 200]).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    w.get_by_label("level.dat").click();
    w.run_steps(4);
    assert!(w.query_by_label_contains("Minecraft data").is_some());
    w.state_mut().put_cursor_after("LevelName: ");
    assert_eq!(w.state().active_line().as_deref(), Some("    LevelName: \"Hill\","));
    type_text(&mut w, "x");
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert_eq!(fs::read(project.0.join("level.dat")).unwrap(), data, "it is never written");
    w.snapshot("minecraft_data");
    w.get_by_label("x.bin").click();
    w.run_steps(4);
    w.get_by_label("Show the bytes").click();
    w.run_steps(4);
    assert!(w.state().active_line().unwrap().starts_with("00000000  01 02 00 c8"));
}

#[test]
fn class_files_of_the_project_are_decompiled() {
    let project = TempProject::new("classfile");
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../featherite-decompile/tests/fixtures/classes/fixture/Shop.class");
    let to = project.0.join("out/fixture");
    fs::create_dir_all(&to).unwrap();
    fs::copy(from, to.join("Shop.class")).unwrap();
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().open(&project.0.join("out/fixture/Shop.class"));
    wait_for(&mut w, "the class", |w| w.state().active_title().as_deref() == Some("Shop.java"));
}

/// Prints what the mouse would show in a real project, after loading it:
///
///     FEATHERITE_PROJECT=... FEATHERITE_FILE=... FEATHERITE_NAME="Player p|p.getNam" \
///     cargo test -p featherite explains_real -- --ignored --nocapture
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_FILE and FEATHERITE_NAME"]
fn explains_real_libraries() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let root = PathBuf::from(var("FEATHERITE_PROJECT"));
    let libraries = Libraries::find(&root, None);
    let app = App::new(root.clone(), &[root.join(var("FEATHERITE_FILE"))], libraries);
    let mut w = Harness::builder()
        .with_size([1280.0, 800.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    for text in var("FEATHERITE_NAME").split('|') {
        rest_after(&mut w, text);
        wait_for(&mut w, "the hint", |w| w.state().hint_info().is_some());
        let info = w.state().hint_info().unwrap();
        println!("== {text}\n{}\n{}\n[{}]", info.declaration, info.about.as_deref().unwrap_or("no description"), info.from);
        w.run_steps(5);
        if let Ok(picture) = std::env::var("FEATHERITE_PICTURE") {
            w.render().unwrap().save(picture).unwrap();
        }
        w.hover_at(eframe::egui::pos2(200.0, 700.0));
        w.run_steps(5);
    }
}

/// How long one frame takes while somebody works in a large file:
///
///     FEATHERITE_PROJECT=... FEATHERITE_FILE=... \
///     cargo test --release -p featherite frame_times -- --ignored --nocapture
#[test]
#[ignore = "needs FEATHERITE_PROJECT and FEATHERITE_FILE"]
fn frame_times() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set"));
    let root = PathBuf::from(var("FEATHERITE_PROJECT"));
    let libraries = Libraries::find(&root, None);
    let app = App::new(root.clone(), &[root.join(var("FEATHERITE_FILE"))], libraries);
    let mut w = Harness::builder()
        .with_size([2560.0, 1400.0])
        .with_context_setup(theme::apply)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message() && w.state().active_is_checked());
    let mut measure = |name: &str, event: &dyn Fn(usize) -> Option<Event>| {
        const FRAMES: usize = 200;
        // In hundredths of a second, for all threads.
        let cpu = || {
            let stat = fs::read_to_string("/proc/self/stat").unwrap();
            let fields: Vec<u64> = stat.rsplit(')').next().unwrap().split_whitespace().skip(11).take(2).map(|n| n.parse().unwrap()).collect();
            fields[0] + fields[1]
        };
        let before = cpu();
        let mut times: Vec<u128> = (0..FRAMES)
            .map(|i| {
                w.input_mut().events.extend(event(i));
                let start = std::time::Instant::now();
                w.step();
                let time = start.elapsed().as_micros();
                // Nobody types faster than this.
                std::thread::sleep(std::time::Duration::from_millis(15));
                time
            })
            .collect();
        // The background still works on what was typed.
        std::thread::sleep(std::time::Duration::from_millis(600));
        times.sort_unstable();
        let all = (cpu() - before) * 10;
        println!("{name}: {} us usually, {} us at the slowest 5 %, {all} ms of cpu in all", times[FRAMES / 2], times[FRAMES * 95 / 100]);
    };
    let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    measure("nothing", &|_| None);
    measure("moving the mouse", &|i| Some(Event::PointerMoved(eframe::egui::pos2(600.0 + i as f32, 400.0))));
    measure("moving the cursor", &|_| Some(key(Key::ArrowDown)));
    measure("scrolling", &|_| Some(key(Key::PageDown)));
    measure("typing", &|i| Some(Event::Text(if i % 9 == 8 { " ".into() } else { "a".into() })));
}

#[test]
fn code_is_formatted_and_imports_are_tidied() {
    let project = TempProject::new("format");
    fs::write(project.0.join(MAIN), "package dev.sample;\n\nimport java.util.List;\nimport java.util.Map;\n\npublic class Main{\nList<String>  a;\n}\n").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    press(&mut w, Modifiers::COMMAND | Modifiers::ALT, Key::O);
    press(&mut w, Modifiers::COMMAND | Modifiers::ALT, Key::L);
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert_eq!(project.read(MAIN), "package dev.sample;\n\nimport java.util.List;\n\npublic class Main {\n    List<String> a;\n}\n");
}

#[test]
fn problems_are_visited_and_fixed_with_the_keyboard() {
    let project = TempProject::new("altenter");
    fs::write(project.0.join(MAIN), "package dev.sample;\n\nimport java.util.Map;\n\npublic class Main {\n}\n").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    press(&mut w, Modifiers::NONE, Key::F2);
    assert_eq!(w.state().active_line().as_deref(), Some("import java.util.Map;"));
    press(&mut w, Modifiers::ALT, Key::Enter);
    w.run_steps(2);
    w.snapshot("quick_fix");
    press(&mut w, Modifiers::NONE, Key::Enter);
    press(&mut w, Modifiers::COMMAND, Key::S);
    assert!(!project.read(MAIN).contains("import"));
}

#[test]
fn parameters_are_shown_while_a_call_is_written() {
    let project = TempProject::new("parameters");
    let source = "package dev.sample;\n\npublic class Main {\n    void put(String name, int count) { }\n\n    void put(String name) { }\n\n    void f() {\n        \n    }\n}\n";
    fs::write(project.0.join(MAIN), source).unwrap();
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after("void f() {\n        ");
    type_text(&mut w, "put(");
    wait_for(&mut w, "the parameters", |w| w.query_by_label("String name, int count").is_some());
    type_text(&mut w, "\"a\", ");
    w.run_steps(5);
    w.snapshot("parameters");
    press(&mut w, Modifiers::NONE, Key::Escape);
    w.run_steps(3);
    assert!(w.query_by_label("String name, int count").is_none());
}

#[test]
fn the_finder_knows_names_and_lines() {
    let project = TempProject::new("structure");
    let mut w = window(&project.0, &[GREETER]);
    press(&mut w, Modifiers::COMMAND, Key::F12);
    w.run_steps(3);
    w.snapshot("structure");
    type_text(&mut w, "greetA");
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(3);
    assert_eq!(w.state().active_line().as_deref(), Some("    public void greetAll() {"));
    press(&mut w, Modifiers::COMMAND, Key::G);
    type_text(&mut w, "3");
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(3);
    assert_eq!(w.state().active_line().as_deref(), Some("import java.util.List;"));
}

#[test]
fn the_mouse_goes_back_and_forward() {
    let project = TempProject::new("history");
    let mut w = window(&project.0, &[MAIN]);
    let title = |w: &Harness<'_, App>| w.state().active_title().unwrap();
    let side = |w: &mut Harness<'_, App>, button| {
        for pressed in [true, false] {
            let pos = eframe::egui::pos2(700.0, 500.0);
            w.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
            w.run_steps(2);
        }
    };
    let (back, forward) = (eframe::egui::PointerButton::Extra1, eframe::egui::PointerButton::Extra2);
    w.state_mut().put_cursor_after(".greet");
    w.run_steps(2);
    press(&mut w, Modifiers::COMMAND, Key::B);
    wait_for(&mut w, "the method", |w| title(w) == "Greeter.java");
    w.run_steps(2);
    w.get_by_label("build.gradle").click();
    w.run_steps(3);
    assert_eq!(title(&w), "build.gradle");
    side(&mut w, back);
    assert_eq!(title(&w), "Greeter.java");
    assert_eq!(w.state().active_line().as_deref(), Some("    public void greetAll() {"));
    side(&mut w, back);
    assert_eq!(title(&w), "Main.java");
    side(&mut w, back);
    assert_eq!(title(&w), "Main.java", "that was the first place");
    side(&mut w, forward);
    assert_eq!(title(&w), "Greeter.java");
    press(&mut w, Modifiers::ALT, Key::ArrowRight);
    assert_eq!(title(&w), "build.gradle");
    side(&mut w, back);
    w.get_by_label("Main.java").click();
    w.run_steps(3);
    side(&mut w, forward);
    assert_eq!(title(&w), "Main.java", "a new step forgets what was ahead");
}

#[test]
fn unused_imports_are_grey() {
    let project = TempProject::new("greyimport");
    fs::write(project.0.join(MAIN), "package dev.sample;\n\nimport java.util.List;\nimport java.util.Map;\n\npublic class Main {\n    List<String> names;\n}\n").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    w.run_steps(3);
    w.snapshot("unused_import");
}

#[cfg(unix)]
#[test]
fn maven_projects_are_loaded_and_run() {
    let project = TempProject::new("maven");
    fs::remove_file(project.0.join("build.gradle")).unwrap();
    fs::write(project.0.join("pom.xml"), "<project></project>\n").unwrap();
    // Stands in for Maven.
    let error = project.0.join(MAIN);
    let script = format!("#!/bin/sh\ncase \"$*\" in *package*) echo '[ERROR] {}:[7,9] cannot find symbol'; echo 'BUILD FAILURE'; exit 1;; esac\necho '[INFO] Dependencies classpath:'\necho /none.jar\n", error.display());
    fs::write(project.0.join("mvnw"), script).unwrap();
    let libraries = Libraries::find(&project.0, None);
    assert!(libraries.needs_gradle);
    let app = App::new(project.0.clone(), &[project.0.join(GREETER)], libraries);
    let mut w = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    w.get_by_label("Maven").click();
    w.run_steps(3);
    w.snapshot("maven");
    w.get_by_label("Load Maven project").click();
    wait_for(&mut w, "the libraries", |w| w.query_by_label("Load Maven project").is_none() && w.query_by_label_contains("reading the project").is_none());
    command(&mut w, "run.gradle", json!({"tasks": ["package"]})).unwrap();
    wait_for(&mut w, "the error", |w| w.query_by_label("Main.java:7").is_some());
}

#[test]
fn files_are_copied_in_the_tree() {
    let project = TempProject::new("treecopy");
    let mut w = window(&project.0, &[GREETER]);
    let choose = |w: &mut Harness<'_, App>, file: &str, entry: &str| {
        w.get_by_label(file).click_secondary();
        w.run_steps(4);
        if entry == "Duplicate" {
            w.snapshot("tree_menu");
        }
        w.get_by_label(entry).click();
        w.run_steps(4);
    };
    wait_for(&mut w, "the program", |w| w.state().runner.as_ref().is_some_and(|r| !r.configs.is_empty()));
    choose(&mut w, "Main.java", "Duplicate");
    let copy = project.read("src/main/java/dev/sample/Main2.java");
    assert!(copy.contains("class Main2"), "{copy}");
    assert_eq!(w.state().active_title().as_deref(), Some("Main2.java"));
    choose(&mut w, "build.gradle", "Copy");
    choose(&mut w, "java/dev/sample", "Paste");
    assert_eq!(project.read("src/main/java/dev/sample/build.gradle"), project.read("build.gradle"));
    choose(&mut w, "greeter", "Collapse all");
    assert!(w.query_by_label("java/dev/sample").is_none());
    choose(&mut w, "greeter", "Expand all");
    assert!(w.query_by_label("java/dev/sample").is_some());
}

#[cfg(unix)]
#[test]
fn folders_open_in_the_terminal() {
    let project = TempProject::new("treeterminal");
    let mut w = window(&project.0, &[MAIN]);
    w.get_by_label("java/dev/sample").click_secondary();
    w.run_steps(4);
    w.get_by_label("Open in terminal").click();
    w.run_steps(4);
    w.state_mut().terminal.as_mut().unwrap().send(b"pwd\n");
    wait_for(&mut w, "the folder", |w| {
        let text = w.state().terminal.as_ref().unwrap().text();
        // Prompts can be in front. The command itself ends with a quote.
        text.lines().any(|l| l.ends_with("/java/dev/sample"))
    });
}

#[test]
fn classes_with_the_same_name_can_be_told_apart() {
    let project = TempProject::new("twins");
    for (package, kind) in [("billing", "class"), ("storage", "interface"), ("storage.old", "enum")] {
        let folder = project.0.join("src/main/java").join(package.replace('.', "/"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Account.java"), format!("package {package};\n\npublic {kind} Account {{\n}}\n")).unwrap();
    }
    fs::write(project.0.join("src/main/java/billing/Bill.java"), "package billing;\n\nimport storage.Account;\n\npublic class Bill {\n}\n").unwrap();
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after(".greetAll();");
    press(&mut w, Modifiers::NONE, Key::Enter);
    type_text(&mut w, "Acc");
    wait_for(&mut w, "suggestions", |w| w.query_all_by_label("Account").count() == 3);
    w.snapshot("completion_twins");
    press(&mut w, Modifiers::NONE, Key::Enter);
    w.run_steps(2);
    assert!(w.state().active_text().contains("import storage.Account;"), "the one that the project uses comes first");
    type_text(&mut w, " a; Accou");
    wait_for(&mut w, "suggestions", |w| w.query_all_by_label("Account").count() == 3);
    press(&mut w, Modifiers::NONE, Key::ArrowDown);
    press(&mut w, Modifiers::NONE, Key::Enter);
    assert!(w.state().active_line().unwrap().contains("a; billing.Account"), "{:?}", w.state().active_line());
}

#[test]
fn a_problem_shows_where_it_comes_from() {
    let project = TempProject::new("why");
    let code = "package dev.sample;\n\npublic class Main {\n    void run() {\n        String name = null;\n        // Goes wrong.\n        name.trim();\n    }\n}\n";
    fs::write(project.0.join(MAIN), code).unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    rest_after(&mut w, "name.tr");
    wait_for(&mut w, "the fix", |w| w.query_by_label("Only do this if name is not null").is_some());
    w.snapshot("hint_reason");
    w.hover_at(eframe::egui::pos2(200.0, 500.0));
    w.run_steps(5);
    w.get_by_label("1 warning").click();
    w.run_steps(3);
    w.snapshot("inspection_reason");
    w.get_by_label("Only do this if name is not null").click();
    w.run_steps(3);
    assert!(w.state().active_text().contains("        if (name != null) {\n            name.trim();\n        }\n"));
}

#[test]
fn comments_of_library_classes_are_easy_to_read() {
    let mut w = window(&fixture(), &[GREETER]);
    let source = "package java.util;\n\n/**\n * Keeps values by their <b>keys</b>. <p>A key like {@code \"name\"} exists once, see {@link java.util.Map#get(Object) get}.\n * @param <K> the type of keys\n * @param <V> the type of values, which\n *   can be null\n * @since 1.2\n */\npublic interface Map<K, V> {\n    /**\n     * Finds a value.\n     * @param key the key\n     * @return the value, or {@code null} if there is none\n     * @throws ClassCastException if the key does not fit\n     */\n    V get(Object key); // plain\n}\n";
    let comments = featherite_java::javadoc::tidy(source);
    let text = comments.text.clone();
    let note = "Decompiled from a library. Comments and some names are lost.".to_owned();
    let class = crate::document::LibraryClass { name: "java/util/Map".into(), note, rewritten: true, comments, can_install: false };
    w.state_mut().docs.push(crate::document::Document::library_class(class, &text));
    w.state_mut().active = 1;
    w.run_steps(4);
    w.snapshot("library_comments");
}

#[test]
fn an_ai_can_use_every_action() {
    use crate::keys;
    let project = TempProject::new("actions");
    let mut w = window(&project.0, &[MAIN, GREETER]);
    w.run_steps(3);
    let list = command(&mut w, "action.list", json!({})).unwrap();
    assert_eq!(list["actions"].as_array().unwrap().len(), keys::all().count());
    for (item, _, _) in keys::all() {
        let name = keys::id(*item);
        let (id, others) = match commands::risk_of(*item) {
            commands::Risk::Read => ("action.show", ["action.edit", "action.run"]),
            commands::Risk::Edit => ("action.edit", ["action.show", "action.run"]),
            commands::Risk::Run => ("action.run", ["action.show", "action.edit"]),
        };
        for other in others {
            let refused = commands::run(w.state_mut(), other, json!({"name": name})).unwrap_err();
            assert!(refused.contains(id), "{refused}");
        }
        // These start programs, or ask the desktop for a folder.
        if id != "action.run" && name != "OpenProject" {
            command(&mut w, id, json!({"name": name})).unwrap();
        }
    }
}

#[test]
fn an_ai_can_arrange_files_and_settings() {
    let project = TempProject::new("aifiles");
    let mut w = window(&project.0, &[MAIN]);
    let folder = "src/main/java/dev/other";
    command(&mut w, "file.create_folder", json!({"path": folder})).unwrap();
    let made = command(&mut w, "file.copy", json!({"path": GREETER, "folder": folder})).unwrap();
    assert_eq!(made["created"], format!("{folder}/Greeter.java"));
    assert!(project.read(&format!("{folder}/Greeter.java")).contains("package dev.other;"));
    command(&mut w, "file.rename", json!({"path": "build.gradle", "new_name": "old.gradle"})).unwrap();
    assert!(project.0.join("old.gradle").is_file());
    for (path, reason) in [(".", "project itself"), ("..", "outside"), ("nope", "Can't open")] {
        for id in ["file.trash", "file.rename"] {
            let args = if id == "file.trash" { json!({"path": path}) } else { json!({"path": path, "new_name": "x"}) };
            let refused = command(&mut w, id, args).unwrap_err();
            assert!(refused.contains(reason), "{refused}");
        }
    }
    fs::create_dir_all(project.0.join(".git")).unwrap();
    assert!(command(&mut w, "file.trash", json!({"path": ".git"})).unwrap_err().contains("Git"));

    let structure = command(&mut w, "code.structure", json!({"path": GREETER})).unwrap();
    assert!(structure["structure"].as_array().unwrap().iter().any(|s| s["name"].as_str().unwrap().starts_with("greetAll")));
    let new = command(&mut w, "settings.change", json!({"name": "code_size", "value": "900"})).unwrap();
    assert_eq!(new["code_size"], 40.0, "nothing unusable");
    assert!(command(&mut w, "settings.change", json!({"name": "code_size", "value": "big"})).is_err());
    assert!(command(&mut w, "settings.change", json!({"name": "nope", "value": "1"})).is_err());
    command(&mut w, "view.show", json!({"panel": "problems"})).unwrap();
    assert!(w.query_by_label("Run a build to see compiler errors here.").is_some());
}

#[test]
fn an_ai_can_not_give_itself_more_rights() {
    let project = TempProject::new("rights");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().access = Access::Edit;
    w.run_steps(2);
    let mut ai = |id: &str, args: Value| commands::run_for_ai(w.state_mut(), id, args);
    assert!(ai("settings.change", json!({"name": "ai_access", "value": "\"Run\""})).unwrap_err().contains("Only the user"));
    for name in ["shell", "jdk"] {
        assert!(ai("settings.change", json!({"name": name, "value": "\"/tmp/x\""})).unwrap_err().contains("AI can edit"));
    }
    assert!(ai("action.edit", json!({"name": "Run"})).is_err());
    assert!(ai("action.run", json!({"name": "Run"})).is_err());
    assert_eq!(ai("ai.ask_access", json!({"level": "run", "reason": "To test it"})).unwrap()["allowed"], false);
    assert_eq!(w.state().access, Access::Edit, "asking changes nothing");
}

#[test]
fn a_right_click_asks_the_ai() {
    let project = TempProject::new("rightclick");
    let mut w = window(&project.0, &[GREETER]);
    w.state_mut().put_cursor_after("limit(MAX");
    w.run_steps(3);
    // Keeps the cursor, as the click is somewhere in the same method.
    let caret = w.state().docs[0].caret.unwrap();
    for pressed in [true, false] {
        w.event(Event::PointerMoved(caret.center()));
        w.event(Event::PointerButton { pos: caret.center(), button: eframe::egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        w.run_steps(2);
    }
    w.get_all_by_label_contains("Ask AI").last().unwrap().click();
    w.run_steps(4);
    w.snapshot("ask_ai_menu");
    w.get_by_label("Ask something").click();
    w.run_steps(4);
    let assistant = &w.state().assistant;
    assert!(assistant.open);
    assert_eq!(assistant.attached(), [format!("{GREETER}, lines 21 to 26")]);
    assert!(assistant.attached_text().unwrap().starts_with("public void greetAll() {"));

    w.get_by_label("build.gradle").click_secondary();
    w.run_steps(4);
    w.get_all_by_label("Ask AI").last().unwrap().click();
    w.run_steps(4);
    assert_eq!(w.state().assistant.attached().last().unwrap(), "build.gradle");
    w.snapshot("assistant_attached");
    w.get_by_label("Leave out build.gradle").click();
    w.run_steps(3);
    assert_eq!(w.state().assistant.attached().len(), 1);
}

#[test]
fn the_user_allows_what_an_ai_asks_for() {
    let project = TempProject::new("allow");
    let mut w = window(&project.0, &[MAIN]);
    command(&mut w, "ai.ask_access", json!({"level": "edit", "reason": "To add the missing semicolon"})).unwrap();
    w.run_steps(3);
    w.snapshot("assistant_permission");
    assert_eq!(w.state().access, Access::Look);
    w.get_by_label("Not now").click();
    w.run_steps(3);
    assert!(w.query_by_label("Allow").is_none());
    assert_eq!(w.state().access, Access::Look);
}

#[test]
fn model_and_rights_change_in_the_chat() {
    let project = TempProject::new("model");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().assistant.open = true;
    w.run_steps(3);
    w.get_by_label("Model: Usual model").click();
    w.run_steps(4);
    w.snapshot("assistant_models");
    w.get_by_label("Opus").click();
    w.run_steps(4);
    w.get_by_label("Model: Opus").click();
    w.run_steps(4);
    w.get_by_label("High").click();
    w.run_steps(4);
    assert!(w.query_by_label("Model: Opus, high").is_some());
    let settings = &w.state().settings;
    assert_eq!((settings.ai_model.as_deref(), settings.ai_effort.as_deref()), (Some("opus"), Some("high")));
    w.get_by_label("AI can look").click();
    w.run_steps(4);
    w.get_by_label("AI can edit").click();
    w.run_steps(4);
    assert_eq!(w.state().access, Access::Edit);
}

/// Talks to the real Claude with the account of whoever runs this. The
/// program in FEATHERITE_PROGRAM connects it to this window.
#[cfg(unix)]
#[test]
#[ignore = "needs Claude Code, and FEATHERITE_PROGRAM"]
fn a_real_ai_uses_the_ide() {
    let project = TempProject::new("realai");
    let mut w = window(&project.0, &[GREETER]);
    let ctx = w.ctx.clone();
    w.state_mut().accept_ai(&ctx);
    w.state_mut().settings.ai_model = Some("haiku".into());
    wait_for(&mut w, "the engine", |w| w.state().has_message());
    let talk = |w: &mut Harness<'_, App>| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(80);
        w.run_steps(3);
        while w.state().assistant.is_busy() && std::time::Instant::now() < end {
            w.state_mut().serve_ai();
            w.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        w.run_steps(3);
    };
    let question = "This is a test of your tools. Call each of these once, then say in one line which failed: action_list, search_text for greetAll, file_list, code_structure, code_describe for the name greetAll in line 21, settings_read, build_tasks, view_show with the panel problems. Then replace the 20 in MAX_GUESTS by 30 with editor_replace. You are not allowed to do that yet, so ask for it first.";
    w.state_mut().assistant.suggest(question.into());
    w.run_steps(2);
    w.get_by_label("Send").click();
    talk(&mut w);
    println!("{}", w.state().assistant.told());
    w.run_steps(2);
    w.get_by_label("Allow").click();
    talk(&mut w);
    let told = w.state().assistant.told();
    println!("-----\n{}", &told[told.find("You changed this").unwrap_or(0)..]);
    assert_eq!(w.state().access, Access::Edit);
    command(&mut w, "file.save_all", json!({})).unwrap();
    assert!(project.read(GREETER).contains("MAX_GUESTS = 30"));
}

#[test]
fn short_names_write_whole_statements() {
    let project = TempProject::new("templates");
    let mut w = window(&project.0, &[MAIN]);
    w.state_mut().put_cursor_after(".greetAll();");
    press(&mut w, Modifiers::NONE, Key::Enter);
    type_text(&mut w, "int count = args.len");
    wait_for(&mut w, "suggestions", |w| w.query_by_label("length").is_some());
    press(&mut w, Modifiers::NONE, Key::Tab);
    type_text(&mut w, "; count.for");
    wait_for(&mut w, "the template", |w| w.query_by_label("fori").is_some());
    w.snapshot("completion_templates");
    press(&mut w, Modifiers::NONE, Key::Tab);
    type_text(&mut w, "x();");
    let text = w.state().active_text();
    assert!(text.contains("int count = args.length; for (int i = 0; i < count; i++) {\n            x();\n        }"), "{text}");
    press(&mut w, Modifiers::COMMAND, Key::Z);
    press(&mut w, Modifiers::COMMAND, Key::Z);
    assert!(!w.state().active_text().contains("for (int i"), "one step back");
}

#[test]
fn deep_problems_are_shown() {
    let project = TempProject::new("deep");
    let code = "package dev.sample;\n\npublic class Main {\n    private int unused;\n\n    static int count(Greeter greeter, boolean all) {\n        int old = 1;\n        greeter.greetEverybody();\n        if (all == true) {\n            return 1;\n        }\n    }\n}\n";
    fs::write(project.0.join(MAIN), code).unwrap();
    let mut w = window(&project.0, &[MAIN]);
    wait_for(&mut w, "the checks", |w| w.state().active_is_checked());
    w.run_steps(3);
    let found = command(&mut w, "file.problems", json!({})).unwrap();
    let all: Vec<&str> = found["problems"].as_array().unwrap().iter().map(|p| p["message"].as_str().unwrap()).collect();
    for message in ["A return is missing", "The field 'unused' is never used", "The variable 'old' is never used"] {
        assert!(all.contains(&message), "{message} in {all:?}");
    }
    w.snapshot("deep_problems");
}

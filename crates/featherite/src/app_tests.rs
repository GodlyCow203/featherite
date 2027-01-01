//! Drives the whole window off-screen: real clicks, real keys, real drawing.

use std::{
    fs,
    path::{Path, PathBuf},
};

use eframe::egui::{Event, Key, Modifiers};
use egui_kittest::{kittest::Queryable, Harness};

use crate::{app::App, theme};

const GREETER: &str = "src/main/java/dev/sample/Greeter.java";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter")
}

/// A copy of the sample project that a test may change. Removed on drop.
struct TempProject(PathBuf);

impl TempProject {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("featherite-ui-{test}-{}", std::process::id()));
        copy_dir(&fixture(), &root);
        Self(root)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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
    let app = App::new(root.to_owned(), &files);
    let mut harness = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(theme::apply)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    harness.run_steps(4);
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

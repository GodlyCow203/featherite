//! Renames something in the whole project at once, and takes it back at once.

use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

use eframe::egui::{self, text::CCursor, text::CCursorRange, Key, RichText, TextEdit, Ui};
use featherite_text::Buffer;
use regex::Regex;

use crate::{document::Document, theme};

/// What changes in one file. Ranges are counted in chars, sorted, and never
/// on top of each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub before: String,
    pub edits: Vec<(Range<usize>, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub old: String,
    pub new: String,
    pub changes: Vec<Change>,
    /// The file of a class has its name, so it moves.
    pub moved: Option<(PathBuf, PathBuf)>,
}

impl Change {
    pub fn after(&self) -> String {
        let mut buffer = Buffer::new("");
        buffer.replace(0..0, &self.before);
        for (range, text) in self.edits.iter().rev() {
            buffer.replace(range.clone(), text);
        }
        buffer.rope().to_string()
    }

    /// Leads from the text after the change to the one before.
    fn back(&self) -> Self {
        let before: Vec<char> = self.before.chars().collect();
        let mut moved = 0isize;
        let edits = self.edits.iter().map(|(range, text)| {
            let start = range.start.saturating_add_signed(moved);
            let length = text.chars().count();
            moved += length as isize - range.len() as isize;
            (start..start + length, before[range.clone()].iter().collect())
        });
        Self { path: self.path.clone(), edits: edits.collect(), before: self.after() }
    }
}

impl Plan {
    pub fn summary(&self) -> String {
        let places: usize = self.changes.iter().map(|c| c.edits.len()).sum();
        let many = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        let files = many(self.changes.len(), "file");
        format!("Renamed {} to {}: {} in {files}", self.old, self.new, many(places, "place"))
    }

    /// The plan that takes this one back.
    pub fn back(&self) -> Self {
        let mut changes: Vec<Change> = self.changes.iter().map(Change::back).collect();
        let moved = self.moved.clone().map(|(from, to)| (to, from));
        if let Some((from, to)) = &moved {
            changes.iter_mut().filter(|c| c.path == *to).for_each(|c| c.path.clone_from(from));
        }
        Self { old: self.new.clone(), new: self.old.clone(), changes, moved }
    }

    /// Changes files that are open in the editor there, and all others on the
    /// disk. Changes nothing if something is not as it was expected.
    pub fn apply(&self, docs: &mut [Document]) -> Result<(), String> {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some((_, to)) = self.moved.as_ref().filter(|(_, to)| to.exists()) {
            return Err(format!("There is already a file called {}", name(to)));
        }
        let mut closed = Vec::new();
        for change in &self.changes {
            let changed = || format!("{} was changed in the meantime. Please try again", name(&change.path));
            match docs.iter().find(|d| d.path == change.path) {
                Some(doc) if doc.buffer.rope() != change.before.as_str() || doc.changed_on_disk() => {
                    return Err(changed());
                }
                Some(_) => {}
                None => {
                    let old = Buffer::open(&change.path).map_err(|e| format!("Can't read {}: {e}", name(&change.path)))?;
                    if old.rope() != change.before.as_str() {
                        return Err(changed());
                    }
                    closed.push((change, old));
                }
            }
        }
        let mut written: Vec<(&Path, Buffer)> = Vec::new();
        for (change, old) in closed {
            let mut new = Buffer::new(&old.to_disk_string());
            for (range, text) in change.edits.iter().rev() {
                new.replace(range.clone(), text);
            }
            if let Err(e) = new.save(&change.path) {
                for (path, mut old) in written {
                    let _ = old.save(path);
                }
                return Err(format!("Can't write {}: {e}", name(&change.path)));
            }
            written.push((&change.path, old));
        }
        if let Some((from, to)) = &self.moved {
            if let Err(e) = fs::rename(from, to) {
                for (path, mut old) in written {
                    let _ = old.save(path);
                }
                return Err(format!("Can't rename {}: {e}", name(from)));
            }
        }
        for doc in docs {
            if let Some(change) = self.changes.iter().find(|c| c.path == doc.path) {
                doc.replace_ranges(&change.edits);
            }
            if let Some((_, to)) = self.moved.as_ref().filter(|(from, _)| *from == doc.path) {
                doc.path.clone_from(to);
            }
        }
        Ok(())
    }
}

/// Places where a class is written with its package, such as in plugin.yml.
pub fn full_names(text: &str, full: &str, new: &str) -> Vec<(Range<usize>, String)> {
    let part = |c: Option<char>| c.is_some_and(|c| featherite_text::motion::is_ident(c) && c != '$');
    let chars = |byte: usize| text[..byte].chars().count();
    let simple = full.rfind('.').map_or(0, |i| i + 1);
    text.match_indices(full)
        .filter(|(at, _)| {
            let before = text[..*at].chars().next_back();
            !part(before) && before != Some('.') && !part(text[at + full.len()..].chars().next())
        })
        .map(|(at, _)| (chars(at + simple)..chars(at + full.len()), new.to_owned()))
        .collect()
}

/// Where the class with the name of its file is declared, as a char offset.
pub fn class_in_file(text: &str, name: &str) -> Option<usize> {
    let words = r"(?:(?:public|final|abstract|sealed|non-sealed|strictfp)\s+)*(?:class|@?interface|enum|record)";
    let pattern = format!(r"(?m)^[ \t]*(?:@[\w.]+(?:\([^)\n]*\))?\s+)*{words}\s+({})\b", regex::escape(name));
    let found = Regex::new(&pattern).ok()?.captures(text)?.get(1)?;
    Some(text[..found.start()].chars().count())
}

/// The window that asks for the new name.
pub struct Dialog {
    pub old: String,
    pub name: String,
    /// The file to rename. None for the name at the cursor.
    pub file: Option<PathBuf>,
    pub problem: Option<String>,
    pub waiting: bool,
    /// An AI asked for it, so nobody has to press a button.
    pub by_ai: bool,
    opened: bool,
}

pub enum Action {
    None,
    Close,
    Rename,
}

impl Dialog {
    pub fn new(old: String, file: Option<PathBuf>) -> Self {
        Self { name: old.clone(), old, file, problem: None, waiting: false, by_ai: false, opened: false }
    }

    pub fn show(&mut self, ui: &Ui) -> Action {
        let mut action = Action::None;
        let (enter, escape) = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            (pressed(Key::Enter), pressed(Key::Escape))
        });
        let modal = egui::Modal::new(egui::Id::unique("rename")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new(format!("Rename {}", self.old)).font(theme::strong(14.0)));
            ui.add_space(4.0);
            let mut field = TextEdit::singleline(&mut self.name)
                .margin(egui::Margin::symmetric(8, 6))
                .desired_width(f32::INFINITY)
                .show(ui);
            let label = || egui::WidgetInfo::labeled(egui::Role::TextInput, true, "New name");
            field.response.widget_info(label);
            field.response.request_focus();
            if !std::mem::replace(&mut self.opened, true) {
                // Typing replaces the name, but not the ending of a file.
                let end = self.file.as_ref().and_then(|_| self.old.rfind('.')).filter(|i| *i > 0);
                let end = end.map_or(self.old.len(), |i| i);
                let all = CCursorRange::two(CCursor::new(0), CCursor::new(self.old[..end].chars().count()));
                field.state.cursor.set_char_range(Some(all));
                field.state.store(ui.ctx(), field.response.response.id);
            }
            if let Some(problem) = &self.problem {
                ui.add(egui::Label::new(RichText::new(problem).color(theme::error())).wrap());
            } else if self.file.is_none() {
                let text = "Everything that uses it changes as well. Comments and texts stay as they are.";
                ui.add(egui::Label::new(RichText::new(text).small().color(theme::muted())).wrap());
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = !self.waiting && !self.name.trim().is_empty() && self.name != self.old;
                let text = if self.waiting { "Renaming" } else { "Rename" };
                if theme::primary(ui, ready, text).clicked() || ready && enter {
                    action = Action::Rename;
                }
                if ui.button("Cancel").clicked() {
                    action = Action::Close;
                }
            });
        });
        if escape || modal.backdrop_response.clicked() {
            action = Action::Close;
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: PathBuf, before: &str, edits: &[(Range<usize>, &str)]) -> Change {
        let edits = edits.iter().map(|(r, t)| (r.clone(), (*t).to_owned())).collect();
        Change { path, before: before.into(), edits }
    }

    #[test]
    fn a_change_can_be_taken_back() {
        let there = change("a".into(), "é.foo(); foo();", &[(2..5, "longer"), (9..12, "x")]);
        assert_eq!(there.after(), "é.longer(); x();");
        let back = there.back();
        assert_eq!((back.before.as_str(), back.after().as_str()), ("é.longer(); x();", "é.foo(); foo();"));
    }

    #[test]
    fn nothing_changes_when_one_file_is_different() {
        let root = std::env::temp_dir().join(format!("featherite-rename-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let (a, b) = (root.join("A.java"), root.join("B.java"));
        fs::write(&a, "A a;\r\n").unwrap();
        fs::write(&b, "other").unwrap();
        let mut plan = Plan {
            old: "A".into(),
            new: "C".into(),
            changes: vec![change(a.clone(), "A a;\n", &[(0..1, "C")]), change(b.clone(), "A", &[(0..1, "C")])],
            moved: Some((a.clone(), root.join("C.java"))),
        };
        assert!(plan.apply(&mut []).unwrap_err().contains("B.java was changed"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "A a;\r\n");
        fs::write(&b, "A").unwrap();
        plan.apply(&mut []).unwrap();
        assert_eq!(fs::read_to_string(root.join("C.java")).unwrap(), "C a;\r\n", "line ends stay");
        assert!(!a.exists());
        assert_eq!(plan.summary(), "Renamed A to C: 2 places in 2 files");
        plan = plan.back();
        plan.apply(&mut []).unwrap();
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), ("A a;\r\n".into(), "A".into()));
        fs::write(root.join("C.java"), "").unwrap();
        assert!(plan.back().apply(&mut []).unwrap_err().contains("already a file"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn full_names_are_found_in_other_files() {
        let text = "main: a.b.Foo\nx: a.b.FooBar\ny: x.a.b.Foo\nz: a.b.Foo$Inner é a.b.Foo";
        let found = change("p".into(), text, &[]);
        let found = Change { edits: full_names(text, "a.b.Foo", "New"), ..found }.after();
        assert_eq!(found, "main: a.b.New\nx: a.b.FooBar\ny: x.a.b.Foo\nz: a.b.New$Inner é a.b.New");
    }

    #[test]
    fn classes_are_found_by_the_name_of_their_file() {
        let text = "/**\n * class Foo\n */\n@Deprecated(since = \"1\")\npublic final class Foo {";
        let at = class_in_file(text, "Foo").unwrap();
        assert!(at > text.find("final").unwrap());
        assert_eq!(class_in_file("record Foo(int a) {}", "Foo"), Some(7));
        assert_eq!(class_in_file("class Food {}", "Foo"), None);
    }
}

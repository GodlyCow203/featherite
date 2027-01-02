//! Creates files and folders in the project.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use eframe::egui::{self, Key, RichText, TextEdit, Ui};

use crate::{
    icons::{self, Icon},
    keys,
    main_menu::Item,
    plugins::FileKind,
    theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
    File,
    Folder,
    /// Number of a kind that a plugin brings.
    Plugin(usize),
}

impl Kind {
    pub const ALL: [(Self, Icon, &'static str); 7] = [
        (Self::Class, Icon::Class, "Java class"),
        (Self::Interface, Icon::Interface, "Java interface"),
        (Self::Enum, Icon::Enum, "Java enum"),
        (Self::Record, Icon::Record, "Java record"),
        (Self::Annotation, Icon::Annotation, "Java annotation"),
        (Self::File, Icon::File, "File"),
        (Self::Folder, Icon::Folder, "Folder"),
    ];

    fn is_java(self) -> bool {
        !matches!(self, Self::File | Self::Folder | Self::Plugin(_))
    }
}

/// `a.b` for a folder `.../src/main/java/a/b`. None outside of sources.
pub fn package_of(folder: &Path) -> Option<String> {
    let text = format!("{}/", folder.to_str()?);
    let (_, inside) = text.split_once("/java/")?;
    Some(inside.trim_end_matches('/').replace('/', "."))
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn java_source(kind: Kind, package: &str, name: &str) -> String {
    let package = if package.is_empty() { String::new() } else { format!("package {package};\n\n") };
    let declaration = match kind {
        Kind::Interface => format!("public interface {name}"),
        Kind::Enum => format!("public enum {name}"),
        Kind::Record => format!("public record {name}()"),
        Kind::Annotation => format!("public @interface {name}"),
        _ => format!("public class {name}"),
    };
    format!("{package}{declaration} {{\n}}\n")
}

/// Creates something in `folder` and returns where it is. Java names can have
/// packages in front, such as `util.Text`.
pub fn create(root: &Path, folder: &Path, kind: Kind, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let (path, content) = if kind.is_java() {
        let parts: Vec<&str> = name.trim_end_matches(".java").split(['.', '/']).collect();
        if !parts.iter().all(|p| is_name(p)) {
            return Err("A Java name has letters, digits and _, and starts with a letter".into());
        }
        let (class, packages) = parts.split_last().expect("split returns at least one part");
        let folder = packages.iter().fold(folder.to_owned(), |f, p| f.join(p));
        let source = java_source(kind, &package_of(&folder).unwrap_or_default(), class);
        (folder.join(format!("{class}.java")), source)
    } else {
        let inside = Path::new(name);
        if !inside.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("The name can't lead out of this folder".into());
        }
        (folder.join(inside), String::new())
    };
    if !path.starts_with(root) {
        return Err("This is outside of the project".into());
    }
    if path.exists() {
        return Err(format!("{} exists already", path.file_name().unwrap_or_default().to_string_lossy()));
    }
    let write = || -> io::Result<()> {
        if kind == Kind::Folder {
            return fs::create_dir_all(&path);
        }
        fs::create_dir_all(path.parent().unwrap_or(folder))?;
        fs::write(&path, content)
    };
    write().map_err(|e| format!("Can't create it: {e}"))?;
    Ok(path)
}

/// Creates a file of a kind from a plugin.
pub fn create_from(root: &Path, folder: &Path, kind: &FileKind, name: &str) -> Result<PathBuf, String> {
    let (path, text) = match &kind.path {
        Some(path) => {
            if !Path::new(path).components().all(|c| matches!(c, Component::Normal(_))) {
                return Err("The plugin wants to write outside of the project".into());
            }
            let project = root.file_name().unwrap_or_default().to_string_lossy();
            (create(root, root, Kind::File, path)?, kind.content.replace("{{name}}", &project))
        }
        None => {
            let path = create(root, folder, Kind::Class, name)?;
            let package = path.parent().and_then(package_of).filter(|p| !p.is_empty());
            let package = package.map_or_else(String::new, |p| format!("package {p};\n\n"));
            let class = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            (path, kind.content.replace("{{package}}", &package).replace("{{name}}", &class))
        }
    };
    fs::write(&path, text).map_err(|e| format!("Can't create it: {e}"))?;
    Ok(path)
}

pub struct NewFile {
    folder: PathBuf,
    kind: Kind,
    name: String,
    problem: Option<String>,
}

pub enum Action {
    None,
    Close,
    Created(PathBuf, Kind),
}

impl NewFile {
    pub fn new(folder: PathBuf, kind: Option<Kind>) -> Self {
        let usual = if package_of(&folder).is_some() { Kind::Class } else { Kind::File };
        Self { folder, kind: kind.unwrap_or(usual), name: String::new(), problem: None }
    }

    pub fn show(&mut self, ui: &Ui, root: &Path, plugins: &[FileKind]) -> Action {
        let mut action = Action::None;
        let own = Kind::ALL.iter().map(|(kind, icon, name)| (*kind, *icon, icon.color(), *name, ""));
        let others = plugins.iter().enumerate().map(|(i, k)| {
            let (icon, color) = icons::named(&k.icon);
            (Kind::Plugin(i), icon, color, k.name.as_str(), k.about.as_str())
        });
        let all: Vec<_> = own.chain(others).collect();
        let (up, down, enter, escape) = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter), pressed(Key::Escape))
        });
        let at = all.iter().position(|k| k.0 == self.kind).unwrap_or(0);
        let moved = up || down;
        if down {
            self.kind = all[(at + 1) % all.len()].0;
        } else if up {
            self.kind = all[(at + all.len() - 1) % all.len()].0;
        }
        // Some files have one name and place.
        let fixed = match self.kind {
            Kind::Plugin(i) => plugins.get(i).and_then(|k| k.path.clone()),
            _ => None,
        };
        let modal = egui::Modal::new(egui::Id::unique("new-file")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("New").font(theme::strong(14.0)));
            let inside = self.folder.strip_prefix(root).unwrap_or(&self.folder);
            let place = if inside.as_os_str().is_empty() { "the project folder".into() } else { inside.to_string_lossy() };
            ui.label(RichText::new(format!("in {place}")).small().color(theme::muted()));
            ui.add_space(4.0);
            let mut nothing = String::new();
            let hint = fixed.as_deref().unwrap_or("Name");
            let field = TextEdit::singleline(if fixed.is_some() { &mut nothing } else { &mut self.name })
                .interactive(fixed.is_none())
                .hint_text(hint)
                .margin(egui::Margin::symmetric(8, 6))
                .desired_width(f32::INFINITY);
            let field = ui.add(field);
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name of the new file"));
            field.request_focus();
            if let Some(problem) = &self.problem {
                ui.add(egui::Label::new(RichText::new(problem).color(theme::error())).wrap());
            }
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            let height = (ui.ctx().content_rect().height() - 260.0).clamp(180.0, 420.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                for (kind, icon, color, name, about) in &all {
                    if *kind == Kind::Plugin(0) {
                        ui.add_space(6.0);
                        ui.label(RichText::new("From plugins").small().color(theme::muted()));
                    }
                    let size = egui::vec2(ui.available_width(), 26.0);
                    let (rect, row) = ui.allocate_exact_size(size, egui::Sense::click());
                    row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *name));
                    let on = self.kind == *kind;
                    if on || row.hovered() {
                        let fill = if on { theme::selection() } else { theme::hover() };
                        ui.painter().rect_filled(rect, 4.0, fill);
                    }
                    if on && moved {
                        row.scroll_to_me(None);
                    }
                    let left = rect.left_center();
                    icon.paint(ui.painter(), left + egui::vec2(16.0, 0.0), 16.0, *color);
                    let font = egui::FontId::proportional(13.0);
                    let at = left + egui::vec2(32.0, 0.0);
                    let end = ui.painter().text(at, egui::Align2::LEFT_CENTER, name, font, theme::text()).right();
                    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    painter.text(egui::pos2(end + 10.0, at.y), egui::Align2::LEFT_CENTER, about, egui::FontId::proportional(12.0), theme::muted());
                    if row.clicked() {
                        self.kind = *kind;
                    }
                }
            });
            ui.add_space(6.0);
            if theme::primary(ui, true, "Create").clicked() || enter {
                let result = match self.kind {
                    Kind::Plugin(i) => plugins.get(i).ok_or_else(|| "The plugin is gone".to_owned()).and_then(|k| create_from(root, &self.folder, k, &self.name)),
                    kind => create(root, &self.folder, kind, &self.name),
                };
                match result {
                    Ok(path) => action = Action::Created(path, self.kind),
                    Err(e) => self.problem = Some(e),
                }
            }
        });
        if matches!(action, Action::None) && (escape || modal.backdrop_response.clicked()) {
            action = Action::Close;
        }
        action
    }
}

/// Asks before something is moved to the trash.
pub struct Delete(pub PathBuf);

impl Delete {
    /// None while the question is open, then the answer.
    pub fn show(&self, ui: &Ui) -> Option<bool> {
        let mut answer = None;
        let name = self.0.file_name().unwrap_or_default().to_string_lossy();
        let modal = egui::Modal::new(egui::Id::unique("delete")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.label(RichText::new(format!("Move {name} to the trash?")).font(theme::strong(14.0)));
            if self.0.is_dir() {
                ui.label(RichText::new("With everything inside.").color(theme::muted()));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::primary(ui, true, "Move to trash").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if escape || modal.backdrop_response.clicked() {
            answer = Some(false);
        }
        answer
    }
}

/// Uses the trash of the desktop, so a mistake can be undone.
pub fn trash(path: &Path) -> Result<(), String> {
    let output = std::process::Command::new("gio").arg("trash").arg("--").arg(path).output();
    let output = output.map_err(|e| format!("There is no trash on this system: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}

/// Lines of `gio trash --list` for what was at `path`.
fn in_trash<'a>(list: &'a str, path: &Path) -> Vec<&'a str> {
    let entries = list.lines().filter_map(|line| line.split_once('\t'));
    entries.filter(|(_, from)| Path::new(from) == path).map(|(name, _)| name).collect()
}

/// Brings back what was moved to the trash last from this place.
pub fn restore(path: &Path) -> Result<(), String> {
    let gio = |args: &[&str]| {
        let output = std::process::Command::new("gio").args(args).output().map_err(|e| e.to_string())?;
        match output.status.success() {
            true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
            false => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
        }
    };
    if path.exists() {
        return Err("There is something else at its place now".into());
    }
    let list = gio(&["trash", "--list"])?;
    let found = in_trash(&list, path);
    // The same file can be in there several times. Dates sort as text.
    let date = |name: &&&str| gio(&["info", "-a", "trash::deletion-date", name]).unwrap_or_default().lines().last().map(str::to_owned);
    let newest = match found.as_slice() {
        [] => return Err("It is not in the trash anymore".into()),
        [only] => only,
        several => several.iter().max_by_key(date).expect("there are several"),
    };
    gio(&["trash", "--restore", newest]).map(drop)
}

/// The + above the project tree.
pub fn plus(ui: &mut Ui) -> bool {
    icons::small(ui, Icon::Plus, &keys::hint("New file", Item::NewFile)).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_bring_kinds_of_files() {
        let root = std::env::temp_dir().join(format!("featherite-kinds-{}", std::process::id()));
        let folder = root.join("src/main/java/a/b");
        fs::create_dir_all(&folder).unwrap();
        let kind = |path: Option<&str>, content: &str| FileKind { id: "x".into(), name: "X".into(), about: String::new(), icon: String::new(), path: path.map(str::to_owned), content: content.into() };
        let java = kind(None, "{{package}}class {{name}} {}\n");
        let path = create_from(&root, &folder, &java, "c.Some").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "package a.b.c;\n\nclass Some {}\n");
        assert!(create_from(&root, &folder, &java, "1").is_err());
        let fixed = kind(Some(".github/a.yml"), "name: x");
        assert_eq!(create_from(&root, &folder, &fixed, "").unwrap(), root.join(".github/a.yml"));
        assert!(create_from(&root, &folder, &fixed, "").is_err(), "nothing is overwritten");
        assert!(create_from(&root, &folder, &kind(Some("../a"), ""), "").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_trash_is_searched_by_the_old_place() {
        let list = "trash:///A.java\t/p/A.java\ntrash:///A.2.java\t/p/A.java\ntrash:///x y\t/p/x y\n";
        assert_eq!(in_trash(list, Path::new("/p/A.java")), ["trash:///A.java", "trash:///A.2.java"]);
        assert_eq!(in_trash(list, Path::new("/p/x y")), ["trash:///x y"]);
        assert!(in_trash(list, Path::new("/p")).is_empty());
    }

    /// Uses the real trash of this user, and leaves nothing in it.
    #[test]
    #[ignore = "uses the real trash"]
    fn files_come_back_from_the_trash() {
        let root = std::env::home_dir().unwrap().join(format!(".cache/featherite-trash-{}", std::process::id()));
        fs::create_dir_all(root.join("folder")).unwrap();
        let file = root.join("folder/a b.txt");
        for content in ["old", "new"] {
            fs::write(&file, content).unwrap();
            trash(&file).unwrap();
            assert!(!file.exists());
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }
        for content in ["new", "old"] {
            restore(&file).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), content, "the last one comes back first");
            fs::remove_file(&file).unwrap();
        }
        assert!(restore(&file).is_err());
        fs::write(&file, "x").unwrap();
        trash(&root.join("folder")).unwrap();
        restore(&root.join("folder")).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "x");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn java_files_get_their_package_and_declaration() {
        let root = std::env::temp_dir().join(format!("featherite-new-{}", std::process::id()));
        let folder = root.join("src/main/java/dev/sample");
        fs::create_dir_all(&folder).unwrap();
        let read = |p: &Path| fs::read_to_string(p).unwrap();
        let class = create(&root, &folder, Kind::Class, "Warp").unwrap();
        assert_eq!(read(&class), "package dev.sample;\n\npublic class Warp {\n}\n");
        let record = create(&root, &folder, Kind::Record, "model.Point").unwrap();
        assert!(record.ends_with("dev/sample/model/Point.java"));
        assert_eq!(read(&record), "package dev.sample.model;\n\npublic record Point() {\n}\n");
        let outside = create(&root, &root, Kind::Enum, "Color.java").unwrap();
        assert_eq!(read(&outside), "public enum Color {\n}\n");
        for (kind, name) in [
            (Kind::Class, "Warp"),
            (Kind::Class, "1x"),
            (Kind::Class, "a b"),
            (Kind::File, "../x.txt"),
            (Kind::File, "/etc/x"),
            (Kind::File, " "),
        ] {
            assert!(create(&root, &folder, kind, name).is_err(), "{name}");
        }
        assert!(create(&root, &root, Kind::File, "lang/en.yml").unwrap().is_file());
        assert!(create(&root, &root, Kind::Folder, "docs").unwrap().is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}

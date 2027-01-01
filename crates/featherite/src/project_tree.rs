use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{self, FontId, Pos2, Sense, Ui};

use featherite_build::run::{Kind as Run, RunConfig};

use crate::{
    icons::Icon,
    new_file::{package_of, Kind},
    theme,
};

/// Folders with generated files, left out of the tree and of searches.
pub const HIDDEN: [&str; 5] = [".git", ".gradle", ".idea", "build", "target"];

pub enum Action {
    Open(PathBuf),
    /// Create something in a folder.
    New(PathBuf, Option<Kind>),
    Rename(PathBuf),
    Delete(PathBuf),
    /// Ask the AI about it.
    Ask(PathBuf),
    /// Start the configuration with this index.
    Run(usize),
    Copy(PathBuf),
    /// Put what was copied into a folder.
    Paste(PathBuf),
    Duplicate(PathBuf),
    /// Open a folder in the terminal.
    Terminal(PathBuf),
    /// Show it in the file manager of the desktop.
    Show(PathBuf),
}

/// What the tree has to know about the rest of the window.
pub struct Context<'a> {
    /// The file in the editor.
    pub active: Option<&'a Path>,
    pub kinds: &'a Kinds,
    pub configs: &'a [RunConfig],
    /// Something was copied, so it can be pasted.
    pub can_paste: bool,
}

/// Folders that are opened at once. Some projects have thousands.
const MOST_OPENED: usize = 300;

/// The configuration that starts the class in this file.
fn runnable(path: &Path, configs: &[RunConfig]) -> Option<usize> {
    configs.iter().position(|c| match &c.kind {
        Run::MainClass { class, .. } => path.ends_with(format!("{}.java", class.replace('.', "/"))),
        _ => false,
    })
}

fn entry(ui: &mut Ui, name: &str, on: bool) -> bool {
    let clicked = ui.add_enabled(on, egui::Button::new(name)).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// An entry with a picture in front.
fn kind_entry(ui: &mut Ui, icon: Icon, name: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    ui.painter().rect_filled(rect, 4.0, theme::fade(ui, &response));
    let left = rect.left_center();
    icon.paint(ui.painter(), left + egui::vec2(14.0, 0.0), 15.0, icon.color());
    let (at, font) = (left + egui::vec2(28.0, 0.0), FontId::proportional(13.0));
    ui.painter().text(at, egui::Align2::LEFT_CENTER, name, font, theme::text());
    if response.clicked() {
        ui.close();
    }
    response.clicked()
}

fn follow_id() -> egui::Id {
    egui::Id::unique("follow-file")
}

/// The open file changed, so its row should be visible.
pub fn follow(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(follow_id(), true));
}

/// What the Java files of a loaded project declare.
pub type Kinds = HashMap<PathBuf, Icon>;

pub fn icon_of(path: &Path, kinds: &Kinds) -> Icon {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    kinds.get(path).copied().unwrap_or_else(|| Icon::for_file(&name))
}

/// One file or folder. Folders are only read from disk when first opened.
pub struct Node {
    pub path: PathBuf,
    name: String,
    /// Path within the project, with `/`.
    inside: String,
    is_dir: bool,
    open: bool,
    children: Option<Vec<Node>>,
}

impl Node {
    pub fn root(path: PathBuf) -> Self {
        let mut node = Self::new(path, true);
        node.set_open(true);
        node
    }

    fn new(path: PathBuf, is_dir: bool) -> Self {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        Self { path, name, inside: String::new(), is_dir, open: false, children: None }
    }

    /// Shows `src/main/java` as one row when there is nothing else inside.
    fn join_single_folders(&mut self) {
        while let Some(path) = only_folder(&self.path) {
            self.name.push('/');
            self.name.push_str(&path.file_name().unwrap_or_default().to_string_lossy());
            self.path = path;
        }
    }

    /// Looks at the disk again. Folders that were open stay open.
    pub fn refresh(&mut self) {
        let Some(old) = self.children.take() else { return };
        let mut old: HashMap<PathBuf, Node> = old.into_iter().map(|n| (n.path.clone(), n)).collect();
        let mut children = self.read_children();
        for child in &mut children {
            if let Some(mut known) = old.remove(&child.path).filter(|k| k.is_dir) {
                known.refresh();
                *child = known;
            }
        }
        self.children = Some(children);
    }

    fn read_children(&self) -> Vec<Node> {
        let mut children = read_dir(&self.path).unwrap_or_default();
        for child in &mut children {
            let between = if self.inside.is_empty() { "" } else { "/" };
            child.inside = format!("{}{between}{}", self.inside, child.name);
        }
        children
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        if open && self.children.is_none() {
            self.children = Some(self.read_children());
        }
    }

    fn open_all(&mut self, left: &mut usize) {
        if !self.is_dir || *left == 0 {
            return;
        }
        *left -= 1;
        self.set_open(true);
        self.children.iter_mut().flatten().for_each(|c| c.open_all(left));
    }

    fn close_all(&mut self) {
        self.open = false;
        self.children.iter_mut().flatten().for_each(Self::close_all);
    }

    fn menu(&mut self, ui: &mut Ui, depth: usize, context: &Context) -> Option<Action> {
        ui.set_min_width(220.0);
        let mut action = None;
        let folder = if self.is_dir { &self.path } else { self.path.parent()? }.to_owned();
        ui.menu_button("New", |ui| {
            ui.set_min_width(170.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            for (kind, icon, name) in Kind::ALL {
                if kind == Kind::File {
                    ui.separator();
                }
                if kind_entry(ui, icon, name) {
                    action = Some(Action::New(folder.clone(), Some(kind)));
                }
            }
        });
        if let Some(index) = runnable(&self.path, context.configs) {
            if entry(ui, &format!("Run {}", context.configs[index].name), true) {
                action = Some(Action::Run(index));
            }
        }
        if entry(ui, "Ask AI", depth > 0) {
            action = Some(Action::Ask(self.path.clone()));
        }
        ui.separator();
        if entry(ui, "Copy", depth > 0) {
            action = Some(Action::Copy(self.path.clone()));
        }
        if entry(ui, "Paste", context.can_paste) {
            action = Some(Action::Paste(folder.clone()));
        }
        if depth > 0 && entry(ui, "Duplicate", true) {
            action = Some(Action::Duplicate(self.path.clone()));
        }
        ui.separator();
        if entry(ui, "Copy path", true) {
            ui.ctx().copy_text(self.path.to_string_lossy().into_owned());
        }
        if depth > 0 && entry(ui, "Copy path in project", true) {
            ui.ctx().copy_text(self.inside.clone());
        }
        let is_java = !self.is_dir && self.path.extension().is_some_and(|e| e == "java");
        if let Some(package) = package_of(&folder).filter(|_| is_java) {
            if entry(ui, "Copy class name", true) {
                let name = self.name.trim_end_matches(".java");
                let dot = if package.is_empty() { "" } else { "." };
                ui.ctx().copy_text(format!("{package}{dot}{name}"));
            }
        }
        if depth > 0 {
            ui.separator();
            if entry(ui, "Rename", true) {
                action = Some(Action::Rename(self.path.clone()));
            }
            if entry(ui, "Move to trash", true) {
                action = Some(Action::Delete(self.path.clone()));
            }
        }
        ui.separator();
        if self.is_dir {
            if entry(ui, "Expand all", true) {
                self.open_all(&mut MOST_OPENED.clone());
            }
            if entry(ui, "Collapse all", self.open) {
                self.close_all();
                // The project itself stays open.
                self.open = depth == 0;
            }
        }
        if entry(ui, "Open in terminal", true) {
            action = Some(Action::Terminal(folder));
        }
        if entry(ui, "Show in file manager", true) {
            action = Some(Action::Show(self.path.clone()));
        }
        action
    }

    /// Opens every folder on the way to `target`.
    pub fn reveal(&mut self, target: &Path) {
        if self.is_dir && target.starts_with(&self.path) {
            self.set_open(true);
            for child in self.children.iter_mut().flatten() {
                child.reveal(target);
            }
        }
    }

    /// Returns what the user wants to do.
    pub fn show(&mut self, ui: &mut Ui, depth: usize, context: &Context) -> Option<Action> {
        let selected = context.active == Some(self.path.as_path());
        let icon = if self.is_dir {
            Icon::for_folder(&self.inside)
        } else {
            icon_of(&self.path, context.kinds)
        };
        let arrow = if self.is_dir { Arrow::of(self.open) } else { Arrow::None };
        let response = row(ui, depth, &self.name, icon, arrow, selected);
        if depth == 0 {
            let home = std::env::home_dir().unwrap_or_default();
            let place = match self.path.parent().map(|p| (p, p.strip_prefix(&home))) {
                // Pictures in tests must look the same in every folder.
                _ if cfg!(test) => "~/projects".to_owned(),
                Some((_, Ok(short))) => format!("~/{}", short.display()),
                Some((parent, Err(_))) => parent.display().to_string(),
                None => String::new(),
            };
            let font = FontId::proportional(12.0);
            let name = ui.painter().layout_no_wrap(self.name.clone(), FontId::proportional(13.0), theme::text());
            let at = response.rect.left_center() + egui::vec2(48.0 + name.size().x, 0.0);
            let painter = ui.painter().with_clip_rect(response.rect.intersect(ui.clip_rect()));
            painter.text(at, egui::Align2::LEFT_CENTER, place, font, theme::muted());
        }

        if selected && ui.data_mut(|d| d.remove_temp::<bool>(follow_id())) == Some(true) {
            response.scroll_to_me(None);
        }
        let mut clicked = None;
        let menu = response.context_menu(|ui| clicked = self.menu(ui, depth, context));
        if menu.is_some() {
            // Shows what the menu is about.
            let line = egui::Stroke::new(1.0, theme::accent());
            ui.painter().rect_stroke(response.rect, 4.0, line, egui::StrokeKind::Inside);
        }
        if response.clicked() {
            if self.is_dir {
                self.set_open(!self.open);
            } else {
                clicked = Some(Action::Open(self.path.clone()));
            }
        }
        if self.open {
            for child in self.children.iter_mut().flatten() {
                clicked = child.show(ui, depth + 1, context).or(clicked);
            }
        }
        clicked
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Arrow {
    None,
    Closed,
    Open,
}

impl Arrow {
    pub fn of(open: bool) -> Self {
        if open { Self::Open } else { Self::Closed }
    }
}

/// One row of a tree.
pub fn row(ui: &mut Ui, depth: usize, name: &str, icon: Icon, open: Arrow, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = if selected { theme::raised() } else { theme::fade(ui, &response) };
    ui.painter().rect_filled(rect, 4.0, fill);
    let x = rect.left() + 4.0 + depth as f32 * 16.0;
    let y = rect.center().y;
    if open != Arrow::None {
        let arrow = if open == Arrow::Open { Icon::Down } else { Icon::Right };
        arrow.paint(ui.painter(), Pos2::new(x + 7.0, y), 11.0, theme::muted());
    }
    icon.paint(ui.painter(), Pos2::new(x + 23.0, y), 16.0, icon.color());
    let text = ui.painter().layout_no_wrap(name.to_owned(), FontId::proportional(13.0), theme::text());
    let at = Pos2::new(x + 36.0, y - text.size().y / 2.0);
    ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).galley(at, text, theme::text());
    response
}

fn is_hidden(entry: &fs::DirEntry) -> bool {
    HIDDEN.iter().any(|h| entry.file_name() == *h)
}

/// The single entry of a folder, if that is a real folder too.
fn only_folder(path: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(path).ok()?.flatten().filter(|e| !is_hidden(e));
    let first = entries.next()?;
    let is_folder = first.file_type().is_ok_and(|t| t.is_dir());
    (is_folder && entries.next().is_none()).then(|| first.path())
}

fn read_dir(path: &Path) -> io::Result<Vec<Node>> {
    let mut nodes: Vec<Node> = fs::read_dir(path)?
        .flatten()
        .filter(|e| !is_hidden(e))
        .map(|e| {
            let path = e.path();
            let is_dir = path.is_dir();
            let mut node = Node::new(path, is_dir);
            if is_dir {
                node.join_single_folders();
            }
            node
        })
        .collect();
    nodes.sort_by_key(|n| (!n.is_dir, n.name.to_lowercase()));
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_with_one_folder_inside_share_a_row() {
        let root = std::env::temp_dir().join(format!("featherite-tree-{}", std::process::id()));
        fs::create_dir_all(root.join("src/main/java/a")).unwrap();
        fs::create_dir_all(root.join("src/main/java/b")).unwrap();
        fs::create_dir_all(root.join("build")).unwrap();
        fs::write(root.join("src/main/java/a/A.java"), "").unwrap();
        let mut node = Node::root(root.clone());
        let top = &node.children.as_ref().unwrap()[0];
        assert_eq!(top.name, "src/main/java");
        assert!(!top.open);
        node.reveal(&root.join("src/main/java/a/A.java"));
        let top = &node.children.as_ref().unwrap()[0];
        assert!(top.open && top.children.as_ref().unwrap()[0].open);
        fs::write(root.join("src/main/java/a/New.java"), "").unwrap();
        fs::remove_file(root.join("src/main/java/a/A.java")).unwrap();
        node.refresh();
        let a = &node.children.as_ref().unwrap()[0].children.as_ref().unwrap()[0];
        let names: Vec<_> = a.children.as_ref().unwrap().iter().map(|n| n.name.as_str()).collect();
        assert!(a.open && names == ["New.java"], "{names:?}");
        fs::remove_dir_all(root).unwrap();
    }
}

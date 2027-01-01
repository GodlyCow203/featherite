use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{self, FontId, Pos2, Sense, Ui};

use crate::{icons::Icon, new_file::Kind, theme};

/// Folders with generated files, left out of the tree and of searches.
pub const HIDDEN: [&str; 5] = [".git", ".gradle", ".idea", "build", "target"];

pub enum Action {
    Open(PathBuf),
    /// Create something in a folder.
    New(PathBuf, Option<Kind>),
    Rename(PathBuf),
    Delete(PathBuf),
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
    pub fn show(&mut self, ui: &mut Ui, depth: usize, active: Option<&Path>, kinds: &Kinds) -> Option<Action> {
        let selected = active == Some(self.path.as_path());
        let icon = if self.is_dir {
            Icon::for_folder(&self.inside)
        } else {
            icon_of(&self.path, kinds)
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
        let mut menu = None;
        response.context_menu(|ui| {
            ui.set_min_width(170.0);
            let folder = if self.is_dir { Some(self.path.as_path()) } else { self.path.parent() };
            if let Some(folder) = folder {
                ui.menu_button("New", |ui| {
                    for (kind, _, name) in Kind::ALL {
                        if ui.button(name).clicked() {
                            menu = Some(Action::New(folder.to_owned(), Some(kind)));
                            ui.close();
                        }
                    }
                });
            }
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(self.path.to_string_lossy().into_owned());
                ui.close();
            }
            if depth > 0 && ui.button("Rename").clicked() {
                menu = Some(Action::Rename(self.path.clone()));
                ui.close();
            }
            if depth > 0 && ui.button("Move to trash").clicked() {
                menu = Some(Action::Delete(self.path.clone()));
                ui.close();
            }
        });
        let mut clicked = menu;
        if response.clicked() {
            if self.is_dir {
                self.set_open(!self.open);
            } else {
                clicked = Some(Action::Open(self.path.clone()));
            }
        }
        if self.open {
            for child in self.children.iter_mut().flatten() {
                clicked = child.show(ui, depth + 1, active, kinds).or(clicked);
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

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Align2, FontId, Pos2, Sense, Ui};

use crate::{icons::Icon, theme};

/// Folders with generated files, left out of the tree and of searches.
pub const HIDDEN: [&str; 5] = [".git", ".gradle", ".idea", "build", "target"];

/// One file or folder. Folders are only read from disk when first opened.
pub struct Node {
    pub path: PathBuf,
    name: String,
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
        Self { path, name, is_dir, open: false, children: None }
    }

    /// Shows `src/main/java` as one row when there is nothing else inside.
    fn join_single_folders(&mut self) {
        while let Some(path) = only_folder(&self.path) {
            self.name.push('/');
            self.name.push_str(&path.file_name().unwrap_or_default().to_string_lossy());
            self.path = path;
        }
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        if open && self.children.is_none() {
            self.children = Some(read_dir(&self.path).unwrap_or_default());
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

    /// Returns the file that was clicked.
    pub fn show(&mut self, ui: &mut Ui, depth: usize, active: Option<&Path>) -> Option<PathBuf> {
        let selected = active == Some(self.path.as_path());
        let icon = match self.is_dir {
            true if self.name.starts_with("src") || self.name.ends_with("java") => Icon::SourceFolder,
            true => Icon::Folder,
            false => Icon::for_file(&self.name),
        };
        let arrow = if self.is_dir { Arrow::of(self.open) } else { Arrow::None };
        let response = row(ui, depth, &self.name, icon, arrow, selected);

        let mut clicked = None;
        if response.clicked() {
            if self.is_dir {
                self.set_open(!self.open);
            } else {
                clicked = Some(self.path.clone());
            }
        }
        if self.open {
            for child in self.children.iter_mut().flatten() {
                clicked = child.show(ui, depth + 1, active).or(clicked);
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
    if selected || response.hovered() {
        let fill = if selected { theme::selection() } else { theme::raised() };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let x = rect.left() + 6.0 + depth as f32 * 16.0;
    let y = rect.center().y;
    if open != Arrow::None {
        arrow(ui, Pos2::new(x + 4.0, y), open == Arrow::Open);
    }
    icon.paint(ui.painter(), Pos2::new(x + 20.0, y), 15.0, icon.color());
    let font = if selected { theme::strong(13.0) } else { FontId::proportional(13.0) };
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.text(Pos2::new(x + 32.0, y), Align2::LEFT_CENTER, name, font, theme::text());
    response
}

fn arrow(ui: &Ui, c: Pos2, open: bool) {
    let stroke = egui::Stroke::new(1.3, theme::muted());
    let points = if open {
        [(-3.5, -1.5), (0.0, 2.0), (3.5, -1.5)]
    } else {
        [(-1.5, -3.5), (2.0, 0.0), (-1.5, 3.5)]
    };
    let p = points.map(|(x, y)| c + egui::vec2(x, y));
    ui.painter().line_segment([p[0], p[1]], stroke);
    ui.painter().line_segment([p[1], p[2]], stroke);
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
        fs::remove_dir_all(root).unwrap();
    }
}

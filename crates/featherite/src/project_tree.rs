use std::{
    fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Align2, FontId, Pos2, Sense, Ui};

use crate::theme;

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
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 23.0), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, &self.name)
        });
        let selected = active == Some(self.path.as_path());
        if selected || response.hovered() {
            let fill = if selected { theme::RAISED } else { theme::CURRENT_LINE };
            ui.painter().rect_filled(rect, 4.0, fill);
        }
        let x = rect.left() + 6.0 + depth as f32 * 13.0;
        if self.is_dir {
            arrow(ui, Pos2::new(x + 4.0, rect.center().y), self.open);
        }
        let color = if selected { theme::ACCENT } else { theme::TEXT };
        let at = Pos2::new(x + 15.0, rect.center().y);
        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).text(
            at,
            Align2::LEFT_CENTER,
            &self.name,
            FontId::proportional(13.0),
            color,
        );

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

fn arrow(ui: &Ui, c: Pos2, open: bool) {
    let stroke = egui::Stroke::new(1.3, theme::MUTED);
    let points = if open {
        [(-3.5, -1.5), (0.0, 2.0), (3.5, -1.5)]
    } else {
        [(-1.5, -3.5), (2.0, 0.0), (-1.5, 3.5)]
    };
    let p = points.map(|(x, y)| c + egui::vec2(x, y));
    ui.painter().line_segment([p[0], p[1]], stroke);
    ui.painter().line_segment([p[1], p[2]], stroke);
}

fn read_dir(path: &Path) -> io::Result<Vec<Node>> {
    let mut nodes: Vec<Node> = fs::read_dir(path)?
        .flatten()
        .filter(|e| !HIDDEN.iter().any(|h| e.file_name() == *h))
        .map(|e| {
            let path = e.path();
            let is_dir = path.is_dir();
            Node::new(path, is_dir)
        })
        .collect();
    nodes.sort_by_key(|n| (!n.is_dir, n.name.to_lowercase()));
    Ok(nodes)
}

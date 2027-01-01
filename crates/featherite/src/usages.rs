//! The list of places that use a class, method, field or variable.

use std::path::{Path, PathBuf};

use eframe::egui::{self, text::LayoutJob, Align2, FontId, RichText, ScrollArea, Sense, TextFormat, Ui};

use crate::{
    project_tree::{icon_of, Kinds},
    theme,
};

const ROW: f32 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    /// Counted from 0, in chars.
    pub line: usize,
    pub col: usize,
    pub len: usize,
    /// The line without the space around it, and where the name starts in it.
    pub text: String,
    pub name_at: usize,
    /// It has the name, but what it belongs to could not be worked out.
    pub maybe: bool,
}

impl Row {
    /// For the name at these bytes of a file.
    pub fn new(path: &Path, source: &str, name: std::ops::Range<usize>, maybe: bool) -> Option<Self> {
        let before = source.get(..name.start)?;
        let found = source.get(name.clone())?;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = source[start..].lines().next().unwrap_or_default();
        let text = line.trim();
        let indent = line.len() - line.trim_start().len();
        Some(Self {
            path: path.to_owned(),
            line: before.matches('\n').count(),
            col: source[start..name.start].chars().count(),
            len: found.chars().count(),
            text: text.to_owned(),
            name_at: (name.start - start).saturating_sub(indent),
            maybe,
        })
    }
}

pub struct Usages {
    pub name: String,
    /// None while searching. Sorted by file.
    pub rows: Option<Vec<Row>>,
    selected: Option<usize>,
}

enum Entry {
    /// A file, and how many rows follow.
    File(usize, usize),
    Row(usize),
}

impl Usages {
    pub fn searching(name: String) -> Self {
        Self { name, rows: None, selected: None }
    }

    pub fn files(rows: &[Row]) -> usize {
        rows.chunk_by(|a, b| a.path == b.path).count()
    }

    fn summary(&self) -> String {
        let Some(rows) = &self.rows else { return format!("Searching for {}", self.name) };
        let many = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        let maybe = rows.iter().filter(|r| r.maybe).count();
        let sure = rows.len() - maybe;
        if rows.is_empty() {
            return format!("{} is not used in this project", self.name);
        }
        let mut text = format!("{}: {} in {}", self.name, many(sure, "usage"), many(Self::files(rows), "file"));
        if maybe > 0 {
            text += &format!(", {maybe} uncertain");
        }
        text
    }

    /// Returns the place that was clicked.
    pub fn show(&mut self, ui: &mut Ui, root: &Path, kinds: &Kinds) -> Option<Row> {
        ui.add(egui::Label::new(RichText::new(self.summary()).color(theme::muted())).truncate());
        ui.add_space(2.0);
        let rows = self.rows.as_ref()?;
        let mut entries = Vec::new();
        let mut next = 0;
        for file in rows.chunk_by(|a, b| a.path == b.path) {
            entries.push(Entry::File(next, file.len()));
            entries.extend((next..next + file.len()).map(Entry::Row));
            next += file.len();
        }
        let mut clicked = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW, entries.len(), |ui, shown| {
            for entry in &entries[shown] {
                let size = egui::vec2(ui.available_width(), ROW);
                match entry {
                    Entry::File(first, count) => {
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        file_row(ui, rect, &rows[*first].path, *count, root, kinds);
                    }
                    Entry::Row(i) => {
                        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                        let row = &rows[*i];
                        let name = row.path.file_name().unwrap_or_default().to_string_lossy();
                        let label = format!("{name}:{}", row.line + 1);
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                        usage_row(ui, rect, row, self.selected == Some(*i), response.hovered());
                        if response.clicked() {
                            self.selected = Some(*i);
                            clicked = Some(row.clone());
                        }
                    }
                }
            }
        });
        clicked
    }
}

fn file_row(ui: &Ui, rect: egui::Rect, path: &Path, count: usize, root: &Path, kinds: &Kinds) {
    let y = rect.center().y;
    let icon = icon_of(path, kinds);
    icon.paint(ui.painter(), egui::pos2(rect.left() + 12.0, y), 15.0, icon.color());
    let at = egui::pos2(rect.left() + 26.0, y);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let font = FontId::proportional(13.0);
    let name = ui.painter().text(at, Align2::LEFT_CENTER, name, font, theme::text());
    let folder = path.parent().and_then(|p| p.strip_prefix(root).ok()).unwrap_or(Path::new(""));
    let more = format!("{count}   {}", folder.display());
    let at = egui::pos2(name.right() + 10.0, y);
    ui.painter().text(at, Align2::LEFT_CENTER, more, FontId::proportional(12.0), theme::muted());
}

fn usage_row(ui: &Ui, rect: egui::Rect, row: &Row, selected: bool, hovered: bool) {
    if selected || hovered {
        let fill = if selected { theme::selection() } else { theme::hover() };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let y = rect.center().y;
    let number = egui::pos2(rect.left() + 62.0, y);
    let color = if selected { theme::text() } else { theme::muted() };
    painter.text(number, Align2::RIGHT_CENTER, row.line + 1, FontId::monospace(12.0), color);
    let plain = TextFormat::simple(FontId::monospace(12.5), if row.maybe { color } else { theme::text() });
    let found = TextFormat { background: theme::found(), ..plain.clone() };
    let name_end = row.text[row.name_at..].char_indices().nth(row.len).map_or(row.text.len(), |(i, _)| row.name_at + i);
    let mut job = LayoutJob::default();
    job.append(&row.text[..row.name_at], 0.0, plain.clone());
    job.append(&row.text[row.name_at..name_end], 0.0, found);
    job.append(&row.text[name_end..], 0.0, plain);
    if row.maybe {
        job.append("uncertain", 16.0, TextFormat::simple(FontId::proportional(12.0), color));
    }
    let galley = painter.layout_job(job);
    painter.galley(egui::pos2(rect.left() + 76.0, y - galley.size().y / 2.0), galley, theme::text());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_know_their_place() {
        let source = "class A {\n    // é\n    void f() { é(); go(1); }\n}";
        let at = source.find("go").unwrap();
        let row = Row::new(Path::new("A.java"), source, at..at + 2, false).unwrap();
        assert_eq!((row.line, row.col, row.len), (2, 20, 2));
        assert!(row.text.starts_with("void f()") && row.text[row.name_at..].starts_with("go(1)"));
        // A file that changed in the meantime must not end the program.
        assert_eq!(Row::new(Path::new("A.java"), "é", 1..9, false), None);
    }

    #[test]
    fn the_summary_counts_files_and_doubts() {
        let row = |path: &str, maybe| Row {
            path: path.into(),
            line: 0,
            col: 0,
            len: 1,
            text: "a".into(),
            name_at: 0,
            maybe,
        };
        let mut usages = Usages::searching("a".into());
        usages.rows = Some(vec![row("A", false)]);
        assert_eq!(usages.summary(), "a: 1 usage in 1 file");
        usages.rows = Some(vec![row("A", false), row("A", true), row("B", false)]);
        assert_eq!(usages.summary(), "a: 2 usages in 2 files, 1 uncertain");
        usages.rows = Some(Vec::new());
        assert_eq!(usages.summary(), "a is not used in this project");
    }
}

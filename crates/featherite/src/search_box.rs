//! Search through all files, in a large box in the middle of the window.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, FontId, Key, Modifiers, RichText, ScrollArea, Sense, TextEdit, Ui,
};

use crate::{
    document::Document,
    editor,
    project_tree::{icon_of, Kinds},
    search::{Hit, ProjectSearch},
    settings::Settings,
    theme,
};

const ROW: f32 = 26.0;
/// Single letters are in nearly every line.
const SHORTEST: usize = 2;

#[derive(Default)]
pub struct SearchBox {
    pub open: bool,
    focus: bool,
    query: String,
    match_case: bool,
    search: Option<ProjectSearch>,
    searched: (String, bool),
    selected: usize,
    /// The file of the selected result, kept while moving within it.
    preview: Option<Document>,
}

impl SearchBox {
    pub fn open(&mut self, selected: String) {
        if !selected.is_empty() && !selected.contains('\n') {
            self.query = selected;
        }
        self.open = true;
        self.focus = true;
    }

    fn update(&mut self, root: &Path, ctx: &egui::Context) {
        let wanted = (self.query.clone(), self.match_case);
        if self.searched != wanted {
            self.searched = wanted;
            self.selected = 0;
            let long_enough = self.query.trim().chars().count() >= SHORTEST;
            let ctx = ctx.clone();
            self.search = long_enough
                .then(|| {
                    ProjectSearch::start(root, &self.query, self.match_case, move || {
                        ctx.request_repaint();
                    })
                })
                .flatten();
        }
        if let Some(search) = &mut self.search {
            search.poll();
        }
    }

    fn hit(&self) -> Option<&Hit> {
        self.search.as_ref()?.hits.get(self.selected)
    }

    fn load_preview(&mut self) {
        let path: Option<PathBuf> = self.hit().map(|h| h.path.clone());
        if self.preview.as_ref().map(|d| &d.path) != path.as_ref() {
            self.preview = path.and_then(|p| Document::open(&p).ok());
            if let Some(doc) = &mut self.preview {
                doc.refresh_syntax();
            }
        }
        if let (Some(hit), Some(doc)) = (self.search.as_ref().and_then(|s| s.hits.get(self.selected)), &mut self.preview) {
            let found = doc.position(hit.line, hit.col);
            doc.set_matches(vec![found..found + hit.len]);
        }
    }

    /// Returns the result to open.
    pub fn show(&mut self, ui: &Ui, root: &Path, kinds: &Kinds, settings: &Settings) -> Option<Hit> {
        if !self.open {
            return None;
        }
        self.update(root, ui.ctx());
        let count = self.search.as_ref().map_or(0, |s| s.hits.len());
        let (up, down, enter, escape) = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter), pressed(Key::Escape))
        });
        if down && self.selected + 1 < count {
            self.selected += 1;
        }
        if up {
            self.selected = self.selected.saturating_sub(1);
        }
        let moved = up || down;
        let mut chosen = self.hit().filter(|_| enter).cloned();
        self.load_preview();

        let window = ui.ctx().content_rect().size();
        let size = egui::vec2((window.x * 0.6).clamp(560.0, 1100.0), (window.y * 0.7).clamp(360.0, 820.0));
        let frame = egui::Frame::popup(ui.style()).inner_margin(0);
        let modal = egui::Modal::new(egui::Id::unique("search")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::Frame::new().inner_margin(12).show(ui, |ui| self.head(ui, count));
            line(ui);
            let preview = (size.y * 0.42).round();
            let list = ui.available_height() - preview;
            ui.allocate_ui(egui::vec2(size.x, list), |ui| {
                ui.set_min_size(egui::vec2(size.x, list));
                if let Some(hit) = self.results(ui, root, kinds, moved) {
                    chosen = Some(hit);
                }
            });
            line(ui);
            let area = ui.available_rect_before_wrap();
            ui.painter().rect_filled(area, 0.0, theme::editor());
            if let (Some(doc), Some(hit)) = (&self.preview, self.hit()) {
                editor::preview(ui, doc, hit.line, area, settings);
            }
        });
        if escape || modal.backdrop_response.clicked() || chosen.is_some() {
            self.open = false;
        }
        chosen
    }

    fn head(&mut self, ui: &mut Ui, count: usize) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Find in project").font(theme::strong(13.0)));
            let text = match &self.search {
                Some(s) if s.is_truncated() => format!("first {count} results"),
                Some(s) if count == 0 && !s.running => "nothing found".into(),
                Some(_) if count == 1 => "1 result".into(),
                Some(_) => format!("{count} results"),
                None => String::new(),
            };
            ui.colored_label(theme::muted(), text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.match_case, "Match case");
            });
        });
        ui.add_space(8.0);
        let field = TextEdit::singleline(&mut self.query)
            .hint_text("Text to find in all files")
            .font(FontId::proportional(15.0))
            .margin(egui::Margin::symmetric(10, 7))
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        if std::mem::take(&mut self.focus) || !field.has_focus() {
            field.request_focus();
        }
    }

    fn results(&mut self, ui: &mut Ui, root: &Path, kinds: &Kinds, moved: bool) -> Option<Hit> {
        let Some(search) = self.search.as_ref().filter(|s| !s.hits.is_empty()) else {
            let text = match &self.search {
                Some(s) if s.running => "Searching",
                Some(_) => "No file contains this text.",
                None => "Type at least two characters.",
            };
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                ui.colored_label(theme::muted(), text);
            });
            return None;
        };
        let mut chosen = None;
        let mut area = ScrollArea::vertical().auto_shrink(false);
        if moved {
            // Keeps the selected row near the middle while using the keys.
            let middle = ui.available_height() / 2.0;
            area = area.vertical_scroll_offset((self.selected as f32 * ROW - middle).max(0.0));
        }
        area.show_rows(ui, ROW, search.hits.len(), |ui, rows| {
            for i in rows {
                let hit = &search.hits[i];
                let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::click());
                let name = hit.path.file_name().unwrap_or_default().to_string_lossy();
                let place = format!("{name}:{}", hit.line + 1);
                row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &place));
                let on = i == self.selected;
                if on || row.hovered() {
                    let fill = if on { theme::selection() } else { theme::hover() };
                    ui.painter().rect_filled(rect, 0.0, fill);
                }
                let y = rect.center().y;
                icon_of(&hit.path, kinds).paint(ui.painter(), egui::pos2(rect.left() + 20.0, y), 15.0, theme::muted());
                let color = if on { theme::text() } else { theme::muted() };
                let right = egui::pos2(rect.right() - 14.0, y);
                let font = FontId::proportional(12.0);
                let shown = ui.painter().text(right, Align2::RIGHT_CENTER, &place, font, color);
                let limit = egui::Rect::from_min_max(rect.min, egui::pos2(shown.left() - 12.0, rect.bottom()));
                let painter = ui.painter().with_clip_rect(limit.intersect(ui.clip_rect()));
                let code = FontId::monospace(12.5);
                painter.text(egui::pos2(rect.left() + 36.0, y), Align2::LEFT_CENTER, &hit.text, code, theme::text());
                let inside = hit.path.strip_prefix(root).unwrap_or(&hit.path);
                let row = row.on_hover_text(inside.to_string_lossy());
                if row.double_clicked() {
                    chosen = Some(hit.clone());
                } else if row.clicked() {
                    self.selected = i;
                }
            }
        });
        chosen
    }
}

fn line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::border());
}

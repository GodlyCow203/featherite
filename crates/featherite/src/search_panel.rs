use std::path::Path;

use eframe::egui::{Key, RichText, ScrollArea, TextEdit, Ui};

use crate::{
    search::{Hit, ProjectSearch},
    theme,
};

#[derive(Default)]
pub struct SearchPanel {
    pub open: bool,
    focus: bool,
    query: String,
    match_case: bool,
    search: Option<ProjectSearch>,
}

impl SearchPanel {
    pub fn open(&mut self, selected: String) {
        if !selected.is_empty() && !selected.contains('\n') {
            self.query = selected;
        }
        self.open = true;
        self.focus = true;
    }

    /// Returns the result that was clicked.
    pub fn show(&mut self, ui: &mut Ui, root: &Path) -> Option<Hit> {
        if let Some(search) = &mut self.search {
            search.poll();
        }
        ui.horizontal(|ui| {
            let field = ui.add(
                TextEdit::singleline(&mut self.query).hint_text("Search in project").desired_width(300.0),
            );
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            let submitted = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let case_changed = ui.checkbox(&mut self.match_case, "Match case").changed();
            if ui.button("Search").clicked() || submitted || case_changed {
                let ctx = ui.ctx().clone();
                self.search = ProjectSearch::start(root, &self.query, self.match_case, move || {
                    ctx.request_repaint();
                });
            }
            if let Some(s) = &self.search {
                let text = match s.hits.len() {
                    _ if s.is_truncated() => format!("First {} results", s.hits.len()),
                    0 if !s.running => "No results".into(),
                    1 => "1 result".into(),
                    n => format!("{n} results"),
                };
                ui.label(RichText::new(text).color(theme::MUTED));
            }
            if ui.button("Close").clicked() {
                self.open = false;
            }
        });
        let search = self.search.as_ref()?;
        let mut clicked = None;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, 20.0, search.hits.len(), |ui, rows| {
            for hit in &search.hits[rows] {
                ui.horizontal(|ui| {
                    ui.set_height(20.0);
                    let name = hit.path.file_name().unwrap_or_default().to_string_lossy();
                    let place = format!("{name}:{}", hit.line + 1);
                    let link = ui.selectable_label(false, RichText::new(place).color(theme::ACCENT));
                    ui.label(RichText::new(&hit.text).monospace());
                    if link.clicked() {
                        clicked = Some(hit.clone());
                    }
                });
            }
        });
        clicked
    }
}

use eframe::egui::{self, Frame, Key, Margin, Modifiers, RichText, TextEdit, Ui};

use crate::{document::Document, search, theme};

/// Find and replace in the open file.
#[derive(Default)]
pub struct FindBar {
    pub open: bool,
    focus: bool,
    query: String,
    replacement: String,
    match_case: bool,
}

impl FindBar {
    pub fn open(&mut self, doc: &Document) {
        let selected = doc.selected_text();
        if !selected.is_empty() && !selected.contains('\n') {
            self.query = selected;
        }
        self.open = true;
        self.focus = true;
    }

    /// Returns true when the bar was closed and the editor should get focus.
    pub fn show(&mut self, ui: &mut Ui, doc: &mut Document) -> bool {
        if !self.open {
            doc.set_matches(Vec::new());
            return false;
        }
        let text = doc.buffer.rope().to_string();
        let found = search::find_all(&text, &self.query, self.match_case);
        let rope = doc.buffer.rope();
        let matches: Vec<_> =
            found.iter().map(|m| rope.byte_to_char(m.start)..rope.byte_to_char(m.end)).collect();
        doc.set_matches(matches);

        let mut close = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        Frame::new().fill(theme::panel()).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let field = ui.add(TextEdit::singleline(&mut self.query).hint_text("Find").desired_width(220.0));
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                let (enter, back) = ui.input(|i| (i.key_pressed(Key::Enter), i.modifiers.shift));
                let submitted = field.lost_focus() && enter;
                if submitted {
                    field.request_focus();
                }
                let previous = ui.button("Previous").on_hover_text("Shift+Enter").clicked();
                let next = ui.button("Next").on_hover_text("Enter").clicked();
                if previous || (submitted && back) {
                    doc.select_match(false);
                } else if next || submitted {
                    doc.select_match(true);
                }
                ui.checkbox(&mut self.match_case, "Match case");
                let count = match doc.matches().len() {
                    _ if self.query.is_empty() => String::new(),
                    0 => "No matches".into(),
                    1 => "1 match".into(),
                    n => format!("{n} matches"),
                };
                ui.label(RichText::new(count).color(theme::muted()));
                close |= ui.button("Close").on_hover_text("Esc").clicked();
            });
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.replacement)
                        .hint_text("Replace with")
                        .desired_width(220.0),
                );
                let any = !doc.matches().is_empty();
                if ui.add_enabled(any, egui::Button::new("Replace")).clicked() {
                    doc.replace_match(&self.replacement);
                }
                if ui.add_enabled(any, egui::Button::new("Replace all")).clicked() {
                    doc.replace_all_matches(&self.replacement);
                }
            });
        });
        if close {
            self.open = false;
            doc.set_matches(Vec::new());
        }
        close
    }
}

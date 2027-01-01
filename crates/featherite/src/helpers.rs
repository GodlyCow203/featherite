//! Small windows at the cursor: what can be fixed there, and which
//! parameters a call needs.

use std::path::PathBuf;

use eframe::egui::{self, text::LayoutJob, Align2, FontId, Key, Modifiers, Rect, Sense, TextFormat, Ui};
use featherite_java::signature::SignatureHelp;

use crate::{icons::Icon, inspection::Fix, theme};

/// The list of Alt+Enter.
pub struct Fixes {
    pub path: PathBuf,
    pub revision: u64,
    pub items: Vec<Fix>,
    selected: usize,
}

pub enum Action {
    None,
    Close,
    Use(Fix),
}

impl Fixes {
    pub fn new(path: PathBuf, revision: u64, items: Vec<Fix>) -> Self {
        Self { path, revision, items, selected: 0 }
    }

    /// Before the editor sees them.
    pub fn keys(&mut self, ui: &Ui) -> Action {
        let count = self.items.len();
        ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            if pressed(Key::ArrowDown) {
                self.selected = (self.selected + 1) % count;
            }
            if pressed(Key::ArrowUp) {
                self.selected = (self.selected + count - 1) % count;
            }
            if pressed(Key::Escape) {
                Action::Close
            } else if pressed(Key::Enter) {
                Action::Use(self.items[self.selected].clone())
            } else {
                Action::None
            }
        })
    }

    pub fn show(&mut self, ui: &Ui, caret: Rect) -> Action {
        let mut action = Action::None;
        egui::Area::new(egui::Id::unique("fixes"))
            .order(egui::Order::Foreground)
            .fixed_pos(caret.left_bottom() + egui::vec2(0.0, 3.0))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(5).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, fix) in self.items.iter().enumerate() {
                        let (rect, row) = ui.allocate_exact_size(egui::vec2(340.0, 28.0), Sense::click());
                        row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &fix.title));
                        if row.hovered() && ui.input(|i| i.pointer.is_moving()) {
                            self.selected = i;
                        }
                        if i == self.selected {
                            ui.painter().rect_filled(rect, 5.0, theme::selection());
                        }
                        let left = rect.left_center();
                        Icon::Check.paint(ui.painter(), left + egui::vec2(15.0, 0.0), 14.0, theme::go());
                        let at = left + egui::vec2(30.0, 0.0);
                        ui.painter().text(at, Align2::LEFT_CENTER, &fix.title, FontId::proportional(13.0), theme::text());
                        if row.clicked() {
                            action = Action::Use(fix.clone());
                        }
                    }
                });
            });
        action
    }
}

/// `add(int index, E item)` as its name and its parameters.
fn split(option: &str) -> (&str, Vec<&str>) {
    let Some((name, rest)) = option.split_once('(') else { return (option, Vec::new()) };
    let inside = rest.strip_suffix(')').unwrap_or(rest);
    let (mut parts, mut start, mut depth) = (Vec::new(), 0, 0usize);
    for (i, c) in inside.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(inside[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if !inside[start..].trim().is_empty() {
        parts.push(inside[start..].trim());
    }
    (name, parts)
}

/// Above the line, as suggestions open below it.
pub fn parameters(ui: &Ui, help: &SignatureHelp, caret: Rect) {
    const MOST: usize = 5;
    let first = help.best.saturating_sub(MOST / 2).min(help.options.len().saturating_sub(MOST));
    egui::Area::new(egui::Id::unique("parameters"))
        .order(egui::Order::Foreground)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(caret.left_top() - egui::vec2(8.0, 3.0))
        .constrain(true)
        .interactable(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(10, 7)).show(ui, |ui| {
                ui.set_max_width(700.0);
                ui.spacing_mut().item_spacing.y = 3.0;
                for (i, option) in help.options.iter().enumerate().skip(first).take(MOST) {
                    ui.add(egui::Label::new(signature(option, help.argument, i == help.best)).wrap());
                }
                let more = help.options.len().saturating_sub(MOST);
                if more > 0 {
                    ui.label(egui::RichText::new(format!("{more} more")).small().color(theme::muted()));
                }
            });
        });
}

fn signature(option: &str, argument: usize, best: bool) -> LayoutJob {
    let (_, parts) = split(option);
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    let quiet = TextFormat::simple(font.clone(), theme::muted());
    if parts.is_empty() {
        job.append("no parameters", 0.0, quiet);
        return job;
    }
    // Everything behind the last one belongs to it, as in `of(E... items)`.
    let spread = parts.last().is_some_and(|p| p.contains("..."));
    let current = if spread { argument.min(parts.len() - 1) } else { argument };
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            job.append(", ", 0.0, quiet.clone());
        }
        let format = match best && i == current {
            true => TextFormat { background: theme::selection(), ..TextFormat::simple(font.clone(), theme::text()) },
            false if best => TextFormat::simple(font.clone(), theme::text()),
            false => quiet.clone(),
        };
        job.append(part, 0.0, format);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_split_at_the_right_commas() {
        assert_eq!(split("put(Map<String, Integer> map, int... n)"), ("put", vec!["Map<String, Integer> map", "int... n"]));
        assert_eq!(split("size()"), ("size", vec![]));
    }
}

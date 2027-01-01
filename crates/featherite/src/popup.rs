use std::path::PathBuf;

use eframe::egui::{
    self, text::LayoutJob, Align2, Color32, FontId, Frame, Key, Modifiers, Pos2, Rect, Sense,
    TextFormat, Ui,
};
use featherite_java::complete::{Item, Kind};

use crate::theme;

const ROWS: usize = 10;
const ROW_HEIGHT: f32 = 22.0;
const WIDTH: f32 = 560.0;

/// The list of suggestions under the cursor.
pub struct Popup {
    pub path: PathBuf,
    /// Char offset where the word being completed starts.
    pub start: usize,
    pub items: Vec<Item>,
    selected: usize,
}

pub enum Action {
    None,
    Close,
    Accept,
}

impl Popup {
    pub fn new(path: PathBuf, start: usize, items: Vec<Item>) -> Self {
        Self { path, start, items, selected: 0 }
    }

    pub fn selected(&self) -> &Item {
        &self.items[self.selected]
    }

    /// Takes the keys that belong to the popup before the editor sees them.
    pub fn keys(&mut self, ui: &Ui) -> Action {
        let last = self.items.len() - 1;
        ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            if pressed(Key::ArrowDown) {
                self.selected = if self.selected == last { 0 } else { self.selected + 1 };
            }
            if pressed(Key::ArrowUp) {
                self.selected = self.selected.checked_sub(1).unwrap_or(last);
            }
            if pressed(Key::PageDown) {
                self.selected = (self.selected + ROWS).min(last);
            }
            if pressed(Key::PageUp) {
                self.selected = self.selected.saturating_sub(ROWS);
            }
            if pressed(Key::Escape) {
                Action::Close
            } else if pressed(Key::Enter) || pressed(Key::Tab) {
                Action::Accept
            } else {
                Action::None
            }
        })
    }

    pub fn show(&mut self, ui: &Ui, caret: Rect) -> Action {
        let shown = self.items.len().min(ROWS);
        let first = (self.selected + 1).saturating_sub(ROWS);
        let height = shown as f32 * ROW_HEIGHT + 10.0;
        let screen = ui.ctx().content_rect();
        let below = caret.bottom() + height < screen.bottom();
        let y = if below { caret.bottom() + 2.0 } else { caret.top() - height - 2.0 };
        let x = caret.left().min(screen.right() - WIDTH - 24.0).max(screen.left());

        let mut action = Action::None;
        egui::Area::new(egui::Id::unique("completions"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ui.ctx(), |ui| {
                Frame::popup(ui.style()).inner_margin(4).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, item) in self.items.iter().enumerate().skip(first).take(ROWS) {
                        if row(ui, item, i == self.selected) {
                            self.selected = i;
                            action = Action::Accept;
                        }
                    }
                });
            });
        action
    }
}

fn kind_style(kind: Kind) -> (&'static str, Color32) {
    use featherite_java::syntax::Token;
    match kind {
        Kind::Local => ("var", theme::text()),
        Kind::Field => ("field", theme::token(Token::Field)),
        Kind::Method => ("method", theme::token(Token::Method)),
        Kind::Class => ("class", theme::token(Token::Type)),
        Kind::Package => ("package", theme::muted()),
        Kind::Keyword => ("keyword", theme::token(Token::Keyword)),
    }
}

/// Returns true when the row was clicked.
fn row(ui: &mut Ui, item: &Item, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(WIDTH, ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}{}", item.label, item.params))
    });
    if selected || response.hovered() {
        let fill = if selected { theme::selection() } else { theme::border() };
        ui.painter().rect_filled(rect, 3.0, fill);
    }
    let (kind, color) = kind_style(item.kind);
    let mono = FontId::monospace(13.0);
    let small = FontId::proportional(11.5);
    let y = rect.center().y;
    let detail = ui.painter().text(
        Pos2::new(rect.right() - 8.0, y),
        Align2::RIGHT_CENTER,
        &item.detail,
        small.clone(),
        theme::muted(),
    );
    ui.painter().text(Pos2::new(rect.left() + 8.0, y), Align2::LEFT_CENTER, kind, small, theme::muted());

    let mut name = TextFormat::simple(mono.clone(), color);
    if item.deprecated {
        name.strikethrough = egui::Stroke::new(1.0, color);
    }
    let mut job = LayoutJob::default();
    job.append(&item.label, 0.0, name);
    job.append(&item.params, 0.0, TextFormat::simple(mono, theme::muted()));
    let galley = ui.painter().layout_job(job);
    let text_area = Rect::from_min_max(
        Pos2::new(rect.left() + 66.0, rect.top()),
        Pos2::new(detail.left() - 10.0, rect.bottom()),
    );
    let at = Pos2::new(text_area.left(), y - galley.size().y / 2.0);
    ui.painter().with_clip_rect(text_area.intersect(ui.clip_rect())).galley(at, galley, theme::text());
    response.clicked()
}

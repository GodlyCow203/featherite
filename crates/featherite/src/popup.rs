use std::path::PathBuf;

use eframe::egui::{
    self, text::LayoutJob, Align2, Color32, FontId, Frame, Key, Modifiers, Pos2, Rect, Sense,
    TextFormat, Ui,
};
use featherite_java::{
    classfile::{ANNOTATION, ENUM, INTERFACE},
    complete::{Item, Kind},
};

use crate::{icons::Icon, settings::Settings, theme};

const ROW_HEIGHT: f32 = 22.0;
const WIDTH: f32 = 560.0;
const FOOTER: f32 = 26.0;

/// The list of suggestions under the cursor.
pub struct Popup {
    pub path: PathBuf,
    /// Char offset where the word being completed starts.
    pub start: usize,
    pub items: Vec<Item>,
    selected: usize,
}

/// What choosing a class does, apart from writing its name.
fn consequence(item: &Item) -> Option<String> {
    if item.kind != Kind::Class {
        return None;
    }
    if let Some(class) = &item.import {
        return Some(format!("Adds import {class}"));
    }
    let is_full = !item.detail.is_empty() && item.insert == format!("{}.{}", item.detail, item.label);
    is_full.then(|| format!("Writes the full name, because {} is already another class here", item.label))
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
    pub fn keys(&mut self, ui: &Ui, settings: &Settings) -> Action {
        let rows = settings.suggestion_rows;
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
                self.selected = (self.selected + rows).min(last);
            }
            if pressed(Key::PageUp) {
                self.selected = self.selected.saturating_sub(rows);
            }
            if pressed(Key::Escape) {
                Action::Close
            } else if settings.enter_accepts && pressed(Key::Enter) || pressed(Key::Tab) {
                Action::Accept
            } else {
                Action::None
            }
        })
    }

    pub fn show(&mut self, ui: &Ui, caret: Rect, settings: &Settings) -> Action {
        let rows = settings.suggestion_rows;
        let shown = self.items.len().min(rows);
        let first = (self.selected + 1).saturating_sub(rows);
        // Stays while going through the list, so that nothing jumps.
        let has_footer = self.items.iter().any(|i| consequence(i).is_some());
        let height = shown as f32 * ROW_HEIGHT + 10.0 + if has_footer { FOOTER } else { 0.0 };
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
                    for (i, item) in self.items.iter().enumerate().skip(first).take(rows) {
                        let twins = item.kind == Kind::Class && self.items.iter().filter(|o| o.kind == Kind::Class && o.label == item.label).count() > 1;
                        if row(ui, item, i == self.selected, twins) {
                            self.selected = i;
                            action = Action::Accept;
                        }
                    }
                    if has_footer {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(WIDTH, FOOTER), Sense::hover());
                        ui.painter().hline(rect.x_range(), rect.top() + 2.0, egui::Stroke::new(1.0, theme::border()));
                        let text = consequence(&self.items[self.selected]).unwrap_or_default();
                        let at = Pos2::new(rect.left() + 8.0, rect.center().y + 2.0);
                        ui.painter().text(at, Align2::LEFT_CENTER, text, FontId::proportional(12.0), theme::muted());
                    }
                });
            });
        action
    }
}

fn kind_color(kind: Kind) -> Color32 {
    use featherite_java::syntax::Token;
    match kind {
        Kind::Local | Kind::Class => theme::text(),
        Kind::Field => theme::token(Token::Field),
        Kind::Method => theme::token(Token::Method),
        Kind::Package => theme::muted(),
        Kind::Keyword => theme::token(Token::Keyword),
        Kind::Template => theme::accent(),
    }
}

/// A picture for classes, and a letter for the rest.
fn mark(ui: &Ui, item: &Item, at: Pos2) {
    let icon = match item.kind {
        Kind::Class if item.flags & ANNOTATION != 0 => Icon::Annotation,
        Kind::Class if item.flags & INTERFACE != 0 => Icon::Interface,
        Kind::Class if item.flags & ENUM != 0 => Icon::Enum,
        Kind::Class => Icon::Class,
        Kind::Package => Icon::Package,
        Kind::Keyword => return,
        Kind::Local | Kind::Field | Kind::Method | Kind::Template => {
            let letter = match item.kind {
                Kind::Local => "v",
                Kind::Field => "f",
                Kind::Template => "t",
                _ => "m",
            };
            let color = if item.kind == Kind::Local { theme::muted() } else { kind_color(item.kind) };
            ui.painter().text(at, Align2::CENTER_CENTER, letter, FontId::monospace(12.0), color);
            return;
        }
    };
    icon.paint(ui.painter(), at, 15.0, icon.color());
}

/// Returns true when the row was clicked. `twins` says that another class has
/// the same name, so the package is what matters.
fn row(ui: &mut Ui, item: &Item, selected: bool, twins: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(WIDTH, ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}{}", item.label, item.params))
    });
    if selected || response.hovered() {
        let fill = if selected { theme::selection() } else { theme::border() };
        ui.painter().rect_filled(rect, 3.0, fill);
    }
    let color = kind_color(item.kind);
    let mono = FontId::monospace(13.0);
    let small = FontId::proportional(11.5);
    let y = rect.center().y;
    mark(ui, item, Pos2::new(rect.left() + 15.0, y));
    // The package of a class belongs to its name.
    let is_class = item.kind == Kind::Class;
    let detail = ui.painter().text(
        Pos2::new(rect.right() - 8.0, y),
        Align2::RIGHT_CENTER,
        if is_class { "" } else { &item.detail },
        small.clone(),
        theme::muted(),
    );

    let mut name = TextFormat::simple(mono.clone(), color);
    if item.deprecated {
        name.strikethrough = egui::Stroke::new(1.0, color);
    }
    let mut job = LayoutJob::default();
    job.append(&item.label, 0.0, name);
    job.append(&item.params, 0.0, TextFormat::simple(mono, theme::muted()));
    if is_class && !item.detail.is_empty() {
        let (font, color) = if twins { (FontId::proportional(13.0), theme::text()) } else { (small, theme::muted()) };
        let format = TextFormat { valign: egui::Align::Center, ..TextFormat::simple(font, color) };
        job.append(&item.detail, 10.0, format);
    }
    let galley = ui.painter().layout_job(job);
    let text_area = Rect::from_min_max(
        Pos2::new(rect.left() + 30.0, rect.top()),
        Pos2::new(detail.left() - 10.0, rect.bottom()),
    );
    let at = Pos2::new(text_area.left(), y - galley.size().y / 2.0);
    ui.painter().with_clip_rect(text_area.intersect(ui.clip_rect())).galley(at, galley, theme::text());
    response.clicked()
}

//! What the checks found in a file: the counter in its top right corner and
//! the list below it.

use std::ops::Range;

use eframe::egui::{self, Color32, Label, Rect, RichText, ScrollArea, Sense, Ui};
use featherite_java::syntax::Token;

use crate::{
    dock,
    document::Document,
    icons::Icon,
    settings::Settings,
    theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Error,
    Warning,
    Typo,
}

/// A change that solves a finding. All ranges count chars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    pub range: Range<usize>,
    pub message: String,
    pub fixes: Vec<Fix>,
}

impl Finding {
    pub fn is_unused_import(&self) -> bool {
        self.kind == Kind::Warning && self.message.contains("import")
    }

    /// Whether the user wants to see it.
    pub fn is_wanted(&self, settings: &Settings) -> bool {
        match self.kind {
            Kind::Error => true,
            Kind::Typo => settings.spelling,
            Kind::Warning if self.message.contains("NullPointerException") => settings.warnings && settings.null_warnings,
            Kind::Warning if self.is_unused_import() => settings.warnings && settings.import_warnings,
            Kind::Warning => settings.warnings,
        }
    }
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Error, Self::Warning, Self::Typo];

    pub fn color(self) -> Color32 {
        match self {
            Self::Error => theme::error(),
            Self::Warning => theme::token(Token::Annotation),
            Self::Typo => theme::token(Token::String),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Error => Icon::Problems,
            Self::Warning => Icon::Warning,
            Self::Typo => Icon::Spelling,
        }
    }

    fn count(self, n: usize) -> String {
        let word = match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Typo => "typo",
        };
        if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
    }
}

fn counts(doc: &Document) -> [(Kind, usize); 3] {
    let findings = doc.findings();
    Kind::ALL.map(|k| (k, findings.iter().filter(|f| f.kind == k).count()))
}

/// Icon and number for each kind. Returns true when it was clicked.
pub fn counter(ui: &mut Ui, doc: &Document, window: Rect, open: bool) -> bool {
    let counts = counts(doc);
    let shown: Vec<_> = counts.iter().filter(|(_, n)| *n > 0).collect();
    if shown.is_empty() && !doc.is_checked() {
        return false;
    }
    let width = if shown.is_empty() { 28.0 } else { shown.len() as f32 * 40.0 + 8.0 };
    let corner = egui::pos2(window.right() - width - 14.0, window.top() + 4.0);
    let area = Rect::from_min_size(corner, egui::vec2(width, 24.0));
    let response = ui.interact(area, ui.scope_id().with("counter"), Sense::click());
    let text = if shown.is_empty() {
        "No problems found".to_owned()
    } else {
        shown.iter().map(|(k, n)| k.count(*n)).collect::<Vec<_>>().join(", ")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    let fill = if open || response.hovered() { theme::raised() } else { theme::editor() };
    ui.painter().rect_filled(area, 4.0, fill);
    if shown.is_empty() {
        Icon::Check.paint(ui.painter(), area.center(), 16.0, theme::go());
    }
    for (i, (kind, n)) in shown.into_iter().enumerate() {
        let at = area.left_center() + egui::vec2(15.0 + i as f32 * 40.0, 0.0);
        kind.icon().paint(ui.painter(), at, 15.0, kind.color());
        let font = egui::FontId::proportional(12.5);
        let at = at + egui::vec2(11.0, 0.0);
        ui.painter().text(at, egui::Align2::LEFT_CENTER, n, font, theme::text());
    }
    response.on_hover_text(text).clicked()
}

pub enum Action {
    None,
    Close,
    Go(usize),
    Fix(Fix),
}

/// The findings as a list, as wide as the file.
pub fn list(ui: &mut Ui, doc: &Document) -> Action {
    let mut action = Action::None;
    let title = format!("Problems in {}", doc.title());
    let open = dock::title(ui, &title, |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (kind, n) in counts(doc).into_iter().rev().filter(|(_, n)| *n > 0) {
            ui.label(RichText::new(kind.count(n)).small().color(kind.color()));
        }
    });
    if !open {
        return Action::Close;
    }
    if doc.findings().is_empty() {
        ui.colored_label(theme::muted(), "No problems found in this file.");
        return action;
    }
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for finding in doc.findings() {
            ui.horizontal(|ui| {
                ui.set_min_height(24.0);
                let (spot, _) = ui.allocate_exact_size(egui::Vec2::splat(16.0), Sense::hover());
                finding.kind.icon().paint(ui.painter(), spot.center(), 15.0, finding.kind.color());
                let line = doc.buffer.line_col(finding.range.start.min(doc.buffer.len_chars())).0 + 1;
                let message = Label::new(&finding.message).sense(Sense::click());
                if ui.add(message).clicked() {
                    action = Action::Go(finding.range.start);
                }
                ui.label(RichText::new(format!("line {line}")).small().color(theme::muted()));
                for fix in &finding.fixes {
                    if ui.small_button(&fix.title).clicked() {
                        action = Action::Fix(fix.clone());
                    }
                }
            });
        }
    });
    action
}

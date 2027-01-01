//! What is below the mouse: the declaration of a name, and what is wrong
//! there with ways to fix it.

use std::{ops::Range, path::PathBuf};

use eframe::egui::{self, Rect, RichText, Ui};

use featherite_java::syntax::Token;

use crate::{
    document::Document,
    engine::Info,
    inspection::{self, Finding, Fix},
    markdown, theme,
};

/// Seconds the mouse has to rest.
const REST: f64 = 0.4;

pub struct Hint {
    pub path: PathBuf,
    pub revision: u64,
    /// The name below the mouse, in chars.
    pub range: Range<usize>,
    area: Rect,
    since: f64,
    pub asked: bool,
    pub info: Option<Info>,
    /// Where it is shown. The mouse can go there to press a button.
    card: Option<Rect>,
}

impl Hint {
    /// The hint for what the mouse points at now. Keeps the old one while
    /// it is the same, or the mouse is on its way to it.
    pub fn follow(old: Option<Self>, doc: &Document, ui: &Ui) -> Option<Self> {
        let revision = doc.buffer.revision();
        let old = old.filter(|h| h.path == doc.path && h.revision == revision);
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if let Some(old) = old {
            let reach = old.card.map(|c| c.union(old.area).expand(3.0));
            let same = doc.pointed.as_ref().is_some_and(|p| p.0 == old.range);
            if same || reach.zip(pointer).is_some_and(|(r, p)| r.contains(p)) {
                return Some(old);
            }
        }
        let (range, area) = doc.pointed.clone()?;
        let since = ui.input(|i| i.time);
        Some(Self { path: doc.path.clone(), revision, range, area, since, asked: false, info: None, card: None })
    }

    /// Whether the mouse has rested for long enough.
    pub fn is_due(&self, ui: &Ui) -> bool {
        let left = REST - (ui.input(|i| i.time) - self.since);
        if left > 0.0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
        left <= 0.0
    }

    pub fn show(&mut self, ui: &Ui, doc: &Document) -> Option<Fix> {
        let here: Vec<&Finding> = doc
            .findings()
            .iter()
            .filter(|f| f.range.start < self.range.end.max(self.range.start + 1) && f.range.end > self.range.start)
            .collect();
        if here.is_empty() && self.info.is_none() {
            return None;
        }
        let mut chosen = None;
        let shown = egui::Area::new(egui::Id::unique("hint"))
            .order(egui::Order::Foreground)
            .fixed_pos(self.area.left_bottom() + egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
                    ui.set_max_width(600.0);
                    for (i, finding) in here.iter().enumerate() {
                        if i > 0 {
                            ui.separator();
                        }
                        chosen = chosen.take().or(problem(ui, finding, doc));
                    }
                    if let Some(info) = &self.info {
                        if !here.is_empty() {
                            ui.separator();
                        }
                        details(ui, info);
                    }
                });
            });
        self.card = Some(shown.response.rect);
        chosen
    }
}

/// One problem with its reason. Returns the fix that was chosen.
fn problem(ui: &mut Ui, finding: &Finding, doc: &Document) -> Option<Fix> {
    ui.horizontal_top(|ui| {
        let (spot, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
        finding.kind.icon().paint(ui.painter(), spot.center(), 15.0, finding.kind.color());
        ui.add(egui::Label::new(RichText::new(&finding.message).font(theme::strong(13.0))).wrap());
    });
    let margin = egui::Margin { left: 26, right: 0, top: 2, bottom: 3 };
    let shown = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.set_max_width(480.0);
        markdown::small(ui, &finding.details);
        if let Some(line) = finding.related_line(doc) {
            inspection::excerpt(ui, &[line]);
        }
        let mut chosen = None;
        if !finding.fixes.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for fix in finding.fixes.iter().take(4) {
                    if ui.button(&fix.title).clicked() {
                        chosen = Some(fix.clone());
                    }
                }
            });
        }
        chosen
    });
    shown.inner
}

fn details(ui: &mut Ui, info: &Info) {
    ui.add(egui::Label::new(declaration(&info.declaration)).wrap());
    if let Some(about) = &info.about {
        ui.add_space(4.0);
        ui.separator();
        let area = egui::ScrollArea::vertical().id_salt("about").max_height(280.0);
        area.show(ui, |ui| markdown::show(ui, about));
    }
    if !info.from.is_empty() {
        ui.add_space(2.0);
        ui.label(RichText::new(&info.from).small().color(theme::muted()));
    }
}

/// A line of Java in the colours of the editor.
fn declaration(text: &str) -> egui::text::LayoutJob {
    const WORDS: [&str; 22] = [
        "public", "protected", "private", "static", "final", "abstract", "class", "interface", "@interface", "enum",
        "extends", "implements", "void", "int", "long", "boolean", "double", "float", "char", "byte", "short", "super",
    ];
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(13.0);
    for part in text.split_inclusive([' ', '(', '<', ',', '[', ')', '>']) {
        let word = part.trim_end_matches([' ', '(', '<', ',', '[', ')', '>']);
        let color = match WORDS.contains(&word) {
            true => theme::token(Token::Keyword),
            false if part.ends_with('(') => theme::token(Token::Method),
            false => theme::text(),
        };
        job.append(word, 0.0, egui::TextFormat::simple(font.clone(), color));
        job.append(&part[word.len()..], 0.0, egui::TextFormat::simple(font.clone(), theme::text()));
    }
    job
}

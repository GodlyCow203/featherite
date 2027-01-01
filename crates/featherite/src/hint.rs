//! What is below the mouse: the declaration of a name, and what is wrong
//! there with ways to fix it.

use std::{ops::Range, path::PathBuf};

use eframe::egui::{self, Rect, RichText, Ui};

use crate::{
    document::Document,
    inspection::{Finding, Fix},
    theme,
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
    pub text: Option<String>,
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
        Some(Self { path: doc.path.clone(), revision, range, area, since, asked: false, text: None, card: None })
    }

    /// Whether the mouse has rested for long enough.
    pub fn is_due(&self, ui: &Ui) -> bool {
        let left = REST - (ui.input(|i| i.time) - self.since);
        if left > 0.0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
        left <= 0.0
    }

    pub fn show(&mut self, ui: &Ui, findings: &[Finding]) -> Option<Fix> {
        let here: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.range.start < self.range.end.max(self.range.start + 1) && f.range.end > self.range.start)
            .collect();
        if here.is_empty() && self.text.is_none() {
            return None;
        }
        let mut chosen = None;
        let shown = egui::Area::new(egui::Id::unique("hint"))
            .order(egui::Order::Foreground)
            .fixed_pos(self.area.left_bottom() + egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
                    ui.set_max_width(560.0);
                    for finding in &here {
                        ui.horizontal_top(|ui| {
                            let (spot, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                            finding.kind.icon().paint(ui.painter(), spot.center(), 15.0, finding.kind.color());
                            ui.add(egui::Label::new(&finding.message).wrap());
                        });
                        if !finding.fixes.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(26.0);
                                for fix in finding.fixes.iter().take(4) {
                                    if ui.button(&fix.title).clicked() {
                                        chosen = Some(fix.clone());
                                    }
                                }
                            });
                        }
                    }
                    if let Some(text) = &self.text {
                        if !here.is_empty() {
                            ui.separator();
                        }
                        ui.add(egui::Label::new(RichText::new(text).monospace().color(theme::text())).wrap());
                    }
                });
            });
        self.card = Some(shown.response.rect);
        chosen
    }
}

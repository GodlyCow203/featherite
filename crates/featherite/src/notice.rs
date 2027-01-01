//! Messages in the corner of the window that go away by themselves.

use eframe::egui::{self, Align2, Label, RichText, Ui};

use crate::{
    icons::{self, Icon},
    theme,
};

const MOST: usize = 4;

struct Notice {
    text: String,
    /// Offers to take back what was done.
    undo: bool,
    /// Seconds until it is gone.
    left: f32,
    id: u64,
}

#[derive(Default)]
pub struct Notices {
    shown: Vec<Notice>,
    next: u64,
}

/// What belongs into the status bar, as nobody has to react to it.
pub fn is_routine(text: &str) -> bool {
    text.starts_with("Saved ") || text.ends_with("library classes ready") || text.starts_with("No JDK found")
}

fn is_error(text: &str) -> bool {
    text.starts_with("Can't") || text.contains("failed")
}

fn is_good(text: &str) -> bool {
    ["Now on ", "Added", "Renamed ", "Moved ", "Brought back "].iter().any(|start| text.starts_with(start))
}

impl Notices {
    pub fn push(&mut self, text: String, undo: bool) {
        // The same thing again only stays longer.
        self.shown.retain(|n| n.text != text);
        let left = if undo || is_error(&text) { 9.0 } else { 5.0 };
        self.shown.push(Notice { text, undo, left, id: self.next });
        self.next += 1;
        if self.shown.len() > MOST {
            self.shown.remove(0);
        }
    }

    /// Returns the message of what should be undone.
    pub fn show(&mut self, ui: &Ui) -> Option<String> {
        if self.shown.is_empty() {
            return None;
        }
        let mut undo = None;
        let time = ui.input(|i| i.stable_dt).min(0.1);
        egui::Area::new(egui::Id::unique("notices"))
            .anchor(Align2::RIGHT_BOTTOM, [-56.0, -40.0])
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for notice in &mut self.shown {
                    let area = ui.push_id(notice.id, |ui| {
                        ui.set_opacity((notice.left / 0.3).clamp(0.0, 1.0));
                        let frame = egui::Frame::popup(ui.style()).inner_margin(12);
                        frame.show(ui, |ui| one(ui, notice, &mut undo)).response.rect
                    });
                    // It stays for as long as somebody reads it.
                    if !ui.rect_contains_pointer(area.inner) {
                        notice.left -= time;
                    }
                }
            });
        self.shown.retain(|n| n.left > 0.0);
        let fading = self.shown.iter().any(|n| n.left < 0.4);
        let wait = if fading { 0.0 } else { 0.1 };
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(wait));
        undo
    }
}

fn one(ui: &mut Ui, notice: &mut Notice, undo: &mut Option<String>) {
    ui.set_width(330.0);
    ui.horizontal_top(|ui| {
        let (spot, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
        let (icon, color) = match () {
            () if is_error(&notice.text) => (Icon::Problems, theme::error()),
            () if notice.undo || is_good(&notice.text) => (Icon::Check, theme::go()),
            () => (Icon::Problems, theme::muted()),
        };
        icon.paint(ui.painter(), spot.center(), 17.0, color);
        ui.vertical(|ui| {
            ui.set_width(256.0);
            ui.add(Label::new(RichText::new(&notice.text)).wrap());
            if notice.undo && ui.button("Undo").clicked() {
                *undo = Some(notice.text.clone());
                notice.left = 0.0;
            }
        });
        if icons::small(ui, Icon::Close, "Hide this message").clicked() {
            notice.left = 0.0;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_message_is_shown_once() {
        let mut notices = Notices::default();
        for i in 0..6 {
            notices.push(format!("Can't do {}", i % 5), false);
        }
        let texts: Vec<&str> = notices.shown.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, ["Can't do 2", "Can't do 3", "Can't do 4", "Can't do 0"]);
        assert!(is_routine("Saved A.java") && !is_routine("Can't save A.java"));
    }
}

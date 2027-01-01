//! The window for finding, installing and removing plugins.

use std::{sync::mpsc::{self, Receiver}, thread};

use eframe::egui::{self, Align2, FontId, Key, RichText, ScrollArea, Sense, TextEdit, Ui};

use crate::{
    icons::{self, Icon},
    plugins::{self, Offer, Store},
    theme,
};

pub struct Marketplace {
    offers: Vec<Offer>,
    query: String,
    only_installed: bool,
    selected: usize,
    /// Id of the plugin that is being fetched.
    fetching: Option<(String, Receiver<Result<String, String>>)>,
    problem: Option<String>,
}

impl Marketplace {
    pub fn new() -> Self {
        Self {
            offers: plugins::offers(),
            query: String::new(),
            only_installed: false,
            selected: 0,
            fetching: None,
            problem: None,
        }
    }

    fn install(&mut self, offer: Offer, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (id, ctx) = (offer.id.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(plugins::fetch(&offer));
            ctx.request_repaint();
        });
        self.fetching = Some((id, rx));
        self.problem = None;
    }

    /// Returns whether the window stays open, and whether plugins changed.
    pub fn show(&mut self, ui: &Ui, store: &mut Store) -> (bool, bool) {
        let mut changed = false;
        if let Some(result) = self.fetching.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            self.fetching = None;
            match result.and_then(|text| store.add(&text)) {
                Ok(()) => changed = true,
                Err(e) => self.problem = Some(e),
            }
        }
        let mut open = true;
        let window = ui.ctx().content_rect().size();
        let size = egui::vec2((window.x * 0.7).clamp(640.0, 980.0), (window.y * 0.8).clamp(400.0, 700.0));
        let frame = egui::Frame::popup(ui.style()).inner_margin(0);
        let modal = egui::Modal::new(egui::Id::unique("plugins")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            let whole = ui.max_rect();
            let side = egui::Rect::from_min_size(whole.min, egui::vec2(300.0, whole.height()));
            let rest = egui::Rect::from_min_max(egui::pos2(side.right() + 1.0, whole.top()), whole.max);
            ui.painter().vline(side.right(), whole.y_range(), egui::Stroke::new(1.0, theme::border()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(side.shrink(10.0)), |ui| self.list(ui, store));
            let inner = rest.shrink2(egui::vec2(24.0, 14.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                let (stay, removed) = self.details(ui, store);
                open = stay;
                changed |= removed;
            });
            ui.advance_cursor_after_rect(whole);
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        (open && !escape && !modal.backdrop_response.clicked(), changed)
    }

    fn shown(&self, store: &Store) -> Vec<usize> {
        let wanted = self.query.trim().to_lowercase();
        let fits = |o: &Offer| {
            let text = format!("{} {} {}", o.name, o.description, o.author).to_lowercase();
            text.contains(&wanted) && (!self.only_installed || store.has(&o.id))
        };
        (0..self.offers.len()).filter(|i| fits(&self.offers[*i])).collect()
    }

    fn list(&mut self, ui: &mut Ui, store: &Store) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.only_installed, false, "Marketplace");
            let label = match store.plugins.len() {
                0 => "Installed".into(),
                n => format!("Installed {n}"),
            };
            ui.selectable_value(&mut self.only_installed, true, label);
        });
        ui.add_space(4.0);
        ui.add(
            TextEdit::singleline(&mut self.query)
                .hint_text("Search plugins")
                .margin(egui::Margin::symmetric(8, 5))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        let shown = self.shown(store);
        if !shown.contains(&self.selected) {
            self.selected = shown.first().copied().unwrap_or(usize::MAX);
        }
        if shown.is_empty() {
            let text = if self.only_installed && self.query.is_empty() {
                "No plugin is installed yet."
            } else {
                "No plugin matches."
            };
            ui.colored_label(theme::muted(), text);
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for i in shown {
                let offer = &self.offers[i];
                let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.0), Sense::click());
                row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} plugin", offer.name)));
                if self.selected == i || row.hovered() {
                    let fill = if self.selected == i { theme::raised() } else { theme::hover() };
                    ui.painter().rect_filled(rect, 5.0, fill);
                }
                let left = rect.left_center();
                Icon::Plugin.paint(ui.painter(), left + egui::vec2(24.0, 0.0), 26.0, theme::accent());
                let at = left + egui::vec2(48.0, 0.0);
                let text = |dy: f32, text: &str, size: f32, color| {
                    let at = at + egui::vec2(0.0, dy);
                    ui.painter().text(at, Align2::LEFT_CENTER, text, FontId::proportional(size), color);
                };
                text(-9.0, &offer.name, 13.5, theme::text());
                text(10.0, &format!("{} {}", offer.author, offer.version), 12.0, theme::muted());
                if store.has(&offer.id) {
                    let at = rect.right_center() - egui::vec2(18.0, 0.0);
                    Icon::Check.paint(ui.painter(), at, 16.0, theme::go());
                }
                if row.clicked() {
                    self.selected = i;
                }
            }
        });
    }

    fn details(&mut self, ui: &mut Ui, store: &mut Store) -> (bool, bool) {
        let (mut open, mut removed) = (true, false);
        let offer = self.offers.get(self.selected).cloned();
        let size = egui::vec2(ui.available_width(), 30.0);
        ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.heading(offer.as_ref().map_or("Plugins", |o| o.name.as_str()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                open = !icons::small(ui, Icon::Close, "Close plugins").clicked();
            });
        });
        let Some(offer) = offer else { return (open, removed) };
        ui.colored_label(theme::muted(), format!("Version {} by {}", offer.version, offer.author));
        ui.add_space(8.0);
        let installed = store.plugins.iter().find(|p| p.id == offer.id).cloned();
        let busy = self.fetching.as_ref().is_some_and(|(id, _)| *id == offer.id);
        ui.horizontal(|ui| match &installed {
            _ if busy => {
                ui.spinner();
                ui.label("Installing");
            }
            Some(plugin) => {
                if plugin.version != offer.version && ui.button(format!("Update to {}", offer.version)).clicked() {
                    self.install(offer.clone(), ui.ctx());
                }
                if ui.button("Remove").clicked() {
                    match store.remove(&offer.id) {
                        Ok(()) => removed = true,
                        Err(e) => self.problem = Some(e),
                    }
                }
            }
            None => {
                let text = RichText::new("Install").color(egui::Color32::WHITE);
                let fill = egui::Color32::from_rgb(0x1f, 0x6a, 0xe6);
                if ui.add(egui::Button::new(text).fill(fill)).clicked() {
                    self.install(offer.clone(), ui.ctx());
                }
            }
        });
        if let Some(problem) = &self.problem {
            ui.add(egui::Label::new(RichText::new(problem).color(theme::error())).wrap());
        }
        ui.add_space(10.0);
        ui.add(egui::Label::new(&offer.description).wrap());
        if let Some(plugin) = installed {
            ui.add_space(12.0);
            ui.label(RichText::new("What it adds").color(theme::muted()));
            for t in &plugin.templates {
                ui.label(format!("New project: {}", t.name));
            }
            for s in &plugin.schemas {
                ui.label(format!("Checks and suggestions: {}", s.files.join(", ")));
            }
            for g in &plugin.gradle {
                ui.label(format!("Gradle: {}", g.name));
            }
        }
        ui.add_space(12.0);
        let text = "Plugins for Featherite hold no programs, only templates and rules, so they can't run anything on your computer.";
        ui.add(egui::Label::new(RichText::new(text).small().color(theme::muted())).wrap());
        (open, removed)
    }
}

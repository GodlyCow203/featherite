//! The window for finding, installing and removing plugins.

use std::{sync::mpsc::{self, Receiver}, thread};

use eframe::egui::{self, Align2, FontId, Key, RichText, ScrollArea, Sense, TextEdit, Ui};

use crate::{
    icons::{self, Icon},
    plugins::{self, Offer, Store},
    theme,
};

const SIDE: f32 = 330.0;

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
        let size = egui::vec2((window.x * 0.8).clamp(680.0, 1120.0), (window.y * 0.86).clamp(420.0, 800.0));
        let frame = egui::Frame::popup(ui.style()).inner_margin(0).corner_radius(10);
        let modal = egui::Modal::new(egui::Id::unique("plugins")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            let whole = ui.max_rect();
            let side = egui::Rect::from_min_size(whole.min, egui::vec2(SIDE, whole.height()));
            let rest = egui::Rect::from_min_max(egui::pos2(side.right() + 1.0, whole.top()), whole.max);
            ui.painter().vline(side.right(), whole.y_range(), egui::Stroke::new(1.0, theme::border()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(side.shrink(12.0)), |ui| self.list(ui, store));
            let inner = rest.shrink2(egui::vec2(28.0, 20.0));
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
            let text = format!("{} {} {} {}", o.name, o.description, o.category, o.author).to_lowercase();
            text.contains(&wanted) && (!self.only_installed || store.has(&o.id))
        };
        let mut all: Vec<usize> = (0..self.offers.len()).filter(|i| fits(&self.offers[*i])).collect();
        all.sort_by_key(|i| (&self.offers[*i].category, &self.offers[*i].name));
        all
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
        let moved = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            i32::from(pressed(Key::ArrowDown)) - i32::from(pressed(Key::ArrowUp))
        });
        if let Some(at) = shown.iter().position(|i| *i == self.selected).filter(|_| moved != 0) {
            self.selected = shown[(at as i32 + moved).clamp(0, shown.len() as i32 - 1) as usize];
        }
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
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut category = "";
            for i in shown {
                let offer = &self.offers[i];
                if offer.category != category {
                    category = &offer.category;
                    ui.add_space(6.0);
                    ui.label(RichText::new(category).small().color(theme::muted()));
                }
                let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), Sense::click());
                row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} plugin", offer.name)));
                let fill = if self.selected == i { theme::selection() } else { theme::fade(ui, &row) };
                ui.painter().rect_filled(rect, 6.0, fill);
                if self.selected == i && moved != 0 {
                    row.scroll_to_me(None);
                }
                let left = rect.left_center();
                icons::tile(ui.painter(), left + egui::vec2(26.0, 0.0), 34.0, &offer.icon);
                let installed = store.has(&offer.id);
                let width = rect.width() - 54.0 - if installed { 34.0 } else { 10.0 };
                let line = |dy: f32, text: &str, size: f32, color| {
                    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(left + egui::vec2(54.0, dy - galley.size().y / 2.0), galley, color);
                };
                line(-9.0, &offer.name, 13.5, theme::text());
                line(10.0, &offer.description, 12.0, theme::muted());
                if installed {
                    Icon::Check.paint(ui.painter(), rect.right_center() - egui::vec2(18.0, 0.0), 16.0, theme::go());
                }
                if row.clicked() {
                    self.selected = i;
                }
            }
        });
    }

    /// Returns whether the window stays open, and whether a plugin was removed.
    fn details(&mut self, ui: &mut Ui, store: &mut Store) -> (bool, bool) {
        let (mut open, mut removed) = (true, false);
        let offer = self.offers.get(self.selected).cloned();
        let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), Sense::hover());
        let corner = egui::Rect::from_min_size(egui::pos2(head.right() - 24.0, head.top() - 6.0), egui::vec2(24.0, 24.0));
        // Apart from the layout, which goes on below.
        let mut beside = ui.new_child(egui::UiBuilder::new().max_rect(corner));
        open &= !icons::small(&mut beside, Icon::Close, "Close plugins").clicked();
        let Some(offer) = offer else { return (open, removed) };
        icons::tile(ui.painter(), head.left_center() + egui::vec2(28.0, 0.0), 56.0, &offer.icon);
        let at = head.left_center() + egui::vec2(72.0, 0.0);
        ui.painter().text(at - egui::vec2(0.0, 11.0), Align2::LEFT_CENTER, &offer.name, theme::strong(20.0), theme::text());
        let by = format!("Version {} by {}", offer.version, offer.author);
        ui.painter().text(at + egui::vec2(0.0, 14.0), Align2::LEFT_CENTER, by, FontId::proportional(12.5), theme::muted());

        ui.add_space(10.0);
        let installed = store.plugins.iter().find(|p| p.id == offer.id).cloned();
        let busy = self.fetching.as_ref().is_some_and(|(id, _)| *id == offer.id);
        ui.horizontal(|ui| match &installed {
            _ if busy => {
                ui.spinner();
                ui.label("Installing");
            }
            Some(plugin) => {
                if plugin.version != offer.version && theme::primary(ui, true, &format!("Update to {}", offer.version)).clicked() {
                    self.install(offer.clone(), ui.ctx());
                }
                if ui.button("Remove").clicked() {
                    match store.remove(&offer.id) {
                        Ok(()) => removed = true,
                        Err(e) => self.problem = Some(e),
                    }
                }
                icons::inline(ui, Icon::Check);
                ui.colored_label(theme::muted(), "Installed");
            }
            None => {
                if theme::primary(ui, true, "Install").clicked() {
                    self.install(offer.clone(), ui.ctx());
                }
            }
        });
        if let Some(problem) = &self.problem {
            ui.add(egui::Label::new(RichText::new(problem).color(theme::error())).wrap());
        }
        ui.add_space(12.0);
        let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(line.x_range(), line.top(), egui::Stroke::new(1.0, theme::border()));
        ui.add_space(10.0);

        // Those that came with the app can be looked at before.
        let content = installed.or_else(|| plugins::bundled(&offer.id));
        ScrollArea::vertical().id_salt(("about", &offer.id)).auto_shrink(false).show(ui, |ui| {
            match content.as_ref().filter(|p| !p.about.is_empty()) {
                Some(plugin) => crate::markdown::show(ui, &plugin.about),
                None => drop(ui.add(egui::Label::new(&offer.description).wrap())),
            }
            if let Some(plugin) = &content {
                contents(ui, plugin);
            }
            ui.add_space(16.0);
            let text = "Plugins for Featherite hold no programs, only templates and rules, so they can't run anything on your computer.";
            ui.add(egui::Label::new(RichText::new(text).small().color(theme::muted())).wrap());
        });
        (open, removed)
    }
}

/// Everything that a plugin brings, by where it shows up.
fn contents(ui: &mut Ui, plugin: &plugins::Plugin) {
    let files: Vec<_> = plugin.new_files.iter().map(|f| (f.name.as_str(), f.about.as_str())).collect();
    let builds: Vec<_> = plugin.gradle.iter().map(|g| (g.name.as_str(), g.description.as_str())).collect();
    let projects: Vec<_> = plugin.templates.iter().map(|t| (t.name.as_str(), t.description.as_str())).collect();
    let short: Vec<_> = plugin.snippets.iter().map(|s| (s.label.as_str(), s.about.as_str())).collect();
    let names: Vec<String> = plugin.schemas.iter().map(|s| s.files.join(", ")).collect();
    let checks: Vec<_> = names.iter().map(|n| (n.as_str(), "Keys are suggested and checked")).collect();
    section(ui, "New projects", "in the window for new projects", &projects, false);
    section(ui, "New files", "with the + above the project tree", &files, false);
    section(ui, "Short names", "type them in Java code, then press Tab", &short, true);
    section(ui, "For your build", "in the Gradle panel", &builds, false);
    section(ui, "Checks", "while you type", &checks, true);
}

/// `code` are names that somebody types.
fn section(ui: &mut Ui, title: &str, place: &str, rows: &[(&str, &str)], code: bool) {
    if rows.is_empty() {
        return;
    }
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::strong(14.0)));
        ui.label(RichText::new(place).small().color(theme::muted()));
    });
    ui.add_space(2.0);
    let font = if code { FontId::monospace(12.5) } else { FontId::proportional(13.0) };
    let measure = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), theme::text()).size().x;
    let widest = rows.iter().map(|r| measure(r.0)).fold(0.0, f32::max).min(ui.available_width() * 0.45);
    for (name, about) in rows {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(widest + 14.0, 18.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.set_min_width(widest + 14.0);
                let color = if code { theme::token(featherite_java::syntax::Token::Method) } else { theme::text() };
                ui.add(egui::Label::new(RichText::new(*name).font(font.clone()).color(color)).truncate());
            });
            ui.add(egui::Label::new(RichText::new(*about).color(theme::muted())).wrap());
        });
    }
}

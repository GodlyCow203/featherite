use std::path::PathBuf;

use eframe::egui::{self, Grid, Key, RichText, ScrollArea, Ui};

use crate::{
    settings::Settings,
    theme::{self, ThemeName},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Editor,
    Java,
    Assistant,
    Shortcuts,
}

const PAGES: [(Page, &str); 5] = [
    (Page::Appearance, "Appearance"),
    (Page::Editor, "Editor"),
    (Page::Java, "Java and Gradle"),
    (Page::Assistant, "AI"),
    (Page::Shortcuts, "Shortcuts"),
];

pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Go to file", "Ctrl+P"),
    ("Search the project", "Ctrl+Shift+F"),
    ("Find in the file", "Ctrl+F"),
    ("Save", "Ctrl+S"),
    ("Close tab", "Ctrl+W"),
    ("Next tab", "Ctrl+Tab"),
    ("Suggestions", "Ctrl+Space"),
    ("Go to declaration", "Ctrl+B, F12, Ctrl+click"),
    ("Go back", "Alt+Left"),
    ("Comment or uncomment", "Ctrl+/"),
    ("Duplicate", "Ctrl+D"),
    ("Undo, redo", "Ctrl+Z, Ctrl+Shift+Z"),
    ("Run", "Ctrl+R"),
    ("Rerun the last one", "Ctrl+Shift+R"),
    ("Step over, into, out", "F8, F7, Shift+F8"),
    ("Continue", "F9"),
    ("Ask AI", "Ctrl+Shift+A"),
    ("Settings", "Ctrl+Alt+S"),
    ("Larger, smaller", "Ctrl+Plus, Ctrl+Minus"),
];

pub struct SettingsWindow {
    page: Page,
    jdks: Vec<PathBuf>,
}

impl SettingsWindow {
    pub fn new(jdks: Vec<PathBuf>) -> Self {
        Self { page: Page::Appearance, jdks }
    }

    /// Changes `settings` directly, so the result is visible at once.
    /// Returns false when the window was closed.
    pub fn show(&mut self, ui: &Ui, settings: &mut Settings, setup: &str) -> bool {
        let mut open = true;
        let modal = egui::Modal::new(egui::Id::unique("settings")).show(ui.ctx(), |ui| {
            ui.set_width(720.0);
            ui.set_height(440.0);
            ui.horizontal(|ui| {
                ui.heading("Settings");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    open = !ui.button("Done").clicked();
                });
            });
            ui.separator();
            ui.horizontal_top(|ui| {
                let size = egui::vec2(150.0, ui.available_height());
                let list = egui::Layout::top_down_justified(egui::Align::Min);
                ui.allocate_ui_with_layout(size, list, |ui| {
                    for (page, name) in PAGES {
                        let button = egui::Button::selectable(self.page == page, name)
                            .min_size(egui::vec2(150.0, 28.0));
                        if ui.add(button).clicked() {
                            self.page = page;
                        }
                    }
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.page {
                        Page::Appearance => appearance(ui, settings),
                        Page::Editor => editor(ui, settings),
                        Page::Java => self.java(ui, settings),
                        Page::Assistant => assistant(ui, setup),
                        Page::Shortcuts => shortcuts(ui),
                    });
                });
            });
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        open && !escape && !modal.backdrop_response.clicked()
    }

    fn java(&self, ui: &mut Ui, settings: &mut Settings) {
        row(ui, "JDK", |ui| {
            let name = |jdk: &Option<PathBuf>| {
                jdk.as_ref().map_or_else(|| "Newest one found".into(), |p| p.to_string_lossy().into_owned())
            };
            let menu = egui::ComboBox::from_id_salt("jdk")
                .width(340.0)
                .selected_text(name(&settings.jdk))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut settings.jdk, None, name(&None));
                    for jdk in &self.jdks {
                        let jdk = Some(jdk.clone());
                        let label = name(&jdk);
                        ui.selectable_value(&mut settings.jdk, jdk, label);
                    }
                });
            crate::app::name_menu(&menu.response, format!("JDK: {}", name(&settings.jdk)));
        });
        note(ui, "Used for completion and to look into Java's own classes. Takes effect when a project is opened.");
        note(ui, "Gradle runs without its daemon, so nothing stays in memory after a build.");
    }
}

fn row(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(30.0);
        ui.allocate_ui(egui::vec2(150.0, 24.0), |ui| {
            ui.set_width(150.0);
            ui.label(name);
        });
        add(ui);
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(text).color(theme::muted())).wrap());
}

fn appearance(ui: &mut Ui, settings: &mut Settings) {
    row(ui, "Theme", |ui| {
        for name in ThemeName::ALL {
            ui.selectable_value(&mut settings.theme, name, name.label());
        }
    });
    row(ui, "Size of everything", |ui| {
        let label = |s: Option<f32>| s.map_or("Fit the screen".into(), |s| format!("{:.0} %", s * 100.0));
        let menu = egui::ComboBox::from_id_salt("scale")
            .selected_text(label(settings.scale))
            .show_ui(ui, |ui| {
                for scale in [None, Some(1.0), Some(1.25), Some(1.5), Some(1.75), Some(2.0), Some(2.5)] {
                    ui.selectable_value(&mut settings.scale, scale, label(scale));
                }
            });
        crate::app::name_menu(&menu.response, format!("Size: {}", label(settings.scale)));
    });
}

fn editor(ui: &mut Ui, settings: &mut Settings) {
    row(ui, "Font size", |ui| {
        ui.add(egui::Slider::new(&mut settings.code_size, 8.0..=32.0).step_by(0.5));
    });
    row(ui, "Line height", |ui| {
        ui.add(egui::Slider::new(&mut settings.line_height, 1.0..=2.0).step_by(0.05));
    });
    ui.checkbox(&mut settings.auto_save, "Save files automatically");
    ui.checkbox(&mut settings.pair_brackets, "Add the closing bracket or quote while typing");
    ui.checkbox(&mut settings.suggest_while_typing, "Show suggestions while typing");
    note(ui, "Ctrl+Space shows suggestions at any time.");
}

fn assistant(ui: &mut Ui, setup: &str) {
    note(ui, "What a connected AI may do is chosen in the toolbar. Every window starts with looking only.");
    ui.add_space(10.0);
    ui.label("To control this project from Claude Code in a terminal, run this once:");
    egui::Frame::new().fill(theme::editor()).corner_radius(5).inner_margin(8).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(setup).monospace()).wrap());
    });
    if ui.button("Copy").clicked() {
        ui.ctx().copy_text(setup.to_owned());
    }
}

fn shortcuts(ui: &mut Ui) {
    Grid::new("shortcuts").num_columns(2).spacing([40.0, 8.0]).show(ui, |ui| {
        for (what, keys) in SHORTCUTS {
            ui.label(*what);
            ui.label(RichText::new(*keys).color(theme::muted()));
            ui.end_row();
        }
    });
}

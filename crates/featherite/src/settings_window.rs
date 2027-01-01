//! The settings. Every option is one entry in a table, which is what makes
//! them searchable.

use std::path::PathBuf;

use eframe::egui::{self, Grid, Key, RichText, ScrollArea, Sense, TextEdit, Ui};

use crate::{
    icons::{self, Icon},
    settings::Settings,
    theme::{self, ThemeName},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Appearance,
    Editor,
    Checks,
    Files,
    Java,
    Assistant,
    Shortcuts,
}

const PAGES: [(Page, Icon, &str); 7] = [
    (Page::Appearance, Icon::Palette, "Appearance"),
    (Page::Editor, Icon::File, "Editor"),
    (Page::Checks, Icon::Warning, "Checks"),
    (Page::Files, Icon::Folder, "Files and projects"),
    (Page::Java, Icon::Java, "Java and Gradle"),
    (Page::Assistant, Icon::Assistant, "AI"),
    (Page::Shortcuts, Icon::Keyboard, "Shortcuts"),
];

struct Entry {
    page: Page,
    group: &'static str,
    name: &'static str,
    about: &'static str,
    control: fn(&mut Ui, &mut Settings, &[PathBuf]),
    reset: fn(&mut Settings, Settings),
}

macro_rules! entry {
    ($page:ident, $group:literal, $name:literal, $about:literal, $field:ident, $control:expr) => {
        Entry {
            page: Page::$page,
            group: $group,
            name: $name,
            about: $about,
            control: $control,
            reset: |settings, fresh| settings.$field = fresh.$field,
        }
    };
}

fn switch(ui: &mut Ui, on: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let place = ui.ctx().animate_bool_responsive(response.id, *on);
    let fill = if *on { theme::accent() } else { theme::raised() };
    ui.painter().rect_filled(rect, 10.0, fill);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, place);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 7.0, egui::Color32::WHITE);
    let on = *on;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, on, "Switch"));
}

const ENTRIES: &[Entry] = &[
    entry!(Appearance, "Window", "Theme", "Colours of the whole window.", theme, |ui, s, _| {
        let menu = egui::ComboBox::from_id_salt("theme").width(160.0).selected_text(s.theme.label()).show_ui(ui, |ui| {
            for name in ThemeName::ALL {
                ui.selectable_value(&mut s.theme, name, name.label());
            }
        });
        crate::app::name_menu(&menu.response, format!("Theme: {}", s.theme.label()));
    }),
    entry!(Appearance, "Window", "Size of everything", "Text, icons and buttons together. Ctrl+Plus and Ctrl+Minus change it for a moment.", scale, |ui, s, _| {
        let label = |v: Option<f32>| v.map_or("Fit the screen".into(), |v| format!("{:.0} %", v * 100.0));
        let menu = egui::ComboBox::from_id_salt("scale").selected_text(label(s.scale)).show_ui(ui, |ui| {
            for v in [None, Some(1.0), Some(1.25), Some(1.5), Some(1.75), Some(2.0), Some(2.5)] {
                ui.selectable_value(&mut s.scale, v, label(v));
            }
        });
        crate::app::name_menu(&menu.response, format!("Size: {}", label(s.scale)));
    }),
    entry!(Appearance, "Window", "Path of the file at the bottom", "Shows the folders, class and method around the cursor.", breadcrumbs, |ui, s, _| switch(ui, &mut s.breadcrumbs)),
    entry!(Editor, "Text", "Font size", "Size of code in files and previews.", code_size, |ui, s, _| {
        ui.add(egui::Slider::new(&mut s.code_size, 8.0..=32.0).step_by(0.5));
    }),
    entry!(Editor, "Text", "Line height", "Room between lines. 1.2 is usual.", line_height, |ui, s, _| {
        ui.add(egui::Slider::new(&mut s.line_height, 1.0..=2.0).step_by(0.05));
    }),
    entry!(Editor, "Text", "Joined signs", "Draws signs like != and -> as one character (ligatures).", ligatures, |ui, s, _| switch(ui, &mut s.ligatures)),
    entry!(Editor, "Lines and guides", "Highlight the current line", "Marks the line with the cursor.", current_line, |ui, s, _| switch(ui, &mut s.current_line)),
    entry!(Editor, "Lines and guides", "Indent lines", "Thin lines that show which code belongs together.", indent_guides, |ui, s, _| switch(ui, &mut s.indent_guides)),
    entry!(Editor, "Lines and guides", "Line length mark", "A thin line at this column. 0 hides it.", line_limit, |ui, s, _| {
        ui.add(egui::DragValue::new(&mut s.line_limit).range(0..=300));
    }),
    entry!(Editor, "Typing", "Indent width", "Spaces that Tab and a new block add.", indent_width, |ui, s, _| {
        for width in [8, 4, 2] {
            ui.selectable_value(&mut s.indent_width, width, width.to_string());
        }
    }),
    entry!(Editor, "Typing", "Close brackets and quotes", "Adds the second one while you type the first.", pair_brackets, |ui, s, _| switch(ui, &mut s.pair_brackets)),
    entry!(Editor, "Typing", "Suggest while typing", "Ctrl+Space shows suggestions at any time.", suggest_while_typing, |ui, s, _| switch(ui, &mut s.suggest_while_typing)),
    entry!(Checks, "Problems in Java files", "Warnings", "Possible NullPointerExceptions, unused imports, compared strings and swallowed errors. Real errors are always shown.", warnings, |ui, s, _| switch(ui, &mut s.warnings)),
    entry!(Checks, "Problems in Java files", "Spelling", "Checks English words in comments, texts and names.", spelling, |ui, s, _| switch(ui, &mut s.spelling)),
    entry!(Files, "Saving", "Save automatically", "After a pause, when you leave the file or window, and before running.", auto_save, |ui, s, _| switch(ui, &mut s.auto_save)),
    entry!(Files, "Saving", "Pause before saving", "Seconds without typing.", save_delay, |ui, s, _| {
        ui.add_enabled(s.auto_save, egui::Slider::new(&mut s.save_delay, 0.5..=10.0).step_by(0.5));
    }),
    entry!(Files, "Starting", "Open the last project", "Skips the list of projects when Featherite starts.", reopen_last, |ui, s, _| switch(ui, &mut s.reopen_last)),
    entry!(Java, "Java", "JDK", "Used for completion and to look into Java's own classes. Takes effect when a project is opened.", jdk, |ui, s, jdks| {
        let name = |jdk: &Option<PathBuf>| {
            jdk.as_ref().map_or_else(|| "Newest one found".into(), |p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
        };
        let menu = egui::ComboBox::from_id_salt("jdk").width(220.0).selected_text(name(&s.jdk)).show_ui(ui, |ui| {
            ui.selectable_value(&mut s.jdk, None, name(&None));
            for jdk in jdks {
                let place = jdk.to_string_lossy().into_owned();
                let jdk = Some(jdk.clone());
                let label = name(&jdk);
                ui.selectable_value(&mut s.jdk, jdk, label).on_hover_text(place);
            }
        });
        crate::app::name_menu(&menu.response, format!("JDK: {}", name(&s.jdk)));
    }),
];

pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    ("Find and go", &[
        ("Go to file", "Ctrl+P"),
        ("Search the project", "Ctrl+Shift+F"),
        ("Find in the file", "Ctrl+F"),
        ("Go to declaration", "Ctrl+B, F12 or Ctrl+click"),
        ("Find usages", "Alt+F7"),
        ("Go back", "Alt+Left"),
    ]),
    ("Edit", &[
        ("Suggestions", "Ctrl+Space"),
        ("Comment or uncomment", "Ctrl+/"),
        ("Duplicate", "Ctrl+D"),
        ("Undo", "Ctrl+Z"),
        ("Redo", "Ctrl+Shift+Z"),
    ]),
    ("Files", &[("New file", "Alt+Insert"), ("Save", "Ctrl+S"), ("Close tab", "Ctrl+W"), ("Next tab", "Ctrl+Tab")]),
    ("Run and debug", &[
        ("Run", "Ctrl+R"),
        ("Rerun the last one", "Ctrl+Shift+R"),
        ("Step over", "F8"),
        ("Step into", "F7"),
        ("Step out", "Shift+F8"),
        ("Continue", "F9"),
    ]),
    ("Window", &[
        ("Ask AI", "Ctrl+Shift+A"),
        ("Settings", "Ctrl+Alt+S"),
        ("Larger", "Ctrl+Plus"),
        ("Smaller", "Ctrl+Minus"),
    ]),
];

pub struct SettingsWindow {
    page: Page,
    jdks: Vec<PathBuf>,
    query: String,
}

impl SettingsWindow {
    pub fn new(jdks: Vec<PathBuf>) -> Self {
        Self { page: Page::Appearance, jdks, query: String::new() }
    }

    /// Changes `settings` directly, so the result is visible at once. `setup`
    /// connects Claude Code, if a project is open. Returns false when closed.
    pub fn show(&mut self, ui: &Ui, settings: &mut Settings, setup: Option<&str>) -> bool {
        let mut open = true;
        let window = ui.ctx().content_rect().size();
        let size = egui::vec2((window.x * 0.7).clamp(640.0, 980.0), (window.y * 0.8).clamp(400.0, 700.0));
        let frame = egui::Frame::popup(ui.style()).inner_margin(0);
        let modal = egui::Modal::new(egui::Id::unique("settings")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            let whole = ui.max_rect();
            let side = egui::Rect::from_min_size(whole.min, egui::vec2(210.0, whole.height()));
            let rest = egui::Rect::from_min_max(egui::pos2(side.right() + 1.0, whole.top()), whole.max);
            ui.painter().vline(side.right(), whole.y_range(), egui::Stroke::new(1.0, theme::border()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(side.shrink(10.0)), |ui| self.side(ui));
            let inner = rest.shrink2(egui::vec2(24.0, 14.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                open = self.content(ui, settings, setup);
            });
            ui.advance_cursor_after_rect(whole);
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        open && !escape && !modal.backdrop_response.clicked()
    }

    fn side(&mut self, ui: &mut Ui) {
        ui.add(
            TextEdit::singleline(&mut self.query)
                .hint_text("Search settings")
                .margin(egui::Margin::symmetric(8, 5))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (page, icon, name) in PAGES {
            let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::click());
            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            let on = self.page == page && self.query.is_empty();
            if on || row.hovered() {
                let fill = if on { theme::raised() } else { theme::hover() };
                ui.painter().rect_filled(rect, 5.0, fill);
            }
            let color = if on { theme::text() } else { theme::muted() };
            icon.paint(ui.painter(), rect.left_center() + egui::vec2(18.0, 0.0), 16.0, color);
            let at = rect.left_center() + egui::vec2(36.0, 0.0);
            let font = egui::FontId::proportional(13.0);
            ui.painter().text(at, egui::Align2::LEFT_CENTER, name, font, theme::text());
            if row.clicked() {
                self.page = page;
                self.query.clear();
            }
        }
    }

    fn found(&self) -> Vec<&'static Entry> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return ENTRIES.iter().filter(|e| e.page == self.page).collect();
        }
        let fits = |e: &&Entry| {
            [e.name, e.about, e.group].iter().any(|t| t.to_lowercase().contains(&query))
        };
        ENTRIES.iter().filter(fits).collect()
    }

    fn content(&mut self, ui: &mut Ui, settings: &mut Settings, setup: Option<&str>) -> bool {
        let mut open = true;
        let searching = !self.query.trim().is_empty();
        let entries = self.found();
        let name = PAGES.iter().find(|p| p.0 == self.page).map_or("", |p| p.2);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.heading(if searching { "Results" } else { name });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    open = !icons::small(ui, Icon::Close, "Close settings").clicked();
                    let changed = !searching && !entries.is_empty() && {
                        let mut fresh = settings.clone();
                        entries.iter().for_each(|e| (e.reset)(&mut fresh, Settings::default()));
                        fresh != *settings
                    };
                    if changed && ui.button("Reset this page").clicked() {
                        entries.iter().for_each(|e| (e.reset)(settings, Settings::default()));
                    }
                });
            },
        );
        ui.add_space(8.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let mut group = "";
            for entry in &entries {
                if entry.group != group {
                    group = entry.group;
                    ui.add_space(6.0);
                    ui.label(RichText::new(group).color(theme::muted()));
                    line(ui);
                }
                self.row(ui, entry, settings);
            }
            if searching {
                if entries.is_empty() {
                    ui.colored_label(theme::muted(), "No setting has this in its name or description.");
                }
                return;
            }
            match self.page {
                Page::Assistant => assistant(ui, setup),
                Page::Shortcuts => shortcuts(ui),
                Page::Java => note(ui, "Gradle runs without its daemon, so nothing stays in memory after a build."),
                _ => {}
            }
        });
        open
    }

    /// Name and explanation on the left, the control on the right.
    fn row(&self, ui: &mut Ui, entry: &Entry, settings: &mut Settings) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let text = (ui.available_width() * 0.56).max(200.0);
            ui.allocate_ui_with_layout(
                egui::vec2(text, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(text);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(entry.name);
                    ui.add(egui::Label::new(RichText::new(entry.about).small().color(theme::muted())).wrap());
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.push_id(entry.name, |ui| (entry.control)(ui, settings, &self.jdks));
            });
        });
        ui.add_space(4.0);
    }
}

fn line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::border());
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.add(egui::Label::new(RichText::new(text).color(theme::muted())).wrap());
}

fn assistant(ui: &mut Ui, setup: Option<&str>) {
    note(ui, "What a connected AI may do is chosen in the toolbar. Every window starts with looking only.");
    let Some(setup) = setup else {
        return note(ui, "Open a project to see how to connect Claude Code to it.");
    };
    ui.add_space(12.0);
    ui.label("To control this project from Claude Code in a terminal, run this once:");
    ui.add_space(4.0);
    egui::Frame::new().fill(theme::editor()).corner_radius(5).inner_margin(10).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(setup).monospace()).wrap());
    });
    ui.add_space(4.0);
    if ui.button("Copy").clicked() {
        ui.ctx().copy_text(setup.to_owned());
    }
}

fn shortcuts(ui: &mut Ui) {
    for (group, keys) in SHORTCUTS {
        ui.add_space(6.0);
        ui.label(RichText::new(*group).color(theme::muted()));
        line(ui);
        ui.add_space(4.0);
        Grid::new(group).num_columns(2).min_col_width(260.0).spacing([20.0, 8.0]).show(ui, |ui| {
            for (what, key) in *keys {
                ui.label(*what);
                ui.label(RichText::new(*key).color(theme::muted()));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_found_by_name_and_description() {
        let mut window = SettingsWindow::new(Vec::new());
        let names = |w: &SettingsWindow| w.found().iter().map(|e| e.name).collect::<Vec<_>>();
        window.query = "INDENT".into();
        assert_eq!(names(&window), ["Indent lines", "Indent width"]);
        window.query = "nullpointer".into();
        assert_eq!(names(&window), ["Warnings"]);
        window.query = "xyzzy".into();
        assert!(names(&window).is_empty());
    }

    #[test]
    fn every_entry_resets_its_own_setting() {
        let other = Settings {
            theme: ThemeName::Paper,
            scale: Some(2.0),
            code_size: 20.0,
            line_height: 1.5,
            ligatures: true,
            current_line: false,
            indent_guides: false,
            line_limit: 80,
            indent_width: 2,
            pair_brackets: false,
            suggest_while_typing: false,
            breadcrumbs: false,
            warnings: false,
            spelling: false,
            auto_save: false,
            save_delay: 5.0,
            reopen_last: true,
            jdk: Some("/jdk".into()),
        };
        let mut reset = other.clone();
        for entry in ENTRIES {
            let before = reset.clone();
            (entry.reset)(&mut reset, Settings::default());
            assert_ne!(reset, before, "{} changes nothing", entry.name);
        }
        assert_eq!(reset, Settings::default(), "every setting can be changed in the window");
    }
}

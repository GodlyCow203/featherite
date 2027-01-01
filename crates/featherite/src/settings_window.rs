//! The settings. Every option is one entry in a table, which is what makes
//! them searchable.

use std::path::PathBuf;

use eframe::egui::{self, Event, Grid, Key, RichText, ScrollArea, Sense, TextEdit, Ui};

use crate::{
    assistant_panel::{EFFORTS, MODELS},
    commands::Access,
    icons::{self, Icon},
    keys::{self, Keys},
    main_menu::Item,
    settings::Settings,
    theme::{self, Strong, ThemeName},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Appearance,
    Editor,
    Checks,
    Files,
    Terminal,
    Java,
    Assistant,
    Shortcuts,
}

const PAGES: [(Page, Icon, &str); 8] = [
    (Page::Appearance, Icon::Palette, "Appearance"),
    (Page::Editor, Icon::File, "Editor"),
    (Page::Checks, Icon::Warning, "Checks"),
    (Page::Files, Icon::Folder, "Files and projects"),
    (Page::Terminal, Icon::Terminal, "Terminal and console"),
    (Page::Java, Icon::Java, "Java and builds"),
    (Page::Assistant, Icon::Assistant, "AI"),
    (Page::Shortcuts, Icon::Keyboard, "Shortcuts"),
];

/// What a control may need to know.
struct Row<'a> {
    /// For screen readers.
    name: &'static str,
    jdks: &'a [PathBuf],
}

struct Entry {
    page: Page,
    group: &'static str,
    name: &'static str,
    about: &'static str,
    control: fn(&mut Ui, &mut Settings, &Row),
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

/// A menu where one entry leaves it to Claude Code.
fn choice(ui: &mut Ui, name: &str, usual: &str, all: &[(&str, &str)], value: &mut Option<String>) {
    let now = all.iter().find(|m| Some(m.0) == value.as_deref()).map_or(usual, |m| m.1).to_owned();
    let menu = egui::ComboBox::from_id_salt(name).width(160.0).selected_text(&now).show_ui(ui, |ui| {
        ui.selectable_value(value, None, usual);
        for (id, label) in all {
            ui.selectable_value(value, Some((*id).to_owned()), *label);
        }
    });
    crate::app::name_menu(&menu.response, format!("{name}: {now}"));
}

/// A switch. `name` is for screen readers.
pub fn switch(ui: &mut Ui, name: &str, on: &mut bool) {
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
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, on, name));
}

/// What screen readers say for a control.
fn name(control: &egui::Response, role: egui::Role, name: String) {
    control.widget_info(|| egui::WidgetInfo::labeled(role, true, &name));
}

fn slider<N: egui::emath::Numeric>(ui: &mut Ui, row: &Row, value: &mut N, range: std::ops::RangeInclusive<f64>, step: f64) {
    let (from, to) = (N::from_f64(*range.start()), N::from_f64(*range.end()));
    let number = ui.add(egui::DragValue::new(value).range(from..=to).speed(step));
    name(&number, egui::Role::SpinButton, format!("{} as a number", row.name));
    let slider = ui.add(egui::Slider::new(value, from..=to).step_by(step).show_value(false));
    name(&slider, egui::Role::Slider, row.name.to_owned());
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
    entry!(Appearance, "Window", "Accent colour", "For the open tab, the cursor and switches.", accent, |ui, s, _| {
        let name = |c: Option<Strong>| c.map_or("From the theme".to_owned(), |c| format!("{c:?}"));
        let menu = egui::ComboBox::from_id_salt("accent").width(160.0).selected_text(name(s.accent)).show_ui(ui, |ui| {
            for c in [None, Some(Strong::Green), Some(Strong::Teal), Some(Strong::Violet), Some(Strong::Orange), Some(Strong::Yellow)] {
                ui.selectable_value(&mut s.accent, c, name(c));
            }
        });
        crate::app::name_menu(&menu.response, format!("Accent colour: {}", name(s.accent)));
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
    entry!(Appearance, "Window", "Animations", "Menus, switches and scrolling move instead of jumping.", animations, |ui, s, row| switch(ui, row.name, &mut s.animations)),
    entry!(Appearance, "Window", "Path of the file at the bottom", "Shows the folders, class and method around the cursor.", breadcrumbs, |ui, s, row| switch(ui, row.name, &mut s.breadcrumbs)),
    entry!(Editor, "Text", "Font size", "Size of code in files and previews.", code_size, |ui, s, row| slider(ui, row, &mut s.code_size, 8.0..=32.0, 0.5)),
    entry!(Editor, "Text", "Line height", "Room between lines. 1.2 is usual.", line_height, |ui, s, row| slider(ui, row, &mut s.line_height, 1.0..=2.0, 0.05)),
    entry!(Editor, "Text", "Joined signs", "Draws signs like != and -> as one character (ligatures).", ligatures, |ui, s, row| switch(ui, row.name, &mut s.ligatures)),
    entry!(Editor, "Lines and guides", "Highlight the current line", "Marks the line with the cursor.", current_line, |ui, s, row| switch(ui, row.name, &mut s.current_line)),
    entry!(Editor, "Lines and guides", "Indent lines", "Thin lines that show which code belongs together.", indent_guides, |ui, s, row| switch(ui, row.name, &mut s.indent_guides)),
    entry!(Editor, "Lines and guides", "Line numbers", "Breakpoints can be set without them too.", line_numbers, |ui, s, row| switch(ui, row.name, &mut s.line_numbers)),
    entry!(Editor, "Lines and guides", "Show spaces and tabs", "Small dots and lines where nothing else is visible.", show_spaces, |ui, s, row| switch(ui, row.name, &mut s.show_spaces)),
    entry!(Editor, "Lines and guides", "Marks at the right edge", "Where problems and changes are in the whole file.", overview, |ui, s, row| switch(ui, row.name, &mut s.overview)),
    entry!(Editor, "Lines and guides", "Highlight brackets and names", "Shows the other bracket, and the same name elsewhere.", highlight_names, |ui, s, row| switch(ui, row.name, &mut s.highlight_names)),
    entry!(Editor, "Lines and guides", "Hints under the mouse", "Explains names and problems when the mouse rests on them.", hints, |ui, s, row| switch(ui, row.name, &mut s.hints)),
    entry!(Editor, "Lines and guides", "Line length mark", "A thin line at this column. 0 hides it.", line_limit, |ui, s, row| {
        let number = ui.add(egui::DragValue::new(&mut s.line_limit).range(0..=300));
        name(&number, egui::Role::SpinButton, row.name.to_owned());
    }),
    entry!(Editor, "Cursor and scrolling", "Cursor width", "2 is usual.", cursor_width, |ui, s, row| slider(ui, row, &mut s.cursor_width, 1.0..=6.0, 0.5)),
    entry!(Editor, "Cursor and scrolling", "Blinking cursor", "It stays on while you type.", cursor_blink, |ui, s, row| switch(ui, row.name, &mut s.cursor_blink)),
    entry!(Editor, "Cursor and scrolling", "Lines around the cursor", "How many stay visible above and below it.", scroll_margin, |ui, s, row| slider(ui, row, &mut s.scroll_margin, 0.0..=20.0, 1.0)),
    entry!(Editor, "Cursor and scrolling", "Scroll speed", "How far one step of the mouse wheel goes. Also in lists.", scroll_speed, |ui, s, row| slider(ui, row, &mut s.scroll_speed, 0.5..=6.0, 0.25)),
    entry!(Editor, "Cursor and scrolling", "Scroll past the end", "Leaves room below the last line.", scroll_past_end, |ui, s, row| switch(ui, row.name, &mut s.scroll_past_end)),
    entry!(Editor, "Cursor and scrolling", "Scrolling while selecting", "How fast the text moves when you drag past the edge. 1 is usual.", drag_speed, |ui, s, row| slider(ui, row, &mut s.drag_speed, 0.25..=4.0, 0.25)),
    entry!(Editor, "Typing", "Indent width", "Spaces that Tab and a new block add.", indent_width, |ui, s, _| {
        for width in [8, 4, 2] {
            ui.selectable_value(&mut s.indent_width, width, width.to_string());
        }
    }),
    entry!(Editor, "Typing", "Close brackets", "Adds the second one while you type the first.", pair_brackets, |ui, s, row| switch(ui, row.name, &mut s.pair_brackets)),
    entry!(Editor, "Typing", "Close quotes", "Adds the second one while you type the first.", pair_quotes, |ui, s, row| switch(ui, row.name, &mut s.pair_quotes)),
    entry!(Editor, "Typing", "Indent new lines", "Starts them below the text of the line above.", auto_indent, |ui, s, row| switch(ui, row.name, &mut s.auto_indent)),
    entry!(Editor, "Suggestions", "Suggest while typing", "Ctrl+Space shows suggestions at any time.", suggest_while_typing, |ui, s, row| switch(ui, row.name, &mut s.suggest_while_typing)),
    entry!(Editor, "Suggestions", "Enter takes a suggestion", "Tab always does. Turn this off if Enter should only start a new line.", enter_accepts, |ui, s, row| switch(ui, row.name, &mut s.enter_accepts)),
    entry!(Editor, "Suggestions", "Show parameters", "What a call needs, while you write it.", parameter_help, |ui, s, row| switch(ui, row.name, &mut s.parameter_help)),
    entry!(Editor, "Suggestions", "Rows in the list", "The rest can be reached by scrolling with the keys.", suggestion_rows, |ui, s, row| slider(ui, row, &mut s.suggestion_rows, 3.0..=30.0, 1.0)),
    entry!(Checks, "Problems in Java files", "Warnings", "Everything doubtful, such as strings compared with == and ignored errors. Real errors are always shown.", warnings, |ui, s, row| switch(ui, row.name, &mut s.warnings)),
    entry!(Checks, "Problems in Java files", "Possible null values", "Code that may end with a NullPointerException.", null_warnings, |ui, s, row| {
        ui.add_enabled_ui(s.warnings, |ui| switch(ui, row.name, &mut s.null_warnings));
    }),
    entry!(Checks, "Problems in Java files", "Unused imports", "Imports that nothing in the file needs.", import_warnings, |ui, s, row| {
        ui.add_enabled_ui(s.warnings, |ui| switch(ui, row.name, &mut s.import_warnings));
    }),
    entry!(Checks, "Problems in Java files", "Unused code", "Variables, private fields and methods that nothing uses.", unused_warnings, |ui, s, row| {
        switch(ui, row.name, &mut s.unused_warnings);
    }),
    entry!(Checks, "Problems in Java files", "Suggestions", "Shorter or clearer ways to write something that works already.", hints_for_code, |ui, s, row| {
        switch(ui, row.name, &mut s.hints_for_code);
    }),
    entry!(Checks, "Problems in Java files", "Compile after saving", "Asks the real Java compiler about the saved file, which finds everything. Needs some hundred MB of memory for a few seconds.", compile_on_save, |ui, s, row| {
        switch(ui, row.name, &mut s.compile_on_save);
    }),
    entry!(Checks, "Problems in Java files", "Spelling", "Checks English words in comments, texts and names.", spelling, |ui, s, row| switch(ui, row.name, &mut s.spelling)),
    entry!(Checks, "Timing", "Pause before checking", "Seconds without typing.", check_delay, |ui, s, row| slider(ui, row, &mut s.check_delay, 0.1..=3.0, 0.1)),
    entry!(Files, "Saving", "Save automatically", "After a pause, and before running.", auto_save, |ui, s, row| switch(ui, row.name, &mut s.auto_save)),
    entry!(Files, "Saving", "Pause before saving", "Seconds without typing.", save_delay, |ui, s, row| {
        ui.add_enabled_ui(s.auto_save, |ui| slider(ui, row, &mut s.save_delay, 0.5..=10.0, 0.5));
    }),
    entry!(Files, "Saving", "Save when leaving", "Also when you switch to another file or window.", save_on_leave, |ui, s, row| {
        ui.add_enabled_ui(s.auto_save, |ui| switch(ui, row.name, &mut s.save_on_leave));
    }),
    entry!(Files, "Saving", "Remove spaces at line ends", "When a file is saved. Not in Markdown, and not in the line you are in.", trim_spaces, |ui, s, row| switch(ui, row.name, &mut s.trim_spaces)),
    entry!(Files, "Saving", "End files with a line break", "Adds one when a file is saved without it.", final_newline, |ui, s, row| switch(ui, row.name, &mut s.final_newline)),
    entry!(Files, "Project tree", "Follow the open file", "Opens its folders and scrolls to it.", follow_file, |ui, s, row| switch(ui, row.name, &mut s.follow_file)),
    entry!(Files, "Starting", "Open the last project", "Skips the list of projects when Featherite starts.", reopen_last, |ui, s, row| switch(ui, row.name, &mut s.reopen_last)),
    entry!(Files, "Starting", "Open files again", "Shows the files that were open in a project last time.", restore_files, |ui, s, row| switch(ui, row.name, &mut s.restore_files)),
    entry!(Terminal, "Terminal", "Terminal font size", "Size of text in the terminal.", terminal_size, |ui, s, row| slider(ui, row, &mut s.terminal_size, 8.0..=32.0, 0.5)),
    entry!(Terminal, "Terminal", "Shell", "Such as /bin/bash. Empty uses your own. Takes effect when a terminal starts.", shell, |ui, s, row| {
        let field = ui.add(TextEdit::singleline(&mut s.shell).hint_text("Your own shell").desired_width(200.0));
        name(&field, egui::Role::TextInput, row.name.to_owned());
    }),
    entry!(Terminal, "Terminal", "Lines to keep", "How far you can scroll back. Takes effect when a terminal starts.", terminal_lines, |ui, s, row| {
        let number = ui.add(egui::DragValue::new(&mut s.terminal_lines).range(100..=200_000).speed(100.0));
        name(&number, egui::Role::SpinButton, row.name.to_owned());
    }),
    entry!(Terminal, "Console", "Console font size", "Size of what your programs and Gradle print.", console_size, |ui, s, row| slider(ui, row, &mut s.console_size, 8.0..=32.0, 0.5)),
    entry!(Java, "Java", "JDK", "Used for completion and to look into Java's own classes. Takes effect when a project is opened.", jdk, |ui, s, row| {
        let name = |jdk: &Option<PathBuf>| {
            jdk.as_ref().map_or_else(|| "Newest one found".into(), |p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
        };
        let menu = egui::ComboBox::from_id_salt("jdk").width(220.0).selected_text(name(&s.jdk)).show_ui(ui, |ui| {
            ui.selectable_value(&mut s.jdk, None, name(&None));
            for jdk in row.jdks {
                let place = jdk.to_string_lossy().into_owned();
                let jdk = Some(jdk.clone());
                let label = name(&jdk);
                ui.selectable_value(&mut s.jdk, jdk, label).on_hover_text(place);
            }
        });
        crate::app::name_menu(&menu.response, format!("JDK: {}", name(&s.jdk)));
    }),
    entry!(Java, "Gradle", "Keep Gradle in memory", "The next build starts faster, but a Gradle process with a lot of memory stays in the background.", gradle_daemon, |ui, s, row| switch(ui, row.name, &mut s.gradle_daemon)),
    entry!(Java, "Gradle and Maven", "Get sources of libraries", "For descriptions under the mouse and real code instead of decompiled. Used when the project is loaded.", library_sources, |ui, s, row| switch(ui, row.name, &mut s.library_sources)),
    entry!(Java, "Gradle and Maven", "Work offline", "Uses only what was downloaded before.", gradle_offline, |ui, s, row| switch(ui, row.name, &mut s.gradle_offline)),
    entry!(Java, "Gradle and Maven", "Tasks at the same time", "Fewer keep the computer responsive during builds. 0 lets the tool decide.", gradle_workers, |ui, s, row| {
        let number = ui.add(egui::DragValue::new(&mut s.gradle_workers).range(0..=64));
        name(&number, egui::Role::SpinButton, row.name.to_owned());
    }),
    entry!(Assistant, "Control by an AI", "Allowed when a window opens", "You can change it in the chat at any time. Running includes the terminal, so only allow it if you trust the AI.", ai_access, |ui, s, _| {
        let menu = egui::ComboBox::from_id_salt("access").width(160.0).selected_text(s.ai_access.label()).show_ui(ui, |ui| {
            for access in Access::ALL {
                ui.selectable_value(&mut s.ai_access, access, access.label());
            }
        });
        crate::app::name_menu(&menu.response, format!("Allowed at the start: {}", s.ai_access.label()));
    }),
    entry!(Assistant, "Chat", "Model", "Also in the chat itself. Claude Code uses the newest version.", ai_model, |ui, s, _| choice(ui, "Model", "As in Claude Code", &MODELS, &mut s.ai_model)),
    entry!(Assistant, "Chat", "How long it thinks", "Longer is better for hard questions, but slower and uses more of your limit.", ai_effort, |ui, s, _| choice(ui, "How long it thinks", "As usual", &EFFORTS, &mut s.ai_effort)),
];

/// Keys that always do the same.
const FIXED: &[(&str, &str)] = &[
    ("Find a file or action", "Shift twice"),
    ("Go back and forward", "Side buttons of the mouse"),
    ("Cut, copy and paste", "Ctrl+X, Ctrl+C, Ctrl+V"),
    ("Select all", "Ctrl+A"),
    ("Go to what you click on", "Ctrl+click"),
    ("Move by words", "Ctrl+Left, Ctrl+Right"),
    ("Start and end of the file", "Ctrl+Home, Ctrl+End"),
];

/// The user is pressing new keys for an action.
struct Recording {
    item: Item,
    /// Which of its keys are replaced. Behind the last one for new keys.
    index: usize,
    problem: Option<String>,
    /// These keys belong to another action.
    taken: Option<(Keys, Item)>,
}

pub struct SettingsWindow {
    page: Page,
    jdks: Vec<PathBuf>,
    query: String,
    recording: Option<Recording>,
}

impl SettingsWindow {
    pub fn new(jdks: Vec<PathBuf>) -> Self {
        Self { page: Page::Appearance, jdks, query: String::new(), recording: None }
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
        let field = ui.add(
            TextEdit::singleline(&mut self.query)
                .hint_text("Search settings")
                .margin(egui::Margin::symmetric(8, 5))
                .desired_width(f32::INFINITY),
        );
        name(&field, egui::Role::TextInput, "Search settings".to_owned());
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
                self.recording = None;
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
                let query = self.query.trim().to_lowercase();
                let any = self.shortcuts(ui, settings, &query);
                if entries.is_empty() && !any {
                    ui.colored_label(theme::muted(), "No setting has this in its name or description.");
                }
                return;
            }
            match self.page {
                Page::Assistant => assistant(ui, setup),
                Page::Shortcuts => {
                    note(ui, "Click on keys to change them, or on + to add more.");
                    self.shortcuts(ui, settings, "");
                    fixed_shortcuts(ui);
                }
                _ => {}
            }
        });
        open
    }

    /// Takes the keys that are pressed while new ones are recorded.
    fn record(&mut self, ui: &Ui, settings: &mut Settings) {
        let Some(recording) = self.recording.as_mut().filter(|r| r.taken.is_none()) else { return };
        let is_key = |e: &Event| matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_));
        let events: Vec<Event> = ui.input_mut(|i| i.events.extract_if(.., |e| is_key(e)).collect());
        for event in events {
            let (key, modifiers) = match event {
                Event::Key { key, pressed: true, modifiers, .. } => (key, modifiers),
                Event::Copy | Event::Cut | Event::Paste(_) => {
                    recording.problem = Some("Cut, copy and paste always keep their keys.".into());
                    continue;
                }
                _ => continue,
            };
            let mut all = keys::of(&settings.shortcuts, recording.item);
            let plain = modifiers.is_none();
            if plain && key == Key::Escape {
                self.recording = None;
                return;
            }
            if plain && matches!(key, Key::Backspace | Key::Delete) {
                if recording.index < all.len() {
                    all.remove(recording.index);
                }
                keys::change(&mut settings.shortcuts, recording.item, &all);
                self.recording = None;
                return;
            }
            let new = Keys::new(key, modifiers);
            if let Some(problem) = new.problem() {
                recording.problem = Some(format!("{new} can't be used. {problem}"));
                continue;
            }
            match keys::owner(&settings.shortcuts, new) {
                Some(other) if other != recording.item => recording.taken = Some((new, other)),
                _ => {
                    assign(settings, recording.item, recording.index, new);
                    self.recording = None;
                }
            }
            return;
        }
    }

    /// All actions whose name or keys have `query` in them. Returns whether
    /// there are any.
    fn shortcuts(&mut self, ui: &mut Ui, settings: &mut Settings, query: &str) -> bool {
        self.record(ui, settings);
        let mut any = false;
        for (group, actions) in keys::GROUPS {
            let shown = |settings: &Settings, item: Item, name: &str| {
                let keys = keys::of(&settings.shortcuts, item);
                name.to_lowercase().contains(query) || keys.iter().any(|k| k.to_string().to_lowercase().contains(query))
            };
            let actions: Vec<_> = actions.iter().filter(|a| shown(settings, a.0, a.1)).collect();
            if actions.is_empty() {
                continue;
            }
            any = true;
            ui.add_space(8.0);
            let title = if query.is_empty() { (*group).to_owned() } else { format!("Shortcuts: {group}") };
            ui.label(RichText::new(title).color(theme::muted()));
            line(ui);
            ui.add_space(2.0);
            for (item, name, _) in actions {
                self.shortcut(ui, settings, *item, name);
            }
        }
        if query.is_empty() && !settings.shortcuts.is_empty() {
            ui.add_space(8.0);
            if ui.button("Reset all shortcuts").clicked() {
                settings.shortcuts.clear();
                self.recording = None;
            }
        }
        any
    }

    fn shortcut(&mut self, ui: &mut Ui, settings: &mut Settings, item: Item, action: &str) {
        let all = keys::of(&settings.shortcuts, item);
        let mut start = None;
        ui.horizontal(|ui| {
            let size = egui::vec2(230.0, 26.0);
            ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(size.x);
                ui.label(action);
            });
            let recorded = self.recording.as_ref().filter(|r| r.item == item).map(|r| r.index);
            for (i, keys) in all.iter().enumerate() {
                if recorded == Some(i) {
                    ui.colored_label(theme::accent(), "Press new keys");
                    continue;
                }
                let button = ui.button(keys.to_string());
                name(&button, egui::Role::Button, format!("{action}: {keys}"));
                if button.clicked() {
                    start = Some(i);
                }
            }
            if recorded == Some(all.len()) {
                ui.colored_label(theme::accent(), "Press new keys");
            } else if icons::small(ui, Icon::Plus, &format!("Add keys for {action}")).clicked() {
                start = Some(all.len());
            }
            if settings.shortcuts.contains_key(&keys::id(item))
                && icons::small(ui, Icon::Reload, &format!("Reset {action}")).clicked()
            {
                settings.shortcuts.remove(&keys::id(item));
                self.recording = None;
            }
        });
        if let Some(index) = start {
            self.recording = Some(Recording { item, index, problem: None, taken: None });
        }
        let Some(recording) = self.recording.as_ref().filter(|r| r.item == item) else { return };
        let (index, taken) = (recording.index, recording.taken);
        if let Some((keys, other)) = taken {
            ui.horizontal(|ui| {
                ui.label(format!("{keys} belongs to \"{}\".", keys::name(other)));
                if ui.button("Use it here").clicked() {
                    let mut left = keys::of(&settings.shortcuts, other);
                    left.retain(|k| *k != keys);
                    keys::change(&mut settings.shortcuts, other, &left);
                    assign(settings, item, index, keys);
                    self.recording = None;
                }
                if ui.button("Keep it there").clicked() {
                    self.recording = None;
                }
            });
        } else {
            let usual = if index < all.len() { "Esc cancels, Backspace removes these keys." } else { "Esc cancels." };
            let text = recording.problem.as_deref().unwrap_or(usual);
            ui.label(RichText::new(text).small().color(theme::muted()));
        }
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
                ui.push_id(entry.name, |ui| (entry.control)(ui, settings, &Row { name: entry.name, jdks: &self.jdks }));
                let mut fresh = settings.clone();
                (entry.reset)(&mut fresh, Settings::default());
                if fresh != *settings && icons::small(ui, Icon::Reload, &format!("Reset {}", entry.name)).clicked() {
                    *settings = fresh;
                }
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

fn assign(settings: &mut Settings, item: Item, index: usize, new: Keys) {
    let mut all = keys::of(&settings.shortcuts, item);
    if !all.contains(&new) {
        match all.get_mut(index) {
            Some(old) => *old = new,
            None => all.push(new),
        }
    }
    keys::change(&mut settings.shortcuts, item, &all);
}

fn fixed_shortcuts(ui: &mut Ui) {
    ui.add_space(8.0);
    ui.label(RichText::new("Always the same").color(theme::muted()));
    line(ui);
    ui.add_space(4.0);
    Grid::new("fixed").num_columns(2).min_col_width(230.0).spacing([8.0, 8.0]).show(ui, |ui| {
        for (what, keys) in FIXED {
            ui.label(*what);
            ui.label(RichText::new(*keys).color(theme::muted()));
            ui.end_row();
        }
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_found_by_name_and_description() {
        let mut window = SettingsWindow::new(Vec::new());
        let names = |w: &SettingsWindow| w.found().iter().map(|e| e.name).collect::<Vec<_>>();
        window.query = "INDENT".into();
        assert_eq!(names(&window), ["Indent lines", "Indent width", "Indent new lines"]);
        window.query = "nullpointer".into();
        assert_eq!(names(&window), ["Possible null values"]);
        window.query = "xyzzy".into();
        assert!(names(&window).is_empty());
    }

    #[test]
    fn every_entry_resets_its_own_setting() {
        let other = Settings {
            theme: ThemeName::Paper,
            accent: Some(Strong::Teal),
            animations: false,
            scale: Some(2.0),
            code_size: 20.0,
            line_height: 1.5,
            ligatures: true,
            current_line: false,
            indent_guides: false,
            line_numbers: false,
            show_spaces: true,
            overview: false,
            highlight_names: false,
            hints: false,
            follow_file: false,
            cursor_width: 3.0,
            cursor_blink: true,
            scroll_past_end: false,
            scroll_margin: 5,
            drag_speed: 2.0,
            scroll_speed: 3.0,
            line_limit: 80,
            indent_width: 2,
            pair_brackets: false,
            pair_quotes: false,
            auto_indent: false,
            enter_accepts: false,
            suggestion_rows: 20,
            parameter_help: false,
            terminal_size: 15.0,
            terminal_lines: 500,
            shell: "/bin/sh".into(),
            console_size: 15.0,
            gradle_daemon: true,
            gradle_offline: true,
            library_sources: false,
            gradle_workers: 2,
            shortcuts: keys::Changes::new(),
            ai_access: Access::Edit,
            ai_model: Some("opus".into()),
            ai_effort: Some("high".into()),
            suggest_while_typing: false,
            breadcrumbs: false,
            warnings: false,
            null_warnings: false,
            import_warnings: false,
            unused_warnings: false,
            hints_for_code: false,
            compile_on_save: false,
            check_delay: 1.0,
            spelling: false,
            auto_save: false,
            save_delay: 5.0,
            save_on_leave: false,
            trim_spaces: true,
            final_newline: true,
            reopen_last: true,
            restore_files: false,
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

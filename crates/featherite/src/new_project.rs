//! The window for a new project: kinds on the left, details on the right.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::Receiver,
};

use eframe::egui::{self, Align2, FontId, Key, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder};

use crate::{
    icons::{self, Icon},
    plugins::{self, Field, Template, Values},
    settings_window::switch,
    start, theme,
};

const SIDE: f32 = 220.0;
const PREVIEW: f32 = 250.0;

pub struct NewProject {
    templates: Vec<Template>,
    chosen: usize,
    values: Values,
    /// The package follows the name until somebody changes it.
    own_package: bool,
    /// Folder that gets the project folder.
    parent: String,
    picking: Option<Receiver<Result<Option<PathBuf>, String>>>,
    git: bool,
    problem: Option<String>,
}

pub enum Action {
    None,
    Close,
    /// The project was written to this folder.
    Created(PathBuf),
}

/// `com.example.app` with the name of the project at the end.
fn package_for(package: &str, name: &str) -> String {
    let last: String = name.to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect();
    match package.rsplit_once('.') {
        Some((start, _)) if last.starts_with(|c: char| c.is_ascii_lowercase()) => format!("{start}.{last}"),
        _ => package.to_owned(),
    }
}

impl NewProject {
    pub fn new(templates: Vec<Template>) -> Self {
        let values = templates.first().map_or_else(Values::new, plugins::start_values);
        let home = env::home_dir().unwrap_or_default();
        let parent = match [home.join("Desktop"), home].into_iter().find(|p| p.is_dir()) {
            // Pictures in tests must look the same for everybody.
            _ if cfg!(test) => "/home/you/projects".into(),
            folder => folder.unwrap_or_default().to_string_lossy().into_owned(),
        };
        Self {
            templates,
            chosen: 0,
            values,
            own_package: false,
            parent,
            picking: None,
            git: !cfg!(test),
            problem: None,
        }
    }

    fn folder(&self) -> PathBuf {
        let name = self.values.get("name").map_or("project", String::as_str);
        PathBuf::from(self.parent.trim()).join(name)
    }

    fn choose(&mut self, index: usize) {
        self.chosen = index;
        self.values = plugins::start_values(&self.templates[index]);
        self.own_package = false;
        self.problem = None;
    }

    pub fn show(&mut self, ui: &Ui) -> Action {
        let mut action = Action::None;
        if let Some(answer) = self.picking.as_ref().and_then(|p| p.try_recv().ok()) {
            self.picking = None;
            match answer {
                Ok(Some(folder)) => self.parent = folder.to_string_lossy().into_owned(),
                Ok(None) => {}
                Err(e) => self.problem = Some(e),
            }
        }
        let window = ui.ctx().content_rect().size();
        let size = egui::vec2((window.x * 0.88).clamp(700.0, 1180.0), (window.y * 0.88).clamp(460.0, 820.0));
        let frame = egui::Frame::popup(ui.style()).inner_margin(0).corner_radius(10);
        let modal = egui::Modal::new(egui::Id::unique("new-project")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            let whole = ui.max_rect();
            let side = Rect::from_min_size(whole.min, egui::vec2(SIDE, whole.height()));
            let line = Stroke::new(1.0, theme::border());
            ui.painter().vline(side.right(), whole.y_range(), line);
            ui.scope_builder(UiBuilder::new().id_salt("kinds").max_rect(side.shrink(12.0)), |ui| self.kinds(ui));

            let bottom = whole.bottom() - 62.0;
            ui.painter().hline(side.right()..=whole.right(), bottom, line);
            // Small windows need the room for the form.
            let split = if size.x > 860.0 { whole.right() - PREVIEW } else { whole.right() };
            if split < whole.right() {
                let preview = Rect::from_min_max(egui::pos2(split, whole.top()), egui::pos2(whole.right(), bottom));
                ui.painter().vline(split, whole.top()..=bottom, line);
                ui.scope_builder(UiBuilder::new().id_salt("preview").max_rect(preview.shrink2(egui::vec2(16.0, 20.0))), |ui| self.preview(ui));
            }
            let details = Rect::from_min_max(egui::pos2(side.right(), whole.top()), egui::pos2(split, bottom));
            let mut valid = true;
            ui.scope_builder(UiBuilder::new().id_salt("details").max_rect(details.shrink2(egui::vec2(28.0, 20.0))), |ui| {
                // Every kind starts at the top.
                let area = ScrollArea::vertical().id_salt(("details", self.chosen)).auto_shrink(false);
                area.show(ui, |ui| valid = self.details(ui));
            });
            let buttons = Rect::from_min_max(egui::pos2(side.right(), bottom), whole.max);
            ui.scope_builder(UiBuilder::new().id_salt("buttons").max_rect(buttons.shrink2(egui::vec2(28.0, 14.0))), |ui| {
                action = self.buttons(ui, valid);
            });
            ui.advance_cursor_after_rect(whole);
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if matches!(action, Action::None) && (escape || modal.backdrop_response.clicked()) {
            action = Action::Close;
        }
        action
    }

    fn kinds(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("New project").font(theme::strong(17.0)));
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut chosen = None;
        ScrollArea::vertical().id_salt("kinds").auto_shrink(false).show(ui, |ui| {
            let mut group = "";
            for (i, template) in self.templates.iter().enumerate() {
                if template.group != group {
                    group = &template.group;
                    ui.add_space(8.0);
                    ui.label(RichText::new(group).small().color(theme::muted()));
                }
                let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), Sense::click());
                row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &template.name));
                let on = i == self.chosen;
                let fill = if on { theme::selection() } else { theme::fade(ui, &row) };
                ui.painter().rect_filled(rect, 6.0, fill);
                let (icon, color) = icons::named(&template.icon);
                let left = rect.left_center();
                icon.paint(ui.painter(), left + egui::vec2(20.0, 0.0), 18.0, color);
                let at = left + egui::vec2(40.0, 0.0);
                ui.painter().text(at, Align2::LEFT_CENTER, &template.name, FontId::proportional(13.5), theme::text());
                if row.clicked() {
                    chosen = Some(i);
                }
            }
        });
        if let Some(i) = chosen {
            self.choose(i);
        }
    }

    /// Returns whether everything fits.
    fn details(&mut self, ui: &mut Ui) -> bool {
        let Some(template) = self.templates.get(self.chosen).cloned() else { return false };
        let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), Sense::hover());
        icons::tile(ui.painter(), head.left_center() + egui::vec2(22.0, 0.0), 44.0, &template.icon);
        let at = head.left_center() + egui::vec2(58.0, 0.0);
        ui.painter().text(at, Align2::LEFT_CENTER, &template.name, theme::strong(20.0), theme::text());
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(&template.description).color(theme::muted())).wrap());
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut valid = true;
        // Names are long, versions are short.
        let (long, short): (Vec<&Field>, Vec<&Field>) = template.fields.iter().partition(|f| matches!(f.id.as_str(), "name" | "package"));
        for field in &long {
            valid &= self.field(ui, field);
        }
        labeled(ui, "Folder", None, |ui| {
            ui.horizontal(|ui| {
                let button = 80.0;
                let width = ui.available_width() - button - 24.0;
                let field = ui.add(TextEdit::singleline(&mut self.parent).margin(egui::Margin::symmetric(8, 6)).desired_width(width));
                field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder"));
                let choose = ui.add_enabled(self.picking.is_none(), egui::Button::new("Choose").min_size(egui::vec2(button, 29.0)));
                if choose.clicked() {
                    self.picking = Some(start::ask_for_folder(ui.ctx()));
                }
            });
        });
        for pair in short.chunks(2) {
            ui.columns(2, |columns| {
                for (ui, field) in columns.iter_mut().zip(pair) {
                    valid &= self.field(ui, field);
                }
            });
        }
        ui.add_space(8.0);
        ui.label(RichText::new("What it should have").font(theme::strong(13.5)));
        for option in &template.options {
            let mut on = plugins::is_on(&self.values, &option.id);
            if choice(ui, &option.label, &option.about, &mut on) {
                plugins::set_option(&template, &mut self.values, &option.id, on);
            }
        }
        choice(ui, "Git repository", "Remembers every version from the start.", &mut self.git);
        valid
    }

    /// Returns whether the value fits.
    fn field(&mut self, ui: &mut Ui, field: &Field) -> bool {
        let before = self.values.get(&field.id).cloned().unwrap_or_default();
        let mut value = before.clone();
        let wrong = plugins::check_value(field, &value);
        let fits = wrong.is_none();
        labeled(ui, &field.label, wrong, |ui| edit(ui, field, &mut value));
        if value != before {
            self.problem = None;
            if field.id == "package" {
                self.own_package = true;
            }
            if let Some(package) = self.values.get_mut("package").filter(|_| field.id == "name" && !self.own_package) {
                *package = package_for(package, &value);
            }
            self.values.insert(field.id.clone(), value);
        }
        fits
    }

    /// The files that will be there.
    fn preview(&self, ui: &mut Ui) {
        ui.label(RichText::new("You will get").font(theme::strong(13.5)));
        ui.add_space(4.0);
        let Some(template) = self.templates.get(self.chosen) else { return };
        let files = plugins::files_of(template, &self.values);
        let name = self.values.get("name").map_or("project", String::as_str);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().id_salt("files").auto_shrink(false).show(ui, |ui| {
            line(ui, 0, name, Icon::Folder);
            for (depth, name, path, folder) in tree(&files) {
                let icon = match folder {
                    true => Icon::for_folder(&path),
                    false if name.ends_with(".java") => Icon::Class,
                    false => Icon::for_file(&name),
                };
                line(ui, depth + 1, &name, icon);
            }
        });
    }

    fn buttons(&mut self, ui: &mut Ui, valid: bool) -> Action {
        let mut action = Action::None;
        let folder = self.folder();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::primary(ui, valid, "Create project").clicked() {
                match self.create(&folder) {
                    Ok(()) => action = Action::Created(folder.clone()),
                    Err(e) => self.problem = Some(e),
                }
            }
            if ui.button("Cancel").clicked() {
                action = Action::Close;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let text = match &self.problem {
                    Some(problem) => RichText::new(problem).color(theme::error()),
                    None => RichText::new(format!("Creates {}", folder.display())).color(theme::muted()),
                };
                ui.add(egui::Label::new(text).truncate());
            });
        });
        action
    }

    fn create(&self, folder: &Path) -> Result<(), String> {
        plugins::create(&self.templates[self.chosen], &self.values, folder)?;
        if self.git {
            // The project is fine without it, so this may fail.
            let git = Command::new("git").args(["init", "--quiet"]).current_dir(folder).stderr(Stdio::null()).status();
            if !git.is_ok_and(|s| s.success()) {
                featherite_control::log::write("warn", "Git could not create a repository for the new project");
            }
        }
        Ok(())
    }
}

/// Depth, name, path and whether it is a folder. Folders with only one folder
/// inside share its line.
fn tree(files: &[String]) -> Vec<(usize, String, String, bool)> {
    fn level(files: &[&str], above: &str, depth: usize, out: &mut Vec<(usize, String, String, bool)>) {
        let mut folders: Vec<&str> = files.iter().filter_map(|f| f.split_once('/')).map(|(first, _)| first).collect();
        folders.dedup();
        for first in folders {
            let mut name = first.to_owned();
            let mut inside: Vec<&str> = files.iter().filter_map(|f| f.strip_prefix(first)?.strip_prefix('/')).collect();
            while let Some((next, _)) = inside[0].split_once('/') {
                let same = |f: &&str| f.strip_prefix(next).is_some_and(|r| r.starts_with('/'));
                // `src/main/java` stays apart from the packages in it.
                if !inside.iter().all(same) || matches!(name.rsplit('/').next(), Some("java")) {
                    break;
                }
                inside = inside.iter().map(|f| &f[next.len() + 1..]).collect();
                name = format!("{name}/{next}");
            }
            let path = format!("{above}{name}");
            let packages = above.contains("java/") || above.ends_with("java/");
            out.push((depth, if packages { name.replace('/', ".") } else { name }, path.clone(), true));
            level(&inside, &format!("{path}/"), depth + 1, out);
        }
        for file in files.iter().filter(|f| !f.contains('/')) {
            out.push((depth, (*file).to_owned(), format!("{above}{file}"), false));
        }
    }
    let mut out = Vec::new();
    level(&files.iter().map(String::as_str).collect::<Vec<_>>(), "", 0, &mut out);
    out
}

fn line(ui: &mut Ui, depth: usize, name: &str, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), Sense::hover());
    let left = rect.left_center() + egui::vec2(depth as f32 * 13.0, 0.0);
    icon.paint(ui.painter(), left + egui::vec2(8.0, 0.0), 15.0, icon.color());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.text(left + egui::vec2(21.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(12.5), theme::text());
}

/// A control below its name.
fn labeled(ui: &mut Ui, label: &str, wrong: Option<String>, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).size(12.5).color(theme::muted()));
            if let Some(wrong) = wrong {
                ui.label(RichText::new(wrong).size(12.0).color(theme::error()));
            }
        });
        add(ui);
    });
}

fn edit(ui: &mut Ui, field: &Field, value: &mut String) {
    if field.choices.is_empty() {
        let text = ui.add(TextEdit::singleline(value).margin(egui::Margin::symmetric(8, 6)).desired_width(f32::INFINITY));
        text.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &field.label));
        return;
    }
    // As high as the fields beside it.
    ui.spacing_mut().interact_size.y = 28.0;
    let menu = egui::ComboBox::from_id_salt(&field.id).width(ui.available_width() - 8.0).selected_text(value.as_str()).show_ui(ui, |ui| {
        for choice in &field.choices {
            ui.selectable_value(value, choice.clone(), choice);
        }
    });
    crate::app::name_menu(&menu.response, format!("{}: {value}", field.label));
}

/// Something that can be switched on. Returns true when it changed.
fn choice(ui: &mut Ui, name: &str, about: &str, on: &mut bool) -> bool {
    let before = *on;
    ui.horizontal(|ui| {
        let width = ui.available_width() - 60.0;
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(name);
            ui.add(egui::Label::new(RichText::new(about).small().color(theme::muted())).wrap());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| switch(ui, name, on));
    });
    *on != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_with_one_folder_share_a_line() {
        let files = ["build.gradle.kts", "src/main/java/com/example/Main.java", "src/main/resources/a.yml"].map(str::to_owned);
        let lines: Vec<(usize, String, bool)> = tree(&files).into_iter().map(|(depth, name, _, folder)| (depth, name, folder)).collect();
        let line = |depth: usize, name: &str, folder: bool| (depth, name.to_owned(), folder);
        assert_eq!(lines, [line(0, "src/main", true), line(1, "java", true), line(2, "com.example", true), line(3, "Main.java", false), line(1, "resources", true), line(2, "a.yml", false), line(0, "build.gradle.kts", false)]);
    }

    #[test]
    fn the_package_follows_the_name() {
        assert_eq!(package_for("com.example.app", "My-Shop_2"), "com.example.myshop2");
        assert_eq!(package_for("com.example.app", "2"), "com.example.app");
        assert_eq!(package_for("app", "x"), "app");
    }
}

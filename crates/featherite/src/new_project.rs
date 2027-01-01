//! Creates a project from the template of a plugin.

use std::{env, path::PathBuf};

use eframe::egui::{self, Key, RichText, TextEdit, Ui};

use crate::{
    plugins::{self, Template, Values},
    theme,
};

pub struct NewProject {
    templates: Vec<Template>,
    chosen: usize,
    values: Values,
    /// Folder that gets the project folder.
    parent: String,
    problem: Option<String>,
}

pub enum Action {
    None,
    Close,
    /// The project was written to this folder.
    Created(PathBuf),
}

impl NewProject {
    pub fn new(templates: Vec<Template>) -> Self {
        let values = templates.first().map_or_else(Values::new, |t| plugins::defaults(&t.fields));
        let home = env::home_dir().unwrap_or_default();
        let parent = [home.join("Desktop"), home].into_iter().find(|p| p.is_dir()).unwrap_or_default();
        Self { templates, chosen: 0, values, parent: parent.to_string_lossy().into_owned(), problem: None }
    }

    fn folder(&self) -> PathBuf {
        let name = self.values.get("name").map_or("project", String::as_str);
        PathBuf::from(self.parent.trim()).join(name)
    }

    pub fn show(&mut self, ui: &Ui) -> Action {
        let mut action = Action::None;
        let modal = egui::Modal::new(egui::Id::unique("new-project")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading("New project");
            ui.add_space(6.0);
            let mut chosen = self.chosen;
            ui.horizontal(|ui| {
                for (i, t) in self.templates.iter().enumerate() {
                    ui.selectable_value(&mut chosen, i, &t.name);
                }
            });
            if chosen != self.chosen {
                self.chosen = chosen;
                self.values = plugins::defaults(&self.templates[chosen].fields);
            }
            let template = &self.templates[self.chosen];
            ui.add(egui::Label::new(RichText::new(&template.description).color(theme::muted())).wrap());
            ui.add_space(8.0);
            let mut valid = true;
            let row = |ui: &mut Ui, label: &str, value: &mut String, wrong: Option<String>| {
                ui.horizontal(|ui| {
                    ui.allocate_ui(egui::vec2(150.0, 26.0), |ui| {
                        ui.set_width(150.0);
                        ui.label(label);
                    });
                    let field = ui.add(TextEdit::singleline(value).desired_width(f32::INFINITY));
                    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
                });
                if let Some(wrong) = wrong {
                    ui.horizontal(|ui| {
                        ui.add_space(158.0);
                        ui.label(RichText::new(wrong).small().color(theme::error()));
                    });
                }
            };
            for field in &template.fields {
                let value = self.values.entry(field.id.clone()).or_default();
                let wrong = plugins::check_value(field, value);
                valid &= wrong.is_none();
                row(ui, &field.label, value, wrong);
            }
            row(ui, "Folder", &mut self.parent, None);
            ui.add_space(4.0);
            let folder = self.folder();
            ui.label(RichText::new(format!("Creates {}", folder.display())).small().color(theme::muted()));
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::error(), problem);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::primary(ui, valid, "Create").clicked() {
                    match plugins::create(template, &self.values, &folder) {
                        Ok(()) => action = Action::Created(folder),
                        Err(e) => self.problem = Some(e),
                    }
                }
                if ui.button("Cancel").clicked() {
                    action = Action::Close;
                }
            });
        });
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if matches!(action, Action::None) && (escape || modal.backdrop_response.clicked()) {
            action = Action::Close;
        }
        action
    }
}

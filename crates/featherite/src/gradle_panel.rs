use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use eframe::egui::{self, CollapsingHeader, Key, Label, RichText, ScrollArea, TextEdit, Ui};
use featherite_build::gradle::Task;

use crate::{
    icons::{self, Icon},
    libraries, theme,
};

/// The tasks of a Gradle project.
#[derive(Default)]
pub struct GradlePanel {
    pub open: bool,
    tasks: Vec<Task>,
    loading: Option<Receiver<Result<Vec<Task>, String>>>,
    problem: Option<String>,
    filter: String,
    command: String,
}

pub enum Action {
    None,
    /// Read tasks and libraries again. Runs the build script.
    Reload,
    Run(Vec<String>),
}

impl GradlePanel {
    pub fn new(root: &Path) -> Self {
        Self { tasks: libraries::known_tasks(root).unwrap_or_default(), ..Self::default() }
    }

    pub fn load(&mut self, root: &Path, jdk: Option<PathBuf>, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (root, ctx) = (root.to_owned(), ctx.clone());
        thread::spawn(move || {
            let tasks = libraries::ask_tasks(&root, jdk.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(tasks);
            ctx.request_repaint();
        });
        self.loading = Some(rx);
        self.problem = None;
    }

    pub fn poll(&mut self) {
        let Some(result) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.loading = None;
        match result {
            Ok(tasks) => self.tasks = tasks,
            Err(e) => self.problem = Some(e),
        }
    }

    /// Groups in the order Gradle names them, with the tasks that fit.
    fn groups(&self) -> Vec<(&str, Vec<&Task>)> {
        let wanted = self.filter.to_lowercase();
        let mut out: Vec<(&str, Vec<&Task>)> = Vec::new();
        for task in &self.tasks {
            let index = out.iter().position(|(name, _)| *name == task.group).unwrap_or_else(|| {
                out.push((&task.group, Vec::new()));
                out.len() - 1
            });
            if task.name.to_lowercase().contains(&wanted) {
                out[index].1.push(task);
            }
        }
        // Dropped last, so groups don't change places while a filter is typed.
        out.retain(|(_, tasks)| !tasks.is_empty());
        out
    }

    pub fn show(&mut self, ui: &mut Ui) -> Action {
        let mut action = Action::None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Gradle").font(theme::strong(13.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Hide").clicked() {
                    self.open = false;
                }
                let ready = self.loading.is_none();
                let hint = "Runs the build script to find its tasks and libraries";
                if ui.add_enabled(ready, egui::Button::new("Reload")).on_hover_text(hint).clicked() {
                    action = Action::Reload;
                }
            });
        });
        let field = TextEdit::singleline(&mut self.command)
            .hint_text("Run tasks, such as clean build")
            .desired_width(f32::INFINITY);
        if ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let tasks: Vec<String> = self.command.split_whitespace().map(str::to_owned).collect();
            if !tasks.is_empty() {
                action = Action::Run(tasks);
            }
        }
        if self.loading.is_some() {
            ui.colored_label(theme::muted(), "Gradle is reading the project");
        }
        if let Some(problem) = &self.problem {
            ui.add(Label::new(RichText::new(problem).color(theme::error())).wrap());
        }
        if self.tasks.is_empty() {
            if self.loading.is_none() {
                let text = "Choose Reload to see the tasks of this project. That runs its build script.";
                ui.add(Label::new(RichText::new(text).color(theme::muted())).wrap());
            }
            return action;
        }
        ui.add(
            TextEdit::singleline(&mut self.filter)
                .hint_text("Filter tasks")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let filtering = !self.filter.is_empty();
            for (group, tasks) in self.groups() {
                let header = CollapsingHeader::new(RichText::new(group).color(theme::text()));
                let usual = matches!(group, "Build" | "Verification");
                header.id_salt(group).default_open(usual).open(filtering.then_some(true)).show(ui, |ui| {
                    for task in tasks {
                        ui.horizontal(|ui| {
                            icons::inline(ui, Icon::Build);
                            let row = ui.selectable_label(false, &task.name);
                            let row = row.on_hover_text(format!("{}\nDouble-click to run", task.description));
                            if row.double_clicked() {
                                action = Action::Run(vec![task.name.clone()]);
                            }
                        });
                    }
                });
            }
        });
        action
    }
}

#[cfg(test)]
impl GradlePanel {
    pub fn with_tasks(tasks: &[(&str, &str)]) -> Self {
        let task = |(group, name): &(&str, &str)| Task {
            name: (*name).into(),
            group: (*group).into(),
            description: String::new(),
        };
        Self { open: true, tasks: tasks.iter().map(task).collect(), ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_are_grouped_and_filtered() {
        let mut panel = GradlePanel::with_tasks(&[
            ("Build", "build"),
            ("Verification", "test"),
            ("Build", "testClasses"),
        ]);
        let shown = |p: &GradlePanel| -> Vec<(String, usize)> {
            p.groups().iter().map(|(g, t)| ((*g).to_owned(), t.len())).collect()
        };
        assert_eq!(shown(&panel), [("Build".into(), 2), ("Verification".into(), 1)]);
        panel.filter = "TEST".into();
        assert_eq!(shown(&panel), [("Build".into(), 1), ("Verification".into(), 1)]);
    }
}

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Color32, Frame, Label, Layout, RichText, ScrollArea, Sense, TextEdit, Ui,
};
use featherite_git::{Change, FileStatus};
use featherite_java::syntax::Token;

use crate::{git::Git, theme};

/// Changed files, staging and committing.
#[derive(Default)]
pub struct ChangesPanel {
    message: String,
}

fn describe(change: &Change) -> (&'static str, Color32) {
    match change {
        Change::Added | Change::Untracked => ("new", theme::token(Token::String)),
        Change::Modified => ("edited", theme::token(Token::Keyword)),
        Change::Deleted => ("deleted", theme::ERROR),
        Change::Renamed { .. } => ("renamed", theme::token(Token::Keyword)),
        Change::Conflicted => ("conflict", theme::ERROR),
    }
}

fn files(count: usize) -> String {
    if count == 1 { "1 file".into() } else { format!("{count} files") }
}

impl ChangesPanel {
    /// Returns a file that was clicked.
    pub fn show(&mut self, ui: &mut Ui, git: &mut Git) -> Option<PathBuf> {
        let Some(status) = git.status.clone() else {
            ui.colored_label(theme::MUTED, "Reading changes");
            return None;
        };
        let busy = git.is_busy();
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                let branch = status.branch.as_deref().unwrap_or("No branch");
                ui.add(Label::new(RichText::new(branch).font(theme::strong(14.0))).truncate());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = status.upstream.is_some();
                    let count = |word: &str, n: usize| {
                        if n == 0 { word.to_owned() } else { format!("{word} {n}") }
                    };
                    let push = egui::Button::new(count("Push", status.ahead));
                    if ui.add_enabled(ready && status.ahead > 0, push).clicked() {
                        git.act(|r| r.push().map(|_| "Pushed".into()));
                    }
                    let pull = egui::Button::new(count("Pull", status.behind));
                    if ui.add_enabled(ready, pull).clicked() {
                        git.act(|r| r.pull().map(|_| "Up to date".into()));
                    }
                });
            });
            ui.add_space(4.0);
            let field = TextEdit::multiline(&mut self.message)
                .hint_text("What did you change?")
                .desired_rows(2)
                .desired_width(f32::INFINITY);
            ui.add(field);
            let staged = status.files.iter().filter(|f| f.staged.is_some()).count();
            let ready = staged > 0 && !self.message.trim().is_empty();
            let label = if staged == 0 { "Commit".into() } else { format!("Commit {}", files(staged)) };
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                let message = std::mem::take(&mut self.message);
                git.act(move |r| r.commit(message.trim()).map(|_| "Committed".into()));
            }
        });
        match &git.message {
            Some(Ok(text)) => {
                ui.add(Label::new(RichText::new(text).small().color(theme::MUTED)).wrap());
            }
            Some(Err(text)) => {
                ui.add(Label::new(RichText::new(text).small().color(theme::ERROR)).wrap());
            }
            None if busy => {
                ui.label(RichText::new("Working").small().color(theme::MUTED));
            }
            None => {}
        }
        ui.add_space(4.0);
        if status.files.is_empty() {
            ui.colored_label(theme::MUTED, "Nothing has changed since the last commit.");
            return None;
        }
        let mut clicked = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                for file in &status.files {
                    if row(ui, git, file) {
                        clicked = Some(git.repo.root().join(&file.path));
                    }
                }
            });
        });
        clicked
    }
}

/// Returns true when the file name was clicked.
fn row(ui: &mut Ui, git: &mut Git, file: &FileStatus) -> bool {
    let mut open = false;
    ui.horizontal(|ui| {
        let mut staged = file.staged.is_some() && file.unstaged.is_none();
        let partly = file.staged.is_some() && file.unstaged.is_some();
        let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        let check = ui.add(egui::Checkbox::without_text(&mut staged).indeterminate(partly));
        check.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::CheckBox, true, format!("Include {name}"))
        });
        if check.on_hover_text("Include in the next commit").changed() {
            let path = vec![file.path.clone()];
            if staged {
                git.act(move |r| r.stage(&path).map(|()| String::new()));
            } else {
                git.act(move |r| r.unstage(&path).map(|()| String::new()));
            }
        }
        let change = file.unstaged.as_ref().or(file.staged.as_ref());
        let (word, color) = change.map_or(("", theme::MUTED), describe);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(word).small().color(color));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let label = ui.add(Label::new(name).sense(Sense::click()).truncate());
                let label = label.on_hover_text(if folder.is_empty() { &file.path } else { folder });
                open = label.clicked();
                if file.unstaged.is_some() {
                    label.context_menu(|ui| {
                        if ui.button("Discard changes").clicked() {
                            let path = vec![file.path.clone()];
                            git.act(move |r| {
                                let copy = r.discard(&path)?;
                                Ok(format!("Discarded. A copy is in {}", copy.display()))
                            });
                            ui.close();
                        }
                    });
                }
            });
        });
    });
    open
}

/// The switch above the left side: files or changes.
pub fn switch(ui: &mut Ui, changes: &mut bool, count: usize) {
    Frame::new().inner_margin(egui::Margin { left: 2, right: 2, top: 0, bottom: 4 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.selectable_value(changes, false, "Files");
            let label = if count == 0 { "Changes".into() } else { format!("Changes {count}") };
            ui.selectable_value(changes, true, label);
        });
    });
}

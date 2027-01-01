//! The branch in the toolbar: switch to another one, or start a new one.

use eframe::egui::{self, Align2, FontId, Key, RichText, Sense, TextEdit, Ui};

use crate::{
    git::Git,
    icons::{self, Icon},
    main_menu, theme,
};

pub enum Chosen {
    New,
    Switch(String),
    /// A branch that is only on the server so far, such as `origin/fix`.
    Remote(String),
}

pub fn menu(ui: &mut Ui, git: &Git) -> Option<Chosen> {
    let status = git.status.as_ref()?;
    let current = status.branch.as_deref().unwrap_or("No branch");
    let mut chosen = None;
    icons::inline(ui, Icon::Branch);
    main_menu::flat(ui, &format!("Git branch: {current}"), RichText::new(current), |ui| {
        ui.set_width(290.0);
        ui.spacing_mut().item_spacing.y = 1.0;
        if row(ui, Some(Icon::Plus), "New branch", "") {
            chosen = Some(Chosen::New);
        }
        ui.separator();
        ui.label(RichText::new("Branches").small().color(theme::muted()));
        ui.add_space(2.0);
        for branch in &git.branches {
            let here = status.branch.as_ref() == Some(branch);
            if row(ui, here.then_some(Icon::Check), branch, if here { "current" } else { "" }) && !here {
                chosen = Some(Chosen::Switch(branch.clone()));
            }
        }
        if git.branches.is_empty() {
            ui.colored_label(theme::muted(), "There are none before the first commit.");
        }
        if !git.remote_branches.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Only on the server").small().color(theme::muted()));
            ui.add_space(2.0);
        }
        for branch in &git.remote_branches {
            if row(ui, None, branch, "") {
                chosen = Some(Chosen::Remote(branch.clone()));
            }
        }
        if chosen.is_some() {
            ui.close();
        }
    });
    chosen
}

fn row(ui: &mut Ui, icon: Option<Icon>, name: &str, detail: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Git: {name}")));
    ui.painter().rect_filled(rect, 5.0, theme::fade(ui, &response));
    let left = rect.left_center();
    if let Some(icon) = icon {
        icon.paint(ui.painter(), left + egui::vec2(16.0, 0.0), 15.0, theme::muted());
    }
    let small = FontId::proportional(12.0);
    let right = rect.right_center() - egui::vec2(8.0, 0.0);
    let detail = ui.painter().text(right, Align2::RIGHT_CENTER, detail, small, theme::muted());
    let limit = egui::Rect::from_min_max(rect.min, egui::pos2(detail.left() - 6.0, rect.bottom()));
    let painter = ui.painter().with_clip_rect(limit.intersect(ui.clip_rect()));
    painter.text(left + egui::vec2(34.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(13.0), theme::text());
    response.clicked()
}

/// Asks for the name of a new branch.
pub struct Dialog {
    from: String,
    name: String,
}

pub enum Action {
    None,
    Close,
    Create(String),
}

impl Dialog {
    pub fn new(git: &Git) -> Self {
        let from = git.status.as_ref().and_then(|s| s.branch.clone());
        Self { from: from.unwrap_or_else(|| "the current commit".into()), name: String::new() }
    }

    pub fn show(&mut self, ui: &Ui) -> Action {
        let mut action = Action::None;
        let (enter, escape) = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(egui::Modifiers::NONE, key);
            (pressed(Key::Enter), pressed(Key::Escape))
        });
        let modal = egui::Modal::new(egui::Id::unique("new-branch")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("New branch").font(theme::strong(15.0)));
            let about = format!("Starts at {}. Changes that are not committed come along.", self.from);
            ui.add(egui::Label::new(RichText::new(about).small().color(theme::muted())).wrap());
            ui.add_space(6.0);
            let field = TextEdit::singleline(&mut self.name)
                .hint_text("Name, such as feature/warps")
                .margin(egui::Margin::symmetric(8, 6))
                .desired_width(f32::INFINITY);
            let field = ui.add(field);
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name of the branch"));
            field.request_focus();
            // Git allows no spaces.
            self.name = self.name.replace(' ', "-");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ready = !self.name.is_empty();
                if theme::primary(ui, ready, "Create and switch").clicked() || ready && enter {
                    action = Action::Create(self.name.clone());
                }
                if ui.button("Cancel").clicked() {
                    action = Action::Close;
                }
            });
        });
        if escape || modal.backdrop_response.clicked() {
            action = Action::Close;
        }
        action
    }
}

use std::{env, path::PathBuf};

use eframe::egui::{
    self, Align, Frame, Key, Label, Layout, Modifiers, RichText, ScrollArea, TextEdit, Ui,
};
use featherite_ai::{Assistant, Context, Event, IdeTools, Options};
use featherite_control::mcp::tool_name;

use crate::{
    commands::{self, Access, Risk},
    markdown, theme,
};

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Question(String),
    Answer(String),
    /// Something the assistant did, and whether it worked once that is known.
    Step { name: String, summary: String, ok: Option<bool> },
    Problem(String),
    Note(String),
}

/// The conversation on the right side of the window.
#[derive(Default)]
pub struct AssistantPanel {
    pub open: bool,
    focus: bool,
    question: String,
    entries: Vec<Entry>,
    /// The assistant and what it was allowed to do when it was started.
    assistant: Option<(Assistant, Access)>,
}

fn ide_tools() -> IdeTools {
    let names = |risk: Risk| {
        let all = commands::specs();
        all.iter().filter(|c| c.risk == risk).filter_map(|c| tool_name(&c.id)).collect()
    };
    let mut read: Vec<String> = names(Risk::Read);
    read.extend(["ide_status", "ide_logs"].map(str::to_owned));
    let mut run: Vec<String> = names(Risk::Run);
    run.push("ide_start".to_owned());
    IdeTools { read, edit: names(Risk::Edit), run }
}

fn options(access: Access) -> Options {
    Options {
        ide_executable: env::current_exe().unwrap_or_else(|_| PathBuf::from("featherite")),
        control: true,
        may_edit: access.allows(Risk::Edit),
        may_run: access.allows(Risk::Run),
        ide_tools: ide_tools(),
    }
}

impl AssistantPanel {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.focus = self.open;
    }

    /// Opens the panel with a question that the user can still change.
    pub fn suggest(&mut self, question: String) {
        self.open = true;
        self.focus = true;
        self.question = question;
    }

    fn ask(&mut self, context: &Context, access: Access, ctx: &egui::Context) {
        let question = self.question.trim().to_owned();
        if question.is_empty() {
            return;
        }
        self.question.clear();
        self.entries.push(Entry::Question(question.clone()));
        if !Assistant::is_available() {
            let text = "Claude Code is not installed. Install it, sign in once by running `claude` in a terminal, then ask again.";
            self.entries.push(Entry::Problem(text.into()));
            return;
        }
        // What it may do is fixed when it starts, so a change needs a new one.
        if self.assistant.as_ref().is_some_and(|(_, old)| *old != access) {
            self.assistant = None;
            let note = format!("New conversation, because this was changed to \"{}\"", access.label());
            self.entries.push(Entry::Note(note));
        }
        let (assistant, _) = self.assistant.get_or_insert_with(|| {
            let ctx = ctx.clone();
            (Assistant::new(options(access), move || ctx.request_repaint()), access)
        });
        assistant.ask(&question, context);
    }

    pub fn poll(&mut self) {
        while let Some(event) = self.assistant.as_mut().and_then(|(a, _)| a.poll()) {
            self.add(event);
        }
    }

    fn add(&mut self, event: Event) {
        match event {
            Event::Text(text) => match self.entries.last_mut() {
                Some(Entry::Answer(answer)) => answer.push_str(&text),
                _ => self.entries.push(Entry::Answer(text)),
            },
            Event::Tool { name, summary } => {
                self.entries.push(Entry::Step { name, summary, ok: None });
            }
            Event::ToolDone { name, ok: done } => {
                let waiting = self.entries.iter_mut().find_map(|e| match e {
                    Entry::Step { name: n, ok, .. } if *n == name && ok.is_none() => Some(ok),
                    _ => None,
                });
                if let Some(ok) = waiting {
                    *ok = Some(done);
                }
            }
            Event::Done { .. } => {}
            Event::Failed(reason) => self.entries.push(Entry::Problem(reason)),
        }
    }

    fn is_busy(&self) -> bool {
        self.assistant.as_ref().is_some_and(|(a, _)| a.is_busy())
    }

    pub fn show(&mut self, ui: &mut Ui, context: &Context, access: Access) {
        let busy = self.is_busy();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Ask AI").font(theme::strong(15.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    self.open = false;
                }
                let started = !self.entries.is_empty();
                if ui.add_enabled(started, egui::Button::new("New conversation")).clicked() {
                    self.entries.clear();
                    self.assistant = None;
                }
            });
        });
        ui.separator();
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                if busy {
                    if ui.button("Stop").clicked() {
                        if let Some((assistant, _)) = &mut self.assistant {
                            assistant.stop();
                        }
                        self.entries.push(Entry::Note("Stopped".into()));
                    }
                    ui.colored_label(theme::muted(), "Working on it");
                } else if ui.add_enabled(!self.question.trim().is_empty(), egui::Button::new("Ask")).clicked() {
                    self.ask(context, access, ui.ctx());
                }
            });
            let field = TextEdit::multiline(&mut self.question)
                .hint_text("Ask about your code, or say what is broken")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                // Enter asks, and Shift+Enter starts a new line.
                .return_key(Some(egui::KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)));
            let field = ui.add(field);
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            if field.has_focus() && enter && !busy {
                self.ask(context, access, ui.ctx());
            }
            ui.add_space(4.0);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                    if self.entries.is_empty() {
                        intro(ui);
                    }
                    for entry in &self.entries {
                        show_entry(ui, entry);
                    }
                });
            });
        });
    }
}

fn intro(ui: &mut Ui) {
    let text = "Claude can read this project and see what you have open. Use the menu in the top bar to let it edit files or run programs.\n\nYour question and the code it reads are sent to Anthropic through your own Claude Code account.";
    ui.add(Label::new(RichText::new(text).color(theme::muted())).wrap());
}

fn show_entry(ui: &mut Ui, entry: &Entry) {
    match entry {
        Entry::Question(text) => {
            ui.add_space(6.0);
            Frame::new().fill(theme::raised()).corner_radius(3).inner_margin(8).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(Label::new(text).wrap());
            });
        }
        Entry::Answer(text) => markdown::show(ui, text),
        Entry::Step { name, summary, ok } => {
            let (state, color) = match ok {
                None => ("running", theme::muted()),
                Some(true) => ("done", theme::muted()),
                Some(false) => ("did not work", theme::error()),
            };
            let what = if summary.is_empty() { name } else { summary };
            let text = RichText::new(format!("{what} ({state})")).small().color(color);
            ui.add(Label::new(text).truncate()).on_hover_text(name);
        }
        Entry::Problem(text) => {
            ui.add(Label::new(RichText::new(text).color(theme::error())).wrap());
        }
        Entry::Note(text) => {
            ui.add(Label::new(RichText::new(text).small().color(theme::muted())).wrap());
        }
    }
}

#[cfg(test)]
impl AssistantPanel {
    /// Fills the panel without starting Claude.
    pub fn show_events(&mut self, question: &str, events: Vec<Event>) {
        self.open = true;
        self.entries.push(Entry::Question(question.into()));
        for event in events {
            self.add(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_of_an_answer_are_joined() {
        let mut panel = AssistantPanel::default();
        let text = |t: &str| Event::Text(t.into());
        let tool = || Event::Tool { name: "file_read".into(), summary: "Read A.java".into() };
        let done = |ok| Event::ToolDone { name: "file_read".into(), ok };
        panel.show_events("Why?", vec![text("Be"), text("cause"), tool(), done(false), text("So")]);
        let step = Entry::Step {
            name: "file_read".into(),
            summary: "Read A.java".into(),
            ok: Some(false),
        };
        let expected =
            [Entry::Question("Why?".into()), Entry::Answer("Because".into()), step, Entry::Answer("So".into())];
        assert_eq!(panel.entries, expected);
    }

    #[test]
    fn every_command_is_offered_at_its_level() {
        let tools = ide_tools();
        assert!(tools.read.contains(&"file_open".to_owned()));
        assert!(tools.edit.contains(&"editor_replace".to_owned()));
        assert!(!tools.read.contains(&"editor_replace".to_owned()));
        assert!(tools.run.contains(&"ide_start".to_owned()));
        let total = tools.read.len() + tools.edit.len() + tools.run.len();
        assert_eq!(total, commands::specs().len() + 3);
    }

    #[test]
    fn looking_never_turns_into_editing() {
        let look = options(Access::Look);
        assert!(!look.may_edit && !look.may_run);
        let edit = options(Access::Edit);
        assert!(edit.may_edit && !edit.may_run);
    }
}

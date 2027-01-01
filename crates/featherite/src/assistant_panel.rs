//! The chat with Claude at the right side of the window.

use std::{
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Color32, FontId, Frame, Key, Label, Layout, Margin, Modifiers, Rect, RichText, ScrollArea, Sense,
    TextEdit, Ui, Vec2,
};
use featherite_ai::{model_label, Assistant, Attached, Context, Event, IdeTools, Options};
use featherite_control::mcp::tool_name;

use crate::{
    commands::{self, Access, Risk},
    dock,
    icons::{self, Icon},
    main_menu, markdown, theme,
};

/// What can be asked with a right click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    /// The user writes the question.
    Ask,
    Explain,
    Bugs,
    Improve,
    Comment,
    Tests,
}

impl Wish {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Ask, "Ask something"),
        (Self::Explain, "Explain"),
        (Self::Bugs, "Find bugs"),
        (Self::Improve, "Improve"),
        (Self::Comment, "Write a comment"),
        (Self::Tests, "Write tests"),
    ];

    /// None if the user has to say it.
    fn question(self) -> Option<&'static str> {
        Some(match self {
            Self::Ask => return None,
            Self::Explain => "Explain what this does, and why it is done this way.",
            Self::Bugs => "Look for bugs and cases that go wrong here. Only name real ones, the worst first.",
            Self::Improve => "Make this simpler and easier to read, without changing what it does.",
            Self::Comment => "Write a Javadoc comment for this. Say what the code doesn't say by itself.",
            Self::Tests => "Write tests for this, in the style of the tests that the project has already.",
        })
    }
}

/// How the next question is asked. Can change during a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    pub access: Access,
    /// None for what the user has chosen in Claude Code.
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub enum Action {
    Access(Access),
    Model(Option<String>),
    Effort(Option<String>),
    /// Put code at the cursor.
    Insert(String),
    /// Show a place, such as `src/Main.java:12`.
    Open(String),
}

/// Claude Code always uses the newest version of these.
pub const MODELS: [(&str, &str); 4] = [("fable", "Fable"), ("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];
pub const EFFORTS: [(&str, &str); 5] =
    [("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Very high"), ("max", "Maximum")];

#[derive(Debug, PartialEq, Eq)]
struct Step {
    id: String,
    name: String,
    summary: String,
    /// None while it runs.
    ok: Option<bool>,
    output: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Question { text: String, attached: Vec<String> },
    Thought { text: String, since: Instant, took: Option<Duration> },
    Answer(String),
    /// What the assistant did in a row.
    Steps(Vec<Step>),
    /// The end of an answer.
    End { model: String, took: Duration },
    Problem(String),
    Note(String),
}

/// One conversation.
#[derive(Default)]
struct Chat {
    entries: Vec<Entry>,
    assistant: Option<Assistant>,
    /// As Claude Code names it, once it has answered.
    model: Option<String>,
    asked: Option<Instant>,
    /// Waits until the current answer is complete.
    next: Option<(String, Vec<Attached>)>,
    /// To ask it again.
    last: Option<(String, Vec<Attached>)>,
}

#[derive(Default)]
pub struct AssistantPanel {
    pub open: bool,
    focus: bool,
    question: String,
    attached: Vec<Attached>,
    /// The user doesn't want to send this open file.
    left_out: Option<PathBuf>,
    chat: Chat,
    earlier: Vec<Chat>,
    /// What an AI asked to be allowed, and why.
    wanted: Option<(Access, String)>,
    /// Asked with the next picture, when the context is known.
    send: bool,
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

fn options(setup: &Setup) -> Options {
    // A test is no program that an AI could connect through.
    let program = env::var_os("FEATHERITE_PROGRAM").filter(|_| cfg!(test)).map(PathBuf::from);
    Options {
        ide_executable: program.map_or_else(env::current_exe, Ok).unwrap_or_else(|_| PathBuf::from("featherite")),
        control: true,
        may_edit: setup.access.allows(Risk::Edit),
        may_run: setup.access.allows(Risk::Run),
        ide_tools: ide_tools(),
        model: setup.model.clone(),
        effort: setup.effort.clone(),
    }
}

/// What a tool did, in words.
fn phrase(name: &str, summary: &str) -> String {
    let verb = match name {
        "Read" | "file_read" => "Read",
        "Edit" | "editor_replace" => "Changed",
        "Write" | "file_create" => "Wrote",
        "Grep" | "search_text" => "Searched for",
        "Glob" | "file_list" => "Looked for files",
        "file_open" => "Opened",
        "Bash" | "terminal_send" | "run_start" | "run_gradle" => "Ran",
        _ => {
            let specs = commands::specs();
            let title = specs.iter().find(|c| tool_name(&c.id).as_deref() == Some(name)).map(|c| c.title.clone());
            let title = title.unwrap_or_else(|| name.replace('_', " "));
            return if summary.is_empty() { title } else { format!("{title}: {summary}") };
        }
    };
    match summary {
        "" if name == "file_read" => "Read the open file".into(),
        "" => verb.to_owned(),
        _ => format!("{verb} {summary}"),
    }
}

/// Nothing for less than a second, which says nothing.
fn seconds(time: Duration) -> Option<String> {
    match time.as_secs() {
        0 => None,
        s @ 1..60 => Some(format!("{s} s")),
        s => Some(format!("{} min {} s", s / 60, s % 60)),
    }
}

impl Chat {
    fn is_busy(&self) -> bool {
        self.assistant.as_ref().is_some_and(Assistant::is_busy)
    }

    fn title(&self) -> String {
        let first = self.entries.iter().find_map(|e| match e {
            Entry::Question { text, .. } => Some(text.lines().next().unwrap_or_default()),
            _ => None,
        });
        let first = first.unwrap_or("Empty chat");
        match first.char_indices().nth(44) {
            Some((at, _)) => format!("{}…", first[..at].trim_end()),
            None => first.to_owned(),
        }
    }

    fn ask(&mut self, question: String, attached: Vec<Attached>, context: &Context, setup: &Setup, ctx: &egui::Context) {
        let names = attached.iter().map(|a| a.title.clone()).collect();
        self.entries.push(Entry::Question { text: question.clone(), attached: names });
        if !Assistant::is_available() {
            let text = "Claude Code is not installed. Install it, sign in once by running `claude` in a terminal, then ask again.";
            self.entries.push(Entry::Problem(text.into()));
            return;
        }
        let assistant = self.assistant.get_or_insert_with(|| {
            let ctx = ctx.clone();
            Assistant::new(Options::default(), move || ctx.request_repaint())
        });
        assistant.set_options(options(setup));
        let context = Context { attached: attached.clone(), ..context.clone() };
        assistant.ask(&question, &context);
        self.asked = Some(Instant::now());
        self.last = Some((question, attached));
    }

    fn stop(&mut self) {
        if let Some(assistant) = &mut self.assistant {
            assistant.stop();
        }
        self.end_thought();
        self.next = None;
        self.asked = None;
        self.entries.push(Entry::Note("Stopped".into()));
    }

    fn end_thought(&mut self) {
        if let Some(Entry::Thought { since, took: took @ None, .. }) = self.entries.last_mut() {
            *took = Some(since.elapsed());
        }
    }

    fn add(&mut self, event: Event) {
        if !matches!(event, Event::Thinking(_)) {
            self.end_thought();
        }
        match event {
            Event::Model(model) => self.model = Some(model),
            Event::Thinking(text) => match self.entries.last_mut() {
                Some(Entry::Thought { text: all, took: None, .. }) => all.push_str(&text),
                _ => self.entries.push(Entry::Thought { text, since: Instant::now(), took: None }),
            },
            Event::Text(text) => match self.entries.last_mut() {
                Some(Entry::Answer(answer)) => answer.push_str(&text),
                // Only a gap between two parts.
                _ if text.trim().is_empty() => {}
                _ => self.entries.push(Entry::Answer(text)),
            },
            Event::Tool { id, name, summary } => {
                let step = Step { id, name, summary, ok: None, output: String::new() };
                match self.entries.last_mut() {
                    Some(Entry::Steps(steps)) => steps.push(step),
                    _ => self.entries.push(Entry::Steps(vec![step])),
                }
            }
            Event::ToolDone { id, ok, output, .. } => {
                let steps = self.entries.iter_mut().rev().filter_map(|e| match e {
                    Entry::Steps(steps) => Some(steps),
                    _ => None,
                });
                if let Some(step) = steps.flatten().find(|s| s.id == id && s.ok.is_none()) {
                    (step.ok, step.output) = (Some(ok), output);
                }
            }
            Event::Done { .. } => {
                let model = self.model.as_deref().map(model_label).unwrap_or_default();
                let took = self.asked.take().map(|a| a.elapsed()).unwrap_or_default();
                self.entries.push(Entry::End { model, took });
            }
            Event::Failed(reason) => {
                self.asked = None;
                self.entries.push(Entry::Problem(reason));
            }
        }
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

    /// Puts something next to the question, and asks at once if the wish says
    /// what about it.
    pub fn wish(&mut self, wish: Wish, attached: Attached) {
        self.open = true;
        self.focus = true;
        if !self.attached.contains(&attached) {
            self.attached.push(attached);
        }
        if let Some(question) = wish.question() {
            self.question = question.to_owned();
            self.send = true;
        }
    }

    /// Shows a button with which the user can allow more.
    pub fn request_access(&mut self, wanted: Access, reason: &str) {
        let reason: String = reason.chars().filter(|c| !c.is_control()).take(200).collect();
        self.wanted = Some((wanted, reason));
        self.open = true;
    }

    pub fn poll(&mut self) {
        for chat in self.earlier.iter_mut().chain([&mut self.chat]) {
            while let Some(event) = chat.assistant.as_mut().and_then(Assistant::poll) {
                chat.add(event);
            }
        }
    }

    fn new_chat(&mut self) {
        let old = std::mem::take(&mut self.chat);
        if !old.entries.is_empty() {
            self.earlier.push(old);
        }
        self.wanted = None;
        self.focus = true;
    }

    fn send(&mut self, context: &Context, setup: &Setup, ctx: &egui::Context) {
        let question = self.question.trim().to_owned();
        if question.is_empty() {
            return;
        }
        self.question.clear();
        self.wanted = None;
        let attached = std::mem::take(&mut self.attached);
        if self.chat.is_busy() {
            self.chat.next = Some((question, attached));
        } else {
            self.chat.ask(question, attached, context, setup, ctx);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, context: &Context, setup: &Setup) -> Option<Action> {
        let mut action = None;
        let own = context.file.is_some() && context.file == self.left_out;
        let context = &if own { Context { project: context.project.clone(), ..Context::default() } } else { context.clone() };
        if std::mem::take(&mut self.send) {
            self.send(context, setup, ui.ctx());
        }
        if let Some((question, attached)) = self.chat.next.take_if(|_| !self.chat.assistant.as_ref().is_some_and(Assistant::is_busy)) {
            self.chat.ask(question, attached, context, setup, ui.ctx());
        }
        self.header(ui);
        let below = Frame::new().inner_margin(Margin { left: 0, right: 0, top: 6, bottom: 8 });
        let bottom = egui::Panel::bottom("ai-ask").resizable(false).show_separator_line(false).frame(below);
        let allowed = bottom.show(ui, |ui| {
            let allowed = self.permission(ui);
            if self.wanted.is_some() {
                ui.add_space(4.0);
            }
            action = self.composer(ui, context, setup);
            allowed
        });
        if let Some(allow) = allowed.inner {
            // The conversation goes on by itself, unless another program asked.
            if self.chat.last.is_some() {
                let next = Setup { access: allow, ..setup.clone() };
                self.chat.entries.push(Entry::Note(format!("You changed this to \"{}\"", allow.label())));
                self.chat.ask("I allowed it. Go on.".into(), Vec::new(), context, &next, ui.ctx());
            }
            action = Some(Action::Access(allow));
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;
                if self.chat.entries.is_empty() {
                    self.intro(ui, context);
                }
                let clicked = self.conversation(ui, context, setup);
                action = action.take().or(clicked);
            });
        });
        action
    }

    fn header(&mut self, ui: &mut Ui) {
        let (mut fresh, mut back) = (false, None);
        let started = !self.chat.entries.is_empty();
        self.open = dock::title(ui, "AI chat", |ui| {
            fresh = ui.add_enabled_ui(started, |ui| icons::small(ui, Icon::Plus, "New chat")).inner.clicked();
            if !self.earlier.is_empty() {
                let button = icons::small(ui, Icon::History, "Earlier chats");
                egui::Popup::menu(&button).show(|ui| {
                    ui.set_min_width(240.0);
                    for (i, chat) in self.earlier.iter().enumerate().rev() {
                        let title = if chat.is_busy() { format!("{} (working)", chat.title()) } else { chat.title() };
                        if ui.button(title).clicked() {
                            back = Some(i);
                            ui.close();
                        }
                    }
                });
            }
        });
        if fresh {
            self.new_chat();
        }
        if let Some(i) = back {
            let chat = self.earlier.remove(i);
            self.new_chat();
            self.chat = chat;
        }
    }

    fn intro(&mut self, ui: &mut Ui, context: &Context) {
        ui.add_space(10.0);
        ui.label(RichText::new("What can I do for you?").font(theme::strong(16.0)));
        ui.add_space(4.0);
        let mut ideas = Vec::new();
        if let Some(file) = &context.file {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let java = name.ends_with(".java");
            let what = if context.selection.is_some() { "the selected code".to_owned() } else { name.into_owned() };
            match context.problems.len() {
                0 => {}
                1 => ideas.push((Icon::Problems, "Fix the problem in this file".to_owned())),
                n => ideas.push((Icon::Problems, format!("Fix the {n} problems in this file"))),
            }
            ideas.push((Icon::Assistant, format!("Explain {what}")));
            ideas.push((Icon::Debug, format!("Find bugs in {what}")));
            if java {
                ideas.push((Icon::Check, format!("Write tests for {what}")));
            }
        }
        ideas.push((Icon::Search, "How is this project built up?".to_owned()));
        ui.spacing_mut().item_spacing.y = 4.0;
        for (icon, text) in ideas {
            let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), Sense::click());
            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
            let fill = if row.hovered() { theme::raised() } else { theme::editor() };
            ui.painter().rect_filled(rect, 6.0, fill);
            icon.paint(ui.painter(), rect.left_center() + egui::vec2(18.0, 0.0), 15.0, theme::muted());
            let at = rect.left_center() + egui::vec2(36.0, 0.0);
            ui.painter().text(at, egui::Align2::LEFT_CENTER, &text, FontId::proportional(13.0), theme::text());
            if row.clicked() {
                self.question = text;
                self.send = true;
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(8.0);
        let text = "Your question and the code that Claude reads are sent to Anthropic through your own Claude Code account.";
        ui.add(Label::new(RichText::new(text).small().color(theme::muted())).wrap());
    }

    fn conversation(&mut self, ui: &mut Ui, context: &Context, setup: &Setup) -> Option<Action> {
        let busy = self.chat.is_busy();
        let (mut action, mut again) = (None, false);
        let count = self.chat.entries.len();
        for (i, entry) in self.chat.entries.iter().enumerate() {
            let last = i + 1 == count;
            ui.push_id(i, |ui| match entry {
                Entry::Question { text, attached } => question(ui, text, attached),
                Entry::Thought { text, since, took } => thought(ui, text, *since, *took),
                Entry::Answer(text) => {
                    let clicked = markdown::chat(ui, text, &context.project);
                    action = action.take().or(clicked.map(|c| match c {
                        markdown::Click::Insert(code) => Action::Insert(code),
                        markdown::Click::Open(place) => Action::Open(place),
                    }));
                }
                Entry::Steps(all) => steps(ui, all, busy && last),
                Entry::End { model, took } => {
                    let answer = self.chat.entries[..i].iter().rev().find_map(|e| match e {
                        Entry::Answer(text) => Some(text),
                        _ => None,
                    });
                    again |= end(ui, model, *took, answer, last && !busy);
                }
                Entry::Problem(text) => {
                    ui.horizontal_top(|ui| {
                        let (spot, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        Icon::Problems.paint(ui.painter(), spot.center(), 15.0, theme::error());
                        ui.add(Label::new(RichText::new(text).color(theme::error())).wrap());
                    });
                    if last && self.chat.last.is_some() && ui.button("Try again").clicked() {
                        again = true;
                    }
                }
                Entry::Note(text) => {
                    ui.label(RichText::new(text).small().color(theme::muted()));
                }
            });
        }
        // Thoughts and steps say by themselves that something happens.
        let silent = !matches!(self.chat.entries.last(), Some(Entry::Thought { .. } | Entry::Steps(_)));
        if busy && silent {
            let time = self.chat.asked.and_then(|a| seconds(a.elapsed()));
            working(ui, &time.map_or("Working".into(), |t| format!("Working, {t}")));
        }
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        if let Some((text, _)) = &self.chat.next {
            let text = RichText::new(format!("Next: {text}")).color(theme::muted());
            let row = ui.add(Label::new(text).truncate().sense(Sense::click())).on_hover_text("Click to change it");
            if row.clicked() {
                let (text, attached) = self.chat.next.take().unwrap_or_default();
                (self.question, self.attached, self.focus) = (text, attached, true);
            }
        }
        if let Some((text, attached)) = self.chat.last.clone().filter(|_| again) {
            self.chat.ask(text, attached, context, setup, ui.ctx());
        }
        ui.add_space(4.0);
        action
    }

    /// Returns what the user allowed.
    fn permission(&mut self, ui: &mut Ui) -> Option<Access> {
        let (wanted, reason) = self.wanted.clone()?;
        let mut allowed = None;
        Frame::new().fill(theme::raised()).corner_radius(8).inner_margin(10).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(ui.available_width());
                let what = if wanted == Access::Run { "edit files and run programs" } else { "edit files" };
                ui.label(RichText::new(format!("May the AI {what}?")).font(theme::strong(13.0)));
                ui.add(Label::new(RichText::new(reason).color(theme::muted())).wrap());
                ui.horizontal(|ui| {
                    // Not while it still talks, as the answer would be cut off.
                    if theme::primary(ui, !self.chat.is_busy(), "Allow").clicked() {
                        allowed = Some(wanted);
                    }
                    if ui.button("Not now").clicked() {
                        self.wanted = None;
                    }
                });
            });
        });
        if allowed.is_some() {
            self.wanted = None;
        }
        allowed
    }

    /// The field for the question, with everything that belongs to it.
    fn composer(&mut self, ui: &mut Ui, context: &Context, setup: &Setup) -> Option<Action> {
        let mut action = None;
        let field_id = egui::Id::unique("ai-question");
        let focused = ui.memory(|m| m.has_focus(field_id));
        let edge = if focused { theme::accent() } else { theme::border() };
        let frame = Frame::new().fill(theme::editor()).stroke(egui::Stroke::new(1.0, edge)).corner_radius(10);
        frame.inner_margin(Margin::symmetric(8, 7)).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                self.chips(ui, context);
                // Enter asks, and Shift+Enter starts a new line.
                let enter = focused && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
                let hint = if self.chat.entries.is_empty() { "Ask about your code" } else { "Ask something else" };
                ScrollArea::vertical().id_salt("ai-field").max_height(150.0).show(ui, |ui| {
                    let field = TextEdit::multiline(&mut self.question)
                        .id(field_id)
                        .hint_text(hint)
                        .frame(Frame::NONE)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY);
                    let field = ui.add(field);
                    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Question for the AI"));
                    if std::mem::take(&mut self.focus) {
                        field.request_focus();
                    }
                });
                if enter {
                    self.send(context, setup, ui.ctx());
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    action = self.model_menu(ui, setup);
                    let access = main_menu::flat(ui, setup.access.label(), small(setup.access.short()), |ui| {
                        for access in Access::ALL {
                            if ui.selectable_label(setup.access == access, access.label()).clicked() {
                                action = Some(Action::Access(access));
                                ui.close();
                            }
                        }
                    });
                    access.on_hover_text("What the AI may do in this window");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let has_text = !self.question.trim().is_empty();
                        if self.chat.is_busy() && !has_text {
                            if round(ui, Icon::Stop, "Stop", true).clicked() {
                                self.chat.stop();
                            }
                        } else if round(ui, Icon::Send, "Send", has_text).clicked() {
                            self.send(context, setup, ui.ctx());
                        }
                    });
                });
            });
        });
        action
    }

    fn chips(&mut self, ui: &mut Ui, context: &Context) {
        if context.file.is_none() && self.attached.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
            if let Some(file) = &context.file {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let lines = context.selection.as_deref().map_or(0, |s| s.lines().count());
                let text = match lines {
                    0 => name.into_owned(),
                    1 => format!("{name}, 1 line"),
                    n => format!("{name}, {n} lines"),
                };
                if chip(ui, &text, "Open file", theme::muted()) {
                    self.left_out = Some(file.clone());
                }
            }
            let mut gone = None;
            for (i, attached) in self.attached.iter().enumerate() {
                if chip(ui, &short_title(&attached.title), &attached.title, theme::text()) {
                    gone = Some(i);
                }
            }
            if let Some(i) = gone {
                self.attached.remove(i);
            }
        });
    }

    fn model_menu(&self, ui: &mut Ui, setup: &Setup) -> Option<Action> {
        let mut action = None;
        let find = |all: &[(&str, &'static str)], id: &Option<String>| -> Option<&'static str> {
            all.iter().find(|m| Some(m.0) == id.as_deref()).map(|m| m.1)
        };
        let chosen = find(&MODELS, &setup.model);
        let known = self.chat.model.as_deref().map(model_label);
        // What really answered, as long as it is still what is chosen.
        let label = match (chosen, known) {
            (Some(name), Some(real)) if real.starts_with(name) => real,
            (Some(name), _) => name.to_owned(),
            (None, Some(real)) => real,
            (None, None) => "Usual model".to_owned(),
        };
        let label = match find(&EFFORTS, &setup.effort) {
            Some(effort) => format!("{label}, {}", effort.to_lowercase()),
            None => label,
        };
        let menu = main_menu::flat(ui, &format!("Model: {label}"), small(&label), |ui| {
            ui.label(RichText::new("Model").small().color(theme::muted()));
            let mut entry = |ui: &mut Ui, on: bool, text: &str, new: Action| {
                if ui.selectable_label(on, text).clicked() {
                    action = Some(new);
                    ui.close();
                }
            };
            entry(ui, setup.model.is_none(), "As in Claude Code", Action::Model(None));
            for (id, name) in MODELS {
                entry(ui, setup.model.as_deref() == Some(id), name, Action::Model(Some(id.to_owned())));
            }
            ui.separator();
            ui.label(RichText::new("How long it thinks").small().color(theme::muted()));
            entry(ui, setup.effort.is_none(), "As usual", Action::Effort(None));
            for (id, name) in EFFORTS {
                entry(ui, setup.effort.as_deref() == Some(id), name, Action::Effort(Some(id.to_owned())));
            }
        });
        menu.on_hover_text("Counts from the next question. The conversation goes on");
        action
    }
}

fn small(text: &str) -> RichText {
    RichText::new(text).size(12.0).color(theme::muted())
}

/// `src/main/java/a/B.java, lines 3 to 9` without the folders.
fn short_title(title: &str) -> String {
    let (path, rest) = title.split_once(", ").map_or((title, String::new()), |(p, r)| (p, format!(", {r}")));
    format!("{}{rest}", path.trim_end_matches('/').rsplit('/').next().unwrap_or(path))
}

/// The button that sends, or ends, an answer.
fn round(ui: &mut Ui, icon: Icon, name: &str, on: bool) -> egui::Response {
    let sense = if on { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, name));
    let (fill, color) = match on {
        true => (theme::text(), theme::editor()),
        false => (theme::raised(), theme::muted()),
    };
    let fill = if response.hovered() && on { fill.gamma_multiply(0.85) } else { fill };
    ui.painter().circle_filled(rect.center(), 13.0, fill);
    icon.paint(ui.painter(), rect.center(), 14.0, color);
    response.on_hover_text(name)
}

/// Returns true when it should go away.
fn chip(ui: &mut Ui, text: &str, about: &str, color: Color32) -> bool {
    let most = ui.available_width().max(120.0) - 30.0;
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(12.0), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(most);
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 30.0, 22.0), Sense::hover());
    ui.painter().rect_filled(rect, 5.0, theme::raised());
    ui.painter().galley(egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0), galley, color);
    let cross = Rect::from_center_size(egui::pos2(rect.right() - 11.0, rect.center().y), Vec2::splat(18.0));
    let close = ui.interact(cross, response.id.with("close"), Sense::click());
    close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Leave out {text}")));
    Icon::Close.paint(ui.painter(), cross.center(), 10.0, if close.hovered() { theme::text() } else { theme::muted() });
    response.on_hover_text(about);
    close.clicked()
}

fn question(ui: &mut Ui, text: &str, attached: &[String]) {
    ui.add_space(8.0);
    Frame::new().fill(theme::raised()).corner_radius(10).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(Label::new(text).wrap());
        for title in attached {
            let line = RichText::new(short_title(title)).small().color(theme::muted());
            ui.add(Label::new(line).truncate()).on_hover_text(title);
        }
    });
}

/// A quiet line that can be opened if there is more to see.
fn fold(ui: &mut Ui, icon: Icon, color: Color32, text: &str, more: bool, always: bool) -> bool {
    let id = ui.scope_id().with("open");
    let mut open = always || ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let sense = if more && !always { Sense::click() } else { Sense::hover() };
    let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), sense);
    row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    if row.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let color = if row.hovered() && more { theme::text() } else { color };
    icon.paint(ui.painter(), rect.left_center() + egui::vec2(8.0, 0.0), 14.0, color);
    let font = FontId::proportional(12.5);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 42.0);
    let galley = ui.painter().layout_job(job);
    let end = rect.left() + 22.0 + galley.size().x;
    ui.painter().galley(egui::pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0), galley, color);
    if more && !always {
        let arrow = if open { Icon::Down } else { Icon::Right };
        arrow.paint(ui.painter(), egui::pos2(end + 11.0, rect.center().y), 10.0, color);
    }
    open && more
}

fn inside<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().inner_margin(Margin { left: 22, right: 0, top: 0, bottom: 2 }).show(ui, add).inner
}

fn working(ui: &mut Ui, text: &str) {
    let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), Sense::hover());
    row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    spinner(ui, rect.left_center() + egui::vec2(8.0, 0.0));
    let at = rect.left_center() + egui::vec2(22.0, 0.0);
    ui.painter().text(at, egui::Align2::LEFT_CENTER, text, FontId::proportional(12.5), theme::muted());
}

fn spinner(ui: &Ui, center: egui::Pos2) {
    // Pictures in tests have to look the same every time.
    let time = if cfg!(test) { 0.0 } else { ui.input(|i| i.time) };
    for i in 0..3 {
        let lit = (time * 2.5 - f64::from(i) * 0.6).sin().max(0.0) as f32;
        let at = center + egui::vec2((i - 1) as f32 * 5.0, 0.0);
        ui.painter().circle_filled(at, 1.7, theme::muted().gamma_multiply(0.45 + 0.55 * lit));
    }
    ui.ctx().request_repaint_after(Duration::from_millis(60));
}

fn thought(ui: &mut Ui, text: &str, since: Instant, took: Option<Duration>) {
    let label = match took {
        None => seconds(since.elapsed()).map_or("Thinking".to_owned(), |t| format!("Thinking, {t}")),
        Some(time) => seconds(time).map_or("Thought about it".to_owned(), |t| format!("Thought for {t}")),
    };
    let text = text.trim();
    if fold(ui, Icon::Thought, theme::muted(), &label, !text.is_empty(), false) {
        inside(ui, |ui| ui.add(Label::new(RichText::new(text).size(12.5).color(theme::muted())).wrap()));
    }
}

fn steps(ui: &mut Ui, all: &[Step], live: bool) {
    let failed = all.iter().filter(|s| s.ok == Some(false)).count();
    if let ([.., _], true) = (all, live || all.len() == 1) {
        // The latest ones, while it works.
        let hidden = all.len().saturating_sub(4);
        if hidden > 0 {
            ui.label(small(&format!("{hidden} steps before")));
        }
        all.iter().enumerate().skip(hidden).for_each(|(i, s)| step(ui, i, s));
        return;
    }
    let text = match failed {
        0 => format!("{} steps", all.len()),
        n => format!("{} steps, {n} did not work", all.len()),
    };
    if fold(ui, Icon::Check, theme::muted(), &text, true, false) {
        inside(ui, |ui| all.iter().enumerate().for_each(|(i, s)| step(ui, i, s)));
    }
}

fn step(ui: &mut Ui, index: usize, step: &Step) {
    let (icon, color) = match step.ok {
        None => (Icon::Right, theme::text()),
        Some(true) => (Icon::Check, theme::muted()),
        Some(false) => (Icon::Close, theme::error()),
    };
    ui.push_id(("step", index), |ui| {
        let output = step.output.trim();
        if fold(ui, icon, color, &phrase(&step.name, &step.summary), !output.is_empty(), false) {
            inside(ui, |ui| {
                Frame::new().fill(theme::editor()).corner_radius(5).inner_margin(8).show(ui, |ui| {
                    ScrollArea::both().max_height(180.0).show(ui, |ui| {
                        ui.add(Label::new(RichText::new(output).monospace().size(11.5).color(theme::muted())).extend());
                    });
                });
            });
        }
    });
}

/// Returns true if the question should be asked again.
fn end(ui: &mut Ui, model: &str, took: Duration, answer: Option<&String>, last: bool) -> bool {
    let mut again = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let time = seconds(took);
        let text = [Some(model).filter(|m| !m.is_empty()), time.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(", ");
        ui.label(RichText::new(text).small().color(theme::muted()));
        ui.add_space(4.0);
        if let Some(answer) = answer {
            if icons::small(ui, Icon::Copy, "Copy answer").clicked() {
                ui.ctx().copy_text(answer.trim().to_owned());
            }
        }
        again = last && icons::small(ui, Icon::Reload, "Ask again").clicked();
    });
    again
}

/// A menu with everything that can be asked about some code.
pub fn wishes(ui: &mut Ui, editable: bool) -> Option<Wish> {
    let mut chosen = None;
    ui.menu_button("Ask AI", |ui| {
        ui.set_min_width(170.0);
        for (wish, name) in Wish::ALL {
            let changes = matches!(wish, Wish::Improve | Wish::Comment | Wish::Tests);
            if ui.add_enabled(editable || !changes, egui::Button::new(name)).clicked() {
                chosen = Some(wish);
                ui.close();
            }
            if wish == Wish::Ask {
                ui.separator();
            }
        }
    });
    chosen
}

/// What to put next to a question about a file or folder of the project.
pub fn about_file(project: &Path, path: &Path) -> Attached {
    let inside = path.strip_prefix(project).unwrap_or(path).to_string_lossy();
    let title = if path.is_dir() { format!("{inside}/") } else { inside.into_owned() };
    Attached { title, text: None }
}

#[cfg(test)]
impl AssistantPanel {
    /// Fills the panel without starting Claude.
    pub fn show_events(&mut self, question: &str, events: Vec<Event>) {
        self.open = true;
        self.chat.entries.push(Entry::Question { text: question.into(), attached: Vec::new() });
        for event in events {
            self.chat.add(event);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.chat.is_busy()
    }

    /// The conversation as text.
    pub fn told(&self) -> String {
        let all = self.chat.entries.iter().map(|e| match e {
            Entry::Steps(steps) => {
                let steps = steps.iter().map(|s| format!("  [{}] {:?} {}\n", phrase(&s.name, &s.summary), s.ok, s.output.chars().take(160).collect::<String>().replace('\n', " ")));
                steps.collect()
            }
            other => format!("{other:?}\n"),
        });
        all.collect()
    }

    pub fn attached(&self) -> Vec<String> {
        self.attached.iter().map(|a| a.title.clone()).collect()
    }

    pub fn attached_text(&self) -> Option<&str> {
        self.attached.last()?.text.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str) -> Event {
        Event::Tool { id: id.into(), name: "file_read".into(), summary: "A.java".into() }
    }

    fn done(id: &str, ok: bool) -> Event {
        Event::ToolDone { id: id.into(), name: "file_read".into(), ok, output: format!("text of {id}") }
    }

    #[test]
    fn events_become_a_conversation() {
        let mut panel = AssistantPanel::default();
        let text = |t: &str| Event::Text(t.into());
        let events = vec![
            Event::Model("claude-opus-5-6".into()),
            Event::Thinking(String::new()),
            Event::Thinking("Hm".into()),
            text("Be"),
            text("cause"),
            tool("1"),
            tool("2"),
            // Two at once may end in another order.
            done("2", true),
            done("1", false),
            text("\n\n"),
            text("So"),
            Event::Done { cost_usd: None },
        ];
        panel.show_events("Why?", events);
        let entries = &panel.chat.entries;
        assert!(matches!(&entries[1], Entry::Thought { text, took: Some(_), .. } if text == "Hm"));
        assert_eq!(entries[2], Entry::Answer("Because".into()));
        let Entry::Steps(steps) = &entries[3] else { panic!("{entries:?}") };
        let seen: Vec<_> = steps.iter().map(|s| (s.ok, s.output.as_str())).collect();
        assert_eq!(seen, [(Some(false), "text of 1"), (Some(true), "text of 2")]);
        assert_eq!(entries[4], Entry::Answer("So".into()));
        assert!(matches!(&entries[5], Entry::End { model, .. } if model == "Opus 5.6"));
    }

    #[test]
    fn steps_are_told_in_words() {
        for (name, summary, text) in [
            ("file_read", "A.java", "Read A.java"),
            ("file_read", "", "Read the open file"),
            ("Edit", "A.java", "Changed A.java"),
            ("run_gradle", "", "Ran"),
            ("git_status", "", "Git status"),
            ("code_structure", "A.java", "Structure of a file: A.java"),
            ("some_thing", "", "some thing"),
        ] {
            assert_eq!(phrase(name, summary), text);
        }
        assert_eq!(seconds(Duration::from_millis(900)), None);
        assert_eq!(seconds(Duration::from_secs(75)).as_deref(), Some("1 min 15 s"));
        assert_eq!(short_title("src/main/A.java, lines 3 to 9"), "A.java, lines 3 to 9");
        assert_eq!(short_title("src/main/"), "main");
    }

    #[test]
    fn earlier_chats_stay() {
        let mut panel = AssistantPanel::default();
        panel.new_chat();
        assert!(panel.earlier.is_empty(), "nothing was asked yet");
        panel.show_events(&"long ".repeat(20), vec![]);
        panel.new_chat();
        assert!(panel.chat.entries.is_empty());
        assert!(panel.earlier[0].title().ends_with("long…"), "{}", panel.earlier[0].title());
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
        // The system prompt names these.
        assert!(tools.read.contains(&"action_list".to_owned()) && tools.read.contains(&"ai_ask__access".to_owned()));
    }

    #[test]
    fn looking_never_turns_into_editing() {
        let of = |access| options(&Setup { access, model: None, effort: None });
        let look = of(Access::Look);
        assert!(!look.may_edit && !look.may_run);
        let edit = of(Access::Edit);
        assert!(edit.may_edit && !edit.may_run);
    }
}

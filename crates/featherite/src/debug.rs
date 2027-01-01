//! A debugging session: where the program stopped and what the user looks at.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::TcpListener,
    path::{Path, PathBuf},
};

use eframe::egui::{self, CollapsingHeader, Label, RichText, ScrollArea, Ui};
use featherite_debug::{Breakpoint, Debugger, Event, Frame, Reply, Step, StopReason, Variable};

use crate::theme;

/// Lines with a breakpoint for each file, counted from 0.
pub type Breakpoints = BTreeMap<PathBuf, BTreeSet<usize>>;

enum Children {
    Asked(Reply<Vec<Variable>>),
    Known(Vec<Variable>),
    Failed(String),
}

impl Children {
    fn poll(&mut self) {
        if let Self::Asked(reply) = self {
            match reply.try_get() {
                Some(Ok(list)) => *self = Self::Known(list),
                Some(Err(e)) => *self = Self::Failed(e),
                None => {}
            }
        }
    }
}

pub struct Stopped {
    pub thread: u64,
    pub frames: Vec<Frame>,
    pub frame: usize,
    variables: Children,
}

pub struct Session {
    pub debugger: Debugger,
    pub stopped: Option<Stopped>,
    expanded: HashMap<u64, Children>,
    pub state: String,
    pub ended: bool,
}

/// A port that is free right now, for the program to listen on.
pub fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Internal name of the class that a source file is named after.
pub fn class_of(path: &Path, source: &str) -> Option<String> {
    let name = path.file_stem()?.to_str()?;
    let package = source.lines().map(str::trim).find_map(|l| l.strip_prefix("package "));
    let package = package.and_then(|p| p.split(';').next()).map(|p| p.trim().replace('.', "/"));
    Some(package.map_or_else(|| name.to_owned(), |p| format!("{p}/{name}")))
}

/// Part of Java itself, which is rarely what the user is looking for.
fn is_internal(class: &str) -> bool {
    ["java/", "javax/", "jdk/", "sun/", "com/sun/"].iter().any(|p| class.starts_with(p))
}

fn all(breakpoints: &Breakpoints, source: impl Fn(&Path) -> Option<String>) -> Vec<Breakpoint> {
    let mut out = Vec::new();
    for (path, lines) in breakpoints {
        let Some(class) = source(path).and_then(|s| class_of(path, &s)) else { continue };
        out.extend(lines.iter().map(|l| Breakpoint {
            class: class.clone(),
            line: l + 1,
            condition: None,
        }));
    }
    out
}

/// Keeps breakpoints on their code when lines are added or removed above.
pub fn shift(lines: &mut BTreeSet<usize>, edited: usize, added: isize) {
    if added != 0 {
        let first_moved = if added > 0 { edited.saturating_sub(added.unsigned_abs()) } else { edited };
        *lines = lines
            .iter()
            .map(|l| if *l > first_moved { l.saturating_add_signed(added).max(edited) } else { *l })
            .collect();
    }
}

impl Session {
    pub fn attach(port: u16, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            debugger: Debugger::attach(port, wake),
            stopped: None,
            expanded: HashMap::new(),
            state: "Connecting to the program".into(),
            ended: false,
        }
    }

    pub fn set_breakpoints(&self, breakpoints: &Breakpoints, source: impl Fn(&Path) -> Option<String>) {
        self.debugger.set_breakpoints(all(breakpoints, source));
    }

    /// Returns true if the program just stopped somewhere.
    pub fn poll(&mut self) -> bool {
        let mut just_stopped = false;
        while let Some(event) = self.debugger.poll() {
            match event {
                Event::Connected { .. } => self.state = "Running".into(),
                Event::Stopped { thread, reason, frames } => {
                    let reason = match reason {
                        StopReason::Breakpoint => "Stopped at a breakpoint".to_owned(),
                        StopReason::Step => "Stopped after a step".into(),
                        StopReason::Pause => "Paused".into(),
                        StopReason::Exception { class, message } => {
                            format!("{class}: {}", message.unwrap_or_default())
                        }
                    };
                    self.state = reason;
                    self.expanded.clear();
                    let variables = Children::Known(Vec::new());
                    self.stopped = Some(Stopped { thread, frames, frame: 0, variables });
                    self.select_frame(0);
                    just_stopped = true;
                }
                Event::Resumed => {
                    self.stopped = None;
                    self.state = "Running".into();
                }
                Event::BreakpointSet { .. } => {}
                Event::Failed(reason) => self.state = reason,
                Event::Disconnected => {
                    self.stopped = None;
                    self.ended = true;
                }
            }
        }
        if let Some(stopped) = &mut self.stopped {
            stopped.variables.poll();
        }
        self.expanded.values_mut().for_each(Children::poll);
        just_stopped
    }

    pub fn select_frame(&mut self, index: usize) {
        let Some(stopped) = &mut self.stopped else { return };
        if let Some(frame) = stopped.frames.get(index) {
            stopped.frame = index;
            stopped.variables = Children::Asked(self.debugger.variables(stopped.thread, frame.id));
        }
    }

    pub fn step(&self, step: Step) {
        if let Some(stopped) = &self.stopped {
            self.debugger.step(stopped.thread, step);
        }
    }

    pub fn current(&self) -> Option<&Frame> {
        let stopped = self.stopped.as_ref()?;
        stopped.frames.get(stopped.frame)
    }

    pub fn variables(&self) -> &[Variable] {
        match self.stopped.as_ref().map(|s| &s.variables) {
            Some(Children::Known(list)) => list,
            _ => &[],
        }
    }

    /// Returns true when another frame was picked.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let stopped = self.stopped.is_some();
        ui.horizontal(|ui| {
            let button = |ui: &mut Ui, on: bool, text: &str, key: &str| {
                ui.add_enabled(on, egui::Button::new(text)).on_hover_text(key).clicked()
            };
            if button(ui, stopped, "Continue", "F9") {
                self.debugger.resume();
            }
            if button(ui, stopped, "Step over", "F8") {
                self.step(Step::Over);
            }
            if button(ui, stopped, "Step into", "F7") {
                self.step(Step::Into);
            }
            if button(ui, stopped, "Step out", "Shift+F8") {
                self.step(Step::Out);
            }
            if button(ui, !stopped && !self.ended, "Pause", "Stop where the program is now") {
                self.debugger.pause();
            }
            ui.add(Label::new(RichText::new(&self.state).color(theme::muted())).truncate());
        });
        let Some(stopped) = &self.stopped else { return false };
        let mut picked = None;
        ui.columns(2, |columns| {
            ScrollArea::vertical().id_salt("frames").auto_shrink(false).show(&mut columns[0], |ui| {
                for (i, frame) in stopped.frames.iter().enumerate() {
                    let class = frame.class.rsplit('/').next().unwrap_or(&frame.class);
                    let line = frame.line.map_or_else(String::new, |l| format!(":{l}"));
                    let text = format!("{class}.{}{line}", frame.method);
                    let color = if is_internal(&frame.class) { theme::muted() } else { theme::text() };
                    let text = RichText::new(text).color(color);
                    if ui.selectable_label(i == stopped.frame, text).clicked() {
                        picked = Some(i);
                    }
                }
            });
            let mut wanted = Vec::new();
            ScrollArea::vertical().id_salt("variables").auto_shrink(false).show(&mut columns[1], |ui| {
                list(ui, &stopped.variables, &self.expanded, &mut wanted);
            });
            for handle in wanted {
                self.expanded.insert(handle, Children::Asked(self.debugger.children(handle)));
            }
        });
        if let Some(i) = picked {
            self.select_frame(i);
        }
        picked.is_some()
    }
}

fn list(ui: &mut Ui, children: &Children, all: &HashMap<u64, Children>, wanted: &mut Vec<u64>) {
    match children {
        Children::Asked(_) => {
            ui.colored_label(theme::muted(), "Reading values");
        }
        Children::Failed(reason) => {
            ui.colored_label(theme::error(), reason);
        }
        Children::Known(variables) => {
            for (i, v) in variables.iter().enumerate() {
                let text = RichText::new(format!("{} = {}", v.name, v.value)).monospace();
                let Some(handle) = v.children else {
                    ui.add(Label::new(text).truncate()).on_hover_text(&v.ty);
                    continue;
                };
                let header = CollapsingHeader::new(text).id_salt((i, &v.name)).show(ui, |ui| {
                    match all.get(&handle) {
                        Some(children) => list(ui, children, all, wanted),
                        None => wanted.push(handle),
                    }
                });
                header.header_response.on_hover_text(&v.ty);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names_come_from_the_package_line() {
        let class = |source| class_of(Path::new("/p/src/Main.java"), source);
        assert_eq!(class("// hi\npackage dev.sample;\nclass Main {}").unwrap(), "dev/sample/Main");
        assert_eq!(class("class Main {}").unwrap(), "Main");
    }

    #[test]
    fn javas_own_classes_are_recognised() {
        assert!(is_internal("java/lang/invoke/LambdaForm$MH"));
        assert!(!is_internal("javarosa/Main") && !is_internal("dev/sample/Main"));
    }

    #[test]
    fn breakpoints_stay_on_their_code() {
        let moved = |edited, added| {
            let mut lines = BTreeSet::from([2, 10]);
            shift(&mut lines, edited, added);
            lines.into_iter().collect::<Vec<_>>()
        };
        // Enter on line 5 puts the cursor on line 6.
        assert_eq!(moved(6, 1), [2, 11]);
        assert_eq!(moved(5, -2), [2, 8]);
        assert_eq!(moved(20, 3), [2, 10]);
        assert_eq!(moved(4, 0), [2, 10]);
    }

    #[test]
    fn every_line_becomes_a_breakpoint_of_its_class() {
        let breakpoints = Breakpoints::from([("/p/A.java".into(), BTreeSet::from([0, 4]))]);
        let list = all(&breakpoints, |_| Some("package x;".into()));
        let list: Vec<_> = list.iter().map(|b| (b.class.as_str(), b.line)).collect();
        assert_eq!(list, [("x/A", 1), ("x/A", 5)]);
    }
}

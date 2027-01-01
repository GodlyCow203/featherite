use std::path::{Path, PathBuf};

use eframe::egui::{self, CentralPanel, Frame, Key, Margin, Panel, RichText, ScrollArea, Ui};

use crate::{
    document::Document,
    editor,
    find_bar::FindBar,
    palette::{Action, Palette},
    project_tree::Node,
    search_panel::SearchPanel,
    theme,
};

enum Pending {
    CloseTab(usize),
    Quit,
}

pub struct App {
    root: Node,
    docs: Vec<Document>,
    active: usize,
    focus_editor: bool,
    pending: Option<Pending>,
    quitting: bool,
    message: Option<String>,
    find: FindBar,
    palette: Option<Palette>,
    search: SearchPanel,
}

impl App {
    pub fn new(root: PathBuf, files: &[PathBuf]) -> Self {
        let mut app = Self {
            root: Node::root(root),
            docs: Vec::new(),
            active: 0,
            focus_editor: false,
            pending: None,
            quitting: false,
            message: None,
            find: FindBar::default(),
            palette: None,
            search: SearchPanel::default(),
        };
        for file in files {
            app.open(file);
        }
        app
    }

    fn open(&mut self, path: &Path) {
        if let Some(i) = self.docs.iter().position(|d| d.path == path) {
            self.active = i;
        } else {
            match Document::open(path) {
                Ok(doc) => {
                    self.docs.push(doc);
                    self.active = self.docs.len() - 1;
                }
                Err(e) => {
                    self.message = Some(format!("Can't open {}: {e}", path.display()));
                    return;
                }
            }
        }
        self.message = None;
        self.root.reveal(path);
        self.focus_editor = true;
    }

    #[cfg(test)]
    pub fn active_title(&self) -> Option<String> {
        self.docs.get(self.active).map(Document::title)
    }

    #[cfg(test)]
    pub fn active_selection(&self) -> Option<String> {
        self.docs.get(self.active).map(Document::selected_text)
    }

    pub fn has_unsaved(&self) -> bool {
        self.docs.iter().any(|d| d.buffer.is_modified())
    }

    fn save(&mut self, index: usize) -> bool {
        let Some(doc) = self.docs.get_mut(index) else { return true };
        let result = doc.save();
        self.message = Some(match &result {
            Ok(()) => format!("Saved {}", doc.title()),
            Err(e) => format!("Can't save {}: {e}", doc.title()),
        });
        result.is_ok()
    }

    fn request_close(&mut self, index: usize) {
        match self.docs.get(index) {
            Some(d) if d.buffer.is_modified() => self.pending = Some(Pending::CloseTab(index)),
            Some(_) => self.close(index),
            None => {}
        }
    }

    fn close(&mut self, index: usize) {
        self.docs.remove(index);
        if self.active > index || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.focus_editor = true;
    }

    fn shortcuts(&mut self, ui: &Ui) {
        if self.pending.is_some() || self.palette.is_some() {
            return;
        }
        let shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let (search, find, files) = ui.input_mut(|i| {
            (
                i.consume_key(shift, Key::F),
                i.consume_key(egui::Modifiers::COMMAND, Key::F),
                i.consume_key(egui::Modifiers::COMMAND, Key::P),
            )
        });
        if search {
            let selected = self.docs.get(self.active).map(Document::selected_text);
            self.search.open(selected.unwrap_or_default());
        }
        if let Some(doc) = self.docs.get(self.active).filter(|_| find) {
            self.find.open(doc);
        }
        if files {
            self.palette = Some(Palette::new(&self.root.path, ui.ctx()));
        }
        let (save, close, next) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, Key::S),
                i.consume_key(egui::Modifiers::COMMAND, Key::W),
                i.consume_key(egui::Modifiers::CTRL, Key::Tab),
            )
        });
        if save {
            self.save(self.active);
        }
        if close {
            self.request_close(self.active);
        }
        if next && !self.docs.is_empty() {
            self.active = (self.active + 1) % self.docs.len();
            self.focus_editor = true;
        }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let mut close = None;
        ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, doc) in self.docs.iter().enumerate() {
                    let on = i == self.active;
                    let fill = if on { theme::EDITOR } else { theme::PANEL };
                    Frame::new().fill(fill).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
                        let color = if on { theme::TEXT } else { theme::MUTED };
                        let text = RichText::new(doc.title()).color(color);
                        if ui.add(egui::Button::new(text).frame(false)).clicked() {
                            self.active = i;
                            self.focus_editor = true;
                        }
                        if doc.buffer.is_modified() {
                            ui.colored_label(theme::ACCENT, "•").on_hover_text("Unsaved changes");
                        }
                        let x = egui::Button::new(RichText::new("×").color(theme::MUTED));
                        if ui.add(x.frame(false)).on_hover_text("Close (Ctrl+W)").clicked() {
                            close = Some(i);
                        }
                    });
                }
            });
        });
        if let Some(i) = close {
            self.request_close(i);
        }
    }

    fn status(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let Some(doc) = self.docs.get(self.active) else {
                ui.label(RichText::new(self.message.as_deref().unwrap_or("")).small());
                return;
            };
            let problem = doc.errors().first().map(|e| {
                let rope = doc.buffer.rope();
                let line = rope.byte_to_line(e.range.start.min(rope.len_bytes())) + 1;
                format!("Line {line}: {}", e.message)
            });
            match problem {
                Some(p) => ui.label(RichText::new(p).small().color(theme::ERROR)),
                None => ui.label(
                    RichText::new(self.message.as_deref().unwrap_or("")).small().color(theme::MUTED),
                ),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (line, col) = doc.buffer.line_col(doc.head);
                let ending = match doc.buffer.line_ending() {
                    featherite_text::LineEnding::Lf => "LF",
                    featherite_text::LineEnding::CrLf => "CRLF",
                };
                let text = format!("{}:{}   {ending}   UTF-8", line + 1, col + 1);
                ui.label(RichText::new(text).small().color(theme::MUTED));
            });
        });
    }

    fn unsaved_dialog(&mut self, ui: &Ui) {
        let Some(pending) = &self.pending else { return };
        let names: Vec<String> = match pending {
            Pending::CloseTab(i) => vec![self.docs[*i].title()],
            Pending::Quit => {
                self.docs.iter().filter(|d| d.buffer.is_modified()).map(Document::title).collect()
            }
        };
        let (mut save, mut discard, mut cancel) = (false, false, false);
        egui::Modal::new(egui::Id::unique("unsaved")).show(ui.ctx(), |ui| {
            ui.heading("Save your changes?");
            ui.label(names.join(", "));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                discard = ui.button("Don't save").clicked();
                cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
            });
        });
        if cancel {
            self.pending = None;
        } else if save || discard {
            match self.pending.take().unwrap() {
                Pending::CloseTab(i) => {
                    if discard || self.save(i) {
                        self.close(i);
                    }
                }
                Pending::Quit => {
                    let saved = discard
                        || (0..self.docs.len())
                            .all(|i| !self.docs[i].buffer.is_modified() || self.save(i));
                    if saved {
                        self.quitting = true;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.shortcuts(ui);
        if ui.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.has_unsaved()
        {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }

        Panel::bottom("status")
            .frame(Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| self.status(ui));
        let active = self.docs.get(self.active).map(|d| d.path.clone());
        let clicked = Panel::left("project")
            .default_size(250.0)
            .frame(Frame::new().fill(theme::PANEL).inner_margin(6))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        self.root.show(ui, 0, active.as_deref())
                    })
                    .inner
            })
            .inner;
        if let Some(path) = clicked {
            self.open(&path);
        }
        if self.search.open {
            let hit = Panel::bottom("search")
                .resizable(true)
                .default_size(220.0)
                .frame(Frame::new().fill(theme::PANEL).inner_margin(8))
                .show(ui, |ui| self.search.show(ui, &self.root.path))
                .inner;
            if let Some(hit) = hit {
                self.open(&hit.path);
                if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == hit.path) {
                    doc.go_to(hit.line, hit.col, hit.len);
                }
            }
        }
        CentralPanel::no_frame().frame(Frame::new().fill(theme::EDITOR)).show(ui, |ui| {
            if self.docs.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Open a file from the project on the left").color(theme::MUTED));
                });
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            Frame::new().fill(theme::PANEL).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                self.tabs(ui);
            });
            if let Some(doc) = self.docs.get_mut(self.active) {
                self.focus_editor |= self.find.show(ui, doc);
                if std::mem::take(&mut self.focus_editor) {
                    editor::focus(ui, doc);
                }
                editor::show(ui, doc);
            }
        });
        self.unsaved_dialog(ui);
        match self.palette.as_mut().map(|p| p.show(ui)) {
            Some(Action::Open(file)) => {
                self.palette = None;
                self.open(&self.root.path.join(file));
            }
            Some(Action::Close) => {
                self.palette = None;
                self.focus_editor = true;
            }
            Some(Action::None) | None => {}
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

use std::{path::Path, sync::mpsc::Receiver};

use eframe::egui::{self, Align2, Key, Modifiers, RichText, TextEdit, Ui};

use crate::{search, theme};

const SHOWN: usize = 12;

/// Quick file open.
pub struct Palette {
    query: String,
    files: Vec<String>,
    loading: Option<Receiver<Vec<String>>>,
    results: Vec<String>,
    selected: usize,
    ranked_for: Option<String>,
}

pub enum Action {
    None,
    Close,
    Open(String),
}

impl Palette {
    pub fn new(root: &Path, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        Self {
            query: String::new(),
            files: Vec::new(),
            loading: Some(search::list_files(root, move || ctx.request_repaint())),
            results: Vec::new(),
            selected: 0,
            ranked_for: None,
        }
    }

    fn rank(&mut self) {
        if self.ranked_for.as_ref() == Some(&self.query) {
            return;
        }
        let mut scored: Vec<(i32, &String)> = self
            .files
            .iter()
            .filter_map(|f| Some((search::fuzzy_score(&self.query, f)?, f)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        self.results = scored.into_iter().take(SHOWN).map(|(_, f)| f.clone()).collect();
        self.selected = 0;
        self.ranked_for = Some(self.query.clone());
    }

    pub fn show(&mut self, ui: &Ui) -> Action {
        if let Some(files) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.files = files;
            self.loading = None;
            self.ranked_for = None;
        }
        self.rank();
        let (up, down, enter, escape) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if down && self.selected + 1 < self.results.len() {
            self.selected += 1;
        }
        if up {
            self.selected = self.selected.saturating_sub(1);
        }
        let mut action = if escape { Action::Close } else { Action::None };
        if enter {
            if let Some(file) = self.results.get(self.selected) {
                action = Action::Open(file.clone());
            }
        }
        let area = egui::Modal::default_area(egui::Id::unique("palette"))
            .anchor(Align2::CENTER_TOP, [0.0, 80.0]);
        let modal = egui::Modal::new(egui::Id::unique("palette")).area(area).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            let field = TextEdit::singleline(&mut self.query)
                .hint_text("File name")
                .desired_width(f32::INFINITY);
            ui.add(field).request_focus();
            ui.add_space(4.0);
            for (i, path) in self.results.iter().enumerate() {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                let row = ui.horizontal(|ui| {
                    let response = ui.selectable_label(i == self.selected, name);
                    ui.label(RichText::new(folder).small().color(theme::muted()));
                    response
                });
                if row.inner.clicked() {
                    action = Action::Open(path.clone());
                }
            }
            if self.results.is_empty() {
                let text = if self.loading.is_some() { "Reading project…" } else { "No files found" };
                ui.label(RichText::new(text).color(theme::muted()));
            }
        });
        if modal.backdrop_response.clicked() {
            action = Action::Close;
        }
        action
    }
}

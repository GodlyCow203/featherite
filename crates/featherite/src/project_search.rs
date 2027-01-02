//! The search field above the project tree.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

use eframe::egui::{self, Key, RichText, ScrollArea, TextEdit, Ui};

use crate::{
    project_tree::{icon_of, row, Arrow, Kinds},
    search, theme,
};

const SHOWN: usize = 200;

#[derive(Default)]
pub struct ProjectSearch {
    query: String,
    files: Vec<String>,
    loading: Option<Receiver<Vec<String>>>,
    results: Vec<String>,
    ranked_for: String,
}

impl ProjectSearch {
    /// Shows the tree again.
    pub fn clear(&mut self) {
        self.query.clear();
    }

    fn rank(&mut self) {
        let mut scored: Vec<(i32, &String)> = self
            .files
            .iter()
            .filter_map(|f| Some((search::fuzzy_score(&self.query, f)?, f)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        self.results = scored.into_iter().take(SHOWN).map(|(_, f)| f.clone()).collect();
        self.ranked_for.clone_from(&self.query);
    }

    /// None while nothing is searched for, so the tree is shown. Otherwise
    /// the file that was picked, if one was.
    pub fn show(&mut self, ui: &mut Ui, root: &Path, kinds: &Kinds) -> Option<Option<PathBuf>> {
        let field = TextEdit::singleline(&mut self.query)
            .hint_text("Search files")
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        if field.gained_focus() {
            // Listed again every time, as files come and go.
            let ctx = ui.ctx().clone();
            self.loading = Some(search::list_files(root, move || ctx.request_repaint()));
        }
        ui.add_space(2.0);
        let loaded = self.loading.as_ref().and_then(|rx| rx.try_recv().ok());
        let fresh = loaded.is_some();
        if let Some(files) = loaded {
            self.files = files;
            self.loading = None;
        }
        if self.query.is_empty() {
            return None;
        }
        if fresh || self.ranked_for != self.query {
            self.rank();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let mut picked = self.results.first().filter(|_| enter).cloned();
        if self.results.is_empty() && self.loading.is_none() {
            ui.label(RichText::new("No files found").color(theme::muted()));
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for file in &self.results {
                let name = file.rsplit('/').next().unwrap_or(file);
                let found = row(ui, 0, name, icon_of(&root.join(file), kinds), Arrow::None, false);
                if found.on_hover_text(file).clicked() {
                    picked = Some(file.clone());
                }
            }
        });
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) || picked.is_some() {
            self.query.clear();
        }
        Some(picked.map(|file| root.join(file)))
    }
}

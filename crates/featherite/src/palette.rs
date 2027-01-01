//! Finds files and everything that Featherite can do by a few letters.

use std::{path::Path, sync::mpsc::Receiver};

use eframe::egui::{self, text::CCursor, text::CCursorRange, Align2, FontId, Key, Modifiers, RichText, Sense, TextEdit, Ui};

use featherite_java::{outline::OutlineKind, syntax::Token};

use crate::{
    icons::Icon,
    keys,
    main_menu::Item,
    project_tree::{icon_of, Kinds},
    search, theme,
};

const FILES: usize = 10;
const ACTIONS: usize = 4;
const ROW: f32 = 30.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    File(String),
    Do(Item),
    /// Number in the list of symbols.
    Symbol(usize),
    /// Counted from 1.
    Line(usize),
}

/// Something that the open file declares.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub text: String,
    pub kind: OutlineKind,
    pub depth: usize,
    pub at: usize,
}

pub struct Palette {
    query: String,
    files: Vec<String>,
    /// Shown before anything is typed, the last one first.
    recent: Vec<String>,
    symbols: Vec<Symbol>,
    loading: Option<Receiver<Vec<String>>>,
    results: Vec<Entry>,
    selected: usize,
    ranked_for: Option<String>,
    opened: bool,
}

pub enum Action {
    None,
    Close,
    Open(String),
    Do(Item),
    /// A char offset in the open file.
    Jump(usize),
    Line(usize),
}

/// Actions that make no sense while this is open.
fn is_offered(item: Item) -> bool {
    !matches!(
        item,
        Item::GoToFile | Item::Suggest | Item::StepOver | Item::StepInto | Item::StepOut | Item::Continue
    )
}

fn actions(query: &str) -> Vec<Item> {
    let all = keys::GROUPS.iter().flat_map(|g| g.1).filter(|a| is_offered(a.0));
    let mut scored: Vec<(i32, Item)> =
        all.filter_map(|a| Some((search::fuzzy_score(query, a.1)?, a.0))).collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    scored.into_iter().map(|s| s.1).collect()
}

impl Palette {
    pub fn new(root: &Path, recent: Vec<String>, symbols: Vec<Symbol>, start: &str, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        Self {
            query: start.to_owned(),
            files: Vec::new(),
            recent,
            symbols,
            opened: false,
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
        let query = self.query.trim();
        self.results = if let Some(query) = query.strip_prefix('>') {
            actions(query.trim()).into_iter().take(FILES + ACTIONS).map(Entry::Do).collect()
        } else if let Some(name) = query.strip_prefix('@') {
            let name = name.trim();
            let mut scored: Vec<(i32, usize)> = (0..self.symbols.len())
                .filter_map(|i| Some((search::fuzzy_score(name, &self.symbols[i].text)?, i)))
                .collect();
            if !name.is_empty() {
                scored.sort_by_key(|s| std::cmp::Reverse(s.0));
            }
            scored.into_iter().map(|s| Entry::Symbol(s.1)).collect()
        } else if let Some(line) = query.strip_prefix(':') {
            line.trim().parse().ok().filter(|n| *n > 0).map(Entry::Line).into_iter().collect()
        } else if query.is_empty() {
            let files = if self.recent.is_empty() { &self.files } else { &self.recent };
            files.iter().take(FILES).cloned().map(Entry::File).collect()
        } else {
            let mut scored: Vec<(i32, &String)> =
                self.files.iter().filter_map(|f| Some((search::fuzzy_score(query, f)?, f))).collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
            let files = scored.into_iter().take(FILES).map(|(_, f)| Entry::File(f.clone()));
            files.chain(actions(query).into_iter().take(ACTIONS).map(Entry::Do)).collect()
        };
        self.selected = 0;
        self.ranked_for = Some(self.query.clone());
    }

    fn choose(&self, index: usize) -> Action {
        match self.results.get(index) {
            Some(Entry::File(file)) => Action::Open(file.clone()),
            Some(Entry::Do(item)) => Action::Do(*item),
            Some(Entry::Symbol(i)) => Action::Jump(self.symbols[*i].at),
            Some(Entry::Line(line)) => Action::Line(*line),
            None => Action::None,
        }
    }

    pub fn show(&mut self, ui: &Ui, root: &Path, kinds: &Kinds) -> Action {
        if let Some(files) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.files = files;
            self.loading = None;
            self.ranked_for = None;
        }
        self.rank();
        let (up, down, enter, escape) = ui.input_mut(|i| {
            let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
            (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter), pressed(Key::Escape))
        });
        let count = self.results.len().max(1);
        if down {
            self.selected = (self.selected + 1) % count;
        }
        if up {
            self.selected = (self.selected + count - 1) % count;
        }
        let mut action = if escape { Action::Close } else { Action::None };
        if enter {
            action = self.choose(self.selected);
        }
        let area = egui::Modal::default_area(egui::Id::unique("palette"))
            .anchor(Align2::CENTER_TOP, [0.0, 80.0]);
        let frame = egui::Frame::popup(ui.style()).inner_margin(10);
        let modal = egui::Modal::new(egui::Id::unique("palette")).area(area).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(620.0);
            let field = TextEdit::singleline(&mut self.query)
                .hint_text("Find a file, or something to do")
                .font(FontId::proportional(15.0))
                .margin(egui::Margin::symmetric(10, 8))
                .desired_width(f32::INFINITY);
            let mut field = field.show(ui);
            field.response.response.request_focus();
            if !std::mem::replace(&mut self.opened, true) {
                // Behind the sign that is there already.
                let end = CCursorRange::one(CCursor::new(self.query.chars().count()));
                field.state.cursor.set_char_range(Some(end));
                field.state.store(ui.ctx(), field.response.response.id);
            }
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.query.trim().is_empty() && !self.recent.is_empty() {
                ui.label(RichText::new("Recent").small().color(theme::muted()));
                ui.add_space(2.0);
            }
            let room = self.results.len() > FILES + ACTIONS;
            let list = egui::ScrollArea::vertical().max_height(if room { 430.0 } else { f32::INFINITY });
            list.show(ui, |ui| for (i, entry) in self.results.iter().enumerate() {
                // A line between files and actions.
                if i > 0 && matches!((&self.results[i - 1], entry), (Entry::File(_), Entry::Do(_))) {
                    ui.add_space(4.0);
                    let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, theme::border());
                    ui.add_space(4.0);
                }
                let (clicked, place) = row(ui, entry, i == self.selected, root, kinds, &self.symbols);
                if clicked {
                    action = self.choose(i);
                }
                if i == self.selected && (up || down) {
                    ui.scroll_to_rect(place, None);
                }
            });
            if self.results.is_empty() {
                let text = match () {
                    () if self.loading.is_some() => "Reading the project",
                    () if self.query.trim().is_empty() => "Type a few letters, such as the first ones of each word.",
                    () => "Nothing found",
                };
                ui.label(RichText::new(text).color(theme::muted()));
            }
            ui.add_space(8.0);
            let help = "Start with > for actions, @ for names in this file, or : for a line.";
            ui.label(RichText::new(help).small().color(theme::muted()));
        });
        if modal.backdrop_response.clicked() {
            action = Action::Close;
        }
        action
    }
}

/// Returns true when it was clicked.
fn row(ui: &mut Ui, entry: &Entry, selected: bool, root: &Path, kinds: &Kinds, symbols: &[Symbol]) -> (bool, egui::Rect) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::click());
    let (name, detail) = match entry {
        Entry::File(path) => {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            (name.to_owned(), folder.to_owned())
        }
        Entry::Do(item) => (keys::name(*item).to_owned(), keys::text(*item)),
        Entry::Symbol(i) => (symbols[*i].text.clone(), String::new()),
        Entry::Line(line) => (format!("Go to line {line}"), String::new()),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if selected {
        ui.painter().rect_filled(rect, 5.0, theme::selection());
    } else {
        ui.painter().rect_filled(rect, 5.0, theme::fade(ui, &response));
    }
    let middle = rect.left_center();
    if let Entry::File(path) = entry {
        let icon = icon_of(&root.join(path), kinds);
        icon.paint(ui.painter(), middle + egui::vec2(18.0, 0.0), 16.0, icon.color());
    }
    let mut at = middle + egui::vec2(34.0, 0.0);
    if let Entry::Symbol(i) = entry {
        let symbol = &symbols[*i];
        at.x += symbol.depth as f32 * 16.0;
        let (icon, sign) = match symbol.kind {
            OutlineKind::Class => (Some(Icon::Class), ""),
            OutlineKind::Interface => (Some(Icon::Interface), ""),
            OutlineKind::Enum => (Some(Icon::Enum), ""),
            OutlineKind::Record => (Some(Icon::Record), ""),
            OutlineKind::Annotation => (Some(Icon::Annotation), ""),
            OutlineKind::Constructor | OutlineKind::Method => (None, "m"),
            OutlineKind::Field | OutlineKind::EnumConstant => (None, "f"),
        };
        let spot = at - egui::vec2(16.0, 0.0);
        match icon {
            Some(icon) => icon.paint(ui.painter(), spot, 16.0, icon.color()),
            None => {
                let color = theme::token(if sign == "m" { Token::Method } else { Token::Field });
                ui.painter().text(spot, Align2::CENTER_CENTER, sign, FontId::monospace(13.0), color);
            }
        }
    }
    let name = ui.painter().text(at, Align2::LEFT_CENTER, name, FontId::proportional(13.5), theme::text());
    let free = egui::Rect::from_min_max(egui::pos2(name.right() + 16.0, rect.top()), rect.max - egui::vec2(10.0, 0.0));
    let painter = ui.painter().with_clip_rect(free.intersect(ui.clip_rect()));
    let color = if selected { theme::text() } else { theme::muted() };
    painter.text(free.right_center(), Align2::RIGHT_CENTER, detail, FontId::proportional(12.0), color);
    (response.clicked(), rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_found_by_a_few_letters() {
        assert_eq!(actions("find us")[0], Item::Usages);
        assert_eq!(actions("sett")[0], Item::Settings);
        assert!(actions("").len() > 20 && !actions("").contains(&Item::StepOver));
        assert!(actions("qqq").is_empty());
    }
}

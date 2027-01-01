//! What the checks found in a file: the counter in its top right corner and
//! the list below it.

use std::ops::Range;

use eframe::egui::{self, Color32, Rect, RichText, ScrollArea, Sense, Ui};
use featherite_java::{checks::Rule, syntax::Token};

use crate::{
    dock,
    document::Document,
    editor,
    icons::Icon,
    markdown,
    settings::Settings,
    theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Error,
    Warning,
    /// Works, but could be better.
    Hint,
    Typo,
}

/// A change that solves a finding. All ranges count chars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    pub rule: Rule,
    pub range: Range<usize>,
    /// One short line.
    pub message: String,
    /// Why it is a problem and what to do, as Markdown.
    pub details: String,
    /// Another place that has to do with it, and a few words about that.
    pub related: Option<(Range<usize>, String)>,
    pub fixes: Vec<Fix>,
}

impl Finding {
    /// Without an explanation.
    pub fn plain(kind: Kind, range: Range<usize>, message: String) -> Self {
        Self { kind, rule: Rule::Other, range, message, details: String::new(), related: None, fixes: Vec::new() }
    }

    pub fn is_unused_import(&self) -> bool {
        self.rule == Rule::UnusedImport
    }

    /// The other place, if it is in another line.
    pub fn related_line(&self, doc: &Document) -> Option<Line> {
        let (range, note) = self.related.as_ref()?;
        let line = |at: usize| doc.buffer.line_col(at.min(doc.buffer.len_chars())).0;
        (line(range.start) != line(self.range.start)).then(|| Line::of(doc, range, note, theme::accent()))
    }

    /// The lines of code it is about, in order.
    fn lines(&self, doc: &Document) -> Vec<Line> {
        let related = self.related_line(doc).into_iter();
        let mut lines: Vec<Line> = related.chain([Line::of(doc, &self.range, "", self.kind.color())]).collect();
        lines.sort_by_key(|l| l.number);
        lines
    }

    /// Whether the user wants to see it.
    pub fn is_wanted(&self, settings: &Settings) -> bool {
        match self.kind {
            Kind::Error => true,
            Kind::Typo => settings.spelling,
            Kind::Hint => settings.hints_for_code,
            Kind::Warning if self.rule == Rule::Unused => settings.warnings && settings.unused_warnings,
            Kind::Warning if self.rule == Rule::Null => settings.warnings && settings.null_warnings,
            Kind::Warning if self.is_unused_import() => settings.warnings && settings.import_warnings,
            Kind::Warning => settings.warnings,
        }
    }
}

impl Kind {
    pub const ALL: [Self; 4] = [Self::Error, Self::Warning, Self::Hint, Self::Typo];

    pub fn color(self) -> Color32 {
        match self {
            Self::Error => theme::error(),
            Self::Warning => theme::token(Token::Annotation),
            Self::Hint => theme::accent(),
            Self::Typo => theme::token(Token::String),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Error => Icon::Problems,
            Self::Warning => Icon::Warning,
            Self::Hint => Icon::Thought,
            Self::Typo => Icon::Spelling,
        }
    }

    fn count(self, n: usize) -> String {
        let word = match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Hint => "suggestion",
            Self::Typo => "typo",
        };
        if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
    }
}

fn counts(doc: &Document) -> [(Kind, usize); 4] {
    let findings = doc.findings();
    Kind::ALL.map(|k| (k, findings.iter().filter(|f| f.kind == k).count()))
}

/// Icon and number for each kind. Returns true when it was clicked.
pub fn counter(ui: &mut Ui, doc: &Document, window: Rect, open: bool) -> bool {
    let counts = counts(doc);
    let shown: Vec<_> = counts.iter().filter(|(_, n)| *n > 0).collect();
    if shown.is_empty() && !doc.is_checked() {
        return false;
    }
    let width = if shown.is_empty() { 28.0 } else { shown.len() as f32 * 40.0 + 8.0 };
    let corner = egui::pos2(window.right() - width - 14.0, window.top() + 4.0);
    let area = Rect::from_min_size(corner, egui::vec2(width, 24.0));
    let response = ui.interact(area, ui.scope_id().with("counter"), Sense::click());
    let text = if shown.is_empty() {
        "No problems found".to_owned()
    } else {
        shown.iter().map(|(k, n)| k.count(*n)).collect::<Vec<_>>().join(", ")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    let fill = if open || response.hovered() { theme::raised() } else { theme::editor() };
    ui.painter().rect_filled(area, 4.0, fill);
    if shown.is_empty() {
        Icon::Check.paint(ui.painter(), area.center(), 16.0, theme::go());
    }
    for (i, (kind, n)) in shown.into_iter().enumerate() {
        let at = area.left_center() + egui::vec2(15.0 + i as f32 * 40.0, 0.0);
        kind.icon().paint(ui.painter(), at, 15.0, kind.color());
        let font = egui::FontId::proportional(12.5);
        let at = at + egui::vec2(11.0, 0.0);
        ui.painter().text(at, egui::Align2::LEFT_CENTER, n, font, theme::text());
    }
    response.on_hover_text(text).clicked()
}

pub enum Action {
    None,
    Close,
    Go(usize),
    Fix(Fix),
    /// A question for the assistant.
    Ask(String),
}

/// A line of code with a marked part.
pub struct Line {
    /// From 0.
    pub number: usize,
    pub text: String,
    /// Chars in `text`.
    pub mark: Range<usize>,
    pub note: String,
    pub color: Color32,
    /// Colours of the code, in bytes of `text`.
    pub spans: Vec<(Range<usize>, Color32)>,
}

impl Line {
    fn of(doc: &Document, range: &Range<usize>, note: &str, color: Color32) -> Self {
        let size = doc.buffer.len_chars();
        let (number, from) = doc.buffer.line_col(range.start.min(size));
        let (start, end) = (doc.buffer.line_start(number), doc.buffer.line_end(number));
        let to = range.end.min(end).saturating_sub(start).max(from + 1);
        let rope = doc.buffer.rope();
        let bytes = rope.char_to_byte(start)..rope.char_to_byte(end);
        let inside = |at: usize| at.clamp(bytes.start, bytes.end) - bytes.start;
        let spans = doc.highlight(bytes.clone());
        let spans = spans.into_iter().map(|s| (inside(s.range.start)..inside(s.range.end), theme::token(s.token)));
        Self {
            number,
            text: doc.buffer.line(number).to_string(),
            mark: from..to,
            note: note.to_owned(),
            color,
            spans: spans.collect(),
        }
    }
}

/// Code as in the editor, with what is wrong underlined.
pub fn excerpt(ui: &mut Ui, lines: &[Line]) {
    const ROW: f32 = 22.0;
    let indent = |l: &Line| l.text.chars().take_while(|c| c.is_whitespace()).count();
    // Comments can be further left than the mark, but the mark has to stay.
    let skip = lines.iter().map(|l| indent(l).min(l.mark.start)).min().unwrap_or(0);
    let font = egui::FontId::monospace(12.5);
    egui::Frame::new().fill(theme::editor()).corner_radius(4).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for line in lines {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
            let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
            let number = egui::pos2(rect.left() + 28.0, rect.center().y);
            painter.text(number, egui::Align2::RIGHT_CENTER, line.number + 1, font.clone(), theme::muted());
            let mut job = egui::text::LayoutJob::default();
            for (i, c) in line.text.char_indices().skip(skip) {
                let span = line.spans.iter().find(|(r, _)| r.contains(&i));
                let color = span.map_or(theme::text(), |s| s.1);
                let c = if c == '\t' { "    ".to_owned() } else { c.to_string() };
                job.append(&c, 0.0, egui::TextFormat::simple(font.clone(), color));
            }
            let wide = |from: usize, to: usize| -> usize {
                let part = line.text.chars().skip(from).take(to.saturating_sub(from));
                part.map(|c| if c == '\t' { 4 } else { 1 }).sum()
            };
            let galley = painter.layout_job(job);
            let left = rect.left() + 42.0;
            let x = |col: usize| left + galley.pos_from_cursor(egui::text::CCursor::new(col)).left();
            let (from, to) = (wide(skip, line.mark.start), wide(skip, line.mark.end));
            let (a, b) = (x(from), x(to));
            let end = left + galley.size().x;
            painter.galley(egui::pos2(left, rect.center().y - galley.size().y / 2.0), galley, theme::text());
            editor::wave(&painter, a, b.max(a + 7.0), rect.bottom() - 2.5, line.color);
            let note = egui::pos2(end + 18.0, rect.center().y);
            painter.text(note, egui::Align2::LEFT_CENTER, &line.note, egui::FontId::proportional(12.0), line.color);
        }
    });
}

/// What a row of a list of problems shows.
pub struct Row<'a> {
    pub icon: Icon,
    pub color: Color32,
    pub message: &'a str,
    /// Where it is, at the right.
    pub place: String,
    pub open: bool,
}

impl Row<'_> {
    /// Returns true when it was clicked.
    pub fn show(&self, ui: &mut Ui) -> bool {
        let (rect, row) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), Sense::click());
        row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, self.message));
        let fill = if self.open { theme::raised() } else { theme::fade(ui, &row) };
        ui.painter().rect_filled(rect, 4.0, fill);
        let y = rect.center().y;
        let arrow = if self.open { Icon::Down } else { Icon::Right };
        arrow.paint(ui.painter(), egui::pos2(rect.left() + 11.0, y), 11.0, theme::muted());
        self.icon.paint(ui.painter(), egui::pos2(rect.left() + 29.0, y), 15.0, self.color);
        let font = egui::FontId::proportional(12.0);
        let place = ui.painter().layout_no_wrap(self.place.clone(), font, theme::muted());
        let at = egui::pos2(rect.right() - place.size().x - 8.0, y - place.size().y / 2.0);
        let area = Rect::from_min_size(at, place.size());
        let link = ui.interact(area.expand(3.0), row.id.with("place"), Sense::click());
        link.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &self.place));
        ui.painter().galley(at, place, theme::muted());
        let text = Rect::from_min_max(egui::pos2(rect.left() + 43.0, rect.top()), egui::pos2(at.x - 10.0, rect.bottom()));
        let painter = ui.painter().with_clip_rect(text.intersect(ui.clip_rect()));
        painter.text(text.left_center(), egui::Align2::LEFT_CENTER, self.message, egui::FontId::proportional(13.0), theme::text());
        row.clicked() || link.clicked()
    }
}

/// Everything below a row, a bit to the right.
pub fn below<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let margin = egui::Margin { left: 42, right: 8, top: 6, bottom: 10 };
    let frame = egui::Frame::new().inner_margin(margin);
    let shown = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 7.0;
        // Long lines are hard to read.
        ui.set_max_width(ui.available_width().min(760.0));
        add(ui)
    });
    shown.inner
}

/// The findings as a list, as wide as the file.
pub fn list(ui: &mut Ui, doc: &Document) -> Action {
    let mut action = Action::None;
    let title = format!("Problems in {}", doc.title());
    let open = dock::title(ui, &title, |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (kind, n) in counts(doc).into_iter().rev().filter(|(_, n)| *n > 0) {
            ui.label(RichText::new(kind.count(n)).small().color(kind.color()));
        }
    });
    if !open {
        return Action::Close;
    }
    if doc.findings().is_empty() {
        ui.colored_label(theme::muted(), "No problems found in this file.");
        return action;
    }
    // The first one is open until something else was chosen.
    let id = egui::Id::unique("open-finding").with(&doc.path);
    let chosen: Option<Option<usize>> = ui.data(|d| d.get_temp(id));
    let exists = |at: &Option<usize>| at.is_none_or(|at| doc.findings().iter().any(|f| f.range.start == at));
    let opened = chosen.filter(exists).unwrap_or(doc.findings().first().map(|f| f.range.start));
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (i, finding) in doc.findings().iter().enumerate() {
            let at = finding.range.start;
            let line = doc.buffer.line_col(at.min(doc.buffer.len_chars())).0 + 1;
            let open = opened == Some(at);
            let (icon, color) = (finding.kind.icon(), finding.kind.color());
            let row = Row { icon, color, message: &finding.message, place: format!("line {line}"), open };
            if ui.push_id(i, |ui| row.show(ui)).inner {
                ui.data_mut(|d| d.insert_temp(id, if open { None } else { Some(at) }));
                action = Action::Go(at);
            }
            if !open {
                continue;
            }
            below(ui, |ui| {
                excerpt(ui, &finding.lines(doc));
                markdown::small(ui, &finding.details);
                ui.horizontal_wrapped(|ui| {
                    for fix in &finding.fixes {
                        if ui.button(&fix.title).clicked() {
                            action = Action::Fix(fix.clone());
                        }
                    }
                    if ui.button("Ask AI").clicked() {
                        let question = format!("How do I solve this in line {line} of {}? {}", doc.title(), finding.message);
                        action = Action::Ask(question);
                    }
                });
            });
        }
    });
    action
}

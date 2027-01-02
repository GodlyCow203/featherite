//! One line of text on the screen. egui joins Arabic letters, but draws words
//! from left to right, so the order and the cursor positions are made here.

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    text::{CCursor, LayoutJob},
    vec2, Color32, FontId, Galley, Painter, Pos2, TextFormat,
};
use unicode_bidi::{BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

/// Something that runs in one direction. Columns are counted in chars.
struct Piece {
    x: f32,
    columns: Range<usize>,
    galley: Arc<Galley>,
    /// Only from right to left: where the cursor is before each char, and
    /// after the last one.
    edges: Option<Vec<f32>>,
    /// Moves it down, for letters that are smaller than the others.
    down: f32,
}

pub struct Line {
    /// From left to right.
    pieces: Vec<Piece>,
    width: f32,
    /// Columns where a cursor may be. Empty if everything runs to the right.
    stops: Vec<usize>,
    /// A line in front of comments that are shown like a page.
    pub bar: Option<f32>,
}

fn is_rtl(c: char) -> bool {
    // Hebrew, Arabic, Syriac, Thaana, N'Ko and their presentation forms. Arabic
    // digits and the signs for numbers run to the right.
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefe}')
        && !is_digit(c)
}

fn is_digit(c: char) -> bool {
    matches!(c, '\u{660}'..='\u{66c}' | '\u{6f0}'..='\u{6f9}')
}

pub fn has_rtl(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(is_rtl)
}

/// Brackets point the other way between words that run to the left.
fn mirrored(text: &str) -> &str {
    match text {
        "(" => ")",
        ")" => "(",
        "[" => "]",
        "]" => "[",
        "{" => "}",
        "}" => "{",
        "<" => ">",
        ">" => "<",
        "«" => "»",
        "»" => "«",
        _ => text,
    }
}

struct Builder<'a> {
    painter: &'a Painter,
    font: &'a FontId,
    pieces: Vec<Piece>,
    x: f32,
    /// Text that runs to the right and isn't drawn yet.
    job: LayoutJob,
    columns: Range<usize>,
}

impl Builder<'_> {
    fn add(&mut self, galley: Arc<Galley>, columns: Range<usize>, edges: Option<Vec<f32>>) {
        let width = galley.size().x;
        self.pieces.push(Piece { x: self.x, columns, galley, edges, down: 0.0 });
        self.x += width;
    }

    fn finish_right(&mut self) {
        if !self.columns.is_empty() {
            let galley = self.painter.layout_job(std::mem::take(&mut self.job));
            self.add(galley, self.columns.clone(), None);
            self.columns = 0..0;
        }
    }

    fn to_right(&mut self, text: &str, column: usize, color: Color32) {
        if self.columns.end != column {
            self.finish_right();
        }
        if self.columns.is_empty() {
            self.columns = column..column;
        }
        // egui turns Arabic digits around when they are not alone.
        for part in text.split_inclusive(is_digit) {
            let digit = part.char_indices().next_back().filter(|(_, c)| is_digit(*c));
            let (before, digit) = part.split_at(digit.map_or(part.len(), |(at, _)| at));
            for part in [before, digit].into_iter().filter(|p| !p.is_empty()) {
                let mut format = TextFormat::simple(self.font.clone(), color);
                if self.job.sections.last().is_some_and(|s| s.format == format) && part.starts_with(is_digit) {
                    // Too small to see, but equal neighbours would be merged.
                    format.extra_letter_spacing = f32::MIN_POSITIVE;
                }
                self.job.append(part, 0.0, format);
            }
        }
        self.columns.end += text.chars().count();
    }

    fn to_left(&mut self, text: &str, column: usize, color: Color32) {
        self.finish_right();
        let format = TextFormat::simple(self.font.clone(), color);
        let galley = self.painter.layout_job(LayoutJob::single_section(mirrored(text).to_owned(), format));
        let edges = edges(mirrored(text), &galley);
        self.add(galley, column..column + text.chars().count(), Some(edges));
    }
}

/// Where the cursor is before each char of a word that runs to the left.
fn edges(word: &str, galley: &Galley) -> Vec<f32> {
    let chars: Vec<char> = word.chars().collect();
    // First char and right edge of every shape. One shape can stand for
    // several chars, such as lam with alef.
    let mut shapes: Vec<(usize, f32)> = Vec::new();
    let glyphs = galley.rows.first().map_or(&[][..], |r| &r.glyphs);
    for glyph in glyphs.iter().rev().filter(|g| g.advance_width > 0.0) {
        let from = shapes.last().map_or(0, |s| s.0 + 1);
        if let Some(found) = chars[from.min(chars.len())..].iter().position(|c| *c == glyph.chr) {
            shapes.push((from + found, glyph.pos.x + glyph.advance_width));
        }
    }
    match shapes.first_mut() {
        Some(first) => *first = (0, galley.size().x),
        None => shapes.push((0, galley.size().x)),
    }
    shapes.push((chars.len(), 0.0));
    let mut edges = Vec::with_capacity(chars.len() + 1);
    for pair in shapes.windows(2) {
        let ((from, right), (to, left)) = (pair[0], pair[1]);
        let part: String = chars[from..to].iter().collect();
        let count = part.graphemes(true).count().max(1) as f32;
        for (i, letter) in part.graphemes(true).enumerate() {
            let x = right + (left - right) * i as f32 / count;
            edges.extend(letter.chars().map(|_| x));
        }
    }
    edges.push(0.0);
    edges
}

impl Line {
    /// `parts` are the colours of all of `text`, in order. In code every part
    /// is put in order alone, so two Arabic strings never swap their places.
    /// `prose` is read as a whole, in the direction of its first letter, and
    /// so are texts in quotes.
    pub fn new(painter: &Painter, text: &str, parts: &[(Range<usize>, Color32)], font: &FontId, prose: bool) -> Self {
        let mut b =
            Builder { painter, font, pieces: Vec::new(), x: 0.0, job: LayoutJob::default(), columns: 0..0 };
        if !has_rtl(text) {
            for (range, color) in parts {
                b.job.append(&text[range.clone()], 0.0, TextFormat::simple(font.clone(), *color));
            }
            let galley = painter.layout_job(b.job);
            let width = galley.size().x;
            let piece = Piece { x: 0.0, columns: 0..text.chars().count(), galley, edges: None, down: 0.0 };
            return Self { pieces: vec![piece], width, stops: Vec::new(), bar: None };
        }
        let column = |byte: usize| text[..byte].chars().count();
        let whole = [0..text.len()];
        let alone: Vec<_> = parts.iter().map(|p| p.0.clone()).collect();
        for unit in if prose { &whole[..] } else { &alone[..] } {
            let inside = &text[unit.clone()];
            let sentence = prose || inside.starts_with(['"', '\'']);
            let info = BidiInfo::new(inside, (!sentence).then(Level::ltr));
            for paragraph in &info.paragraphs {
                let (levels, runs) = info.visual_runs(paragraph, paragraph.range.clone());
                for run in runs {
                    let to_left = levels[run.start].is_rtl();
                    let run = unit.start + run.start..unit.start + run.end;
                    let mut words: Vec<(Range<usize>, Color32)> = Vec::new();
                    for (part, color) in parts {
                        let (from, to) = (part.start.max(run.start), part.end.min(run.end));
                        if from >= to {
                            continue;
                        }
                        if !to_left {
                            b.to_right(&text[from..to], column(from), *color);
                            continue;
                        }
                        // Only letters are joined. Spaces and signs stand alone.
                        let mut joined = false;
                        for (at, letter) in text[from..to].grapheme_indices(true) {
                            let (at, letters) = (from + at, letter.starts_with(is_rtl));
                            match words.last_mut().filter(|_| joined && letters) {
                                Some(word) => word.0.end = at + letter.len(),
                                None => words.push((at..at + letter.len(), *color)),
                            }
                            joined = letters;
                        }
                    }
                    for (word, color) in words.into_iter().rev() {
                        b.to_left(&text[word.clone()], column(word.start), color);
                    }
                }
            }
        }
        b.finish_right();
        let mut stops: Vec<usize> = text.grapheme_indices(true).map(|(at, _)| column(at)).collect();
        stops.push(text.chars().count());
        Self { width: b.x, pieces: b.pieces, stops, bar: None }
    }

    /// A line of a comment without its signs. Its text starts at the byte
    /// `body.start`, and `looks` has its parts in order. Everything is at
    /// least `tab` times its column from the left, where there is a gap.
    pub fn page(painter: &Painter, text: &str, body: Range<usize>, left: f32, tab: f32, height: f32, looks: &[(Range<usize>, TextFormat)]) -> Self {
        let column = |byte: usize| text[..byte].chars().count();
        let from = column(body.start);
        let nothing = || painter.layout_job(LayoutJob::default());
        let mut pieces = vec![Piece { x: left, columns: 0..from, galley: nothing(), edges: None, down: 0.0 }];
        let (mut x, mut at) = (left, body.start);
        while at < body.end {
            let gap = text[at..body.end].len() - text[at..body.end].trim_start_matches(' ').len();
            if gap > 1 || gap == 1 && at == body.start {
                pieces.push(Piece { x, columns: column(at)..column(at + gap), galley: nothing(), edges: None, down: 0.0 });
                at += gap;
                x = x.max(left + (column(at) - from) as f32 * tab);
                continue;
            }
            let end = text[at..body.end].find("  ").map_or(body.end, |i| at + i);
            let mut job = LayoutJob::default();
            for (range, format) in looks {
                let (a, b) = (range.start.max(at), range.end.min(end));
                if a < b {
                    job.append(&text[a..b], 0.0, format.clone());
                }
            }
            let galley = painter.layout_job(job);
            let (width, down) = (galley.size().x, (height - galley.size().y) / 2.0);
            pieces.push(Piece { x, columns: column(at)..column(end), galley, edges: None, down });
            x += width;
            at = end;
        }
        let end = column(body.end)..text.chars().count();
        if !end.is_empty() {
            pieces.push(Piece { x, columns: end, galley: nothing(), edges: None, down: 0.0 });
        }
        Self { pieces, width: x, stops: Vec::new(), bar: None }
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    pub fn paint(&self, painter: &Painter, at: Pos2, color: Color32) {
        for piece in &self.pieces {
            painter.galley(at + vec2(piece.x, piece.down), piece.galley.clone(), color);
        }
    }

    /// Where the cursor is drawn before the char at `column`.
    pub fn x(&self, column: usize) -> f32 {
        let inside = self.pieces.iter().find(|p| p.columns.contains(&column));
        let last = || self.pieces.iter().max_by_key(|p| p.columns.end);
        inside.or_else(last).map_or(0.0, |p| p.x(column))
    }

    /// The areas of these columns. There can be several, as neighbours in the
    /// text may be apart on the screen.
    pub fn areas(&self, columns: Range<usize>) -> Vec<(f32, f32)> {
        let mut areas: Vec<(f32, f32)> = Vec::new();
        for piece in &self.pieces {
            let from = columns.start.max(piece.columns.start);
            let to = columns.end.min(piece.columns.end);
            if from >= to {
                continue;
            }
            let (a, b) = (piece.x(from), piece.x(to));
            let (left, right) = (a.min(b), a.max(b));
            match areas.last_mut().filter(|l| (l.1 - left).abs() < 0.6) {
                Some(last) => last.1 = right,
                None => areas.push((left, right)),
            }
        }
        if areas.is_empty() {
            let x = self.x(columns.start);
            areas.push((x, x));
        }
        areas
    }

    pub fn column_at(&self, x: f32) -> usize {
        let after = self.pieces.iter().find(|p| x < p.x + p.galley.size().x);
        let Some(piece) = after.or(self.pieces.last()) else { return 0 };
        let inside = x - piece.x;
        let column = match &piece.edges {
            None => piece.galley.cursor_from_pos(vec2(inside, 0.0)).index.0,
            Some(edges) => {
                let distance = |i: &usize| (edges[*i] - inside).abs();
                let nearest = (0..edges.len()).min_by(|a, b| distance(a).total_cmp(&distance(b)));
                nearest.unwrap_or(0)
            }
        };
        (piece.columns.start + column).min(piece.columns.end)
    }

    /// The next place of the cursor to the left or right on the screen. None
    /// at the end of the line.
    pub fn step(&self, column: usize, right: bool) -> Option<usize> {
        const SAME: f32 = 0.1;
        let now = self.x(column);
        let places = self.stops.iter().map(|c| (self.x(*c), *c));
        // Two places can look the same where the direction changes. Going
        // on in the same direction then works from either.
        if right {
            places.filter(|p| p.0 > now + SAME).min_by(|a, b| a.0.total_cmp(&b.0)).map(|p| p.1)
        } else {
            places.filter(|p| p.0 < now - SAME).max_by(|a, b| a.0.total_cmp(&b.0)).map(|p| p.1)
        }
    }

    /// Whether the text at the cursor runs to the left.
    pub fn runs_left(&self, column: usize) -> bool {
        self.pieces.iter().any(|p| p.edges.is_some() && p.columns.start <= column && column <= p.columns.end)
    }
}

impl Piece {
    fn x(&self, column: usize) -> f32 {
        let inside = column.clamp(self.columns.start, self.columns.end) - self.columns.start;
        self.x
            + match &self.edges {
                None => self.galley.pos_from_cursor(CCursor::new(inside)).left(),
                Some(edges) => edges[inside.min(edges.len() - 1)],
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    fn with_line(text: &str, prose: bool, check: impl Fn(&Line)) {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // Fonts are ready after the first frame.
        for _ in 0..2 {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let parts = [(0..text.len(), Color32::WHITE)];
                check(&Line::new(ui.painter(), text, &parts, &FontId::monospace(20.0), prose));
            });
            output.textures_delta.clear();
        }
    }

    fn order(line: &Line) -> Vec<Range<usize>> {
        line.pieces.iter().map(|p| p.columns.clone()).collect()
    }

    #[test]
    fn words_are_ordered_from_right_to_left() {
        with_line("say(\"مرحبا بك\");", false, |line| {
            assert_eq!(order(line), [0..5, 11..13, 10..11, 5..10, 13..16]);
            assert!(line.x(5) > line.x(7) && line.x(7) > line.x(12), "the cursor goes left");
            assert!(line.x(13) > line.x(4));
        });
    }

    #[test]
    fn numbers_and_brackets_read_the_right_way() {
        with_line("سنة ٢٠٢٤ (نعم)", true, |line| {
            assert_eq!(order(line), [13..14, 10..13, 9..10, 8..9, 4..8, 3..4, 0..3]);
            let digits = &line.pieces[4].galley.rows[0].glyphs;
            assert_eq!(digits.iter().map(|g| g.chr).collect::<String>(), "٢٠٢٤", "digits go right");
            assert_eq!(digits.iter().filter(|g| g.advance_width > 0.0).count(), 4);
            let shown = |p: &Piece| p.galley.text().to_owned();
            assert_eq!((shown(&line.pieces[0]), shown(&line.pieces[2])), ("(".into(), ")".into()));
        });
    }

    #[test]
    fn a_sentence_follows_its_first_letter_only_in_prose() {
        let text = "خادم Paper سريع";
        with_line(text, true, |line| assert!(line.x(0) > line.x(5) && line.x(5) > line.x(11)));
        with_line(text, false, |line| assert!(line.x(0) < line.x(5) && line.x(5) < line.x(11)));
    }

    #[test]
    fn a_message_in_quotes_is_read_as_a_sentence() {
        let text = "\"يا {player} مرحبا\"";
        with_line(text, false, |line| {
            assert!(line.x(2) > line.x(6) && line.x(6) > line.x(14), "from right to left");
            assert!(line.x(5) < line.x(8), "but not the name");
        });
    }

    #[test]
    fn arrows_visit_every_place_in_order() {
        for (text, prose) in [("ab مرحبا بك cd", false), ("لا إله", true), ("مَرحبا x", true), ("a لا", false)] {
            with_line(text, prose, |line| {
                let start = *line.stops.iter().min_by(|a, b| line.x(**a).total_cmp(&line.x(**b))).unwrap();
                let (mut at, mut seen) = (start, 1);
                while let Some(next) = line.step(at, true) {
                    assert!(line.x(next) > line.x(at), "{text}");
                    (at, seen) = (next, seen + 1);
                }
                assert!(seen >= line.stops.len() - 2, "{text}: {seen} of {}", line.stops.len());
                while let Some(next) = line.step(at, false) {
                    at = next;
                }
                assert!((line.x(at) - line.x(start)).abs() < 0.2, "{text}");
            });
        }
    }

    #[test]
    fn a_click_finds_the_letter_below_it() {
        with_line("ab مرحبا لا cd", false, |line| {
            for column in &line.stops {
                let x = line.x(*column);
                let found = line.column_at(x + 0.01);
                assert!((line.x(found) - x).abs() < 1.0 || line.runs_left(found), "{column} {found}");
            }
            assert_eq!(line.column_at(line.x(5)), 5);
        });
    }

    #[test]
    fn a_selection_can_have_two_areas() {
        with_line("ab مرحبا cd", false, |line| {
            assert_eq!(line.areas(0..11).len(), 1, "all of it");
            let areas = line.areas(1..5);
            assert_eq!(areas.len(), 2, "{areas:?}");
            assert!(areas.iter().all(|a| a.0 < a.1));
        });
    }
}

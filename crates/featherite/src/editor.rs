use eframe::egui::{
    self, Button, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, Ui,
};
use std::collections::BTreeSet;

use featherite_java::{checks::Rule, javadoc::Look};

use crate::{
    inspection::Kind,
    assistant_panel,document::Document, icons::Icon, inspection, keys, line_layout::{self, Line}, main_menu::Item, settings::Settings, theme};
use featherite_git::LineChange;
use featherite_java::syntax::Token;
use featherite_text::motion;

/// What the debugger shows in the editor. Lines are counted from 0.
pub struct Marks<'a> {
    pub breakpoints: &'a mut BTreeSet<usize>,
    pub stopped: Option<usize>,
    /// The list of problems below the file is shown.
    pub list_open: bool,
}

pub fn show(ui: &mut Ui, doc: &mut Document, marks: &mut Marks, settings: &Settings) {
    doc.pair_brackets = settings.pair_brackets;
    doc.pair_quotes = settings.pair_quotes;
    doc.auto_indent = settings.auto_indent;
    doc.indent_width = settings.indent_width;
    let font = FontId::monospace(settings.code_size);
    let (char_w, row_h) =
        ui.fonts_mut(|f| (f.glyph_width(&font, '0'), (f.row_height(&font) * settings.line_height).round()));
    let id = ui.scope_id().with(&doc.path);
    let window = ui.available_rect_before_wrap();
    egui::ScrollArea::both().id_salt(&doc.path).auto_shrink(false).show_viewport(ui, |ui, view| {
        let digits = doc.buffer.len_lines().to_string().len().max(3) as f32;
        // Breakpoints and the arrow to run still need some room.
        let digits = if settings.line_numbers { digits } else { 0.0 };
        let gutter = ((digits + 5.0) * char_w).round();

        if ui.memory(|m| m.has_focus(id)) {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
            handle_keys(ui, doc, &font, ((view.height() / row_h) as isize - 2).max(1));
        }
        doc.refresh_syntax();

        let lines = doc.buffer.len_lines();
        let first = ((view.min.y / row_h).max(0.0) as usize).min(lines - 1);
        let last = ((view.max.y / row_h).ceil() as usize + 1).min(lines);
        let galleys = layout_lines(ui, doc, first..last, &font);

        // Only visible lines are measured, so the width grows while scrolling.
        let widest = galleys.iter().map(|g| g.width()).fold(0.0, f32::max);
        let size = egui::vec2(
            (gutter + widest + 8.0 * char_w).max(view.max.x),
            (lines as f32 * row_h + if settings.scroll_past_end { view.height() * 0.5 } else { 0.0 }).max(view.height()),
        );
        let (_, rect) = ui.allocate_space(size);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let text_x = rect.left() + gutter;
        let line_y = |line: usize| rect.top() + line as f32 * row_h;

        let pos_at = |doc: &Document, p: Pos2| {
            let line = (((p.y - rect.top()) / row_h).max(0.0) as usize).min(lines - 1);
            let galley = line.checked_sub(first).and_then(|i| galleys.get(i));
            let col = galley.map_or(0, |g| g.column_at(p.x - text_x));
            (doc.buffer.line_start(line) + col).min(doc.buffer.line_end(line))
        };
        if let Some(p) = response.interact_pointer_pos() {
            let pos = pos_at(doc, p);
            let (pressed, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers));
            let text_left = ui.clip_rect().left() + gutter;
            // A drag belongs to where it began, also over the line numbers.
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
            if response.dragged_by(egui::PointerButton::Primary) && origin.x >= text_left {
                let clip = ui.clip_rect();
                let area = Rect::from_min_max(Pos2::new(text_left, clip.top()), clip.max);
                let bottom = rect.top() + lines as f32 * row_h;
                let end = Pos2::new(text_x + widest + 2.0 * char_w, bottom);
                scroll_while_dragging(ui, p, area, end, settings.drag_speed);
                let inside = Pos2::new(p.x, p.y.clamp(area.top(), (area.bottom() - 1.0).max(area.top())));
                doc.move_to(pos_at(doc, inside), true);
                // Scrolling is done above, at a steady speed.
                doc.reveal_cursor = false;
            } else if p.x < text_left && doc.is_java() && !doc.is_read_only() {
                let line = doc.buffer.line_col(pos).0;
                let on_arrow = p.x > ui.clip_rect().left() + gutter - 3.4 * char_w;
                if on_arrow && is_main(doc, line) {
                    doc.wants_run |= pressed;
                } else if pressed && !marks.breakpoints.remove(&line) {
                    marks.breakpoints.insert(line);
                }
            } else if pressed {
                response.request_focus();
                doc.move_to(pos, mods.shift);
                doc.wants_definition = mods.command;
            } else if response.triple_clicked() {
                let line = doc.buffer.line_col(pos).0;
                doc.select(doc.buffer.line_start(line), doc.buffer.line_end(line));
            } else if response.double_clicked() {
                if let Some(word) = motion::word_at(&doc.buffer, pos) {
                    doc.select(word.start, word.end);
                }
            }
        }
        if response.secondary_clicked() {
            response.request_focus();
            // A click beside the selection is about what is there.
            if let Some(pos) = response.interact_pointer_pos().map(|p| pos_at(doc, p)) {
                let sel = doc.selection();
                if sel.is_empty() || !(sel.start..=sel.end).contains(&pos) {
                    doc.move_to(pos, false);
                }
            }
        }
        response.context_menu(|ui| menu(ui, doc, id));
        let wheel = ui.input(|i| {
            i.modifiers.command && i.pointer.button_pressed(egui::PointerButton::Middle)
        });
        if let Some(p) = response.hover_pos().filter(|_| wheel) {
            response.request_focus();
            doc.move_to(pos_at(doc, p), false);
            doc.wants_definition = true;
        }
        doc.pointed = None;
        let mut link = None;
        if let Some(p) = response.hover_pos().filter(|p| p.x >= text_x && !ui.input(|i| i.pointer.any_down())) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            let line = ((p.y - rect.top()) / row_h).max(0.0) as usize;
            let shown = line.checked_sub(first).and_then(|i| galleys.get(i));
            if let Some(shown) = shown.filter(|g| line < lines && p.x <= text_x + g.width()) {
                let pos = pos_at(doc, p);
                let word = motion::word_at(&doc.buffer, pos).unwrap_or(pos..pos);
                let start = doc.buffer.line_start(line);
                let (a, b) = shown.areas(word.start - start..word.end - start)[0];
                let area = Rect::from_x_y_ranges(text_x + a..=text_x + b, line_y(line)..=line_y(line) + row_h);
                if doc.is_java() && !word.is_empty() && ui.input(|i| i.modifiers.command) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    link = Some(area);
                }
                doc.pointed = Some((word, area));
            }
        }

        let clip = ui.clip_rect();
        let text_clip = Rect::from_min_max(Pos2::new(clip.left() + gutter, clip.top()), clip.max);
        let painter = ui.painter().with_clip_rect(text_clip);
        let sel = doc.selection();
        let (cursor_line, cursor_col) = doc.buffer.line_col(doc.head);
        let text_dy = (row_h - ui.fonts_mut(|f| f.row_height(&font))) / 2.0;

        if sel.is_empty() && settings.current_line {
            let y = line_y(cursor_line);
            ui.painter().rect_filled(
                Rect::from_x_y_ranges(clip.x_range(), y..=y + row_h),
                0.0,
                theme::current_line(),
            );
        }
        let spine = clip.left() + gutter - 0.75 * char_w;
        if settings.line_limit > 0 {
            let limit = text_x + f32::from(settings.line_limit) * char_w;
            painter.vline(limit, clip.y_range(), Stroke::new(1.0, theme::border().gamma_multiply(0.6)));
        }
        for (line, change) in doc.barbs().iter().filter(|(l, _)| (first..=last).contains(l)) {
            barbs(ui.painter(), spine, line_y(*line), row_h, change);
        }
        if let Some(line) = marks.stopped {
            let y = line_y(line);
            let area = Rect::from_x_y_ranges(clip.x_range(), y..=y + row_h);
            ui.painter().rect_filled(area, 0.0, theme::stopped());
        }
        let (brackets, name) = match settings.highlight_names && sel.is_empty() {
            true => (doc.matching_brackets(), doc.name_at_cursor()),
            false => (None, None),
        };
        for (i, galley) in galleys.iter().enumerate() {
            let line = first + i;
            let y = line_y(line);
            let mark = |from: usize, to: usize| {
                for (a, b) in galley.areas(from..to) {
                    let area = Rect::from_x_y_ranges(text_x + a..=text_x + b, y..=y + row_h);
                    painter.rect_filled(area.shrink2(egui::vec2(0.0, 1.0)), 3.0, theme::raised());
                }
            };
            if let Some(name) = &name {
                same_names(&doc.buffer.line(line).to_string(), name, mark);
            }
            for at in brackets.iter().flat_map(|b| [b.0, b.1]) {
                let start = doc.buffer.line_start(line);
                if (start..doc.buffer.line_end(line)).contains(&at) {
                    mark(at - start, at - start + 1);
                }
            }
            if marks.breakpoints.contains(&line) {
                let x = clip.left() + 0.5 * char_w..=clip.left() + gutter - 3.3 * char_w;
                let area = Rect::from_x_y_ranges(x, y + 2.0..=y + row_h - 2.0);
                ui.painter().rect_filled(area, 3.0, theme::breakpoint());
            }
            if is_main(doc, line) {
                let at = Pos2::new(clip.left() + gutter - 2.3 * char_w, y + row_h / 2.0);
                Icon::Run.paint(ui.painter(), at, 12.0, theme::go());
            }
            let levels = if settings.indent_guides { guides(doc, line) } else { 0 };
            if let Some(x) = galley.bar {
                painter.vline(text_x + x, y..=y + row_h, Stroke::new(2.0, theme::token(Token::Doc).gamma_multiply(0.55)));
            }
            for step in 0..levels {
                let x = text_x + (step * doc.indent_width) as f32 * char_w;
                if galley.bar.is_some_and(|bar| x >= text_x + bar - char_w) {
                    break;
                }
                painter.vline(x, y..=y + row_h, Stroke::new(1.0, theme::border()));
            }
            let (start, end) = (doc.buffer.line_start(line), doc.buffer.line_end(line));
            let areas = |from: usize, to: usize| {
                let areas = galley.areas(from..to).into_iter();
                areas.map(|(a, b)| (text_x + a, text_x + b))
            };
            let from = doc.matches().partition_point(|m| m.end <= start);
            for m in doc.matches()[from..].iter().take_while(|m| m.start < end) {
                for (a, b) in areas(m.start.max(start) - start, m.end.min(end) - start) {
                    let area = Rect::from_x_y_ranges(a..=b, y..=y + row_h);
                    painter.rect_filled(area, 2.0, theme::found());
                }
            }
            let marked = doc.found().filter(|f| f.start >= start && f.start <= end).cloned();
            if marked.is_some() {
                let row = Rect::from_x_y_ranges(clip.x_range(), y..=y + row_h);
                painter.rect_filled(row, 0.0, theme::found().gamma_multiply(0.35));
            }
            if sel.start <= end && sel.end > start {
                let fill = |a: f32, b: f32| {
                    let area = Rect::from_x_y_ranges(a..=b, y..=y + row_h);
                    painter.rect_filled(area, 0.0, theme::selection());
                };
                for (a, b) in areas(sel.start.max(start) - start, sel.end.min(end) - start) {
                    fill(a, b);
                }
                // A selected line break is shown as half a character.
                if sel.end > end {
                    let right = text_x + galley.width();
                    fill(right, right + char_w * 0.5);
                }
            }
            if let Some(f) = marked {
                for (a, b) in areas(f.start - start, f.end.min(end) - start) {
                    let area = Rect::from_x_y_ranges(a - 2.0..=b + 2.0, y..=y + row_h);
                    painter.rect_filled(area, 3.0, theme::found());
                    let line = Stroke::new(1.5, theme::token(Token::Annotation));
                    painter.rect_stroke(area, 3.0, line, egui::StrokeKind::Inside);
                }
            }
            galley.paint(&painter, Pos2::new(text_x, y + text_dy), theme::text());
            // Syntax errors show at once, the rest when typing pauses.
            let rope = doc.buffer.rope();
            let syntax = doc.errors().iter().map(|e| {
                let at = |byte: usize| rope.byte_to_char(byte.min(rope.len_bytes()));
                (at(e.range.start)..at(e.range.end), theme::error())
            });
            // Grey says enough about an import.
            let found = doc.findings().iter().filter(|f| !f.is_unused_import());
            let quiet = |f: &crate::inspection::Finding| f.rule == Rule::Unused || f.kind == Kind::Hint;
            let (quiet, found): (Vec<_>, Vec<_>) = found.partition(|f| quiet(f));
            // Nothing is broken here, so this should not look like it.
            for f in quiet.into_iter().filter(|f| f.range.start <= end && f.range.end >= start) {
                let color = if f.kind == Kind::Hint { f.kind.color().gamma_multiply(0.75) } else { theme::muted() };
                for (a, b) in areas(f.range.start.max(start) - start, f.range.end.min(end) - start) {
                    dots(&painter, a, b.max(a + char_w), y + row_h - 2.5, color);
                }
            }
            let found = found.into_iter().map(|f| (f.range.clone(), f.kind.color()));
            for (range, color) in syntax.chain(found) {
                if range.start <= end && range.end >= start {
                    for (a, b) in areas(range.start.max(start) - start, range.end.min(end) - start) {
                        wave(&painter, a, b.max(a + char_w), y + row_h - 2.5, color);
                    }
                }
            }
            let marked = marks.breakpoints.contains(&line);
            let color = if line == cursor_line || marked { theme::text() } else { theme::muted() };
            if settings.show_spaces {
                spaces(&painter, doc, line, galley, Pos2::new(text_x, y), row_h);
            }
            if !settings.line_numbers {
                continue;
            }
            ui.painter().text(
                Pos2::new(clip.left() + gutter - 3.7 * char_w, y + text_dy),
                egui::Align2::RIGHT_TOP,
                line + 1,
                font.clone(),
                color,
            );
        }

        if let Some(area) = link {
            painter.hline(area.x_range(), area.bottom() - 2.0, Stroke::new(1.0, theme::accent()));
        }
        if let Some(galley) = cursor_line.checked_sub(first).and_then(|i| galleys.get(i)) {
            let x = text_x + galley.x(cursor_col);
            let caret = Rect::from_x_y_ranges(x..=x, line_y(cursor_line)..=line_y(cursor_line) + row_h);
            doc.caret = Some(caret);
            if response.has_focus() {
                if !settings.cursor_blink || is_lit(ui, doc) {
                    painter.vline(x, caret.y_range(), Stroke::new(settings.cursor_width, theme::accent()));
                }
                ui.output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        purpose: Default::default(),
                        rect,
                        cursor_rect: caret,
                        should_interrupt_composition: false,
                    });
                });
            }
        }
        let jumped = std::mem::take(&mut doc.jumped);
        if jumped {
            doc.reveal_cursor = false;
            let column = cursor_line.checked_sub(first).and_then(|i| galleys.get(i));
            let x = gutter + column.map_or(cursor_col as f32 * char_w, |g| g.x(cursor_col));
            let middle = (cursor_line as f32 + 0.5) * row_h;
            let step = -jump(view, egui::pos2(x, middle), gutter);
            ui.scroll_with_delta_animation(step, egui::style::ScrollAnimation::none());
            ui.ctx().request_repaint();
        }
        if std::mem::take(&mut doc.reveal_cursor) {
            let shown = cursor_line.checked_sub(first).and_then(|i| galleys.get(i));
            let x = text_x + shown.map_or(cursor_col as f32 * char_w, |g| g.x(cursor_col));
            let y = line_y(cursor_line);
            // More than half of the window would never come to rest.
            let margin = (settings.scroll_margin as f32 * row_h).min((view.height() / 2.0 - row_h).max(0.0));
            ui.scroll_to_rect(
                Rect::from_x_y_ranges(
                    x - gutter - 4.0 * char_w..=x + 4.0 * char_w,
                    y - margin..=y + row_h + margin,
                ),
                None,
            );
        }
    });
    if settings.overview {
        overview(ui, doc, window);
    }
    if inspection::counter(ui, doc, window, marks.list_open) {
        marks.list_open = !marks.list_open;
    }
}

/// Columns of `name` in a line, as a whole word.
fn same_names(line: &str, name: &str, mut mark: impl FnMut(usize, usize)) {
    let part = |c: Option<char>| c.is_some_and(motion::is_ident);
    for (at, _) in line.match_indices(name) {
        if !part(line[..at].chars().next_back()) && !part(line[at + name.len()..].chars().next()) {
            let column = line[..at].chars().count();
            mark(column, column + name.chars().count());
        }
    }
}

/// Whether a blinking cursor is visible now. It stays on while it moves.
fn is_lit(ui: &Ui, doc: &mut Document) -> bool {
    const HALF: f64 = 0.53;
    let now = ui.input(|i| i.time);
    if doc.resting.0 != doc.head {
        doc.resting = (doc.head, now);
    }
    let half = ((now - doc.resting.1) / HALF).max(0.0);
    ui.ctx().request_repaint_after_secs(((1.0 - half.fract()) * HALF) as f32);
    half as u64 % 2 == 0
}

/// A dot for every space and a line for every tab.
fn spaces(painter: &egui::Painter, doc: &Document, line: usize, shown: &Line, at: Pos2, row_h: f32) {
    // Nobody reads further than this, and some files are one long line.
    const MOST: usize = 1000;
    let color = theme::muted().gamma_multiply(0.45);
    let y = at.y + row_h / 2.0;
    for (i, c) in doc.buffer.line(line).chars().take(MOST).enumerate() {
        let (a, b) = match c {
            ' ' | '\t' => (at.x + shown.x(i), at.x + shown.x(i + 1)),
            _ => continue,
        };
        if c == ' ' {
            painter.circle_filled(Pos2::new((a + b) / 2.0, y), 1.0, color);
        } else {
            painter.hline(a + 2.0..=(b - 2.0).max(a + 2.0), y, Stroke::new(1.0, color));
        }
    }
}

/// Scrolls when the mouse is dragged over the edge of the text, faster the
/// further it is away. `end` is where the text ends.
fn scroll_while_dragging(ui: &Ui, pointer: Pos2, area: Rect, end: Pos2, factor: f32) {
    const EDGE: f32 = 4.0;
    let area = area.shrink(EDGE);
    let over = |at: f32, from: f32, to: f32| (at - to).max(0.0) - (from - at).max(0.0);
    let mut over = egui::vec2(
        over(pointer.x, area.left(), area.right()),
        over(pointer.y, area.top(), area.bottom()),
    );
    if over.x > 0.0 && end.x <= area.right() {
        over.x = 0.0;
    }
    if over.y > 0.0 && end.y <= area.bottom() {
        over.y = 0.0;
    }
    if over == egui::Vec2::ZERO {
        return;
    }
    let speed = |over: f32| if over == 0.0 { 0.0 } else { over.signum() * (120.0 + over.abs() * 16.0).min(2400.0) };
    let time = ui.input(|i| i.stable_dt).min(0.05) * factor;
    let step = egui::vec2(speed(over.x), speed(over.y)) * time;
    ui.scroll_with_delta_animation(-step, egui::style::ScrollAnimation::none());
    // The mouse may rest there, but the text has to go on.
    ui.ctx().request_repaint();
}

/// How far to scroll so that `at` has code above and below it. Not at all if
/// it is near the middle already, as moving text is hard to follow.
fn jump(view: Rect, at: Pos2, gutter: f32) -> egui::Vec2 {
    let near = (at.y - view.center().y).abs() < view.height() * 0.22;
    let y = if near { 0.0 } else { (at.y - view.height() / 2.0).max(0.0) - view.top() };
    let seen = (view.left() + gutter..view.right() - 40.0).contains(&at.x);
    let x = match at.x < view.width() - 40.0 {
        _ if seen => 0.0,
        true => -view.left(),
        false => at.x - view.width() * 0.6 - view.left(),
    };
    egui::vec2(x, y)
}

/// Lines that start a program.
fn is_main(doc: &Document, line: usize) -> bool {
    let text = doc.buffer.line(line);
    doc.is_java() && text.len_chars() < 200 && text.to_string().contains("static void main(")
}

/// How many levels of indentation to draw a line for. Blank lines continue
/// what is above them.
fn guides(doc: &Document, line: usize) -> usize {
    const LOOK_BACK: usize = 50;
    for l in (line.saturating_sub(LOOK_BACK)..=line).rev() {
        let text = doc.buffer.line(l);
        let mut width = 0usize;
        for c in text.chars() {
            match c {
                ' ' => width += 1,
                '\t' => width += 4,
                _ => return width.div_ceil(doc.indent_width),
            }
        }
    }
    0
}

/// Small marks at the right edge that show where errors and changes are in
/// the whole file.
fn overview(ui: &Ui, doc: &mut Document, area: Rect) {
    let lines = doc.buffer.len_lines().max(1) as f32;
    let mark = |line: usize, color: Color32| {
        let y = area.top() + line as f32 / lines * area.height();
        let x = area.right() - 5.0..=area.right() - 1.0;
        ui.painter().rect_filled(Rect::from_x_y_ranges(x, y..=y + 3.0), 1.0, color);
    };
    for (line, change) in doc.barbs() {
        mark(*line, change_color(change));
    }
    for f in doc.findings() {
        mark(doc.buffer.line_col(f.range.start.min(doc.buffer.len_chars())).0, f.kind.color());
    }
}

/// A quiet line for what could be better.
fn dots(painter: &egui::Painter, from: f32, to: f32, y: f32, color: Color32) {
    let mut x = from + 1.0;
    while x < to {
        painter.hline(x..=(x + 2.0).min(to), y, Stroke::new(1.2, color));
        x += 4.0;
    }
}

/// The usual wavy line below doubtful code.
pub fn wave(painter: &egui::Painter, from: f32, to: f32, y: f32, color: Color32) {
    const STEP: f32 = 2.0;
    let count = ((to - from) / STEP).ceil().max(1.0) as usize;
    let point = |i: usize| {
        let up = if i % 2 == 0 { 0.0 } else { -STEP };
        Pos2::new(from + i as f32 * STEP, y + up)
    };
    painter.add(egui::Shape::line((0..=count).map(point).collect(), Stroke::new(1.0, color)));
}

fn change_color(change: &LineChange) -> Color32 {
    match change {
        LineChange::Added => theme::token(Token::String),
        LineChange::Modified => theme::token(Token::Method),
        LineChange::DeletedAbove => theme::error(),
    }
}

/// A thin bar beside a changed line, or a short one where lines are gone.
fn barbs(painter: &egui::Painter, x: f32, top: f32, row_h: f32, change: &LineChange) {
    let y = match change {
        LineChange::DeletedAbove => top - 2.0..=top + 2.0,
        _ => top..=top + row_h,
    };
    painter.rect_filled(Rect::from_x_y_ranges(x - 1.5..=x + 1.5, y), 0.0, change_color(change));
}

pub fn focus(ui: &Ui, doc: &Document) {
    let id = ui.scope_id().with(&doc.path);
    ui.memory_mut(|m| m.request_focus(id));
}

/// A part of a file around `line`, without a cursor.
pub fn preview(ui: &Ui, doc: &Document, line: usize, area: Rect, settings: &Settings) {
    let font = FontId::monospace(settings.code_size);
    let text_h = ui.fonts_mut(|f| f.row_height(&font));
    let row_h = (text_h * settings.line_height).round();
    let count = ((area.height() / row_h).ceil() as usize).max(1);
    let last = doc.buffer.len_lines();
    let first = line.saturating_sub(count / 2).min(last.saturating_sub(count));
    let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    let text_x = area.left() + 62.0;
    for (i, galley) in layout_lines(ui, doc, first..(first + count).min(last), &font).iter().enumerate() {
        let number = first + i;
        let y = area.top() + 6.0 + i as f32 * row_h;
        let row = Rect::from_x_y_ranges(area.x_range(), y..=y + row_h);
        if number == line {
            painter.rect_filled(row, 0.0, theme::current_line());
        }
        let start = doc.buffer.line_start(number);
        for m in doc.matches().iter().filter(|m| number == line && m.start >= start) {
            for (a, b) in galley.areas(m.start - start..m.end - start) {
                let found = Rect::from_x_y_ranges(text_x + a..=text_x + b, row.y_range());
                painter.rect_filled(found, 2.0, theme::found());
            }
        }
        let dy = (row_h - text_h) / 2.0;
        painter.text(
            Pos2::new(area.left() + 46.0, y + dy),
            egui::Align2::RIGHT_TOP,
            number + 1,
            font.clone(),
            theme::muted(),
        );
        galley.paint(&painter, Pos2::new(text_x, y + dy), theme::token(Token::Type));
    }
}

/// A line of a comment in a library class, which is shown like a page.
fn page_line(ui: &Ui, doc: &Document, text: &str, start: usize, font: &FontId) -> Option<Line> {
    let tidy = &doc.library.as_ref()?.comments;
    let end = start + text.len();
    let comment = tidy.comments.get(tidy.comments.partition_point(|c| c.end <= start)).filter(|c| c.start < end)?;
    let sign = text.find(['/', '*'])?;
    let signs = text[sign..].len() - text[sign..].trim_start_matches(['/', '*']).len();
    let (indent, after) = (if comment.start >= start { sign } else { sign.saturating_sub(1) }, sign + signs);
    let first = (after + usize::from(text[after..].starts_with(' '))).min(text.len());
    let last = if comment.end <= end { text.len().saturating_sub(3).max(first) } else { text.len() };

    let plain = |size: f32, color: Color32| egui::TextFormat::simple(FontId::proportional(size), color);
    let normal = plain(font.size, theme::token(Token::Doc));
    let code = |color: Color32| egui::TextFormat { valign: egui::Align::Center, ..egui::TextFormat::simple(FontId::monospace(font.size * 0.95), color) };
    let format = |look: Look| match look {
        Look::Label => plain(font.size, theme::muted()),
        Look::Bold => egui::TextFormat { font_id: theme::strong(font.size), ..normal.clone() },
        Look::Code => code(theme::token(Token::DocTag)),
        Look::Link => code(theme::token(Token::Method)),
    };
    let mut parts = Vec::new();
    let mut at = first;
    for (range, look) in tidy.looks[tidy.looks.partition_point(|l| l.0.end <= start)..].iter().take_while(|l| l.0.start < end) {
        let range = range.start.saturating_sub(start).max(at)..(range.end - start).min(last);
        if range.start < range.end {
            parts.push((at..range.start, normal.clone()));
            at = range.end;
            parts.push((range, format(*look)));
        }
    }
    parts.push((at..last, normal));
    let (width, height) = ui.fonts_mut(|f| (f.glyph_width(font, '0'), f.row_height(font)));
    let mut line = Line::page(ui.painter(), text, first..last, (indent as f32 + 1.4) * width, width * 0.84, height, &parts);
    line.bar = Some((indent as f32 + 0.25) * width);
    Some(line)
}

fn layout_lines(
    ui: &Ui,
    doc: &Document,
    lines: std::ops::Range<usize>,
    font: &FontId,
) -> Vec<Line> {
    let rope = doc.buffer.rope();
    let bytes = rope.line_to_byte(lines.start)..rope.line_to_byte(lines.end);
    let spans = doc.highlight(bytes);
    let mut next = 0;
    lines
        .map(|line| {
            let text = doc.buffer.line(line).to_string();
            let start = rope.line_to_byte(line);
            let end = start + text.len();
            let mut parts: Vec<(std::ops::Range<usize>, Color32)> = Vec::new();
            let mut push = |part: std::ops::Range<usize>, color: Color32| {
                if !part.is_empty() {
                    parts.push((part, color));
                }
            };
            let mut at = start;
            while let Some(span) = spans.get(next) {
                if span.range.start >= end {
                    break;
                }
                let (a, b) = (span.range.start.max(at), span.range.end.min(end));
                if a < b {
                    push(at - start..a - start, theme::token(Token::Type));
                    push(a - start..b - start, theme::token(span.token));
                    at = b;
                }
                if span.range.end > end {
                    break; // continues on the next line
                }
                next += 1;
            }
            push(at - start..text.len(), theme::token(Token::Type));
            if let Some(line) = page_line(ui, doc, &text, start, font) {
                return line;
            }
            if doc.is_unused(&text) {
                parts.iter_mut().for_each(|p| p.1 = theme::faded());
            }
            Line::new(ui.painter(), &text, &parts, font, doc.is_prose())
        })
        .collect()
}

/// The menu of the right mouse button.
fn menu(ui: &mut Ui, doc: &mut Document, editor: egui::Id) {
    ui.set_min_width(210.0);
    let (selected, editable) = (!doc.selection().is_empty(), !doc.is_read_only());
    let item = |ui: &mut Ui, name: &str, keys: &str, on: bool| {
        let clicked = ui.add_enabled(on, Button::new(name).shortcut_text(keys)).clicked();
        if clicked {
            ui.close();
            ui.memory_mut(|m| m.request_focus(editor));
        }
        clicked
    };
    if item(ui, "Cut", "Ctrl+X", selected && editable) {
        ui.ctx().copy_text(doc.selected_text());
        doc.insert("");
    }
    if item(ui, "Copy", "Ctrl+C", selected) {
        ui.ctx().copy_text(doc.selected_text());
    }
    if item(ui, "Paste", "Ctrl+V", editable) {
        // The text arrives as an event, like with the keyboard.
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    if item(ui, "Select all", "Ctrl+A", true) {
        doc.select(0, doc.buffer.len_chars());
    }
    ui.separator();
    if let Some(wish) = assistant_panel::wishes(ui, editable) {
        doc.wants_ai = Some(wish);
    }
    ui.separator();
    if doc.is_java() && item(ui, "Go to declaration", "Ctrl+Click", true) {
        doc.wants_definition = true;
    }
    if doc.is_java() && item(ui, "Find usages", &keys::text(Item::Usages), true) {
        doc.wants_usages = true;
    }
    if doc.is_java() && item(ui, "Format code", &keys::text(Item::Format), editable) {
        doc.format();
    }
    if doc.is_java() && item(ui, "Rename", &keys::text(Item::Rename), editable) {
        doc.wants_rename = true;
    }
    if item(ui, "Comment line", &keys::text(Item::Comment), editable && doc.comment_marks().is_some()) {
        doc.toggle_comment();
    }
    if item(ui, "Duplicate line", &keys::text(Item::Duplicate), editable) {
        doc.duplicate();
    }
}

/// Left and right follow what is on the screen, also in Arabic text. Returns
/// false for lines without it.
fn move_on_screen(ui: &Ui, doc: &mut Document, font: &FontId, key: Key, m: Modifiers) -> bool {
    let right = match key {
        Key::ArrowLeft => false,
        Key::ArrowRight => true,
        _ => return false,
    };
    let (line, column) = doc.buffer.line_col(doc.head);
    if !line_layout::has_rtl(&doc.buffer.line(line).to_string()) {
        return false;
    }
    let Some(shown) = layout_lines(ui, doc, line..line + 1, font).pop() else { return false };
    let start = doc.buffer.line_start(line);
    if m.command {
        let forward = right != shown.runs_left(column);
        doc.move_by(if forward { motion::word_right } else { motion::word_left }, m.shift);
        return true;
    }
    let sel = doc.selection();
    let inside = sel.start >= start && sel.end <= doc.buffer.line_end(line);
    if !m.shift && !sel.is_empty() && inside {
        // First only to the edge of the selection on that side.
        let (a, b) = (shown.x(sel.start - start), shown.x(sel.end - start));
        doc.move_to(if (a > b) == right { sel.start } else { sel.end }, false);
        return true;
    }
    match shown.step(column, right) {
        Some(next) => doc.move_to(start + next, m.shift),
        None if right => doc.move_to((doc.buffer.line_end(line) + 1).min(doc.buffer.len_chars()), m.shift),
        None => doc.move_to(start.saturating_sub(1), m.shift),
    }
    true
}

fn handle_keys(ui: &Ui, doc: &mut Document, font: &FontId, page: isize) {
    // Alt with a letter is a shortcut, but also arrives as that letter.
    let mut shortcut = false;
    for event in ui.input(|i| i.events.clone()) {
        let after_shortcut = std::mem::take(&mut shortcut);
        match event {
            Event::Text(_) if after_shortcut => {}
            // Input methods send ordinary letters this way too.
            Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) => {
                doc.type_text(&text);
                doc.typed = text.chars().last();
            }
            Event::Paste(text) => doc.insert(&text),
            Event::Copy if !doc.selection().is_empty() => ui.ctx().copy_text(doc.selected_text()),
            Event::Cut if !doc.selection().is_empty() => {
                ui.ctx().copy_text(doc.selected_text());
                doc.insert("");
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                shortcut = keys::action(key, modifiers).is_some();
                if !move_on_screen(ui, doc, font, key, modifiers) {
                    key_down(doc, key, modifiers, page);
                }
            }
            _ => {}
        }
    }
}

fn key_down(doc: &mut Document, key: Key, m: Modifiers, page: isize) {
    match keys::action(key, m) {
        Some(Item::Undo) => return doc.undo(),
        Some(Item::Redo) => return doc.redo(),
        Some(Item::Comment) => return doc.toggle_comment(),
        Some(Item::Duplicate) => return doc.duplicate(),
        Some(Item::DeleteLine) => return doc.delete_lines(),
        Some(Item::LineUp) => return doc.move_lines(false),
        Some(Item::LineDown) => return doc.move_lines(true),
        // The window takes the others.
        Some(_) => return,
        None => {}
    }
    if key == Key::Escape && doc.forget_found() {
        return;
    }
    match (key, m.command) {
        (Key::ArrowLeft, true) => doc.move_by(motion::word_left, m.shift),
        (Key::ArrowRight, true) => doc.move_by(motion::word_right, m.shift),
        (Key::ArrowLeft, false) => doc.move_horizontal(false, m.shift),
        (Key::ArrowRight, false) => doc.move_horizontal(true, m.shift),
        (Key::ArrowUp, false) => doc.move_vertical(-1, m.shift),
        (Key::ArrowDown, false) => doc.move_vertical(1, m.shift),
        (Key::PageUp, _) => doc.move_vertical(-page, m.shift),
        (Key::PageDown, _) => doc.move_vertical(page, m.shift),
        (Key::Home, true) => doc.move_to(0, m.shift),
        (Key::End, true) => doc.move_to(doc.buffer.len_chars(), m.shift),
        (Key::Home, false) => doc.move_by(motion::line_home, m.shift),
        (Key::End, false) => doc.move_by(motion::line_end, m.shift),
        (Key::Backspace, true) => doc.delete(motion::word_left),
        (Key::Delete, true) => doc.delete(motion::word_right),
        (Key::Backspace, false) => doc.backspace(),
        (Key::Delete, false) => doc.delete(motion::right),
        (Key::Enter, false) => doc.newline(),
        (Key::Tab, false) if m.shift => doc.outdent(),
        (Key::Tab, false) => doc.indent(),
        (Key::A, true) => doc.select(0, doc.buffer.len_chars()),
        _ => {}
    }
}

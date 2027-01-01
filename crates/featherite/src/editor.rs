use eframe::egui::{
    self, text::CCursor, text::LayoutJob, Color32, Event, FontId, Galley, Key, Modifiers, Pos2,
    Rect, Sense, Stroke, TextFormat, Ui,
};
use std::{collections::BTreeSet, sync::Arc};

use crate::{document::Document, icons::Icon, settings::Settings, theme};
use featherite_git::LineChange;
use featherite_java::syntax::Token;
use featherite_text::motion;

/// What the debugger shows in the editor. Lines are counted from 0.
pub struct Marks<'a> {
    pub breakpoints: &'a mut BTreeSet<usize>,
    pub stopped: Option<usize>,
}

pub fn show(ui: &mut Ui, doc: &mut Document, marks: &mut Marks, settings: &Settings) {
    doc.pair_brackets = settings.pair_brackets;
    let font = FontId::monospace(settings.code_size);
    let (char_w, row_h) =
        ui.fonts_mut(|f| (f.glyph_width(&font, '0'), (f.row_height(&font) * settings.line_height).round()));
    let id = ui.scope_id().with(&doc.path);
    let window = ui.available_rect_before_wrap();
    egui::ScrollArea::both().id_salt(&doc.path).auto_shrink(false).show_viewport(ui, |ui, view| {
        let digits = doc.buffer.len_lines().to_string().len().max(3) as f32;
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
            handle_keys(ui, doc, ((view.height() / row_h) as isize - 2).max(1));
        }
        doc.refresh_syntax();

        let lines = doc.buffer.len_lines();
        let first = ((view.min.y / row_h).max(0.0) as usize).min(lines - 1);
        let last = ((view.max.y / row_h).ceil() as usize + 1).min(lines);
        let galleys = layout_lines(ui, doc, first..last, &font);

        // Only visible lines are measured, so the width grows while scrolling.
        let widest = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max);
        let size = egui::vec2(
            (gutter + widest + 8.0 * char_w).max(view.max.x),
            (lines as f32 * row_h + view.height() * 0.5).max(view.height()),
        );
        let (_, rect) = ui.allocate_space(size);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let text_x = rect.left() + gutter;
        let line_y = |line: usize| rect.top() + line as f32 * row_h;

        let pos_at = |doc: &Document, p: Pos2| {
            let line = (((p.y - rect.top()) / row_h).max(0.0) as usize).min(lines - 1);
            let galley = line.checked_sub(first).and_then(|i| galleys.get(i));
            let col = galley.map_or(0, |g| g.cursor_from_pos(egui::vec2(p.x - text_x, 0.0)).index.0);
            (doc.buffer.line_start(line) + col).min(doc.buffer.line_end(line))
        };
        if let Some(p) = response.interact_pointer_pos() {
            let pos = pos_at(doc, p);
            let (pressed, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers));
            if p.x < ui.clip_rect().left() + gutter && doc.is_java() && !doc.is_read_only() {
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
            } else if response.dragged_by(egui::PointerButton::Primary) {
                doc.move_to(pos, true);
            }
        }
        let wheel = ui.input(|i| {
            i.modifiers.command && i.pointer.button_pressed(egui::PointerButton::Middle)
        });
        if let Some(p) = response.hover_pos().filter(|_| wheel) {
            response.request_focus();
            doc.move_to(pos_at(doc, p), false);
            doc.wants_definition = true;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        let clip = ui.clip_rect();
        let text_clip = Rect::from_min_max(Pos2::new(clip.left() + gutter, clip.top()), clip.max);
        let painter = ui.painter().with_clip_rect(text_clip);
        let sel = doc.selection();
        let (cursor_line, cursor_col) = doc.buffer.line_col(doc.head);
        let text_dy = (row_h - ui.fonts_mut(|f| f.row_height(&font))) / 2.0;

        if sel.is_empty() {
            let y = line_y(cursor_line);
            ui.painter().rect_filled(
                Rect::from_x_y_ranges(clip.x_range(), y..=y + row_h),
                0.0,
                theme::current_line(),
            );
        }
        let spine = clip.left() + gutter - 0.75 * char_w;
        ui.painter().vline(spine, clip.y_range(), Stroke::new(1.0, theme::border()));
        for (line, change) in doc.barbs().iter().filter(|(l, _)| (first..=last).contains(l)) {
            barbs(ui.painter(), spine, line_y(*line), row_h, change);
        }
        if let Some(line) = marks.stopped {
            let y = line_y(line);
            let area = Rect::from_x_y_ranges(clip.x_range(), y..=y + row_h);
            ui.painter().rect_filled(area, 0.0, theme::stopped());
        }
        for (i, galley) in galleys.iter().enumerate() {
            let line = first + i;
            let y = line_y(line);
            if marks.breakpoints.contains(&line) {
                let x = clip.left() + 0.5 * char_w..=clip.left() + gutter - 3.3 * char_w;
                let area = Rect::from_x_y_ranges(x, y + 2.0..=y + row_h - 2.0);
                ui.painter().rect_filled(area, 3.0, theme::breakpoint());
            }
            if is_main(doc, line) {
                let at = Pos2::new(clip.left() + gutter - 2.3 * char_w, y + row_h / 2.0);
                Icon::Run.paint(ui.painter(), at, 12.0, theme::go());
            }
            for step in 0..guides(doc, line) {
                let x = text_x + step as f32 * 4.0 * char_w;
                painter.vline(x, y..=y + row_h, Stroke::new(1.0, theme::border()));
            }
            let (start, end) = (doc.buffer.line_start(line), doc.buffer.line_end(line));
            let x = |col: usize| text_x + galley.pos_from_cursor(CCursor::new(col)).left();
            let from = doc.matches().partition_point(|m| m.end <= start);
            for m in doc.matches()[from..].iter().take_while(|m| m.start < end) {
                let (a, b) = (x(m.start.max(start) - start), x(m.end.min(end) - start));
                let area = Rect::from_x_y_ranges(a..=b, y..=y + row_h);
                painter.rect_filled(area, 2.0, theme::found());
            }
            if sel.start <= end && sel.end > start {
                let from = x(sel.start.max(start) - start);
                // A selected line break is shown as half a character.
                let extra = if sel.end > end { char_w * 0.5 } else { 0.0 };
                let to = x(sel.end.min(end) - start) + extra;
                painter.rect_filled(
                    Rect::from_x_y_ranges(from..=to, y..=y + row_h),
                    0.0,
                    theme::selection(),
                );
            }
            painter.galley(Pos2::new(text_x, y + text_dy), galley.clone(), theme::text());
            for e in doc.errors() {
                let rope = doc.buffer.rope();
                let from = rope.byte_to_char(e.range.start.min(rope.len_bytes()));
                let to = rope.byte_to_char(e.range.end.min(rope.len_bytes()));
                if from <= end && to >= start {
                    let a = x(from.max(start) - start);
                    let b = x(to.min(end) - start).max(a + char_w);
                    painter.hline(a..=b, y + row_h - 2.0, Stroke::new(1.5, theme::error()));
                }
            }
            let marked = marks.breakpoints.contains(&line);
            let color = if line == cursor_line || marked { theme::text() } else { theme::muted() };
            ui.painter().text(
                Pos2::new(clip.left() + gutter - 3.7 * char_w, y + text_dy),
                egui::Align2::RIGHT_TOP,
                line + 1,
                font.clone(),
                color,
            );
        }

        if let Some(galley) = cursor_line.checked_sub(first).and_then(|i| galleys.get(i)) {
            let x = text_x + galley.pos_from_cursor(CCursor::new(cursor_col)).left();
            let caret = Rect::from_x_y_ranges(x..=x, line_y(cursor_line)..=line_y(cursor_line) + row_h);
            doc.caret = Some(caret);
            if response.has_focus() {
                painter.vline(x, caret.y_range(), Stroke::new(2.0, theme::accent()));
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
        if std::mem::take(&mut doc.reveal_cursor) {
            let x = text_x + cursor_col as f32 * char_w;
            let y = line_y(cursor_line);
            ui.scroll_to_rect(
                Rect::from_x_y_ranges(
                    x - gutter - 4.0 * char_w..=x + 4.0 * char_w,
                    y - row_h..=y + 2.0 * row_h,
                ),
                None,
            );
        }
    });
    overview(ui, doc, window);
    summary(ui, doc, window);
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
                _ => return width.div_ceil(4),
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
    let rope = doc.buffer.rope();
    for e in doc.errors() {
        mark(rope.byte_to_line(e.range.start.min(rope.len_bytes())), theme::error());
    }
}

/// Number of errors in the corner. A click goes to the next one.
fn summary(ui: &mut Ui, doc: &mut Document, window: Rect) {
    let count = doc.errors().len();
    if count == 0 {
        return;
    }
    let text = if count == 1 { "1 error".to_owned() } else { format!("{count} errors") };
    let size = egui::vec2(78.0, 24.0);
    let corner = Pos2::new(window.right() - size.x - 16.0, window.top() + 5.0);
    let text = egui::RichText::new(text).small().color(theme::error());
    let button = egui::Button::new(text).fill(theme::panel());
    if ui.put(Rect::from_min_size(corner, size), button).on_hover_text("Go to the next one").clicked() {
        doc.next_error();
    }
}

fn change_color(change: &LineChange) -> Color32 {
    match change {
        LineChange::Added => theme::token(Token::String),
        LineChange::Modified => theme::token(Token::Keyword),
        LineChange::DeletedAbove => theme::error(),
    }
}

/// Marks a changed line with slanted strokes along the spine.
fn barbs(painter: &egui::Painter, spine: f32, top: f32, row_h: f32, change: &LineChange) {
    const COUNT: u8 = 5;
    const LENGTH: egui::Vec2 = egui::vec2(-7.0, -4.0);
    let stroke = |y: f32, color| {
        let from = Pos2::new(spine, y);
        painter.line_segment([from, from + LENGTH], Stroke::new(1.5, color));
    };
    let color = change_color(change);
    if matches!(change, LineChange::DeletedAbove) {
        return stroke(top + 2.0, color);
    }
    for i in 0..COUNT {
        stroke(top + row_h * (f32::from(i) + 0.9) / f32::from(COUNT), color);
    }
}

pub fn focus(ui: &Ui, doc: &Document) {
    let id = ui.scope_id().with(&doc.path);
    ui.memory_mut(|m| m.request_focus(id));
}

fn layout_lines(
    ui: &Ui,
    doc: &Document,
    lines: std::ops::Range<usize>,
    font: &FontId,
) -> Vec<Arc<Galley>> {
    let rope = doc.buffer.rope();
    let bytes = rope.line_to_byte(lines.start)..rope.line_to_byte(lines.end);
    let spans = doc.highlight(bytes);
    let mut next = 0;
    lines
        .map(|line| {
            let text = doc.buffer.line(line).to_string();
            let start = rope.line_to_byte(line);
            let end = start + text.len();
            let mut job = LayoutJob::default();
            let mut push = |s: &str, color: Color32| {
                job.append(s, 0.0, TextFormat::simple(font.clone(), color));
            };
            let mut at = start;
            while let Some(span) = spans.get(next) {
                if span.range.start >= end {
                    break;
                }
                let (a, b) = (span.range.start.max(at), span.range.end.min(end));
                if a < b {
                    push(&text[at - start..a - start], theme::text());
                    push(&text[a - start..b - start], theme::token(span.token));
                    at = b;
                }
                if span.range.end > end {
                    break; // continues on the next line
                }
                next += 1;
            }
            push(&text[at - start..], theme::text());
            ui.painter().layout_job(job)
        })
        .collect()
}

fn handle_keys(ui: &Ui, doc: &mut Document, page: isize) {
    for event in ui.input(|i| i.events.clone()) {
        match event {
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
            Event::Key { key, pressed: true, modifiers, .. } => key_down(doc, key, modifiers, page),
            _ => {}
        }
    }
}

fn key_down(doc: &mut Document, key: Key, m: Modifiers, page: isize) {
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
        (Key::D, true) => doc.duplicate(),
        (Key::Slash, true) => doc.toggle_comment(),
        (Key::Z, true) if m.shift => doc.redo(),
        (Key::Z, true) => doc.undo(),
        (Key::Y, true) => doc.redo(),
        _ => {}
    }
}

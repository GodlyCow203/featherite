//! A terminal with the user's shell. The `vt100` crate understands what
//! programs print, this file draws it and sends keys back.

use std::{
    io::{Read, Write},
    num::NonZeroU16,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, text::LayoutJob, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke,
    TextFormat, Ui,
};
use featherite_java::syntax::Token;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use vt100::{Color, Parser, Screen};

use crate::theme;

/// Row and column on the screen.
type Cell = (u16, u16);

pub struct Terminal {
    screen: Arc<Mutex<Parser>>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
    /// Where the mouse was pressed and where it is now.
    selection: Option<(Cell, Cell)>,
    wheel: f32,
    pub ended: bool,
    /// Output that the user wants to ask about.
    pub wants_ai: Option<String>,
}

fn not_zero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

fn lock(parser: &Mutex<Parser>) -> MutexGuard<'_, Parser> {
    // A panic while drawing must not end the terminal.
    parser.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Terminal {
    /// `shell` is empty for the one of the user. `lines` can be scrolled back.
    pub fn start(folder: &Path, shell: &str, lines: usize, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let failed = |e: &dyn std::fmt::Display| format!("The terminal can't start: {e}");
        let size = (24, 80);
        let whole = PtySize { rows: size.0, cols: size.1, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(whole).map_err(|e| failed(&e))?;
        let mut command = if cfg!(test) {
            // The same for everybody, without personal settings.
            let mut command = CommandBuilder::new("/bin/sh");
            command.env("PS1", "$ ");
            command.env_remove("ENV");
            command
        } else if !shell.trim().is_empty() {
            CommandBuilder::new(shell.trim())
        } else {
            CommandBuilder::new_default_prog()
        };
        command.cwd(folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let child = pair.slave.spawn_command(command).map_err(|e| failed(&e))?;
        // The shell has its own handle. Keeping ours would hide its end.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| failed(&e))?;
        let writer = pair.master.take_writer().map_err(|e| failed(&e))?;
        let screen = Arc::new(Mutex::new(Parser::new(not_zero(size.0), not_zero(size.1), lines)));
        let shown = screen.clone();
        thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                lock(&shown).process(&buffer[..count]);
                wake();
            }
            wake();
        });
        Ok(Self { screen, master: pair.master, writer, child, size, selection: None, wheel: 0.0, ended: false, wants_ai: None })
    }

    pub fn send(&mut self, bytes: &[u8]) {
        // Fails only once the shell is gone, which `poll` notices.
        let _ = self.writer.write_all(bytes).and_then(|()| self.writer.flush());
    }

    fn poll(&mut self) {
        if !self.ended {
            self.ended = matches!(self.child.try_wait(), Ok(Some(_)) | Err(_));
        }
    }

    /// Whether something else than the shell itself is running.
    pub fn is_busy(&self) -> bool {
        let shell = self.child.process_id().and_then(|id| i32::try_from(id).ok());
        !self.ended && self.master.process_group_leader().is_some_and(|front| Some(front) != shell)
    }

    /// The last lines, without empty ones at the end.
    pub fn text(&self) -> String {
        lock(&self.screen).screen().contents().trim_end().to_owned()
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        self.selection = None;
        lock(&self.screen).set_size(not_zero(rows), not_zero(cols));
        let size = PtySize { rows, cols, pixel_width: 0, pixel_height: 0 };
        let _ = self.master.resize(size);
    }

    fn scroll(&mut self, lines: isize) {
        let mut parser = lock(&self.screen);
        let now = parser.screen().scrollback();
        parser.screen_mut().set_scrollback(now.saturating_add_signed(lines));
    }

    fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selection.map(ordered).filter(|(a, b)| a != b)?;
        let parser = lock(&self.screen);
        let text = parser.screen().contents_between(from.0, from.1, to.0, to.1);
        (!text.is_empty()).then_some(text)
    }

    pub fn id() -> egui::Id {
        egui::Id::unique("terminal")
    }

    pub fn show(&mut self, ui: &mut Ui, focus: bool, size: f32) {
        self.poll();
        let font = FontId::monospace(size);
        let (char_w, row_h) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), (f.row_height(&font) * 1.15).round()));
        let area = ui.available_rect_before_wrap();
        let fit = |space: f32, one: f32, least: f32| (space / one).floor().clamp(least, 1000.0) as u16;
        self.resize(fit(area.height(), row_h, 2.0), fit(area.width() - 8.0, char_w, 10.0));

        let response = ui.interact(area, Self::id(), Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Terminal, true, "Terminal"));
        if focus || response.clicked() || response.drag_started() {
            response.request_focus();
        }
        self.mouse(ui, &response, area, char_w, row_h);
        if response.has_focus() {
            let filter = egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(Self::id(), filter));
            self.keys(ui);
        }
        self.draw(ui, area, &font, char_w, row_h, response.has_focus());
        // The reader can finish a moment before the shell itself is gone.
        if !self.ended {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }

    fn mouse(&mut self, ui: &Ui, response: &egui::Response, area: Rect, char_w: f32, row_h: f32) {
        let (rows, cols) = self.size;
        let cell = |p: Pos2| -> Cell {
            let row = ((p.y - area.top()) / row_h).clamp(0.0, f32::from(rows - 1)) as u16;
            let col = ((p.x - area.left() - 4.0) / char_w).round().clamp(0.0, f32::from(cols)) as u16;
            (row, col)
        };
        if let Some(p) = response.interact_pointer_pos() {
            if ui.input(|i| i.pointer.primary_pressed()) {
                self.selection = Some((cell(p), cell(p)));
            } else if let Some((_, to)) = self.selection.as_mut().filter(|_| response.dragged()) {
                *to = cell(p);
            }
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            self.wheel += ui.input(|i| i.smooth_scroll_delta().y) / row_h;
            let lines = self.wheel.trunc();
            self.wheel -= lines;
            if lines != 0.0 {
                // Full-screen programs have no scrollback, so they get keys.
                let full = lock(&self.screen).screen().alternate_screen();
                if full {
                    let key: &[u8] = if lines > 0.0 { b"\x1b[A" } else { b"\x1b[B" };
                    for _ in 0..(lines.abs() as usize).min(20) {
                        self.send(key);
                    }
                } else {
                    self.scroll(lines as isize);
                }
            }
        }
        response.context_menu(|ui| {
            if ui.add_enabled(self.selected_text().is_some(), egui::Button::new("Copy")).clicked() {
                if let Some(text) = self.selected_text() {
                    ui.ctx().copy_text(text);
                }
                ui.close();
            }
            if ui.button("Ask AI").clicked() {
                let text = self.selected_text().unwrap_or_else(|| self.text());
                self.wants_ai = Some(text).filter(|t| !t.trim().is_empty());
                ui.close();
            }
            if ui.button("Clear").clicked() {
                self.send(b"\x0c");
                lock(&self.screen).screen_mut().clear_scrollback();
                ui.close();
            }
        });
    }

    fn keys(&mut self, ui: &Ui) {
        let (events, modifiers) = ui.input(|i| (i.events.clone(), i.modifiers));
        for event in events {
            let application = lock(&self.screen).screen().application_cursor();
            let bytes = match event {
                Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) => text.into_bytes(),
                // Ctrl+C arrives as a copy command. Only with Shift it is one,
                // or while something is selected.
                Event::Copy => match self.selected_text() {
                    Some(text) => {
                        ui.ctx().copy_text(text);
                        self.selection = None;
                        continue;
                    }
                    None if modifiers.shift => continue,
                    None => vec![3],
                },
                Event::Cut => vec![24],
                Event::Paste(text) => {
                    let bracketed = lock(&self.screen).screen().bracketed_paste();
                    paste(&text, bracketed)
                }
                Event::Key { key, pressed: true, modifiers, .. } => key_bytes(key, modifiers, application),
                _ => continue,
            };
            if !bytes.is_empty() {
                self.selection = None;
                lock(&self.screen).screen_mut().set_scrollback(0);
                self.send(&bytes);
            }
        }
    }

    fn draw(&self, ui: &Ui, area: Rect, font: &FontId, char_w: f32, row_h: f32, focused: bool) {
        let parser = lock(&self.screen);
        let screen = parser.screen();
        let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        let left = area.left() + 4.0;
        let spot = |row: u16, col: u16| Pos2::new(left + f32::from(col) * char_w, area.top() + f32::from(row) * row_h);
        let (rows, cols) = self.size;
        let selection = self.selection.map(ordered).filter(|(a, b)| a != b);
        for row in 0..rows {
            if let Some((from, to)) = selection.filter(|(from, to)| (from.0..=to.0).contains(&row)) {
                let start = if row == from.0 { from.1 } else { 0 };
                let end = if row == to.0 { to.1 } else { cols };
                let marked = Rect::from_min_max(spot(row, start), spot(row, end) + egui::vec2(0.0, row_h));
                painter.rect_filled(marked, 0.0, theme::selection());
            }
            draw_row(&painter, screen, row, cols, font, &spot, char_w, row_h);
        }
        if !screen.hide_cursor() && screen.scrollback() == 0 && !self.ended {
            let (row, col) = screen.cursor_position();
            let block = Rect::from_min_size(spot(row, col), egui::vec2(char_w, row_h));
            if focused {
                painter.rect_filled(block, 0.0, theme::text().gamma_multiply(0.55));
            } else {
                painter.rect_stroke(block, 0.0, Stroke::new(1.0, theme::muted()), egui::StrokeKind::Inside);
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // Closing the terminal tells the programs in it to end.
        let _ = self.child.kill();
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end && matches!(self.child.try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn ordered((a, b): (Cell, Cell)) -> (Cell, Cell) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Draws neighbours that look the same in one go.
#[allow(clippy::too_many_arguments)]
fn draw_row(
    painter: &egui::Painter,
    screen: &Screen,
    row: u16,
    cols: u16,
    font: &FontId,
    spot: &impl Fn(u16, u16) -> Pos2,
    char_w: f32,
    row_h: f32,
) {
    let style = |col: u16| {
        let cell = screen.cell(row, col)?;
        let mut text = color(cell.fgcolor(), cell.bold()).unwrap_or_else(theme::text);
        let mut back = color(cell.bgcolor(), false);
        if cell.inverse() {
            let old = text;
            text = back.unwrap_or_else(theme::panel);
            back = Some(old);
        }
        if cell.dim() {
            text = text.gamma_multiply(0.65);
        }
        Some((text, back, cell.underline()))
    };
    let mut col = 0;
    while col < cols {
        let Some(look) = style(col) else { break };
        let start = col;
        let mut text = String::new();
        // Wide characters are drawn alone, so the grid stays exact.
        let wide = screen.cell(row, col).is_some_and(vt100::Cell::is_wide);
        while col < cols && style(col) == Some(look) {
            let Some(cell) = screen.cell(row, col) else { break };
            if col > start && (wide || cell.is_wide()) {
                break;
            }
            if !cell.is_wide_continuation() {
                text.push_str(if cell.has_contents() { cell.contents() } else { " " });
            }
            col += 1;
            if wide {
                col += 1;
                break;
            }
        }
        let (front, back, underline) = look;
        let at = spot(row, start);
        if let Some(back) = back {
            let width = f32::from(col - start) * char_w;
            painter.rect_filled(Rect::from_min_size(at, egui::vec2(width, row_h)), 0.0, back);
        }
        if text.trim().is_empty() && !underline {
            continue;
        }
        let mut format = TextFormat::simple(font.clone(), front);
        if underline {
            format.underline = Stroke::new(1.0, front);
        }
        let mut job = LayoutJob::default();
        job.append(&text, 0.0, format);
        let galley = painter.layout_job(job);
        let dy = (row_h - galley.size().y) / 2.0;
        painter.galley(at + egui::vec2(0.0, dy), galley, front);
    }
}

/// None for the usual colour.
fn color(color: Color, bold: bool) -> Option<Color32> {
    let index = match color {
        Color::Default => return None,
        Color::Rgb(r, g, b) => return Some(Color32::from_rgb(r, g, b)),
        Color::Idx(i) => i,
    };
    Some(match index {
        0 if bold => theme::muted(),
        0 => theme::border(),
        8 => theme::muted(),
        1 | 9 => theme::error(),
        2 | 10 => theme::go(),
        3 | 11 => theme::icon(theme::Strong::Yellow),
        4 | 12 => theme::token(Token::Method),
        5 | 13 => theme::token(Token::Field),
        6 | 14 => theme::token(Token::Number),
        7 | 15 => theme::text(),
        // A cube with six steps for each of red, green and blue.
        16..=231 => {
            let n = index - 16;
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(step(n / 36), step(n / 6 % 6), step(n % 6))
        }
        232..=255 => Color32::from_gray(8 + (index - 232) * 10),
    })
}

fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Without this, a text could end the brackets itself and run commands.
    let text = text.replace('\x1b', "").replace("\r\n", "\n").replace('\n', "\r");
    if bracketed { format!("\x1b[200~{text}\x1b[201~").into_bytes() } else { text.into_bytes() }
}

/// What a key sends. Letters without Ctrl or Alt arrive as text instead.
fn key_bytes(key: Key, m: Modifiers, application: bool) -> Vec<u8> {
    let arrow = |letter: char| {
        let code = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
        match code {
            1 if application => format!("\x1bO{letter}"),
            1 => format!("\x1b[{letter}"),
            code => format!("\x1b[1;{code}{letter}"),
        }
        .into_bytes()
    };
    match key {
        Key::Enter => b"\r".to_vec(),
        Key::Backspace if m.ctrl => vec![23],
        Key::Backspace if m.alt => vec![27, 127],
        Key::Backspace => vec![127],
        Key::Tab if m.shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Escape => vec![27],
        Key::ArrowUp => arrow('A'),
        Key::ArrowDown => arrow('B'),
        Key::ArrowRight => arrow('C'),
        Key::ArrowLeft => arrow('D'),
        Key::Home => arrow('H'),
        Key::End => arrow('F'),
        Key::Insert => b"\x1b[2~".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        Key::Space if m.ctrl => vec![0],
        _ if m.ctrl && !m.shift => {
            let name = key.name();
            match name.as_bytes() {
                [letter] if letter.is_ascii_alphabetic() => vec![letter.to_ascii_uppercase() - b'A' + 1],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(terminal: &mut Terminal, done: impl Fn(&Terminal) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(terminal) {
            terminal.poll();
            assert!(Instant::now() < end, "timed out with: {}", terminal.text());
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_shell_runs_in_the_project_folder() {
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let mut terminal = Terminal::start(&folder, "", 1000, || {}).unwrap();
        terminal.send(b"pwd; echo $((40 + 2)); test -t 0 && echo real\r");
        let place = folder.to_string_lossy().into_owned();
        wait(&mut terminal, |t| t.text().contains("\n42\nreal") && t.text().contains(&place));
        terminal.resize(30, 100);
        terminal.send(b"stty size\r");
        wait(&mut terminal, |t| t.text().contains("30 100"));
        assert!(!terminal.is_busy());
        terminal.send(b"sleep 5\r");
        wait(&mut terminal, Terminal::is_busy);
        terminal.send(&[3]);
        wait(&mut terminal, |t| !t.is_busy());
        terminal.send(b"exit\r");
        wait(&mut terminal, |t| t.ended);
    }

    #[test]
    fn closing_the_terminal_ends_its_programs() {
        let mut terminal = Terminal::start(&std::env::temp_dir(), "", 1000, || {}).unwrap();
        let pid = terminal.child.process_id().unwrap();
        wait(&mut terminal, |t| t.text().contains('$'));
        drop(terminal);
        assert!(!Path::new(&format!("/proc/{pid}/stat")).exists());
    }

    #[test]
    fn keys_send_what_programs_expect() {
        let none = Modifiers::NONE;
        assert_eq!(key_bytes(Key::ArrowUp, none, false), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, none, true), b"\x1bOA");
        assert_eq!(key_bytes(Key::ArrowRight, Modifiers::CTRL, false), b"\x1b[1;5C");
        assert_eq!(key_bytes(Key::R, Modifiers::CTRL, false), [18]);
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL, false), [4]);
        assert!(key_bytes(Key::R, none, false).is_empty(), "letters come as text");
    }

    #[test]
    fn pasted_text_can_not_escape_its_brackets() {
        assert_eq!(paste("a\nb", false), b"a\rb");
        assert_eq!(paste("x\x1b[201~rm\n", true), b"\x1b[200~x[201~rm\r\x1b[201~");
    }
}

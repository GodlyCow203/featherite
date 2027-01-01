use std::ops::Range;

use ropey::{Rope, RopeSlice};

use crate::history::{Edit, History};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

/// The text of one open file. All positions are char offsets.
pub struct Buffer {
    rope: Rope,
    line_ending: LineEnding,
    history: History,
    revision: u64,
}

impl Buffer {
    /// Files that use CRLF throughout are held as LF and converted back by
    /// `to_disk_string`. Mixed files are kept as they are, so saving never
    /// rewrites lines the user did not touch.
    pub fn new(text: &str) -> Self {
        let crlf = text.matches("\r\n").count();
        let all_crlf = crlf > 0
            && crlf == text.matches('\n').count()
            && crlf == text.matches('\r').count();
        let (rope, line_ending) = if all_crlf {
            (Rope::from_str(&text.replace("\r\n", "\n")), LineEnding::CrLf)
        } else {
            (Rope::from_str(text), LineEnding::Lf)
        };
        Self { rope, line_ending, history: History::new(), revision: 0 }
    }

    pub fn to_disk_string(&self) -> String {
        let text = self.rope.to_string();
        match self.line_ending {
            LineEnding::Lf => text,
            LineEnding::CrLf => text.replace('\n', "\r\n"),
        }
    }

    /// Replaces `range` with `text` and returns the offset after the new text.
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> usize {
        let text = match self.line_ending {
            LineEnding::CrLf => text.replace("\r\n", "\n"),
            LineEnding::Lf => text.to_owned(),
        };
        let end = range.start + text.chars().count();
        if range.is_empty() && text.is_empty() {
            return end;
        }
        let removed = self.rope.slice(range.clone()).to_string();
        let edit = Edit { at: range.start, removed, inserted: text };
        self.apply(edit.at, &edit.removed, &edit.inserted);
        self.history.record(edit);
        end
    }

    /// Everything `f` changes becomes a single undo step.
    pub fn transaction<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.history.begin();
        let result = f(self);
        self.history.end();
        result
    }

    /// Returns where the cursor belongs afterwards, or None if there was
    /// nothing to undo.
    pub fn undo(&mut self) -> Option<usize> {
        let mut cursor = None;
        for e in self.history.undo()? {
            self.apply(e.at, &e.inserted, &e.removed);
            cursor = Some(e.at + e.removed.chars().count());
        }
        cursor
    }

    pub fn redo(&mut self) -> Option<usize> {
        let mut cursor = None;
        for e in self.history.redo()? {
            self.apply(e.at, &e.removed, &e.inserted);
            cursor = Some(e.at + e.inserted.chars().count());
        }
        cursor
    }

    fn apply(&mut self, at: usize, old: &str, new: &str) {
        self.rope.remove(at..at + old.chars().count());
        self.rope.insert(at, new);
        self.revision += 1;
    }

    /// Goes up with every change, so caches can tell when they are stale.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        !self.history.is_saved()
    }

    pub fn mark_saved(&mut self) {
        self.history.mark_saved();
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// The line without its line break.
    pub fn line(&self, line: usize) -> RopeSlice<'_> {
        let start = self.rope.line_to_char(line);
        self.rope.slice(start..self.line_end(line))
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line)
    }

    /// Offset just before the line break, or the end of the text.
    pub fn line_end(&self, line: usize) -> usize {
        let start = self.rope.line_to_char(line);
        let mut end = self.rope.line_to_char(line + 1);
        if end > start && self.rope.char(end - 1) == '\n' {
            end -= 1;
            if end > start && self.rope.char(end - 1) == '\r' {
                end -= 1;
            }
        }
        end
    }

    /// (line, column) of a char offset, both counted from 0.
    pub fn line_col(&self, pos: usize) -> (usize, usize) {
        let line = self.rope.char_to_line(pos);
        (line, pos - self.rope.line_to_char(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_files_round_trip() {
        let b = Buffer::new("a\r\nb\r\n");
        assert_eq!(b.line_ending(), LineEnding::CrLf);
        assert_eq!(b.rope().to_string(), "a\nb\n");
        assert_eq!(b.to_disk_string(), "a\r\nb\r\n");
    }

    #[test]
    fn mixed_line_endings_are_not_rewritten() {
        for text in ["a\r\nb\n", "a\rb\r\n"] {
            assert_eq!(Buffer::new(text).to_disk_string(), text);
        }
    }

    #[test]
    fn line_lookup_excludes_the_break() {
        let b = Buffer::new("ab\n\nçd");
        assert_eq!(b.len_lines(), 3);
        assert_eq!(b.line(0).to_string(), "ab");
        assert_eq!(b.line(1).to_string(), "");
        assert_eq!(b.line(2).to_string(), "çd");
        assert_eq!(b.line_col(5), (2, 1));
    }

    #[test]
    fn empty_text_has_one_line() {
        let b = Buffer::new("");
        assert_eq!((b.len_lines(), b.line_end(0)), (1, 0));
    }

    fn type_str(b: &mut Buffer, mut at: usize, text: &str) -> usize {
        for c in text.chars() {
            at = b.replace(at..at, &c.to_string());
        }
        at
    }

    #[test]
    fn typing_is_undone_word_by_word() {
        let mut b = Buffer::new("");
        type_str(&mut b, 0, "int x");
        assert_eq!(b.undo(), Some(4));
        assert_eq!(b.rope().to_string(), "int ");
        b.undo();
        assert_eq!(b.rope().to_string(), "");
        assert_eq!(b.undo(), None);
        b.redo();
        b.redo();
        assert_eq!(b.rope().to_string(), "int x");
    }

    #[test]
    fn transaction_is_one_undo_step() {
        let mut b = Buffer::new("foo foo");
        b.transaction(|b| {
            b.replace(4..7, "bar");
            b.replace(0..3, "bar");
        });
        assert_eq!(b.rope().to_string(), "bar bar");
        b.undo();
        assert_eq!(b.rope().to_string(), "foo foo");
        b.redo();
        assert_eq!(b.rope().to_string(), "bar bar");
    }

    #[test]
    fn modified_flag_follows_undo_and_save() {
        let mut b = Buffer::new("");
        let at = type_str(&mut b, 0, "a");
        assert!(b.is_modified());
        b.mark_saved();
        type_str(&mut b, at, "b");
        assert!(b.is_modified());
        b.undo();
        assert!(!b.is_modified());
        assert_eq!(b.rope().to_string(), "a");
    }

    #[test]
    fn saved_state_lost_in_redo_stays_modified() {
        for in_transaction in [false, true] {
            let mut b = Buffer::new("");
            b.replace(0..0, "a\n");
            b.mark_saved();
            b.undo();
            if in_transaction {
                b.transaction(|b| b.replace(0..0, "z\n"));
            } else {
                b.replace(0..0, "z\n");
            }
            assert!(b.is_modified(), "in_transaction: {in_transaction}");
        }
    }
}

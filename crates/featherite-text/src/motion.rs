//! Cursor movement. Every function takes and returns char offsets.

use unicode_segmentation::UnicodeSegmentation;

use crate::Buffer;

/// Moves over one user-visible character, which can be several chars long.
pub fn left(b: &Buffer, pos: usize) -> usize {
    let (line, col) = b.line_col(pos);
    if col == 0 {
        return if line == 0 { 0 } else { b.line_end(line - 1) };
    }
    let before = b.rope().slice(b.line_start(line)..pos).to_string();
    pos - before.graphemes(true).next_back().map_or(1, |g| g.chars().count())
}

pub fn right(b: &Buffer, pos: usize) -> usize {
    let (line, _) = b.line_col(pos);
    let end = b.line_end(line);
    if pos >= end {
        return if line + 1 < b.len_lines() { b.line_start(line + 1) } else { end };
    }
    let after = b.rope().slice(pos..end).to_string();
    pos + after.graphemes(true).next().map_or(1, |g| g.chars().count())
}

/// Moves `delta` lines. `goal` is the column to aim for, so that passing
/// through a short line does not lose the original column.
pub fn vertical(b: &Buffer, pos: usize, delta: isize, goal: usize) -> usize {
    let line = b.line_col(pos).0;
    let Some(target) = line.checked_add_signed(delta) else { return 0 };
    if target >= b.len_lines() {
        return b.len_chars();
    }
    (b.line_start(target) + goal).min(b.line_end(target))
}

/// First press goes to the first non-blank character, the next one to the
/// real start of the line.
pub fn line_home(b: &Buffer, pos: usize) -> usize {
    let (line, _) = b.line_col(pos);
    let indent = b.line(line).chars().take_while(|c| c.is_whitespace()).count();
    let text_start = b.line_start(line) + indent;
    if pos == text_start { b.line_start(line) } else { text_start }
}

pub fn line_end(b: &Buffer, pos: usize) -> usize {
    b.line_end(b.line_col(pos).0)
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Symbol,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if is_ident(c) {
        Class::Word
    } else {
        Class::Symbol
    }
}

pub fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

pub fn word_left(b: &Buffer, pos: usize) -> usize {
    let r = b.rope();
    let mut p = pos;
    while p > 0 && class(r.char(p - 1)) == Class::Space {
        p -= 1;
    }
    if p > 0 {
        let c = class(r.char(p - 1));
        while p > 0 && class(r.char(p - 1)) == c {
            p -= 1;
        }
    }
    p
}

pub fn word_right(b: &Buffer, pos: usize) -> usize {
    let r = b.rope();
    let len = r.len_chars();
    let mut p = pos;
    while p < len && class(r.char(p)) == Class::Space {
        p += 1;
    }
    if p < len {
        let c = class(r.char(p));
        while p < len && class(r.char(p)) == c {
            p += 1;
        }
    }
    p
}

/// The identifier touching `pos`, if there is one.
pub fn word_at(b: &Buffer, pos: usize) -> Option<std::ops::Range<usize>> {
    let r = b.rope();
    let (mut start, mut end) = (pos, pos);
    while start > 0 && is_ident(r.char(start - 1)) {
        start -= 1;
    }
    while end < r.len_chars() && is_ident(r.char(end)) {
        end += 1;
    }
    (start < end).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_and_right_keep_combined_characters_whole() {
        let b = Buffer::new("e\u{301}x\ny");
        assert_eq!(right(&b, 0), 2);
        assert_eq!(left(&b, 2), 0);
        assert_eq!(right(&b, 3), 4);
        assert_eq!(left(&b, 4), 3);
        assert_eq!((left(&b, 0), right(&b, 5)), (0, 5));
    }

    #[test]
    fn vertical_remembers_goal_column() {
        let b = Buffer::new("abcdef\nx\nabcdef");
        let short = vertical(&b, 5, 1, 5);
        assert_eq!(short, 8);
        assert_eq!(vertical(&b, short, 1, 5), 14);
        assert_eq!(vertical(&b, 2, -1, 2), 0);
        assert_eq!(vertical(&b, 14, 1, 5), 15);
    }

    #[test]
    fn home_toggles_between_indent_and_start() {
        let b = Buffer::new("    int x;");
        assert_eq!(line_home(&b, 8), 4);
        assert_eq!(line_home(&b, 4), 0);
        assert_eq!(line_home(&b, 0), 4);
    }

    #[test]
    fn words() {
        let b = Buffer::new("foo.bar  baz");
        assert_eq!(word_right(&b, 0), 3);
        assert_eq!(word_right(&b, 7), 12);
        assert_eq!(word_left(&b, 9), 4);
        assert_eq!(word_at(&b, 3), Some(0..3));
        assert_eq!(word_at(&b, 8), None);
    }
}

use ropey::{Rope, RopeSlice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

/// The text of one open file. All positions are char offsets.
pub struct Buffer {
    rope: Rope,
    line_ending: LineEnding,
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
        if all_crlf {
            Self { rope: Rope::from_str(&text.replace("\r\n", "\n")), line_ending: LineEnding::CrLf }
        } else {
            Self { rope: Rope::from_str(text), line_ending: LineEnding::Lf }
        }
    }

    pub fn to_disk_string(&self) -> String {
        let text = self.rope.to_string();
        match self.line_ending {
            LineEnding::Lf => text,
            LineEnding::CrLf => text.replace('\n', "\r\n"),
        }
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
}

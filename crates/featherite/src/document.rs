use std::{
    collections::HashSet,
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use eframe::egui::Rect;
use featherite_git::LineChange;
use featherite_java::{
    javadoc::Tidy,
    format,
    outline::{self, OutlineItem, OutlineKind},
    complete::{self, Item},
    syntax::{self, JavaParser, Span, SyntaxError, Token},
};
use featherite_text::{motion, Buffer};

use crate::{
    assistant_panel::Wish,
    inspection::{Finding, Fix, Kind},
    languages::{Analysis, Language},
    picture::Picture,
    preview::Preview,
    plugins::Schema,
};

/// An open file together with its selection and parsed syntax.
pub struct Document {
    pub path: PathBuf,
    pub buffer: Buffer,
    /// Where the selection started. Equal to `head` when nothing is selected.
    pub anchor: usize,
    pub head: usize,
    goal_col: Option<usize>,
    java: Option<Java>,
    /// For files in other languages.
    other: Option<Other>,
    /// Rules from a plugin, and the classes that they can name.
    rules: Option<(Schema, Option<Arc<HashSet<String>>>)>,
    pub pair_brackets: bool,
    pub pair_quotes: bool,
    pub auto_indent: bool,
    /// Where the cursor was last, and since when, for blinking.
    pub resting: (usize, f64),
    /// Spaces for one level.
    pub indent_width: usize,
    /// When the file was last written, as far as this window knows.
    disk: Option<SystemTime>,
    /// Another program wrote the file while it had unsaved changes here.
    pub conflict: bool,
    /// Newest revision seen by the automatic saving, and since when.
    settled: (u64, Instant),
    /// Set for classes of libraries, which can't be changed.
    pub library: Option<LibraryClass>,
    /// Shown instead of text.
    pub picture: Option<Picture>,
    /// What the shown text was made from, if it is not in the file like that.
    pub preview: Option<String>,
    /// Set when the cursor moved and the view has to follow it.
    pub reveal_cursor: bool,
    /// The cursor came from somewhere else, so its surroundings matter too.
    pub jumped: bool,
    /// Search matches to highlight, in order.
    matches: Vec<Range<usize>>,
    /// A place that was searched for, marked until the text changes.
    found: Option<(Range<usize>, u64)>,
    /// Where the cursor was last drawn, for placing popups.
    pub caret: Option<Rect>,
    /// The character that was just typed, until the app has seen it.
    pub typed: Option<char>,
    /// The run arrow next to a main method was clicked.
    pub wants_run: bool,
    /// The user asked to go to the declaration of the name at the cursor.
    pub wants_definition: bool,
    pub wants_usages: bool,
    pub wants_ai: Option<Wish>,
    pub wants_rename: bool,
    /// What the mouse is on, in chars, and where that is.
    pub pointed: Option<(Range<usize>, eframe::egui::Rect)>,
    brackets: Option<((usize, u64), Option<(usize, usize)>)>,
    /// Set by undo when the last step was a rename of the whole project.
    pub wants_rename_undone: bool,
    /// The version of the text right after such a rename.
    renamed: Option<u64>,
    findings: Vec<Finding>,
    /// What the quick checks found, and what the compiler said about which
    /// version of the text.
    quick: Vec<Finding>,
    compiled: (u64, Vec<Finding>),
    unused_imports: Vec<String>,
    /// Buffer revision that `findings` belongs to.
    checked: Option<u64>,
    /// Buffer revision that the engine was asked to check.
    pub asked_check: Option<u64>,
    base: Base,
    /// Lines that differ from the last commit, counted from 0.
    barbs: Vec<(usize, LineChange)>,
    barbs_revision: Option<u64>,
    /// Buffer revision that the Java engine knows about.
    pub synced: u64,
}

#[derive(Default)]
pub struct LibraryClass {
    /// Internal name of the top-level class.
    pub name: String,
    /// What the user should know about this text.
    pub note: String,
    /// The program for decompiling is missing and could be downloaded.
    pub can_install: bool,
    /// It was written by a program, so it is not what the author wrote.
    pub rewritten: bool,
    /// Where the comments are that are shown like a page. Without the text.
    pub comments: Tidy,
}

/// The committed version of the file.
#[derive(Default)]
enum Base {
    #[default]
    Unknown,
    Asked,
    Missing,
    Text(String),
}

fn written_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

struct Other {
    language: Language,
    analysis: Analysis,
    revision: Option<u64>,
}

struct Java {
    parser: JavaParser,
    /// What the tree was made from. Shares its memory with the buffer.
    text: ropey::Rope,
    tree: featherite_java::Tree,
    errors: Vec<SyntaxError>,
    revision: u64,
}

/// Comments that describe something look different, and so do their tags.
fn described(span: Span, text: &ropey::Rope, shown: &Range<usize>) -> Vec<Span> {
    let starts = |sign: &str| {
        let from = text.byte_to_char(span.range.start);
        text.chars_at(from).take(sign.len() + 1).collect::<String>().strip_prefix(sign).map(str::to_owned)
    };
    // `/**/` is empty, and `////` is a line.
    let is_doc = starts("/**").is_some_and(|next| next != "/") || starts("///").is_some_and(|next| next != "/");
    if span.token != Token::Comment || !is_doc {
        return vec![span];
    }
    // Only what can be seen, as some comments have hundreds of lines.
    let from = text.line_to_byte(text.byte_to_line(shown.start.max(span.range.start))).max(span.range.start);
    let to = shown.end.min(span.range.end).max(from);
    let (from, to) = (text.char_to_byte(text.byte_to_char(from)), text.char_to_byte(text.byte_to_char(to)));
    let part = text.byte_slice(from..to).to_string();
    let (mut out, mut done) = (Vec::new(), from);
    for (i, _) in part.match_indices('@') {
        let word = part[i + 1..].bytes().take_while(u8::is_ascii_alphabetic).count();
        let before = part[..i].chars().next_back();
        if word == 0 || !before.is_none_or(|c| c.is_whitespace() || c == '{' || c == '*') {
            continue;
        }
        let tag = from + i..from + i + 1 + word;
        out.push(Span { range: done..tag.start, token: Token::Doc });
        done = tag.end;
        out.push(Span { range: tag, token: Token::DocTag });
    }
    out.push(Span { range: done..to, token: Token::Doc });
    out.retain(|s| !s.range.is_empty());
    out
}

impl Document {
    /// Text that was made from something else, so it can't be saved.
    pub fn preview(path: &Path, preview: Preview) -> Self {
        let like = Self::new(PathBuf::from(&preview.like), Buffer::new(&preview.text));
        Self { path: path.to_owned(), preview: Some(preview.note), ..like }
    }

    /// Has no text, so the buffer stays empty.
    pub fn picture(path: &Path, picture: Picture) -> Self {
        Self { picture: Some(picture), ..Self::new(path.to_owned(), Buffer::new("")) }
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let disk = written_at(path);
        Ok(Self { disk, ..Self::new(path.to_owned(), Buffer::open(path)?) })
    }

    pub fn new(path: PathBuf, buffer: Buffer) -> Self {
        let java = path.extension().is_some_and(|e| e == "java").then(|| {
            let mut parser = JavaParser::default();
            let tree = parser.parse(buffer.rope());
            let errors = syntax::errors(&tree);
            Java { parser, tree, text: buffer.rope().clone(), errors, revision: buffer.revision() }
        });
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let other = Language::for_file(&name)
            .map(|language| Other { language, analysis: Analysis::default(), revision: None });
        Self {
            other,
            rules: None,
            path,
            buffer,
            anchor: 0,
            head: 0,
            goal_col: None,
            pair_brackets: true,
            pair_quotes: true,
            auto_indent: true,
            resting: (0, 0.0),
            indent_width: 4,
            disk: None,
            conflict: false,
            settled: (0, Instant::now()),
            library: None,
            picture: None,
            preview: None,
            java,
            reveal_cursor: false,
            jumped: false,
            matches: Vec::new(),
            found: None,
            caret: None,
            typed: None,
            wants_run: false,
            wants_definition: false,
            wants_usages: false,
            wants_ai: None,
            wants_rename: false,
            pointed: None,
            brackets: None,
            wants_rename_undone: false,
            renamed: None,
            findings: Vec::new(),
            quick: Vec::new(),
            compiled: (0, Vec::new()),
            unused_imports: Vec::new(),
            checked: None,
            asked_check: None,
            base: Base::default(),
            barbs: Vec::new(),
            barbs_revision: None,
            synced: 0,
        }
    }

    pub fn library_class(class: LibraryClass, text: &str) -> Self {
        let path = Self::library_path(&class.name);
        Self { library: Some(class), ..Self::new(path, Buffer::new(text)) }
    }

    /// Not a real place on disk, only a name that is different for every class.
    pub fn library_path(class: &str) -> PathBuf {
        PathBuf::from(format!("{class}.java"))
    }

    pub fn is_read_only(&self) -> bool {
        self.library.is_some() || self.picture.is_some() || self.preview.is_some()
    }

    pub fn set_rules(&mut self, schema: Option<Schema>, classes: Option<Arc<HashSet<String>>>) {
        self.rules = schema.map(|s| (s, classes));
        if let Some(other) = &mut self.other {
            other.revision = None;
        }
    }

    /// Keys and values that the rules allow at the cursor, and where the word
    /// starts that they replace.
    pub fn rule_suggestions(&self) -> Option<(usize, Vec<Item>)> {
        let (schema, _) = self.rules.as_ref()?;
        let (line, col) = self.buffer.line_col(self.head);
        let text: String = self.buffer.line(line).chars().take(col).collect();
        let item = |label: &str, insert: String, detail: &str| Item {
            label: label.to_owned(),
            params: String::new(),
            detail: detail.to_owned(),
            insert,
            caret_back: 0,
            kind: complete::Kind::Field,
            deprecated: false,
            import: None,
            also_import: Vec::new(),
            flags: 0,
            before: 0,
        };
        let start = self.buffer.line_start(line);
        if let Some((key, typed)) = text.split_once(": ") {
            let typed = typed.trim_start().to_lowercase();
            let key = schema.keys.iter().find(|k| k.name == key)?;
            let values = key.values.iter().filter(|v| v.to_lowercase().starts_with(&typed));
            let items = values.map(|v| item(v, v.clone(), "")).collect();
            return Some((self.head - typed.chars().count(), items));
        }
        if text.is_empty() || !text.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
            return None;
        }
        let whole = self.buffer.rope().to_string();
        let used = |name: &str| whole.lines().any(|l| l.starts_with(&format!("{name}:")));
        let keys = schema.keys.iter().filter(|k| k.name.starts_with(&text) && !used(&k.name));
        Some((start, keys.map(|k| item(&k.name, format!("{}: ", k.name), &k.about)).collect()))
    }

    pub fn title(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.buffer.save(&self.path)?;
        self.disk = written_at(&self.path);
        self.conflict = false;
        Ok(())
    }

    /// Cleans up before saving. The line with the cursor is left alone, as
    /// somebody may be typing there.
    pub fn tidy(&mut self, trim: bool, final_newline: bool) {
        // Spaces at the end of a line mean something in Markdown.
        let trim = trim && !self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if self.is_read_only() {
            return;
        }
        let (mut anchor, mut head) = (self.anchor, self.head);
        let busy = [self.buffer.line_col(anchor).0, self.buffer.line_col(head).0];
        self.buffer.transaction(|b| {
            for line in (0..b.len_lines()).rev().filter(|l| trim && !busy.contains(l)) {
                let end = b.line_end(line);
                let spaces = b.rope().slice(b.line_start(line)..end);
                let spaces = spaces.chars_at(spaces.len_chars()).reversed();
                let count = spaces.take_while(|c| matches!(c, ' ' | '\t')).count();
                if count > 0 {
                    b.replace(end - count..end, "");
                    for at in [&mut anchor, &mut head] {
                        *at -= if *at >= end { count } else { 0 };
                    }
                }
            }
            let end = b.len_chars();
            if final_newline && end > 0 && b.rope().char(end - 1) != '\n' {
                b.replace(end..end, "\n");
            }
        });
        (self.anchor, self.head) = (anchor, head);
    }

    pub fn changed_on_disk(&self) -> bool {
        !self.is_read_only() && written_at(&self.path) != self.disk
    }

    /// True once there are unsaved changes and nothing was typed for `pause`.
    pub fn has_settled(&mut self, pause: Duration) -> bool {
        let revision = self.buffer.revision();
        if self.settled.0 != revision {
            self.settled = (revision, Instant::now());
        }
        self.buffer.is_modified() && self.settled.1.elapsed() >= pause
    }

    /// Takes over what another program wrote. Can be undone.
    pub fn reload(&mut self) -> io::Result<()> {
        let new = Buffer::open(&self.path)?.rope().to_string();
        self.disk = written_at(&self.path);
        if self.buffer.rope() != new.as_str() {
            self.buffer.replace(0..self.buffer.len_chars(), &new);
            let end = self.buffer.len_chars();
            self.anchor = self.anchor.min(end);
            self.head = self.head.min(end);
        }
        self.buffer.mark_saved();
        Ok(())
    }

    pub fn refresh_syntax(&mut self) {
        let revision = self.buffer.revision();
        if let Some(other) = self.other.as_mut().filter(|o| o.revision != Some(revision)) {
            let text = self.buffer.rope().to_string();
            other.analysis = other.language.analyze(&text);
            // Rules make no sense for a file that can't be read at all.
            if let Some((schema, classes)) = self.rules.as_ref().filter(|_| other.analysis.errors.is_empty()) {
                let has = classes.as_ref().map(|all| move |name: &str| all.contains(name));
                let has = has.as_ref().map(|f| f as &dyn Fn(&str) -> bool);
                other.analysis.errors = schema.check(&text, has);
            }
            other.revision = Some(revision);
            let rope = self.buffer.rope();
            let at = |byte: usize| rope.byte_to_char(byte.min(rope.len_bytes()));
            let finding = |e: &SyntaxError| Finding::plain(Kind::Error, at(e.range.start)..at(e.range.end), e.message.clone());
            let findings = other.analysis.errors.iter().map(finding).collect();
            self.set_findings(revision, findings);
        }
        let Some(java) = &mut self.java else { return };
        if java.revision != self.buffer.revision() {
            java.tree = java.parser.parse_again(&java.tree, &java.text, self.buffer.rope());
            java.text = self.buffer.rope().clone();
            java.errors = syntax::errors(&java.tree);
            java.revision = self.buffer.revision();
        }
    }

    pub fn highlight(&self, bytes: Range<usize>) -> Vec<Span> {
        if let Some(java) = &self.java {
            let spans = syntax::highlight(&java.tree, bytes.clone());
            return spans.into_iter().flat_map(|s| described(s, &java.text, &bytes)).collect();
        }
        let spans = self.other.as_ref().map_or(&[][..], |o| &o.analysis.spans);
        let first = spans.partition_point(|s| s.range.end <= bytes.start);
        spans[first..].iter().take_while(|s| s.range.start < bytes.end).cloned().collect()
    }

    pub fn errors(&self) -> &[SyntaxError] {
        let other = self.other.as_ref().map_or(&[][..], |o| &o.analysis.errors);
        self.java.as_ref().map_or(other, |j| &j.errors)
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn selected_text(&self) -> String {
        self.buffer.rope().slice(self.selection()).to_string()
    }

    pub fn select(&mut self, anchor: usize, head: usize) {
        self.anchor = anchor;
        self.head = head;
        self.goal_col = None;
        self.reveal_cursor = true;
    }

    pub fn move_to(&mut self, pos: usize, extend: bool) {
        self.select(if extend { self.anchor } else { pos }, pos);
    }

    pub fn move_by(&mut self, motion: fn(&Buffer, usize) -> usize, extend: bool) {
        self.move_to(motion(&self.buffer, self.head), extend);
    }

    /// Plain left and right first collapse a selection to its edge.
    pub fn move_horizontal(&mut self, forward: bool, extend: bool) {
        let sel = self.selection();
        if !extend && !sel.is_empty() {
            self.move_to(if forward { sel.end } else { sel.start }, false);
        } else {
            self.move_by(if forward { motion::right } else { motion::left }, extend);
        }
    }

    pub fn move_vertical(&mut self, lines: isize, extend: bool) {
        let goal = self.goal_col.unwrap_or_else(|| self.buffer.line_col(self.head).1);
        self.move_to(motion::vertical(&self.buffer, self.head, lines, goal), extend);
        self.goal_col = Some(goal);
    }

    pub fn insert(&mut self, text: &str) {
        if self.is_read_only() {
            return;
        }
        let end = self.buffer.replace(self.selection(), text);
        self.move_to(end, false);
    }

    /// Typed text, as opposed to pasted text: brackets and quotes are paired.
    pub fn type_text(&mut self, text: &str) {
        if self.is_read_only() {
            return;
        }
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { return self.insert(text) };
        let pair = if matches!(c, '"' | '\'') { self.pair_quotes } else { self.pair_brackets };
        if !pair {
            return self.insert(text);
        }
        let sel = self.selection();
        let next = self.char_at(sel.end);

        if sel.is_empty() && next == Some(c) && matches!(c, ')' | ']' | '}' | '"' | '\'') {
            return self.move_to(sel.end + 1, false);
        }
        let close = match c {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            '"' | '\'' => c,
            _ => {
                if c == '}' {
                    self.dedent_before_brace();
                }
                return self.insert(text);
            }
        };
        if !sel.is_empty() {
            let inner = self.selected_text();
            self.buffer.replace(sel.clone(), &format!("{c}{inner}{close}"));
            return self.select(sel.start + 1, sel.end + 1);
        }
        let previous = sel.start.checked_sub(1).and_then(|p| self.char_at(p));
        let quote_in_word = c == close && previous.is_some_and(|p| motion::is_ident(p) || p == c);
        let room = next.is_none_or(|n| n.is_whitespace() || ")]};,".contains(n));
        if room && !quote_in_word {
            self.buffer.replace(sel.clone(), &format!("{c}{close}"));
            self.move_to(sel.start + 1, false);
        } else {
            self.insert(text);
        }
    }

    fn char_at(&self, pos: usize) -> Option<char> {
        self.buffer.rope().get_char(pos)
    }

    fn indent_of(&self, line: usize) -> String {
        self.buffer.line(line).chars().take_while(|c| matches!(c, ' ' | '\t')).collect()
    }

    /// A '}' typed on an otherwise blank line moves back one level.
    fn dedent_before_brace(&mut self) {
        let (line, col) = self.buffer.line_col(self.head);
        let start = self.buffer.line_start(line);
        let blank = self.buffer.line(line).chars().all(char::is_whitespace);
        if self.selection().is_empty() && blank && col >= self.indent_width {
            let from = start + col - self.indent_width;
            if self.buffer.rope().slice(from..start + col).chars().all(|c| c == ' ') {
                self.buffer.replace(from..start + col, "");
                self.move_to(from, false);
            }
        }
    }

    pub fn newline(&mut self) {
        if self.is_read_only() {
            return;
        }
        if !self.auto_indent {
            return self.insert("\n");
        }
        let sel = self.selection();
        let (line, col) = self.buffer.line_col(sel.start);
        let mut indent = self.indent_of(line);
        indent.truncate(col);
        let opens = sel.start > 0 && self.char_at(sel.start - 1) == Some('{');
        let closes = self.char_at(sel.end) == Some('}');
        let level = " ".repeat(self.indent_width);
        let inner = if opens { format!("\n{indent}{level}") } else { format!("\n{indent}") };
        let after = if opens && closes { format!("\n{indent}") } else { String::new() };
        self.buffer.replace(sel.clone(), &format!("{inner}{after}"));
        self.move_to(sel.start + inner.chars().count(), false);
    }

    pub fn delete(&mut self, motion: fn(&Buffer, usize) -> usize) {
        if self.is_read_only() {
            return;
        }
        let mut range = self.selection();
        if range.is_empty() {
            let other = motion(&self.buffer, self.head);
            range = other.min(self.head)..other.max(self.head);
        }
        self.buffer.replace(range.clone(), "");
        self.move_to(range.start, false);
    }

    pub fn backspace(&mut self) {
        if self.is_read_only() {
            return;
        }
        let pos = self.head;
        let empty_pair = self.selection().is_empty()
            && pos > 0
            && matches!(
                (self.char_at(pos - 1), self.char_at(pos)),
                (Some('('), Some(')'))
                    | (Some('['), Some(']'))
                    | (Some('{'), Some('}'))
                    | (Some('"'), Some('"'))
                    | (Some('\''), Some('\''))
            );
        if empty_pair {
            self.buffer.replace(pos - 1..pos + 1, "");
            self.move_to(pos - 1, false);
        } else {
            self.delete(motion::left);
        }
    }

    fn selected_lines(&self) -> std::ops::RangeInclusive<usize> {
        let sel = self.selection();
        let (first, _) = self.buffer.line_col(sel.start);
        let (mut last, col) = self.buffer.line_col(sel.end);
        if last > first && col == 0 {
            last -= 1;
        }
        first..=last
    }

    /// Replaces the start of each selected line and keeps the lines selected.
    fn edit_line_starts(&mut self, edit: impl Fn(&str) -> Option<(Range<usize>, String)>) {
        let lines = self.selected_lines();
        let (first, last) = (*lines.start(), *lines.end());
        let had_selection = !self.selection().is_empty();
        let from_end = self.buffer.line_end(last).saturating_sub(self.head);
        self.buffer.transaction(|b| {
            for line in first..=last {
                let text = b.line(line).to_string();
                if let Some((range, new)) = edit(&text) {
                    let start = b.line_start(line);
                    b.replace(start + range.start..start + range.end, &new);
                }
            }
        });
        let (start, end) = (self.buffer.line_start(first), self.buffer.line_end(last));
        if had_selection {
            self.select(start, end);
        } else {
            self.move_to(end.saturating_sub(from_end).max(start), false);
        }
    }

    pub fn indent(&mut self) {
        if self.is_read_only() {
            return;
        }
        if self.selection().is_empty() {
            let col = self.buffer.line_col(self.head).1;
            return self.insert(&" ".repeat(self.indent_width - col % self.indent_width));
        }
        let level = " ".repeat(self.indent_width);
        self.edit_line_starts(|l| (!l.trim().is_empty()).then(|| (0..0, level.clone())));
    }

    pub fn outdent(&mut self) {
        if self.is_read_only() {
            return;
        }
        let width = self.indent_width;
        self.edit_line_starts(|l| {
            let spaces = l.chars().take(width).take_while(|c| *c == ' ').count();
            let n = if l.starts_with('\t') { 1 } else { spaces };
            (n > 0).then(|| (0..n, String::new()))
        });
    }

    /// None where comments don't exist, such as in JSON.
    pub fn comment_marks(&self) -> Option<(&'static str, &'static str)> {
        if self.is_java() {
            return Some(("//", ""));
        }
        self.other.as_ref()?.language.comment_marks()
    }

    pub fn toggle_comment(&mut self) {
        let Some((open, close)) = self.comment_marks().filter(|_| !self.is_read_only()) else { return };
        let lines: Vec<String> = self.selected_lines().map(|l| self.buffer.line(l).to_string()).collect();
        let lines: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        let commented = lines.iter().all(|l| l.starts_with(open) && l.ends_with(close));
        // A comment inside of another one would end both too early.
        if !commented && !close.is_empty() && lines.iter().any(|l| l.contains("--")) {
            return;
        }
        self.edit_line_starts(move |l| {
            let code = l.trim();
            if code.is_empty() {
                return None;
            }
            let at = l.chars().take_while(|c| c.is_whitespace()).count();
            if close.is_empty() {
                // Only the sign changes, so the cursor stays where it is.
                let space = usize::from(code[open.len().min(code.len())..].starts_with(' '));
                return Some(match commented {
                    true => (at..at + open.len() + space, String::new()),
                    false => (at..at, format!("{open} ")),
                });
            }
            let new = if commented {
                let inside = code.strip_prefix(open).and_then(|c| c.strip_suffix(close))?;
                let inside = inside.strip_prefix(' ').unwrap_or(inside);
                inside.strip_suffix(' ').unwrap_or(inside).to_owned()
            } else {
                format!("{open} {code} {close}")
            };
            Some((at..at + code.chars().count(), new))
        });
    }

    /// Repeats the selection, or the whole line when nothing is selected.
    pub fn duplicate(&mut self) {
        if self.is_read_only() {
            return;
        }
        let sel = self.selection();
        if sel.is_empty() {
            let (line, col) = self.buffer.line_col(self.head);
            let text = format!("\n{}", self.buffer.line(line));
            let end = self.buffer.line_end(line);
            self.buffer.replace(end..end, &text);
            self.move_to(end + 1 + col, false);
        } else {
            let text = self.selected_text();
            let end = self.buffer.replace(sel.end..sel.end, &text);
            self.select(sel.end, end);
        }
    }

    /// Formats the selected lines, or the whole file. Returns whether
    /// anything changed.
    pub fn format(&mut self) -> bool {
        if self.is_read_only() || !self.is_java() {
            return false;
        }
        let old = self.buffer.rope().to_string();
        let new = match self.selection().is_empty() {
            true => format::format(&old),
            false => {
                let lines = self.selected_lines();
                format::format_lines(&old, *lines.start()..*lines.end() + 1)
            }
        };
        if new == old {
            return false;
        }
        // Only spaces change, so the cursor stays at the same letter.
        let place = |at: usize| {
            let letters = old.chars().take(at).filter(|c| !c.is_whitespace()).count();
            let mut left = letters;
            let found = new.chars().position(|c| {
                if left == 0 && !c.is_whitespace() {
                    return true;
                }
                left -= usize::from(left > 0 && !c.is_whitespace());
                false
            });
            found.unwrap_or_else(|| new.chars().count())
        };
        let (anchor, head) = (place(self.anchor), place(self.head));
        let same = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).count();
        let (old_length, new_length) = (old.chars().count(), new.chars().count());
        let most = old_length.min(new_length) - same;
        let end = old.chars().rev().zip(new.chars().rev()).take(most).take_while(|(a, b)| a == b).count();
        let text: String = new.chars().skip(same).take(new_length - end - same).collect();
        self.buffer.replace(same..old_length - end, &text);
        self.select(anchor, head);
        true
    }

    /// Returns how many were removed.
    pub fn remove_unused_imports(&mut self) -> usize {
        if self.is_read_only() {
            return 0;
        }
        let of_import = self.findings().iter().filter(|f| f.is_unused_import());
        let mut edits: Vec<(Range<usize>, String)> =
            of_import.filter_map(|f| f.fixes.first()).map(|f| (f.range.clone(), f.text.clone())).collect();
        edits.sort_by_key(|e| e.0.start);
        edits.dedup();
        if !edits.is_empty() {
            self.replace_ranges(&edits);
            self.renamed = None;
        }
        edits.len()
    }

    pub fn delete_lines(&mut self) {
        if self.is_read_only() {
            return;
        }
        let lines = self.selected_lines();
        let (first, last) = (*lines.start(), *lines.end());
        let column = self.buffer.line_col(self.head).1;
        let (start, end) = match last + 1 < self.buffer.len_lines() {
            true => (self.buffer.line_start(first), self.buffer.line_start(last + 1)),
            // The last line has no line break behind it, only before.
            false => (self.buffer.line_start(first).saturating_sub(1), self.buffer.len_chars()),
        };
        self.buffer.replace(start..end, "");
        let line = first.min(self.buffer.len_lines() - 1);
        self.move_to((self.buffer.line_start(line) + column).min(self.buffer.line_end(line)), false);
    }

    pub fn move_lines(&mut self, down: bool) {
        let lines = self.selected_lines();
        let (first, last) = (*lines.start(), *lines.end());
        let count = self.buffer.len_lines();
        // Behind the last line break is no real line.
        let real = count - usize::from(count > 1 && self.buffer.line(count - 1).len_chars() == 0);
        if self.is_read_only() || !down && first == 0 || down && last + 1 >= real || last >= real {
            return;
        }
        let other = if down { last + 1 } else { first - 1 };
        let text = |from: usize, to: usize| {
            self.buffer.rope().slice(self.buffer.line_start(from)..self.buffer.line_end(to)).to_string()
        };
        let (block, neighbour) = (text(first, last), text(other, other));
        let (from, to) = (first.min(other), last.max(other));
        let new = if down { format!("{neighbour}\n{block}") } else { format!("{block}\n{neighbour}") };
        let distance = neighbour.chars().count() + 1;
        let (anchor, head) = (self.anchor, self.head);
        self.buffer.replace(self.buffer.line_start(from)..self.buffer.line_end(to), &new);
        let moved = |at: usize| if down { at + distance } else { at - distance };
        self.select(moved(anchor), moved(head));
    }

    /// Goes to the next problem from the cursor, and around at the end.
    pub fn next_problem(&mut self, forward: bool) -> Option<String> {
        let head = self.head;
        let all = self.findings().iter();
        let after = |f: &&Finding| if forward { f.range.start > head } else { f.range.start < head };
        let found = match forward {
            true => all.clone().filter(after).min_by_key(|f| f.range.start).or(all.min_by_key(|f| f.range.start)),
            false => all.clone().filter(after).max_by_key(|f| f.range.start).or(all.max_by_key(|f| f.range.start)),
        };
        let (at, message) = found.map(|f| (f.range.start, f.message.clone()))?;
        self.jump_to(at);
        Some(message)
    }

    /// Ways to solve what is wrong at the cursor, or else in its line.
    pub fn fixes_here(&self) -> Vec<Fix> {
        let line = self.buffer.line_col(self.head).0;
        let (start, end) = (self.buffer.line_start(line), self.buffer.line_end(line));
        let fixes = |from: usize, to: usize| -> Vec<Fix> {
            let near = self.findings().iter().filter(|f| f.range.start <= to && f.range.end >= from);
            near.flat_map(|f| f.fixes.clone()).collect()
        };
        let here = fixes(self.head, self.head);
        if here.is_empty() { fixes(start, end) } else { here }
    }

    /// What a question to the AI is about: the selection, or else the method
    /// or class around the cursor, or else the whole file. In chars.
    pub fn subject(&self) -> Range<usize> {
        let selected = self.selection();
        if !selected.is_empty() {
            return selected;
        }
        let whole = 0..self.buffer.len_chars();
        let Some(java) = self.java.as_ref().filter(|j| j.revision == self.buffer.revision()) else { return whole };
        let at = self.buffer.rope().char_to_byte(self.head);
        let mut node = java.tree.root_node().descendant_for_byte_range(at, at);
        while let Some(n) = node {
            if n.kind().ends_with("_declaration") && !matches!(n.kind(), "package_declaration" | "import_declaration" | "local_variable_declaration") {
                let rope = self.buffer.rope();
                return rope.byte_to_char(n.start_byte())..rope.byte_to_char(n.end_byte());
            }
            node = n.parent();
        }
        whole
    }

    /// The names in this file, with how deep they are and a char offset.
    pub fn structure(&self) -> Vec<(String, OutlineKind, usize, usize)> {
        fn add(items: Vec<OutlineItem>, depth: usize, rope: &ropey::Rope, out: &mut Vec<(String, OutlineKind, usize, usize)>) {
            for item in items {
                out.push((item.text, item.kind, depth, rope.byte_to_char(item.at.min(rope.len_bytes()))));
                add(item.children, depth + 1, rope, out);
            }
        }
        let Some(java) = &self.java else { return Vec::new() };
        let mut out = Vec::new();
        add(outline::outline(&java.tree, &java.text.to_string()), 0, &java.text, &mut out);
        out
    }

    pub fn mark_found(&mut self, range: Range<usize>) {
        self.found = Some((range, self.buffer.revision()));
    }

    pub fn forget_found(&mut self) -> bool {
        self.found.take().is_some()
    }

    pub fn found(&self) -> Option<&Range<usize>> {
        let (range, revision) = self.found.as_ref()?;
        (*revision == self.buffer.revision()).then_some(range)
    }

    pub fn set_matches(&mut self, matches: Vec<Range<usize>>) {
        self.matches = matches;
    }

    pub fn matches(&self) -> &[Range<usize>] {
        &self.matches
    }

    /// Selects the next or previous match and wraps around at the ends.
    pub fn select_match(&mut self, forward: bool) {
        let sel = self.selection();
        let found = if forward {
            self.matches.iter().find(|m| m.start >= sel.end).or(self.matches.first())
        } else {
            self.matches.iter().rev().find(|m| m.end <= sel.start).or(self.matches.last())
        };
        if let Some(m) = found.cloned() {
            self.select(m.start, m.end);
            self.jumped = true;
        }
    }

    /// Replaces the selected match, or selects one if none is selected yet.
    pub fn replace_match(&mut self, text: &str) {
        if self.is_read_only() {
            return;
        }
        let sel = self.selection();
        if !self.matches.contains(&sel) {
            return self.select_match(true);
        }
        let old = sel.len() as isize;
        self.insert(text);
        let shift = text.chars().count() as isize - old;
        self.matches.retain(|m| *m != sel);
        for m in self.matches.iter_mut().filter(|m| m.start >= sel.end) {
            *m = m.start.saturating_add_signed(shift)..m.end.saturating_add_signed(shift);
        }
        self.select_match(true);
    }

    pub fn replace_all_matches(&mut self, text: &str) {
        if self.is_read_only() {
            return;
        }
        let matches = std::mem::take(&mut self.matches);
        self.buffer.transaction(|b| {
            for m in matches.iter().rev() {
                b.replace(m.clone(), text);
            }
        });
        self.move_to(self.head.min(self.buffer.len_chars()), false);
    }

    /// Char offset of a place, which is moved into the text if needed.
    pub fn position(&self, line: usize, col: usize) -> usize {
        let line = line.min(self.buffer.len_lines() - 1);
        (self.buffer.line_start(line) + col).min(self.buffer.line_end(line))
    }

    pub fn go_to(&mut self, line: usize, col: usize, len: usize) {
        let from = self.position(line, col);
        let end = self.buffer.line_end(self.buffer.line_col(from).0);
        self.select(from, (from + len).min(end));
        self.jumped = true;
    }

    /// Moves the cursor to a place that was not in view.
    pub fn jump_to(&mut self, pos: usize) {
        self.move_to(pos.min(self.buffer.len_chars()), false);
        self.jumped = true;
    }

    /// Names of the classes and the method around the cursor, outermost first.
    /// Methods come with brackets.
    pub fn place(&self) -> Vec<String> {
        let Some(java) = &self.java else { return Vec::new() };
        let rope = self.buffer.rope();
        let at = rope.char_to_byte(self.head);
        let mut node = java.tree.root_node().descendant_for_byte_range(at, at);
        let mut out = Vec::new();
        while let Some(n) = node {
            let brackets = match n.kind() {
                "class_declaration" | "interface_declaration" | "enum_declaration"
                | "record_declaration" | "annotation_type_declaration" => Some(""),
                "method_declaration" | "constructor_declaration" => Some("()"),
                _ => None,
            };
            if let (Some(brackets), Some(name)) = (brackets, n.child_by_field_name("name")) {
                let range = name.byte_range();
                // The tree can be one edit behind the text.
                if let Some(text) = rope.get_byte_slice(range) {
                    out.push(format!("{text}{brackets}"));
                }
            }
            node = n.parent();
        }
        out.reverse();
        out
    }

    /// True once for every time the committed version has to be looked up.
    pub fn needs_base(&mut self) -> bool {
        let needed = matches!(self.base, Base::Unknown) && !self.is_read_only();
        if needed {
            self.base = Base::Asked;
        }
        needed
    }

    /// Everything that is wrong or doubtful, the worst first. Empty while the
    /// file is being edited, as the positions would be off.
    pub fn findings(&self) -> &[Finding] {
        if self.is_checked() { &self.findings } else { &[] }
    }

    pub fn is_checked(&self) -> bool {
        self.checked == Some(self.buffer.revision())
    }

    /// What the Java compiler said about a version of the text.
    pub fn set_compiled(&mut self, revision: u64, found: Vec<Finding>) {
        self.compiled = (revision, found);
        if self.checked == Some(revision) {
            self.set_findings(revision, self.quick.clone());
        }
    }

    pub fn set_findings(&mut self, revision: u64, mut findings: Vec<Finding>) {
        self.quick.clone_from(&findings);
        if self.compiled.0 == revision {
            // The quick checks explain more, so they win in the same line.
            let line = |f: &Finding| self.buffer.line_col(f.range.start.min(self.buffer.len_chars())).0;
            let known: Vec<(usize, Kind)> = findings.iter().map(|f| (line(f), f.kind)).collect();
            let new = self.compiled.1.iter().filter(|f| !known.iter().any(|(l, k)| *l == line(f) && *k <= f.kind));
            findings.extend(new.cloned().collect::<Vec<_>>());
        }
        findings.sort_by_key(|f| (f.kind, f.range.start));
        // Kept while typing, so that they don't flicker until the next check.
        let of_import = findings.iter().filter(|f| f.is_unused_import());
        self.unused_imports = of_import
            .map(|f| self.buffer.line(self.buffer.line_col(f.range.start).0).to_string().trim().to_owned())
            .collect();
        self.findings = findings;
        self.checked = Some(revision);
    }

    /// Whether a line is an import that nothing needs.
    pub fn is_unused(&self, line: &str) -> bool {
        line.starts_with("import") && self.unused_imports.iter().any(|i| i == line.trim())
    }

    pub fn apply_fix(&mut self, fix: &Fix) {
        if self.is_checked() && !self.is_read_only() {
            let end = self.buffer.replace(fix.range.clone(), &fix.text);
            self.move_to(end, false);
        }
    }

    pub fn forget_base(&mut self) {
        self.base = Base::Unknown;
    }

    pub fn set_base(&mut self, text: Option<String>) {
        self.base = text.map_or(Base::Missing, |t| Base::Text(t.replace("\r\n", "\n")));
        self.barbs_revision = None;
    }

    /// Lines that differ from the last commit. Also follows unsaved edits.
    pub fn barbs(&mut self) -> &[(usize, LineChange)] {
        let revision = self.buffer.revision();
        if self.barbs_revision != Some(revision) {
            self.barbs_revision = Some(revision);
            self.barbs = match &self.base {
                Base::Text(base) => {
                    let text = self.buffer.rope().to_string().replace("\r\n", "\n");
                    featherite_git::line_changes(base, &text)
                }
                _ => Vec::new(),
            };
        }
        &self.barbs
    }

    /// Text for people instead of code.
    pub fn is_prose(&self) -> bool {
        !self.is_java() && self.other.as_ref().is_none_or(|o| o.language.is_prose())
    }

    pub fn is_java(&self) -> bool {
        self.java.is_some()
    }

    /// Replaces the word that starts at `start` with a suggestion and adds
    /// its import, as one undo step.
    pub fn accept(&mut self, start: usize, item: &Item) {
        if self.is_read_only() {
            return;
        }
        let head = self.head;
        // Some replace the value in front of the dot as well.
        let start = start.saturating_sub(item.before);
        let mut end = self.buffer.transaction(|b| {
            let end = b.replace(start..head, &item.insert);
            // One after the other, as each goes next to the one before.
            item.import.iter().chain(&item.also_import).fold(end, |end, class| {
                let text = b.rope().to_string();
                let Some((byte, line)) = complete::import_edit(&text, class) else { return end };
                let at = b.rope().byte_to_char(byte);
                end + b.replace(at..at, &line) - at
            })
        });
        end -= item.caret_back;
        self.move_to(end, false);
    }

    fn is_code(&self, at: usize, spans: &[Span]) -> bool {
        let byte = self.buffer.rope().char_to_byte(at);
        let before = spans.partition_point(|s| s.range.start <= byte);
        let token = spans[..before].last().filter(|s| s.range.contains(&byte)).map(|s| s.token);
        !matches!(token, Some(Token::String | Token::Comment | Token::Doc | Token::DocTag))
    }

    /// The bracket at the cursor and the one that belongs to it.
    pub fn matching_brackets(&mut self) -> Option<(usize, usize)> {
        // Further away, nobody sees it anyway.
        const REACH: usize = 20_000;
        let key = (self.head, self.buffer.revision());
        if let Some((_, known)) = self.brackets.as_ref().filter(|b| b.0 == key) {
            return *known;
        }
        let rope = self.buffer.rope();
        let (from, to) = (self.head.saturating_sub(REACH), (self.head + REACH).min(rope.len_chars()));
        let pair = |c: char| match c {
            '(' => Some((')', true)),
            '[' => Some((']', true)),
            '{' => Some(('}', true)),
            ')' => Some(('(', false)),
            ']' => Some(('[', false)),
            '}' => Some(('{', false)),
            _ => None,
        };
        let spots = [self.head.checked_sub(1), Some(self.head)];
        let found = spots.into_iter().flatten().find_map(|at| {
            let open = rope.get_char(at)?;
            let (close, forward) = pair(open)?;
            let spans = self.highlight(rope.char_to_byte(from)..rope.char_to_byte(to));
            if !self.is_code(at, &spans) {
                return None;
            }
            let mut depth = 0usize;
            let mut check = |(at, c): (usize, char)| {
                if (c == open || c == close) && self.is_code(at, &spans) {
                    depth = if c == open { depth + 1 } else { depth - 1 };
                    return (depth == 0).then_some(at);
                }
                None
            };
            let other = if forward {
                (at..to).zip(rope.chars_at(at)).find_map(&mut check)
            } else {
                (from..=at).rev().zip(rope.chars_at(at + 1).reversed()).find_map(&mut check)
            };
            other.map(|other| (at, other))
        });
        self.brackets = Some((key, found));
        found
    }

    /// The name at the cursor. None for keywords, texts and comments.
    pub fn name_at_cursor(&self) -> Option<String> {
        let word = motion::word_at(&self.buffer, self.head)?;
        let rope = self.buffer.rope();
        let name = rope.slice(word.clone()).to_string();
        let bytes = rope.char_to_byte(word.start)..rope.char_to_byte(word.end);
        let other = self.highlight(bytes).iter().any(|s| matches!(s.token, Token::Keyword | Token::String | Token::Comment));
        (!other && name.len() > 1 && !name.starts_with(|c: char| c.is_ascii_digit())).then_some(name)
    }

    /// Sorted ranges of a rename, as one step. The cursor stays at its text.
    pub fn replace_ranges(&mut self, edits: &[(Range<usize>, String)]) {
        let (mut anchor, mut head) = (self.anchor, self.head);
        self.buffer.transaction(|b| {
            for (range, text) in edits.iter().rev() {
                b.replace(range.clone(), text);
                let length = text.chars().count();
                for at in [&mut anchor, &mut head] {
                    if *at >= range.end {
                        *at = *at - range.len() + length;
                    } else if *at > range.start {
                        *at = range.start + length.min(*at - range.start);
                    }
                }
            }
        });
        (self.anchor, self.head) = (anchor, head);
        self.renamed = Some(self.buffer.revision());
    }

    pub fn undo(&mut self) {
        if self.renamed == Some(self.buffer.revision()) {
            self.wants_rename_undone = true;
            return;
        }
        if let Some(pos) = self.buffer.undo() {
            self.move_to(pos, false);
        }
    }

    pub fn redo(&mut self) {
        if let Some(pos) = self.buffer.redo() {
            self.move_to(pos, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the cursor.
    fn doc(text: &str) -> Document {
        let at = text.chars().position(|c| c == '|').unwrap();
        let mut d = Document::new("A.java".into(), Buffer::new(&text.replacen('|', "", 1)));
        d.move_to(at, false);
        d
    }

    fn show(d: &Document) -> String {
        let mut rope = d.buffer.rope().clone();
        rope.insert_char(d.head, '|');
        rope.to_string()
    }

    #[test]
    fn brackets_are_paired_and_typed_over() {
        let mut d = doc("f|");
        d.type_text("(");
        assert_eq!(show(&d), "f(|)");
        d.type_text(")");
        assert_eq!(show(&d), "f()|");
        let mut d = doc("(|)");
        d.backspace();
        assert_eq!(show(&d), "|");
        let mut d = doc("don|");
        d.type_text("'");
        assert_eq!(show(&d), "don'|");
    }

    #[test]
    fn enter_indents_inside_braces() {
        let mut d = doc("  void f() {|}");
        d.newline();
        assert_eq!(show(&d), "  void f() {\n      |\n  }");
        let mut d = doc("    |\n");
        d.type_text("}");
        assert_eq!(show(&d), "}|\n");
    }

    #[test]
    fn comment_toggles_both_ways() {
        let mut d = doc("  a();|\n\n  b();");
        d.select(0, d.buffer.len_chars());
        d.toggle_comment();
        assert_eq!(d.buffer.rope().to_string(), "  // a();\n\n  // b();");
        d.toggle_comment();
        assert_eq!(d.buffer.rope().to_string(), "  a();\n\n  b();");
        d.undo();
        assert_eq!(d.buffer.rope().to_string(), "  // a();\n\n  // b();");
    }

    #[test]
    fn every_file_type_has_its_own_comments() {
        for (file, text, commented) in [
            ("config.yml", "a:\n  b: ä", "# a:\n  # b: ä"),
            ("a.properties", "k=v", "# k=v"),
            ("a.toml", "k = 1", "# k = 1"),
            ("gradlew", "ls", "# ls"),
            ("build.gradle.kts", "val a = 1", "// val a = 1"),
            ("build.gradle", "a", "// a"),
            ("pom.xml", "<a>\n  <b/>", "<!-- <a> -->\n  <!-- <b/> -->"),
            ("README.md", "é text", "<!-- é text -->"),
            // These would break or have no comments.
            ("pom.xml", "<!-- x --> <a/>", "<!-- x --> <a/>"),
            ("a.json", "{}", "{}"),
            ("notes.txt", "note", "note"),
        ] {
            let mut d = Document::new(file.into(), Buffer::new(text));
            d.select(0, d.buffer.len_chars());
            d.toggle_comment();
            assert_eq!(d.buffer.rope().to_string(), commented, "{file}");
            d.select(0, d.buffer.len_chars());
            d.toggle_comment();
            assert_eq!(d.buffer.rope().to_string(), text, "{file} back");
        }
        let mut d = Document::new("a.yml".into(), Buffer::new("#a: 1"));
        d.toggle_comment();
        assert_eq!(d.buffer.rope().to_string(), "a: 1", "also without a space");
    }

    #[test]
    fn brackets_know_their_partner() {
        let pair = |text: &str| doc(text).matching_brackets();
        assert_eq!(pair("class A { void f|() { g(\")\"); } }"), Some((16, 17)));
        assert_eq!(pair("class A |{ String s = \"}\"; /* } */ }"), Some((8, 34)));
        assert_eq!(pair("class A { int[] a; }|"), Some((19, 8)));
        assert_eq!(pair("class A { |"), None);
        assert_eq!(pair("class| A { }"), None);
        assert_eq!(doc("class A { int nu|m; }").name_at_cursor().as_deref(), Some("num"));
        assert_eq!(doc("cla|ss A { }").name_at_cursor(), None);
    }

    #[test]
    fn files_are_tidied_around_the_cursor() {
        let mut d = doc("a  \n  b \t\nc |\n\nd ");
        d.tidy(true, true);
        assert_eq!(show(&d), "a\n  b\nc |\n\nd\n", "not in the line of the cursor");
        d.tidy(true, true);
        assert_eq!(show(&d), "a\n  b\nc |\n\nd\n");
        d.undo();
        assert_eq!(d.buffer.rope().to_string(), "a  \n  b \t\nc \n\nd ", "one step to undo");
        let mut d = Document::new("a.md".into(), Buffer::new("x  \ny"));
        d.tidy(true, false);
        assert_eq!(d.buffer.rope().to_string(), "x  \ny");
    }

    #[test]
    fn typing_helpers_can_be_turned_off() {
        let mut d = doc("  a|");
        (d.pair_quotes, d.auto_indent) = (false, false);
        d.type_text("\"");
        d.type_text("(");
        assert_eq!(show(&d), "  a\"(|)");
        d.newline();
        assert_eq!(show(&d), "  a\"(\n|)");
    }

    #[test]
    fn lines_move_and_disappear() {
        let mut d = doc("a\nb|b\nc\n");
        d.move_lines(false);
        assert_eq!(show(&d), "b|b\na\nc\n");
        d.move_lines(false);
        d.move_lines(true);
        d.move_lines(true);
        assert_eq!(show(&d), "a\nc\nb|b\n");
        d.move_lines(true);
        assert_eq!(show(&d), "a\nc\nb|b\n", "nothing is below");
        d.undo();
        assert_eq!(d.buffer.rope().to_string(), "a\nbb\nc\n");
        let mut d = doc("a\nbcd|\ne");
        d.delete_lines();
        assert_eq!(show(&d), "a\ne|");
        d.delete_lines();
        d.delete_lines();
        d.delete_lines();
        assert_eq!(show(&d), "|");
    }

    #[test]
    fn formatting_keeps_the_cursor_at_its_letter() {
        let mut d = doc("class A{\nvoid f( ){\nint  x=1;|\n}\n}\n");
        assert!(d.format());
        assert_eq!(show(&d), "class A {\n    void f() {\n        int x = 1;\n    |}\n}\n".replace(";\n    |}", ";\n    |}").as_str());
        assert!(!d.format(), "it is done");
        d.undo();
        assert!(d.buffer.rope().to_string().starts_with("class A{\nvoid"));
        let mut d = doc("class A{ void f( |{ }");
        assert!(!d.format(), "broken code stays as it is");
    }

    #[test]
    fn indent_and_outdent() {
        let mut d = doc("a|\nb");
        d.select(0, 3);
        d.indent();
        assert_eq!(d.buffer.rope().to_string(), "    a\n    b");
        d.outdent();
        assert_eq!(d.buffer.rope().to_string(), "a\nb");
        let mut d = doc("    ab|c");
        d.outdent();
        assert_eq!(show(&d), "ab|c");
    }

    #[test]
    fn indent_width_can_be_changed() {
        let mut d = doc("f() {|}");
        d.indent_width = 2;
        d.newline();
        assert_eq!(show(&d), "f() {\n  |\n}");
        d.type_text("x");
        d.indent();
        assert_eq!(show(&d), "f() {\n  x |\n}");
    }

    #[test]
    fn duplicate_keeps_the_column() {
        let mut d = doc("ab|c\nd");
        d.duplicate();
        assert_eq!(show(&d), "abc\nab|c\nd");
    }

    #[test]
    fn matches_wrap_around_and_can_be_replaced() {
        let mut d = doc("|a b a");
        d.set_matches(vec![0..1, 4..5]);
        d.select_match(true);
        d.select_match(true);
        assert_eq!(d.selection(), 4..5);
        d.select_match(true);
        assert_eq!(d.selection(), 0..1);
        d.replace_match("xyz");
        assert_eq!(d.buffer.rope().to_string(), "xyz b a");
        assert_eq!(d.selection(), 6..7);
    }

    #[test]
    fn replace_all_is_one_undo_step() {
        let mut d = doc("a b a|");
        d.set_matches(vec![0..1, 4..5]);
        d.replace_all_matches("");
        assert_eq!(d.buffer.rope().to_string(), " b ");
        d.undo();
        assert_eq!(d.buffer.rope().to_string(), "a b a");
    }

    #[test]
    fn descriptions_and_their_tags_have_own_colours() {
        let text = "/** Ö a@b.c\n * @param x {@link Y}\n */ class A { /* n */ } // o\n/**/";
        let d = doc(&format!("{text}|"));
        let of = |range: Range<usize>, token| -> Vec<&str> {
            d.highlight(range).into_iter().filter(|s| s.token == token).map(|s| &text[s.range]).collect()
        };
        assert_eq!(of(0..text.len(), Token::DocTag), ["@param", "@link"]);
        assert_eq!(of(0..text.len(), Token::Doc), ["/** Ö a@b.c\n * ", " x {", " Y}\n */"]);
        assert_eq!(of(0..text.len(), Token::Comment), ["/* n */", "// o", "/**/"]);
        // While only one line of it can be seen.
        let line = text.find(" * @").unwrap();
        assert_eq!(of(line..line + 20, Token::DocTag), ["@param", "@link"]);
    }

    #[test]
    fn the_compiler_only_adds_what_is_new() {
        let mut d = doc("class A {\n  a\n  b\n}|");
        let at = |kind, at: usize, text: &str| Finding::plain(kind, at..at + 1, text.into());
        let revision = d.buffer.revision();
        d.set_findings(revision, vec![at(Kind::Error, 12, "quick")]);
        d.set_compiled(revision, vec![at(Kind::Error, 12, "same line"), at(Kind::Error, 16, "new")]);
        let shown = |d: &Document| d.findings().iter().map(|f| f.message.clone()).collect::<Vec<_>>();
        assert_eq!(shown(&d), ["quick", "new"]);
        d.set_findings(revision, vec![]);
        assert_eq!(shown(&d), ["same line", "new"], "another quick check keeps them");
        d.insert("x");
        d.set_findings(d.buffer.revision(), vec![]);
        assert!(d.findings().is_empty(), "the text has changed");
    }

    #[test]
    fn questions_are_about_what_is_around_the_cursor() {
        let about = |text: &str| {
            let d = doc(text);
            d.buffer.rope().slice(d.subject()).to_string()
        };
        assert_eq!(about("class A { int x; void go() { int y| = 1; } }"), "void go() { int y = 1; }");
        assert_eq!(about("class A { int x|; void go() { } }"), "int x;");
        assert_eq!(about("import a.b|; class A { }"), "import a.b; class A { }");
        let mut d = doc("class A { int x; }|");
        d.select(10, 13);
        assert_eq!(d.subject(), 10..13);
    }

    #[test]
    fn library_classes_can_not_be_changed() {
        let class = LibraryClass { name: "a/B".into(), ..LibraryClass::default() };
        let mut d = Document::library_class(class, "class B { int x; }");
        d.select(0, 5);
        d.insert("x");
        d.type_text("(");
        d.newline();
        d.backspace();
        d.delete(motion::right);
        d.indent();
        d.outdent();
        d.toggle_comment();
        d.duplicate();
        d.set_matches(vec![0..5]);
        d.replace_match("y");
        d.replace_all_matches("y");
        assert_eq!(d.buffer.rope().to_string(), "class B { int x; }");
        assert!(!d.buffer.is_modified() && !d.needs_base());
    }

    #[test]
    fn place_names_the_class_and_method() {
        let d = doc("class A { class B { void go(int x) { x| = 1; } } }");
        assert_eq!(d.place(), ["A", "B", "go()"]);
        assert_eq!(doc("class A { int| x; }").place(), ["A"]);
        assert!(doc("| ").place().is_empty());
    }

    #[test]
    fn findings_belong_to_one_version_of_the_text() {
        let mut d = doc("// helo|");
        let fix = Fix { title: String::new(), range: 3..7, text: "hello".into() };
        let finding = |kind, at| Finding {
            fixes: vec![fix.clone()],
            ..Finding::plain(kind, at..at + 1, String::new())
        };
        assert!(!d.is_checked());
        d.set_findings(0, vec![finding(Kind::Typo, 3), finding(Kind::Error, 5)]);
        assert_eq!(d.findings()[0].kind, Kind::Error, "errors come first");
        d.apply_fix(&fix);
        assert_eq!(show(&d), "// hello|");
        assert!(d.findings().is_empty(), "positions are old now");
        d.apply_fix(&fix);
        assert_eq!(show(&d), "// hello|");
    }

    #[test]
    fn barbs_follow_unsaved_edits() {
        let mut d = doc("a\nb|\nc\n");
        assert!(d.barbs().is_empty(), "nothing is known yet");
        assert!(d.needs_base() && !d.needs_base());
        d.set_base(Some("a\r\nb\r\nc\r\n".into()));
        assert!(d.barbs().is_empty(), "line endings alone are no change");
        d.type_text("x");
        assert!(matches!(d.barbs(), [(1, LineChange::Modified)]));
        d.undo();
        assert!(d.barbs().is_empty());
    }

    #[test]
    fn a_template_can_need_several_imports() {
        let mut d = doc("package p;\n\nclass A { lo| }");
        let item = Item { insert: "Logger x;".into(), also_import: vec!["org.x.Logger".into(), "org.x.Factory".into()], ..complete_item() };
        d.accept(d.head - 2, &item);
        assert_eq!(d.buffer.rope().to_string(), "package p;\n\nimport org.x.Factory;\nimport org.x.Logger;\n\nclass A { Logger x; }");
        d.type_text("!");
        assert!(d.buffer.rope().to_string().contains("Logger x;!"), "the cursor is behind it");
    }

    fn complete_item() -> Item {
        Item {
            label: String::new(),
            params: String::new(),
            detail: String::new(),
            insert: String::new(),
            caret_back: 0,
            kind: complete::Kind::Template,
            deprecated: false,
            import: None,
            also_import: Vec::new(),
            flags: 0,
            before: 0,
        }
    }

    #[test]
    fn accepting_a_class_adds_its_import() {
        let mut d = doc("package p;\n\nclass A { Lis| }");
        let item = Item {
            label: "List".into(),
            params: String::new(),
            detail: String::new(),
            insert: "List".into(),
            caret_back: 0,
            kind: complete::Kind::Class,
            deprecated: false,
            import: Some("java.util.List".into()), also_import: Vec::new(),
            flags: 0,
            before: 0,
        };
        let start = d.head - 3;
        d.accept(start, &item);
        assert_eq!(show(&d), "package p;\n\nimport java.util.List;\n\nclass A { List| }");
        d.undo();
        assert_eq!(d.buffer.rope().to_string(), "package p;\n\nclass A { Lis }");
    }

    #[test]
    fn syntax_errors_follow_edits() {
        let mut d = doc("class A { int x = 1| }");
        assert_eq!(d.errors().len(), 1);
        d.type_text(";");
        d.refresh_syntax();
        assert!(d.errors().is_empty());
    }
}

//! Finds the comment that describes a declaration, and turns it into
//! Markdown.

use std::ops::Range;

use ropey::Rope;
use tree_sitter::Node;

use crate::syntax::JavaParser;

/// The raw comment in front of the declaration whose name is at byte `at`.
pub fn comment(text: &str, at: usize) -> Option<String> {
    let tree = JavaParser::default().parse(&Rope::from_str(text));
    let mut node = tree.root_node().descendant_for_byte_range(at, at)?;
    while !is_declaration(node) {
        node = node.parent()?;
    }
    let mut lines: Vec<&str> = Vec::new();
    let mut before = node.prev_sibling();
    while let Some(found) = before {
        let comment = text.get(found.byte_range())?;
        match found.kind() {
            "block_comment" if comment.starts_with("/**") && lines.is_empty() => return Some(comment.to_owned()),
            // Since Java 23, these hold Markdown.
            "line_comment" if comment.starts_with("///") => lines.push(comment),
            "line_comment" if lines.is_empty() => {}
            _ => break,
        }
        before = found.prev_sibling();
    }
    lines.reverse();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn is_declaration(node: Node) -> bool {
    node.kind().ends_with("_declaration") || node.kind() == "enum_constant"
}

/// The text in front of the tags, and every tag with its text. Without the
/// signs around the comment.
fn parts(comment: &str) -> (String, Vec<String>) {
    let is_markdown = comment.starts_with("///");
    let body = comment.strip_prefix("/**").map_or(comment, |c| c.strip_suffix("*/").unwrap_or(c));
    let lines = body.lines().map(|line| {
        let line = line.trim_start();
        let line = if is_markdown { line.trim_start_matches('/') } else { line.trim_start_matches('*') };
        line.strip_prefix(' ').unwrap_or(line).trim_end()
    });
    let (mut about, mut tags): (String, Vec<String>) = (String::new(), Vec::new());
    for line in lines {
        let text = line.trim_start();
        let is_tag = text.strip_prefix('@').is_some_and(|t| t.starts_with(|c: char| c.is_ascii_lowercase()));
        if is_tag {
            tags.push(text.to_owned());
        } else {
            let into = tags.last_mut().unwrap_or(&mut about);
            into.push('\n');
            into.push_str(line);
        }
    }
    (about, tags)
}

/// The comment as Markdown, without the signs around it.
pub fn markdown(comment: &str) -> String {
    let is_markdown = comment.starts_with("///");
    let (about, tags) = parts(comment);
    let convert = |text: &str| if is_markdown { inline_tags(text, "`") } else { html(&inline_tags(text, "`")) };
    let mut out = String::new();
    let of = |name: &str| {
        let start = format!("@{name}");
        let fits = move |t: &&String| t.split_whitespace().next() == Some(start.as_str());
        let after = move |t: &String| t[name.len() + 1..].trim().to_owned();
        tags.iter().filter(fits).map(after).collect::<Vec<_>>()
    };
    for text in of("deprecated") {
        out += &format!("**Deprecated.** {}\n\n", convert(&text).replace("\n\n", " "));
    }
    out += &convert(about.trim());
    let named = |tag: &str| -> Vec<String> {
        let rows = of(tag).into_iter().map(|text| {
            let (name, about) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
            format!("- `{name}` {}", convert(about.trim()).replace('\n', " "))
        });
        rows.map(|row| row.trim_end().to_owned()).collect()
    };
    for (title, rows) in [
        ("Parameters", named("param")),
        ("Returns", of("return").iter().map(|t| convert(t)).collect()),
        ("Throws", [named("throws"), named("exception")].concat()),
        ("Since", of("since").iter().map(|t| convert(t)).collect()),
    ] {
        if !rows.is_empty() {
            out += &format!("\n\n**{title}**\n\n{}", rows.join("\n"));
        }
    }
    out.trim().to_owned()
}

/// Columns of a comment that is laid out again, without its indentation.
const WIDTH: usize = 100;
/// Stands around links until they are laid out.
const LINK: char = '\u{1}';

/// What a part of a comment is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Such as `Returns:`.
    Label,
    Code,
    Link,
    Bold,
}

/// A file whose comments are easy to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tidy {
    pub text: String,
    /// The comments that were laid out again, in order.
    pub comments: Vec<Range<usize>>,
    /// Parts of them that look different, in order.
    pub looks: Vec<(Range<usize>, Look)>,
}

/// Makes the comments of a file easy to read: no HTML, lines of the same
/// length, and the texts of tags below each other. Only for looking at it.
pub fn tidy(source: &str) -> Tidy {
    let tree = JavaParser::default().parse(&Rope::from_str(source));
    let (mut out, mut done) = (Tidy::default(), 0);
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "block_comment" {
            let comment = &source[node.byte_range()];
            let line = source[..node.start_byte()].rfind('\n').map_or(0, |i| i + 1);
            let indent = &source[line..node.start_byte()];
            if comment.starts_with("/**") && comment.len() > 5 && indent.trim().is_empty() {
                let rows = laid_out(comment);
                if !rows.is_empty() {
                    out.text.push_str(&source[done..node.start_byte()]);
                    out.add(&rows, indent);
                    done = node.end_byte();
                }
            }
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    out.text.push_str(&source[done..]);
    out
}

impl Tidy {
    fn add(&mut self, rows: &[Row], indent: &str) {
        let start = self.text.len();
        for (i, row) in rows.iter().enumerate() {
            match i {
                0 => self.text.push_str("/** "),
                _ if row.text.is_empty() => self.text.push_str(&format!("\n{indent} *")),
                _ => self.text.push_str(&format!("\n{indent} * ")),
            }
            let at = self.text.len();
            self.text.push_str(&row.text);
            self.looks.extend(row.looks.iter().map(|(r, l)| (at + r.start..at + r.end, *l)));
        }
        self.text.push_str(" */");
        self.comments.push(start..self.text.len());
    }
}

/// A line of a comment.
#[derive(Clone, Default)]
struct Row {
    text: String,
    looks: Vec<(Range<usize>, Look)>,
}

impl Row {
    fn push(&mut self, c: char, look: Option<Look>) {
        let at = self.text.len();
        self.text.push(c);
        let Some(look) = look else { return };
        match self.looks.last_mut().filter(|l| l.1 == look && l.0.end == at) {
            Some(last) => last.0.end = self.text.len(),
            None => self.looks.push((at..self.text.len(), look)),
        }
    }

    /// The same row, further to the right.
    fn behind(mut self, label: &str, column: usize) -> Self {
        if self.text.is_empty() && label.is_empty() {
            return self;
        }
        let front = format!("{label:<column$}");
        for (r, _) in &mut self.looks {
            *r = r.start + front.len()..r.end + front.len();
        }
        if !label.is_empty() {
            self.looks.insert(0, (0..label.len(), Look::Label));
        }
        self.text.insert_str(0, &front);
        self
    }
}

fn label_of(tag: &str) -> String {
    let known = match tag {
        "param" => "Params",
        "return" | "returns" => "Returns",
        "throws" | "exception" => "Throws",
        "since" => "Since",
        "see" => "See also",
        "author" => "Author",
        "version" => "Version",
        "deprecated" => "Deprecated",
        "apiNote" => "API note",
        "implSpec" => "Implementation",
        "implNote" => "Note",
        "serial" | "serialData" | "serialField" => "Serialized",
        other => {
            let mut letters = other.chars();
            let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            return format!("{first}{}:", letters.as_str());
        }
    };
    format!("{known}:")
}

fn laid_out(comment: &str) -> Vec<Row> {
    let (about, tags) = parts(comment);
    let sign = LINK.to_string();
    let plain = |text: &str| html(&inline_tags(text.trim(), &sign)).replace("*/", "* /");
    let mut rows = wrapped(&plain(&about), 0);
    // What belongs together has one label.
    let mut all: Vec<(String, Vec<String>)> = Vec::new();
    for tag in &tags {
        let (name, rest) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let (name, rest) = (name.trim_start_matches('@'), rest.trim());
        let text = match name {
            "param" | "throws" | "exception" => {
                let (what, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let (what, text) = (escaped(what), plain(text));
                let sign = if name == "param" { "`" } else { &sign };
                let what = format!("{sign}{}{sign}", html(&what));
                if text.is_empty() { what } else { format!("{what} – {text}") }
            }
            // Names a declaration, like a link.
            "see" if !rest.starts_with(['<', '"']) => plain(&format!("{{@link {rest}}}")),
            _ => plain(rest),
        };
        let label = label_of(name);
        match all.iter_mut().find(|(l, _)| *l == label) {
            Some((_, texts)) => texts.push(text),
            None => all.push((label, vec![text])),
        }
    }
    let order = |label: &str| ["Params:", "Returns:", "Throws:"].iter().position(|l| *l == label).unwrap_or(3);
    all.sort_by_key(|(label, _)| order(label));
    let column = all.iter().map(|(label, _)| label.chars().count()).max().unwrap_or(0) + 2;
    for (label, texts) in all {
        for (i, text) in texts.iter().enumerate() {
            let mut lines = wrapped(text, column);
            if lines.is_empty() {
                lines.push(Row::default());
            }
            for (k, row) in lines.into_iter().enumerate() {
                rows.push(row.behind(if i == 0 && k == 0 { &label } else { "" }, column));
            }
        }
    }
    rows
}

/// Lines of Markdown without its signs. `used` columns are taken already.
fn wrapped(text: &str, used: usize) -> Vec<Row> {
    let width = WIDTH.saturating_sub(used).max(40);
    let (mut out, mut code) = (Vec::<Row>::new(), false);
    for line in text.lines() {
        if line.starts_with("```") {
            code = !code;
            continue;
        }
        let mut row = Row::default();
        if code {
            row.text.push_str("    ");
            line.chars().for_each(|c| row.push(c, Some(Look::Code)));
            out.push(row);
            continue;
        }
        let title = line.strip_prefix("### ");
        let item = line.strip_prefix("- ");
        if item.is_some() {
            row.text.push_str("•  ");
        }
        let mut look = title.map(|_| Look::Bold);
        // Words with the look of every letter.
        let mut words: Vec<Vec<(char, Option<Look>)>> = vec![Vec::new()];
        let mut rest = title.or(item).unwrap_or(line).chars().peekable();
        while let Some(c) = rest.next() {
            let mut switch = |to: Look| look = if look == Some(to) { title.map(|_| Look::Bold) } else { Some(to) };
            match c {
                '`' => switch(Look::Code),
                LINK => switch(Look::Link),
                '*' if rest.peek() == Some(&'*') => {
                    rest.next();
                    if title.is_none() {
                        switch(Look::Bold);
                    }
                }
                c if c.is_whitespace() => words.push(Vec::new()),
                c => words.last_mut().expect("never empty").push((c, look)),
            }
        }
        // Further lines of an item start below its text.
        let hang = if item.is_some() { "   " } else { "" };
        let mut last = None;
        for word in words.iter().filter(|w| !w.is_empty()) {
            let begun = !row.text.trim_matches([' ', '•']).is_empty();
            if begun && row.text.chars().count() + 1 + word.len() > width {
                out.push(std::mem::replace(&mut row, Row { text: hang.to_owned(), looks: Vec::new() }));
            } else if begun {
                // `List of x` in code is one piece.
                row.push(' ', word[0].1.filter(|l| last == Some(*l)));
            }
            word.iter().for_each(|(c, l)| row.push(*c, *l));
            last = word.last().and_then(|l| l.1);
        }
        // Never two empty lines.
        if !row.text.is_empty() || out.last().is_some_and(|l| !l.text.is_empty()) {
            out.push(row);
        }
    }
    while out.last().is_some_and(|l| l.text.is_empty()) {
        out.pop();
    }
    out
}

/// Replaces `{@code x}`, `{@link A#b text}` and the like.
/// `link` stands around links.
fn inline_tags(text: &str, link: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{@") {
        out.push_str(&rest[..start]);
        let inside = &rest[start + 2..];
        let mut depth = 1usize;
        let end = inside.char_indices().find_map(|(i, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        });
        let Some(end) = end else {
            out.push_str(&rest[start..]);
            return out;
        };
        let (tag, value) = inside[..end].split_once(char::is_whitespace).unwrap_or((&inside[..end], ""));
        let value = value.trim();
        match tag {
            // The HTML around it makes the block already.
            "code" if out.trim_end().ends_with("<pre>") => out += &escaped(value),
            "code" | "snippet" if value.contains('\n') => out += &format!("\n```\n{value}\n```\n"),
            // Signs that mean something in HTML must survive that step.
            "code" | "value" => out += &format!("`{}`", escaped(value)),
            "literal" => out += &escaped(value),
            "link" | "linkplain" => {
                // `Map#put(Object, Object) label`, where brackets can hold spaces.
                let brackets = value.find('(').and_then(|i| value[i..].find(')').map(|e| i + e + 1));
                let split = brackets.unwrap_or_else(|| value.find(char::is_whitespace).unwrap_or(value.len()));
                let (target, label) = value.split_at(split);
                let target = target.trim_start_matches('#').replace('#', ".");
                let short = match target.split_once('(') {
                    Some((name, _)) => format!("{}()", last_names(name)),
                    None => last_names(&target),
                };
                let label = label.trim();
                out += &format!("{link}{}{link}", if label.is_empty() { &short } else { label });
            }
            "return" => out += &format!("Returns {value}"),
            "inheritDoc" | "docRoot" | "summary" | "index" | "systemProperty" => out += value,
            _ => out += value,
        }
        rest = &inside[end + 1..];
    }
    out + rest
}

/// `org.bukkit.entity.Player.getName` as `Player.getName`.
fn last_names(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    let class = parts.iter().position(|p| p.starts_with(|c: char| c.is_uppercase())).unwrap_or(parts.len() - 1);
    parts[class..].join(".")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The HTML that comments use, as Markdown. Lines that belong together become
/// one, as the line breaks in a comment mean nothing.
fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut code = false;
    let mut rest = text;
    let space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    };
    let blank = |out: &mut String| {
        let length = out.trim_end().len();
        out.truncate(length);
        if !out.is_empty() {
            out.push_str("\n\n");
        }
    };
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("```") {
            if code {
                out.truncate(out.trim_end().len());
                out.push_str("\n```\n\n");
            } else {
                blank(&mut out);
                out.push_str("```\n");
            }
            code = !code;
            rest = rest[3..].trim_start_matches('\n');
            continue;
        }
        let name = rest.strip_prefix('<').map(|t| t.trim_start_matches('/'));
        let is_tag = name.is_some_and(|t| t.starts_with(|c: char| c.is_ascii_alphabetic()));
        if let Some(end) = rest.find('>').filter(|_| is_tag) {
            let tag = rest[1..end].trim_end_matches('/').trim().to_lowercase();
            let word = tag.split_whitespace().next().unwrap_or_default();
            rest = &rest[end + 1..];
            match word {
                "pre" if !code => {
                    blank(&mut out);
                    out.push_str("```\n");
                    code = true;
                    rest = rest.trim_start_matches('\n');
                }
                "/pre" if code => {
                    out.truncate(out.trim_end().len());
                    out.push_str("\n```\n\n");
                    code = false;
                }
                _ if code => {}
                "p" | "/p" | "br" | "div" | "/div" | "ul" | "/ul" | "ol" | "/ol" | "table" | "/table" | "tr" | "blockquote" => {
                    blank(&mut out);
                }
                "li" | "dt" => {
                    out.truncate(out.trim_end().len());
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str("- ");
                }
                "h1" | "h2" | "h3" | "h4" | "h5" => {
                    blank(&mut out);
                    out.push_str("### ");
                }
                "/h1" | "/h2" | "/h3" | "/h4" | "/h5" => blank(&mut out),
                "b" | "/b" | "strong" | "/strong" => out.push_str("**"),
                "code" | "/code" | "tt" | "/tt" => out.push('`'),
                "td" | "th" | "dd" => space(&mut out),
                _ => {}
            }
            continue;
        }
        if c == '&' {
            const SIGNS: [(&str, &str); 9] = [
                ("&lt;", "<"),
                ("&gt;", ">"),
                ("&amp;", "&"),
                ("&quot;", "\""),
                ("&nbsp;", " "),
                ("&#64;", "@"),
                ("&#123;", "{"),
                ("&#125;", "}"),
                ("&copy;", "©"),
            ];
            if let Some((sign, real)) = SIGNS.iter().find(|(s, _)| rest.starts_with(s)) {
                out.push_str(real);
                rest = &rest[sign.len()..];
                continue;
            }
        }
        if c.is_whitespace() && !code {
            space(&mut out);
        } else {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    if code {
        out.push_str("\n```");
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, name: &str) -> Option<String> {
        comment(text, text.find(name).unwrap()).map(|c| markdown(&c))
    }

    #[test]
    fn comments_of_libraries_are_laid_out_again() {
        let source = "class A {\n    /**\n     * Finds a <b>player</b> by {@code name} &amp; id.<p>Uses {@link java.util.Map#get(Object) the map}:\n     * <ul><li>one</li><li>two</li></ul>\n     * <pre>{@code\n     * a.find(\"x\");\n     * }</pre>\n     *\n     * @param name the name,\n     *             as it is written\n     * @param id   number\n     * @return the player, or {@code null}\n     * @see Map#get(Object)\n     */\n    void find(String name, int id) {}\n\n    /**\n     * Short.\n     */\n    int x; /** not in front */ int y; /* plain <p> */\n}\n";
        let expected = "class A {\n    /** Finds a player by name & id.\n     *\n     * Uses the map:\n     * •  one\n     * •  two\n     *\n     *     a.find(\"x\");\n     * Params:    name – the name, as it is written\n     *            id – number\n     * Returns:   the player, or null\n     * See also:  Map.get() */\n    void find(String name, int id) {}\n\n    /** Short. */\n    int x; /** not in front */ int y; /* plain <p> */\n}\n";
        let tidied = tidy(source);
        assert_eq!(tidied.text, expected, "\n{}", tidied.text);
        let of = |look: Look| -> Vec<&str> { tidied.looks.iter().filter(|l| l.1 == look).map(|l| &tidied.text[l.0.clone()]).collect() };
        assert_eq!(of(Look::Bold), ["player"]);
        assert_eq!(of(Look::Link), ["the map", "Map.get()"]);
        assert_eq!(of(Look::Code), ["name", "a.find(\"x\");", "name", "id", "null"]);
        assert_eq!(of(Look::Label), ["Params:", "Returns:", "See also:"]);
        let comments: Vec<&str> = tidied.comments.iter().map(|r| &tidied.text[r.clone()]).collect();
        assert!(comments.len() == 2 && comments[1] == "/** Short. */", "{comments:?}");
    }

    #[test]
    fn long_lines_are_broken_and_code_is_left_alone() {
        let source = format!("/** {} */\nclass A {{ String s = \"/** <p> */\"; }}\n", "word ".repeat(60));
        let tidied = tidy(&source).text;
        assert!(tidied.lines().all(|l| l.chars().count() <= WIDTH + 7), "{tidied}");
        assert!(tidied.ends_with("class A { String s = \"/** <p> */\"; }\n"));
        assert_eq!(tidied.matches("word").count(), 60);
        assert_eq!(tidy("class A { }").text, "class A { }");
        assert!(!tidy("/** a &#42;/ b *&#47; */ class A { }").text.contains("b */ */"));
    }

    #[test]
    fn every_kind_of_declaration_has_its_comment() {
        let text = "/** A. */\n@Deprecated\npublic class Aa {\n  /** B. */ private final int bb = 1;\n  /** C. */\n  void cc() {}\n  // no\n  void dd() {}\n  /** E. */ enum Ee { /** F. */ FF, GG }\n  /* not this */ int hh;\n  /// I is\n  /// *new*.\n  void ii() {}\n}";
        let found = |name| at(text, name);
        assert_eq!(found("Aa").as_deref(), Some("A."));
        assert_eq!(found("bb").as_deref(), Some("B."));
        assert_eq!(found("cc").as_deref(), Some("C."));
        assert_eq!(found("dd"), None);
        assert_eq!((found("Ee").as_deref(), found("FF").as_deref(), found("GG")), (Some("E."), Some("F."), None));
        assert_eq!(found("hh"), None);
        assert_eq!(found("ii").as_deref(), Some("I is\n*new*."));
    }

    #[test]
    fn comments_become_markdown() {
        let text = "/**\n * Gets the <b>name</b> of a\n * {@link org.bukkit.entity.Player#getName() player}.\n * <p>\n * See {@link java.util.Map#put(Object, Object)} &amp; {@code List<T>}:\n * <ul>\n *   <li>one\n *   <li>two</li>\n * </ul>\n *\n * @param id   the\n *             id\n * @return a {@literal <name>}\n * @throws IOException if not\n * @since 1.2\n */";
        assert_eq!(
            markdown(text),
            "Gets the **name** of a `player`.\n\nSee `Map.put()` & `List<T>`:\n- one\n- two\n\n**Parameters**\n\n- `id` the id\n\n**Returns**\n\na <name>\n\n**Throws**\n\n- `IOException` if not\n\n**Since**\n\n1.2"
        );
    }

    #[test]
    fn code_keeps_its_lines() {
        let text = "/**\n * Use:\n * <pre>{@code\n * if (a < b) {\n *     run();\n * }\n * }</pre>\n * Done.\n */";
        let out = markdown(text);
        assert!(out.contains("if (a < b) {\n    run();\n}"), "{out}");
        assert!(out.starts_with("Use:") && out.ends_with("Done."), "{out}");
    }

    #[test]
    fn strange_comments_end() {
        for text in ["/***/", "/** {@code x", "/** < & <a href='x", "/** @", "/** @param */", "/** é {@link} <pre> */", "///"] {
            markdown(text);
        }
        assert_eq!(markdown("/** @deprecated use {@link #b} */"), "**Deprecated.** use `b`");
    }
}

//! Explains code that Java can't read. The parser only knows where it got
//! lost, which is often far behind the mistake.

use std::ops::Range;

use tree_sitter::{Node, Tree};

use crate::{
    checks::{Fix, Problem, Related, Rule, Severity},
    source::text,
};

/// All syntax errors, in source order.
pub fn check(tree: &Tree, src: &str) -> Vec<Problem> {
    let root = tree.root_node();
    if !root.has_error() {
        return Vec::new();
    }
    let (mut broken, mut words) = (Vec::new(), Vec::new());
    collect(root, false, &mut broken, &mut words);
    // It swallows every bracket behind it, so nothing else can be trusted.
    if let Some(problem) = open_text(&words, src) {
        return vec![problem];
    }
    let brackets = brackets(&words, src);
    let mut out: Vec<Problem> = Vec::new();
    let add = |problem: Problem, out: &mut Vec<Problem>| {
        // One mistake can confuse the parser several times.
        if !out.iter().any(|p| p.range == problem.range) {
            out.push(problem);
        }
    };
    if let Some(problem) = brackets.as_ref().map(|b| b.problem(src)) {
        add(problem, &mut out);
    }
    for node in broken {
        if only_strange(node, src) {
            continue;
        }
        let follows = brackets.as_ref().is_some_and(|b| {
            let at = b.at();
            node.is_missing() && matches!(node.kind(), ")" | "}" | "]") || node.byte_range().contains(&at)
        });
        if follows {
            continue;
        }
        let mut problem = if node.is_missing() { missing(node, &words, src) } else { unexpected(node, &words, src) };
        if let Some(brackets) = &brackets {
            problem.details += &format!("\n\nThis may only be a result of the bracket in line {}.", line(src, brackets.at()));
        }
        add(problem, &mut out);
    }
    out.sort_by_key(|p| p.range.start);
    out
}

/// Fine in Java, but the parser does not know it: `(a) = 1`, and code in
/// front of `super(...)`.
fn only_strange(node: Node, src: &str) -> bool {
    let rest = &src[node.start_byte()..];
    let before = src[..node.start_byte()].trim_end();
    let constructor = |s: &str| ["super", "this"].iter().any(|w| s.trim_start().strip_prefix(w).is_some_and(|r| r.trim_start().starts_with('(')));
    if constructor(rest) || ["super", "this"].iter().any(|w| before.ends_with(w)) && rest.starts_with('(') {
        return true;
    }
    let inside = rest.trim_start_matches(['(', ' ']);
    let word = inside.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(inside.len());
    let after = inside[word..].trim_start_matches([')', ' ']);
    rest.starts_with('(') && word > 0 && inside[word..].trim_start().starts_with(')') && after.starts_with('=') && !after.starts_with("==")
}

fn line(src: &str, at: usize) -> usize {
    src[..at].matches('\n').count() + 1
}

/// Finds the broken parts, and every word and sign outside of comments.
fn collect<'t>(node: Node<'t>, inside: bool, broken: &mut Vec<Node<'t>>, words: &mut Vec<Node<'t>>) {
    let is_broken = node.is_missing() || node.is_error();
    if is_broken && !inside {
        broken.push(node);
    }
    if node.is_missing() || node.kind().ends_with("comment") {
        return;
    }
    if node.child_count() == 0 {
        if !node.byte_range().is_empty() {
            words.push(node);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, inside || is_broken, broken, words);
    }
}

enum Brackets {
    Open(usize, char),
    /// A closing one that nothing belongs to.
    Extra(usize, char),
    /// Opened with one kind, and closed with another.
    Mixed { open: (usize, char), close: (usize, char) },
}

fn partner(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

/// The first bracket without a partner.
fn brackets(words: &[Node], src: &str) -> Option<Brackets> {
    let indent = |at: usize| {
        let start = src[..at].rfind('\n').map_or(0, |i| i + 1);
        src[start..].chars().take_while(|c| matches!(c, ' ' | '\t')).count()
    };
    let starts_line = |at: usize| src[..at].rsplit('\n').next().unwrap_or("").trim().is_empty();
    let mut open: Vec<(usize, char)> = Vec::new();
    // A `}` further left than the line of its `{` belongs to something else.
    let mut doubtful = None;
    for word in words {
        let at = word.start_byte();
        let Some(sign) = Some(word.kind()).filter(|k| k.len() == 1).and_then(|k| k.chars().next()) else { continue };
        match sign {
            '(' | '[' | '{' => open.push((at, sign)),
            ')' | ']' | '}' => match open.pop() {
                None => return Some(Brackets::Extra(at, sign)),
                Some((from, kind)) if partner(kind) == sign => {
                    if sign == '}' && starts_line(at) && indent(at) < indent(from) {
                        doubtful = doubtful.or(Some(from));
                    }
                }
                // `foo(a;  }`: the inner one was forgotten.
                Some((from, kind)) if open.iter().any(|(_, k)| partner(*k) == sign) => return Some(Brackets::Open(from, kind)),
                Some(open) => return Some(Brackets::Mixed { open, close: (at, sign) }),
            },
            _ => {}
        }
    }
    let (at, kind) = open.pop()?;
    match doubtful.filter(|_| kind == '{') {
        Some(at) => Some(Brackets::Open(at, '{')),
        None => Some(Brackets::Open(at, kind)),
    }
}

impl Brackets {
    fn at(&self) -> usize {
        match self {
            Self::Open(at, _) | Self::Extra(at, _) | Self::Mixed { close: (at, _), .. } => *at,
        }
    }

    fn problem(&self, src: &str) -> Problem {
        let at = self.at();
        let error = |message: String| Problem::new(Rule::Syntax, at..at + 1, Severity::Error, message);
        match self {
            Self::Open(_, kind) => {
                let close = partner(*kind);
                let what = match kind {
                    '{' => "Everything after it counts as part of this block, so Java is lost until the end of the file.",
                    '(' => "Java reads everything after it as part of these brackets.",
                    _ => "Java reads everything after it as part of the index or array.",
                };
                error(format!("'{kind}' is never closed"))
                    .explained(format!("There is no `{close}` that belongs to this `{kind}`. {what}\n\nAdd the missing `{close}` where this part should end."))
            }
            Self::Extra(_, kind) => {
                let mut problem = error(format!("'{kind}' is one too many")).explained(format!(
                    "Everything that was opened before is closed already, so nothing belongs to this `{kind}`.\n\nRemove it, or look for a bracket above that was closed too early."
                ));
                problem.fixes.push(Fix { title: format!("Remove {kind}"), range: at..at + 1, text: String::new() });
                problem
            }
            Self::Mixed { open: (from, kind), close: (_, close) } => {
                let wanted = partner(*kind);
                let mut problem = error(format!("'{close}' found, but '{wanted}' was expected")).explained(format!(
                    "The bracket that is open here is the `{kind}` in line {}, and only `{wanted}` can close it.",
                    line(src, *from)
                ));
                problem.related = Some(Related { range: *from..*from + 1, note: "opened here".into() });
                problem.fixes.push(Fix { title: format!("Change to {wanted}"), range: at..at + 1, text: wanted.to_string() });
                problem
            }
        }
    }
}

/// The last word that ends at or before a place.
fn before<'t>(words: &[Node<'t>], at: usize) -> Option<Node<'t>> {
    words[..words.partition_point(|w| w.end_byte() <= at)].last().copied()
}

fn last_char(src: &str, range: Range<usize>) -> Range<usize> {
    let length = src[range.clone()].chars().next_back().map_or(0, char::len_utf8);
    range.end - length..range.end
}

/// The second half of a statement without the first.
fn lonely(word: &str, range: Range<usize>) -> Option<Problem> {
    let partner = match word {
        "else" => "if",
        "catch" | "finally" => "try",
        _ => return None,
    };
    let message = format!("'{word}' without '{partner}'");
    Some(Problem::new(Rule::Syntax, range, Severity::Error, message).explained(format!(
        "`{word}` has to come right after the block of `{partner}`. A `;` or another statement in between separates them."
    )))
}

fn missing(node: Node, words: &[Node], src: &str) -> Problem {
    let sign = node.kind();
    let Some(last) = before(words, node.start_byte()) else {
        return Problem::new(Rule::Syntax, node.byte_range(), Severity::Error, format!("'{sign}' is missing"));
    };
    let after = text(last, src);
    // The parser takes it for a name.
    if let Some(problem) = lonely(after, last.byte_range()).filter(|_| last.kind().ends_with("identifier")) {
        return problem;
    }
    let is_word = sign.chars().all(|c| c.is_alphabetic() || c == '_');
    let (message, details) = match sign {
        ";" => ("';' is missing".to_owned(), format!("Every statement in Java ends with `;`. Here it is missing after `{after}`.")),
        "identifier" | "type_identifier" => {
            ("A name is missing".to_owned(), format!("After `{after}`, Java expects the name of something, such as a variable, method or class."))
        }
        _ if is_word => (format!("'{}' is missing", sign.replace('_', " ")), format!("Java expects it after `{after}`.")),
        _ => (format!("'{sign}' is missing"), format!("Java expects `{sign}` after `{after}`.")),
    };
    // Right at the mistake, and wide enough to point at.
    let range = last_char(src, last.byte_range());
    let end = range.end;
    let mut problem = Problem::new(Rule::Syntax, range, Severity::Error, message).explained(details);
    if !is_word {
        problem.fixes.push(Fix { title: format!("Add {sign}"), range: end..end, text: sign.to_owned() });
    }
    problem
}

/// A `"` without a second one in its line.
fn open_text(words: &[Node], src: &str) -> Option<Problem> {
    let mut open: Option<usize> = None;
    let line_end = |at: usize| src[at..].find('\n').map_or(src.len(), |i| at + i);
    for word in words {
        // Parts that can't be read at all may start with one, too.
        let is_quote = word.kind() == "\"" || (word.is_error() && text(*word, src).starts_with('"'));
        if open.is_some_and(|at| word.start_byte() > line_end(at)) {
            break;
        }
        if is_quote {
            open = if open.is_some() { None } else { Some(word.start_byte()) };
        }
    }
    let at = open?;
    let details = "This text starts here, but there is no second `\"` in the line.\n\nAdd it where the text should end. A quote inside of a text is written as `\\\"`.";
    Some(Problem::new(Rule::Syntax, at..line_end(at), Severity::Error, "A text is not closed".into()).explained(details.into()))
}

fn unexpected(node: Node, words: &[Node], src: &str) -> Problem {
    let all = node.byte_range();
    let first = words.iter().find(|w| w.start_byte() >= all.start && w.end_byte() <= all.end);
    let range = first.map_or(all.clone(), |w| w.byte_range());
    let word = src[range.clone()].lines().next().unwrap_or_default();
    let error = |message: String| Problem::new(Rule::Syntax, range.clone(), Severity::Error, message);
    if let Some(problem) = lonely(word, range.clone()) {
        return problem;
    }
    let in_class = node.parent().is_some_and(|p| matches!(p.kind(), "class_body" | "interface_body" | "enum_body_declarations"));
    let hint = match in_class {
        true => "Directly inside of a class, there can only be fields, methods, constructors and other classes. Everything that does something belongs into a method.",
        false => "The mistake is often just before this place: a missing `;`, `,`, operator or bracket.",
    };
    if word.is_empty() {
        return error("This code can't be understood".into()).explained(hint.into());
    }
    error(format!("'{word}' is not expected here")).explained(format!("Java can't continue with `{word}` at this place. {hint}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{self, JavaParser};
    use ropey::Rope;

    fn found(src: &str) -> Vec<Problem> {
        check(&JavaParser::default().parse(&Rope::from_str(src)), src)
    }

    fn fixed(src: &str, problem: &Problem) -> String {
        let fix = &problem.fixes[0];
        let mut out = src.to_owned();
        out.replace_range(fix.range.clone(), &fix.text);
        out
    }

    #[test]
    fn a_missing_sign_is_added_right_behind_the_code() {
        let src = "class A {\n    int x = 1 // one\n\n    int y;\n}\n";
        let all = found(src);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].message, "';' is missing");
        assert_eq!(&src[all[0].range.clone()], "1");
        assert_eq!(fixed(src, &all[0]), src.replace("1 //", "1; //"));
        assert!(all[0].details.contains("after `1`"));
    }

    #[test]
    fn the_bracket_that_was_forgotten_is_named() {
        // The `}` of the class closes the method here.
        let src = "class A {\n    void f() {\n        g();\n\n    void g() {\n    }\n}\n";
        let all = found(src);
        let bracket = all.iter().find(|p| p.message == "'{' is never closed").expect("it is found");
        assert_eq!(line(src, bracket.range.start), 2, "{all:?}");

        let src = "class A {\n    void f() {\n        g(1;\n    }\n}\n";
        assert!(found(src).iter().any(|p| p.message == "'(' is never closed"), "{:?}", found(src));

        let src = "class A {\n    void f() {\n    }\n}\n}\n";
        let all = found(src);
        assert_eq!(all[0].message, "'}' is one too many", "{all:?}");
        assert!(found(&fixed(src, &all[0])).is_empty());

        let src = "class A {\n    int[] a = {1, 2];\n}\n";
        let all = found(src);
        let mixed = all.iter().find(|p| p.message.starts_with("']' found, but '}'")).unwrap_or_else(|| panic!("{all:?}"));
        assert_eq!(&src[mixed.related.clone().unwrap().range], "{");
        assert!(found(&fixed(src, mixed)).is_empty());
    }

    #[test]
    fn common_mistakes_are_explained() {
        for (body, message) in [
            ("void f() { String s = \"abc; }", "A text is not closed"),
            ("void f() { g(); else { } }", "'else' without 'if'"),
        ] {
            let all = found(&format!("class A {{\n    {body}\n}}\n"));
            assert!(all.iter().any(|p| p.message == message), "{body}: {all:?}");
        }
    }

    /// Cuts and doubles parts of a file everywhere, as happens while typing.
    #[test]
    fn whatever_is_broken_gets_an_explanation() {
        let src = "package p;\n\nclass Ä {\n    String s = \"ü\" + 'x';\n    int f(int[] a) {\n        if (a[0] > 1) { return f(a); } else { return 2; }\n    }\n}\n";
        let places: Vec<usize> = src.char_indices().map(|(i, _)| i).collect();
        for (n, &from) in places.iter().enumerate() {
            for &to in places.iter().skip(n + 1).take(12) {
                for broken in [format!("{}{}", &src[..from], &src[to..]), format!("{}{}", &src[..to], &src[from..])] {
                    let tree = JavaParser::default().parse(&Rope::from_str(&broken));
                    let all = check(&tree, &broken);
                    assert_eq!(all.is_empty(), syntax::errors(&tree).is_empty(), "{broken}");
                    for p in all {
                        let _ = (&broken[p.range.clone()], p.fixes.iter().map(|f| &broken[f.range.clone()]).count());
                        assert!(!p.message.is_empty());
                    }
                }
            }
        }
    }
}

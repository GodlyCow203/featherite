use std::ops::Range;

use ropey::Rope;
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Type,
    Method,
    Field,
    Constant,
    String,
    Number,
    Comment,
    /// A comment that describes a declaration.
    Doc,
    /// `@param` and the like in such a comment.
    DocTag,
    Annotation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Byte range in the source.
    pub range: Range<usize>,
    pub token: Token,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub range: Range<usize>,
    pub message: String,
}

pub struct JavaParser(Parser);

impl Default for JavaParser {
    fn default() -> Self {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .expect("bundled Java grammar matches the tree-sitter version");
        Self(parser)
    }
}

impl JavaParser {
    /// Reads straight from the rope, without copying the file into a string.
    pub fn parse(&mut self, rope: &Rope) -> Tree {
        self.parse_from(rope, None)
    }

    /// Only looks at what is different from `old`, which makes typing in
    /// large files fast.
    pub fn parse_again(&mut self, old: &Tree, before: &Rope, now: &Rope) -> Tree {
        let Some(edit) = difference(before, now) else { return old.clone() };
        let mut tree = old.clone();
        tree.edit(&edit);
        self.parse_from(now, Some(&tree))
    }

    fn parse_from(&mut self, rope: &Rope, old: Option<&Tree>) -> Tree {
        self.0
            .parse_with_options(
                &mut |byte, _| {
                    if byte >= rope.len_bytes() {
                        return &[][..];
                    }
                    let (chunk, start, _, _) = rope.chunk_at_byte(byte);
                    &chunk.as_bytes()[byte - start..]
                },
                old,
                None,
            )
            .expect("parser has a language and no cancellation")
    }
}

/// The part between the first and the last difference. None if both are the same.
fn difference(before: &Rope, now: &Rope) -> Option<InputEdit> {
    let shortest = before.len_bytes().min(now.len_bytes());
    let mut start = 0;
    while start < shortest {
        let (a, a_start, ..) = before.chunk_at_byte(start);
        let (b, b_start, ..) = now.chunk_at_byte(start);
        let (a, b) = (&a.as_bytes()[start - a_start..], &b.as_bytes()[start - b_start..]);
        let length = a.len().min(b.len());
        if a[..length] != b[..length] {
            start += a.iter().zip(b).take_while(|(a, b)| a == b).count();
            break;
        }
        start += length;
    }
    if start == before.len_bytes() && start == now.len_bytes() {
        return None;
    }
    let most = shortest - start;
    let mut same = 0;
    while same < most {
        let (a_end, b_end) = (before.len_bytes() - same, now.len_bytes() - same);
        let (a, a_start, ..) = before.chunk_at_byte(a_end - 1);
        let (b, b_start, ..) = now.chunk_at_byte(b_end - 1);
        let (a, b) = (&a.as_bytes()[..a_end - a_start], &b.as_bytes()[..b_end - b_start]);
        let length = a.len().min(b.len()).min(most - same);
        if a[a.len() - length..] != b[b.len() - length..] {
            same += a.iter().rev().zip(b.iter().rev()).take(length).take_while(|(a, b)| a == b).count();
            break;
        }
        same += length;
    }
    // Not in the middle of a letter.
    let start = before.char_to_byte(before.byte_to_char(start)).min(now.char_to_byte(now.byte_to_char(start)));
    let whole = |rope: &Rope, byte: usize| {
        let char = rope.byte_to_char(byte);
        if rope.char_to_byte(char) == byte { byte } else { rope.char_to_byte(char + 1) }
    };
    let (old_end, new_end) = (whole(before, before.len_bytes() - same), whole(now, now.len_bytes() - same));
    let point = |rope: &Rope, byte: usize| {
        let row = rope.byte_to_line(byte);
        Point { row, column: byte - rope.line_to_byte(row) }
    };
    Some(InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point(before, start),
        old_end_position: point(before, old_end),
        new_end_position: point(now, new_end),
    })
}

/// Coloured spans that overlap `range`, in source order.
pub fn highlight(tree: &Tree, range: Range<usize>) -> Vec<Span> {
    let mut out = Vec::new();
    visit(tree.root_node(), &range, &mut out);
    out
}

fn visit(node: Node, range: &Range<usize>, out: &mut Vec<Span>) {
    if node.end_byte() <= range.start || node.start_byte() >= range.end {
        return;
    }
    if let Some(token) = classify(node) {
        out.push(Span { range: node.byte_range(), token });
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit(child, range, out);
    }
}

fn classify(node: Node) -> Option<Token> {
    let kind = node.kind();
    Some(match kind {
        "line_comment" | "block_comment" => Token::Comment,
        "string_fragment" | "escape_sequence" | "character_literal" | "\"" | "\"\"\"" => {
            Token::String
        }
        "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal"
        | "binary_integer_literal" | "decimal_floating_point_literal"
        | "hex_floating_point_literal" => Token::Number,
        "marker_annotation" => Token::Annotation,
        "@" | "@interface" => Token::Annotation,
        "type_identifier" => Token::Type,
        "true" | "false" | "null_literal" | "this" | "super" | "void_type" | "boolean_type" => {
            Token::Keyword
        }
        "identifier" => return classify_identifier(node),
        _ if !node.is_named() && kind.starts_with(|c: char| c.is_ascii_lowercase()) => {
            Token::Keyword
        }
        _ => return None,
    })
}

fn classify_identifier(node: Node) -> Option<Token> {
    let parent = node.parent()?;
    let is = |field: &str| parent.child_by_field_name(field) == Some(node);
    match parent.kind() {
        "method_declaration" | "method_invocation" if is("name") => Some(Token::Method),
        "class_declaration" | "interface_declaration" | "enum_declaration"
        | "record_declaration" | "annotation_type_declaration" | "constructor_declaration"
        | "compact_constructor_declaration"
            if is("name") =>
        {
            Some(Token::Type)
        }
        "annotation" if is("name") => Some(Token::Annotation),
        "enum_constant" if is("name") => Some(Token::Constant),
        "field_access" if is("field") => Some(Token::Field),
        "variable_declarator"
            if is("name") && parent.parent().is_some_and(|p| p.kind() == "field_declaration") =>
        {
            Some(Token::Field)
        }
        _ => None,
    }
}

pub fn errors(tree: &Tree) -> Vec<SyntaxError> {
    let mut out = Vec::new();
    collect_errors(tree.root_node(), &mut out);
    out
}

fn collect_errors(node: Node, out: &mut Vec<SyntaxError>) {
    if !node.has_error() {
        return;
    }
    if node.is_missing() {
        let message = format!("'{}' expected", node.kind());
        out.push(SyntaxError { range: node.byte_range(), message });
    } else if node.is_error() {
        out.push(SyntaxError { range: node.byte_range(), message: "Unexpected code".into() });
    } else {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect_errors(child, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Changes random places, and compares with reading everything.
    #[test]
    fn annotations_and_their_declaration_look_the_same() {
        let found = tokens("@Retention(X) @interface A { int b() default 1; }");
        for word in ["@", "Retention", "@interface"] {
            assert!(found.contains(&(word.to_owned(), Token::Annotation)), "{word} in {found:?}");
        }
    }

    #[test]
    fn parsing_again_gives_the_same_as_parsing_everything() {
        let source = "package a;\n\n/** Dö. */\nclass A<T> {\n    int x = 1; // é\n    String s = \"a\\\"b\";\n    void f(int a) { if (a > 1) { g(x -> x + 1); } else return; }\n    enum E { A, B }\n}\n".repeat(8);
        let pieces = ["a", " ", "\n", "{", "}", "\"", "é", "/*", "*/", "int y = 2;", "(", ")", "//", ";", ""];
        let mut parser = JavaParser::default();
        let mut text = Rope::from_str(&source);
        let mut tree = parser.parse(&text);
        let mut random = 12345usize;
        let mut next = |most: usize| {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) % most.max(1)
        };
        for step in 0..600 {
            let before = text.clone();
            let at = next(text.len_chars());
            let end = (at + next(6)).min(text.len_chars());
            text.remove(at..end);
            text.insert(at, pieces[next(pieces.len())]);
            tree = parser.parse_again(&tree, &before, &text);
            // Broken code can be understood in several ways, so start afresh
            // from time to time instead of comparing every broken state.
            let whole = parser.parse(&text);
            if !whole.root_node().has_error() {
                assert_eq!(tree.root_node().to_sexp(), whole.root_node().to_sexp(), "step {step}");
            }
            assert_eq!(tree.root_node().end_byte(), whole.root_node().end_byte());
            if step % 7 == 6 {
                text = Rope::from_str(&source);
                tree = parser.parse(&text);
            }
        }
    }

    #[test]
    fn the_difference_is_as_small_as_possible() {
        let find = |a: &str, b: &str| {
            difference(&Rope::from_str(a), &Rope::from_str(b)).map(|e| (e.start_byte, e.old_end_byte, e.new_end_byte))
        };
        assert_eq!(find("abc", "abc"), None);
        assert_eq!(find("abc", "abxc"), Some((2, 2, 3)));
        assert_eq!(find("aaa", "aaaa"), Some((3, 3, 4)));
        assert_eq!(find("aé", "aè"), Some((1, 3, 3)), "both letters start with the same byte");
        assert_eq!(find("", "x"), Some((0, 0, 1)));
        let long = "x".repeat(50_000);
        assert_eq!(find(&format!("{long}a{long}"), &format!("{long}b{long}")), Some((50_000, 50_001, 50_001)));
    }

    fn tokens(src: &str) -> Vec<(String, Token)> {
        let tree = JavaParser::default().parse(&Rope::from_str(src));
        highlight(&tree, 0..src.len())
            .into_iter()
            .map(|s| (src[s.range].to_owned(), s.token))
            .collect()
    }

    #[test]
    fn highlights_a_class() {
        let t = tokens(
            "@Deprecated public class A { int n = 42; void go() { log(\"hi\"); } } // end",
        );
        for expected in [
            ("@Deprecated", Token::Annotation),
            ("public", Token::Keyword),
            ("class", Token::Keyword),
            ("A", Token::Type),
            ("int", Token::Keyword),
            ("n", Token::Field),
            ("42", Token::Number),
            ("void", Token::Keyword),
            ("go", Token::Method),
            ("log", Token::Method),
            ("hi", Token::String),
            ("// end", Token::Comment),
        ] {
            assert!(t.contains(&(expected.0.to_owned(), expected.1)), "{expected:?} in {t:?}");
        }
    }

    #[test]
    fn only_returns_spans_in_range() {
        let src = "class A {}\nclass B {}";
        let tree = JavaParser::default().parse(&Rope::from_str(src));
        let spans = highlight(&tree, 11..src.len());
        assert!(spans.iter().all(|s| s.range.end > 11));
        assert_eq!(spans.len(), 2);
    }

    #[test]
    fn reports_missing_semicolon() {
        let src = "class A { int x = 1 }";
        let tree = JavaParser::default().parse(&Rope::from_str(src));
        let errors = errors(&tree);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "';' expected");
    }

    #[test]
    fn valid_code_has_no_errors() {
        let src = "record P(int x) { P { if (x < 0) throw new Error(); } }";
        assert!(errors(&JavaParser::default().parse(&Rope::from_str(src))).is_empty());
    }

    #[test]
    fn parses_files_larger_than_one_rope_chunk() {
        let body = "  /* é */ int f() { return 1; }\n".repeat(5_000);
        let src = format!("class Big {{\n{body}}}");
        let tree = JavaParser::default().parse(&Rope::from_str(&src));
        assert!(!tree.root_node().has_error());
        assert_eq!(tree.root_node().end_byte(), src.len());
    }
}

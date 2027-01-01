use std::ops::Range;

use ropey::Rope;
use tree_sitter::{Node, Parser, Tree};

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
        self.0
            .parse_with_options(
                &mut |byte, _| {
                    if byte >= rope.len_bytes() {
                        return &[][..];
                    }
                    let (chunk, start, _, _) = rope.chunk_at_byte(byte);
                    &chunk.as_bytes()[byte - start..]
                },
                None,
                None,
            )
            .expect("parser has a language and no cancellation")
    }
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
        "@" => Token::Annotation,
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

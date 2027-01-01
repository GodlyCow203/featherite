//! Re-indents Java code and tidies its spacing. Only whitespace between
//! tokens changes. Line breaks stay where they are, except that braces and
//! words like `else` move up to the line they belong to.

use std::ops::Range;

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::syntax::JavaParser;

const STEP: usize = 4;
/// Extra indent of a continued line that had none.
const CONTINUED: usize = 8;

/// The whole file formatted, or unchanged if it has syntax errors.
pub fn format(src: &str) -> String {
    format_lines(src, 0..usize::MAX)
}

/// Like `format`, but only changes the given lines, counted from 0. Their
/// indent follows the lines before them.
pub fn format_lines(src: &str, lines: Range<usize>) -> String {
    let tree = JavaParser::default().parse(&Rope::from_str(src));
    if tree.root_node().has_error() {
        return src.to_owned();
    }
    let out = Formatter::new(src, &tree, lines).run();
    // A last line of defence: never hand out code that reads differently.
    if same_tokens(src, &tree, &out) { out } else { src.to_owned() }
}

fn same_tokens(src: &str, tree: &Tree, out: &str) -> bool {
    let after = JavaParser::default().parse(&Rope::from_str(out));
    if after.root_node().has_error() {
        return false;
    }
    let (before, now) = (leaves(tree.root_node()), leaves(after.root_node()));
    let comment_words = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    before.len() == now.len()
        && before.iter().zip(&now).all(|(a, b)| {
            let (x, y) = (&src[a.byte_range()], &out[b.byte_range()]);
            a.kind() == b.kind()
                && if is_comment(*a) { comment_words(x) == comment_words(y) } else { x == y }
        })
}

fn is_comment(node: Node) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
}

/// The tokens of a file. Strings and comments are one token each.
fn leaves(root: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.child_count() == 0 || node.kind() == "string_literal" || is_comment(node) {
            if !node.byte_range().is_empty() {
                out.push(node);
            }
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    out
}

/// Nodes with braces around a list of things that get one step more indent.
fn is_container(node: Node) -> bool {
    matches!(
        node.kind(),
        "block"
            | "constructor_body"
            | "class_body"
            | "interface_body"
            | "enum_body"
            | "annotation_type_body"
            | "switch_block"
            | "module_body"
            | "array_initializer"
            | "element_value_array_initializer"
    )
}

fn is_array(node: Node) -> bool {
    matches!(node.kind(), "array_initializer" | "element_value_array_initializer")
}

fn is_control(node: Node) -> bool {
    matches!(
        node.kind(),
        "if_statement" | "while_statement" | "for_statement" | "enhanced_for_statement" | "do_statement"
    )
}

/// Whether a container has a brace that belongs at the end of a line, as
/// opposed to a block that stands on its own.
fn has_header(container: Node) -> bool {
    !is_array(container)
        && !container.parent().is_some_and(|p| {
            container.kind() == "block"
                && (is_container(p)
                    || matches!(p.kind(), "switch_block_statement_group" | "labeled_statement" | "enum_body_declarations"))
        })
}

/// What goes between two tokens.
enum Gap {
    Nothing,
    Space,
    /// At most one space, if there was any.
    AsBefore,
}

struct Formatter<'a> {
    src: &'a str,
    lines: Range<usize>,
    tokens: Vec<Node<'a>>,
    out: String,
    /// New indent of the line each token ended up in.
    indent: Vec<usize>,
    newline: &'static str,
}

impl<'a> Formatter<'a> {
    fn new(src: &'a str, tree: &'a Tree, lines: Range<usize>) -> Self {
        let newline = if src.contains("\r\n") { "\r\n" } else { "\n" };
        let tokens = leaves(tree.root_node());
        Self { src, lines, tokens, out: String::with_capacity(src.len()), indent: Vec::new(), newline }
    }

    fn run(mut self) -> String {
        for i in 0..self.tokens.len() {
            let token = self.tokens[i];
            let gap_start = if i == 0 { 0 } else { self.tokens[i - 1].end_byte() };
            let gap = &self.src[gap_start..token.start_byte()];
            let breaks = gap.matches('\n').count();
            let row = token.start_position().row;
            let changes = self.lines.contains(&row);
            if !changes {
                self.out.push_str(gap);
                let indent = if i == 0 || breaks > 0 { self.old_indent(i) } else { self.indent[i - 1] };
                self.indent.push(indent);
                self.push_token(token, false);
                continue;
            }
            let joins = i > 0 && breaks > 0 && {
                let before = self.tokens[i - 1].end_position().row;
                self.lines.contains(&before) && self.joins(i)
            };
            if i == 0 || (breaks > 0 && !joins) {
                let indent = self.indent_of(i);
                if i > 0 {
                    for _ in 0..breaks.min(2) {
                        self.out.push_str(self.newline);
                    }
                }
                self.out.extend(std::iter::repeat_n(' ', indent));
                self.indent.push(indent);
            } else {
                self.push_gap(i, gap, joins);
                self.indent.push(self.indent[i - 1]);
            }
            self.push_token(token, true);
        }
        let end = self.tokens.last().map_or(0, |t| t.end_byte());
        let rest = &self.src[end..];
        let last_row = self.src.matches('\n').count();
        if self.lines.contains(&last_row) && !self.tokens.is_empty() {
            self.out.push_str(self.newline);
        } else {
            self.out.push_str(rest);
        }
        self.out
    }

    fn push_gap(&mut self, i: usize, gap: &str, joined: bool) {
        let (a, b) = (self.tokens[i - 1], self.tokens[i]);
        if b.kind() == "line_comment" && !gap.is_empty() {
            // Comments at the end of lines are often lined up.
            self.out.push_str(&gap.replace('\t', " "));
            return;
        }
        let space = match gap_between(a, b) {
            _ if joined => true,
            Gap::Nothing => false,
            Gap::Space => true,
            Gap::AsBefore => !gap.is_empty(),
        };
        if space {
            self.out.push(' ');
        }
    }

    fn push_token(&mut self, token: Node, changes: bool) {
        let text = &self.src[token.byte_range()];
        let starred = || text.lines().skip(1).all(|l| l.trim_start().starts_with('*'));
        if changes && token.kind() == "line_comment" {
            self.out.push_str(text.trim_end());
        } else if changes && token.kind() == "block_comment" && text.contains('\n') && starred() {
            // The stars of Javadoc move along with the first line.
            let line = self.out.rfind('\n').map_or(0, |n| n + 1);
            let column = self.out[line..].chars().count() + 1;
            for (i, l) in text.lines().enumerate() {
                if i > 0 {
                    self.out.push_str(self.newline);
                    self.out.extend(std::iter::repeat_n(' ', column));
                }
                self.out.push_str(if i > 0 { l.trim() } else { l.trim_end() });
            }
        } else {
            self.out.push_str(text);
        }
    }

    /// Width of the whitespace at the start of the line a token is in.
    fn old_indent(&self, i: usize) -> usize {
        let start = self.src[..self.tokens[i].start_byte()].rfind('\n').map_or(0, |n| n + 1);
        let mut width = 0;
        for c in self.src[start..].chars() {
            match c {
                ' ' => width += 1,
                '\t' => width += STEP - width % STEP,
                _ => break,
            }
        }
        width
    }

    /// Number of the first token inside a node.
    fn first(&self, node: Node) -> usize {
        self.tokens.partition_point(|t| t.start_byte() < node.start_byte())
    }

    /// Whether the token moves up to the line before it.
    fn joins(&self, i: usize) -> bool {
        let (before, token) = (self.tokens[i - 1], self.tokens[i]);
        let Some(parent) = token.parent() else { return false };
        if is_comment(before) {
            return false;
        }
        match token.kind() {
            "{" => is_container(parent) && has_header(parent),
            "else" | "catch" | "finally" => before.kind() == "}",
            "while" => before.kind() == "}" && parent.kind() == "do_statement",
            _ => false,
        }
    }

    /// Indent of the line that a container belongs to.
    fn base(&self, container: Node) -> usize {
        let owner = container.parent().filter(|_| has_header(container));
        let first = match owner {
            Some(p) if p.kind() == "object_creation_expression" => {
                let mut cursor = p.walk();
                let new = p.children(&mut cursor).find(|c| c.kind() == "new");
                self.first(new.unwrap_or(p))
            }
            Some(p) => self.first(p),
            None => self.first(container),
        };
        self.indent[first]
    }

    /// Indent for a token that starts a line.
    fn indent_of(&self, i: usize) -> usize {
        if is_comment(self.tokens[i]) {
            return self.comment_indent(i);
        }
        self.structural(i).unwrap_or_else(|| self.continued(i))
    }

    fn comment_indent(&self, i: usize) -> usize {
        let comment = self.tokens[i];
        let next = (i + 1..self.tokens.len()).find(|n| !is_comment(self.tokens[*n]));
        let Some(next) = next else { return 0 };
        let token = self.tokens[next];
        let Some(indent) = self.structural(next) else { return self.continued(i) };
        let parent = token.parent();
        if let Some(container) = parent.filter(|p| token.kind() == "}" && is_container(*p)) {
            let in_cases = container.kind() == "switch_block" && has_groups(container);
            return indent + if in_cases { 2 * STEP } else { STEP };
        }
        // `// falls through` belongs to the statements before the next case.
        let before_label = matches!(token.kind(), "case" | "default")
            && parent.is_some_and(|p| p.kind() == "switch_label")
            && comment.start_position().row < token.start_position().row;
        if before_label && self.old_indent(i) > self.old_indent(next) {
            return indent + STEP;
        }
        indent
    }

    /// The indent of tokens that start a statement, a member or a brace.
    /// None if the token only continues something.
    fn structural(&self, i: usize) -> Option<usize> {
        let token = self.tokens[i];
        let mut node = token;
        loop {
            let Some(parent) = node.parent() else { return Some(0) };
            let starts = self.first(node) == i;
            if parent.kind() == "program" {
                return (starts || self.follows_annotation(i, node)).then_some(0);
            }
            if is_container(parent) {
                if node == token && token.kind() == "}" {
                    return Some(self.base(parent));
                }
                if node == token && token.kind() == "{" {
                    if has_header(parent) {
                        return Some(self.base(parent));
                    }
                    node = parent;
                    continue;
                }
                let inside = self.base(parent) + STEP;
                return (starts || self.follows_annotation(i, node)).then_some(inside);
            }
            match parent.kind() {
                "enum_body_declarations" => {
                    let inside = self.base(parent.parent()?) + STEP;
                    return (starts || self.follows_annotation(i, node)).then_some(inside);
                }
                "switch_block_statement_group" => {
                    let label = self.base(parent.parent()?) + STEP;
                    if node.kind() == "switch_label" {
                        return starts.then_some(label);
                    }
                    let statement = node.is_named() && (starts || self.follows_annotation(i, node));
                    return statement.then_some(label + STEP);
                }
                "labeled_statement" if starts && parent.named_child(0) != Some(node) => {
                    return (node.is_named()).then(|| self.indent[self.first(parent)]);
                }
                "try_statement" | "try_with_resources_statement"
                    if starts && matches!(node.kind(), "catch_clause" | "finally_clause") =>
                {
                    return Some(self.indent[self.first(parent)]);
                }
                _ if is_control(parent) && starts => {
                    if matches!(token.kind(), "else" | "while") && node == token && self.first(parent) != i {
                        return Some(self.indent[self.first(parent)]);
                    }
                    if is_body(parent, node) {
                        return Some(self.indent[self.first(parent)] + STEP);
                    }
                }
                _ if is_control(parent) && is_body(parent, node) => return None,
                _ => {}
            }
            node = parent;
        }
    }

    /// Whether the token comes right after an annotation of a declaration.
    fn follows_annotation(&self, i: usize, declaration: Node) -> bool {
        let child_of_declaration = |token: Node<'a>| {
            let mut node = token;
            while let Some(parent) = node.parent() {
                if parent == declaration || (parent.kind() == "modifiers" && parent.parent() == Some(declaration)) {
                    return Some(node);
                }
                node = parent;
            }
            None
        };
        let before = (0..i).rev().find(|n| !is_comment(self.tokens[*n])).map(|n| self.tokens[n]);
        let (Some(before), Some(here)) =
            (before.and_then(child_of_declaration), child_of_declaration(self.tokens[i]))
        else {
            return false;
        };
        before != here && before.kind().ends_with("annotation") && self.first(here) == i
    }

    /// The indent of a line in the middle of a statement keeps its distance
    /// to the line where the statement starts.
    fn continued(&self, i: usize) -> usize {
        let token = self.tokens[i];
        let mut node = token;
        while let Some(parent) = node.parent() {
            let unit = is_container(parent)
                || matches!(
                    parent.kind(),
                    "program" | "switch_block_statement_group" | "enum_body_declarations"
                )
                || (is_control(parent) && is_body(parent, node));
            if unit && self.first(node) < i {
                break;
            }
            node = parent;
        }
        let first = self.first(node);
        if first >= i {
            return self.old_indent(i);
        }
        let (old, new) = (self.old_indent(first), self.indent[first]);
        match self.old_indent(i).checked_sub(old) {
            Some(0) | None if matches!(token.kind(), ")" | "]") => new,
            Some(0) | None => new + CONTINUED,
            Some(distance) => new + distance,
        }
    }
}

fn has_groups(switch: Node) -> bool {
    let mut cursor = switch.walk();
    let found = switch.children(&mut cursor).any(|c| c.kind() == "switch_block_statement_group");
    found
}

fn is_body(control: Node, node: Node) -> bool {
    ["body", "consequence", "alternative"]
        .iter()
        .any(|field| control.child_by_field_name(field) == Some(node))
}

/// The spacing between two tokens in the same line.
fn gap_between(a: Node, b: Node) -> Gap {
    use Gap::{AsBefore, Nothing, Space};
    let (Some(in_a), Some(in_b)) = (a.parent(), b.parent()) else { return AsBefore };
    let (ka, kb, pa, pb) = (a.kind(), b.kind(), in_a.kind(), in_b.kind());
    if is_comment(a) || is_comment(b) {
        return if kb == "line_comment" { Space } else { AsBefore };
    }
    match (ka, kb) {
        ("{", "}") => return if in_a == in_b { Nothing } else { AsBefore },
        ("{", _) if is_array(in_a) => return AsBefore,
        (_, "}") if is_array(in_b) => return AsBefore,
        ("{", ";") | ("}", ";") | (";", ";") => return AsBefore,
        (")", ";") if is_control(in_b) => return AsBefore,
        (_, ";" | "," | ")" | "]" | "." | "::" | "...") | ("(" | "[" | "." | "::" | "@", _) => return Nothing,
        ("," | ";" | "...", _) => return Space,
        _ => {}
    }
    // The angle brackets of generics, not the operators.
    let generic = |parent: &str| matches!(parent, "type_arguments" | "type_parameters");
    if (ka == "<" && generic(pa)) || (kb == ">" && generic(pb)) {
        return Nothing;
    }
    if kb == "<" && generic(pb) {
        let after_name = ka == "identifier" || ka == "type_identifier";
        return if after_name { Nothing } else { Space };
    }
    if ka == ">" && pa == "type_arguments" {
        let call = in_a.parent().is_some_and(|p| {
            matches!(p.kind(), "method_invocation" | "method_reference" | "explicit_constructor_invocation")
        });
        if call {
            return Nothing;
        }
    }
    match kb {
        "(" => {
            let of_call = matches!(
                pb,
                "argument_list" | "annotation_argument_list" | "record_pattern_body"
                    | "annotation_type_element_declaration"
            );
            let of_declaration = pb == "formal_parameters"
                && in_b.parent().is_some_and(|p| p.kind() != "lambda_expression");
            if of_call || of_declaration {
                return Nothing;
            }
        }
        "[" => {
            return if pa.ends_with("annotation") { Space } else { Nothing };
        }
        "{" if is_array(in_b) && ka == "]" => return AsBefore,
        ":" if matches!(pb, "switch_block_statement_group" | "labeled_statement") => return Nothing,
        "++" | "--" if pb == "update_expression" && in_b.child(0) != Some(b) => return Nothing,
        _ => {}
    }
    let prefix = pa == "unary_expression"
        || (pa == "update_expression" && matches!(ka, "++" | "--") && in_a.child(0) == Some(a));
    if prefix && matches!(ka, "+" | "-" | "!" | "~" | "++" | "--") {
        // `- -x` must not turn into `--x`.
        let clash = (ka.starts_with('-') && kb.starts_with('-')) || (ka.starts_with('+') && kb.starts_with('+'));
        return if clash { AsBefore } else { Nothing };
    }
    Space
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(src: &str, wanted: &str) {
        let out = format(src);
        assert_eq!(out, wanted, "\n--- got\n{out}\n--- wanted\n{wanted}");
        assert_eq!(format(&out), out, "formatting twice changes something");
        let ink = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert_eq!(ink(src), ink(&out));
    }

    fn kept(src: &str) {
        check(src, src);
    }

    /// A line of code inside a method.
    fn line(src: &str, wanted: &str) {
        let wrap = |s: &str| format!("class T {{\n    void f() {{\n        {s}\n    }}\n}}\n");
        check(&wrap(src), &wrap(wanted));
    }

    #[test]
    fn indents_by_nesting() {
        check(
            "package p;\nimport a.B;\n  class T {\n int a;\n\n\n\n\tvoid f() {\n  if (a) {\nb();\n  }\n  }\n}",
            "package p;\nimport a.B;\nclass T {\n    int a;\n\n    void f() {\n        if (a) {\n            b();\n        }\n    }\n}\n",
        );
    }

    #[test]
    fn braces_move_to_the_end_of_the_line() {
        check(
            "class T\n{\n    void f()\n    {\n        if (a)\n        {\n            b();\n        }\n        else\n        {\n            c();\n        }\n        try\n        {\n        }\n        catch (E e)\n        {\n        }\n        finally\n        {\n        }\n        do\n        {\n        }\n        while (a);\n    }\n}\n",
            "class T {\n    void f() {\n        if (a) {\n            b();\n        } else {\n            c();\n        }\n        try {\n        } catch (E e) {\n        } finally {\n        }\n        do {\n        } while (a);\n    }\n}\n",
        );
        // A comment in between keeps the brace where it is.
        kept("class T {\n    void f() // why\n    {\n        if (a) { // why\n            b();\n        } // done\n        else {\n            c();\n        }\n    }\n}\n");
    }

    #[test]
    fn spacing() {
        line("int  a=1,b = -2 ;", "int a = 1, b = -2;");
        line("a=b+c*-d-(e);", "a = b + c * -d - (e);");
        line("foo ( a,b ) . bar( ) ;", "foo(a, b).bar();");
        line("if(a&&!b){c();}", "if (a && !b) { c(); }");
        line("for(int i=0;i<n;i++){}", "for (int i = 0; i < n; i++) {}");
        line("for(;;){ }", "for (;;) {}");
        line("for(String s:list)go(s);", "for (String s : list) go(s);");
        line("Map < String,List<int [ ]> >m=new HashMap<>( );", "Map<String, List<int[]>> m = new HashMap<>();");
        line("int x=(int)y;", "int x = (int) y;");
        line("x=a?b:c;", "x = a ? b : c;");
        line("run(()->{go();});", "run(() -> { go(); });");
        line("run((a,b)->a+b);", "run((a, b) -> a + b);");
        line("list.forEach(T :: go);", "list.forEach(T::go);");
        line("Collections.<String>emptyList( );", "Collections.<String>emptyList();");
        line("return(a);", "return (a);");
        line("a [ 0 ]++;", "a[0]++;");
        line("x = a - -b + +c;", "x = a - -b + +c;");
        line("x = - -b;", "x = - -b;");
        line("x = a+ ++b;", "x = a + ++b;");
        line("int[] a = {1,2}, b = { 1, 2 };", "int[] a = {1, 2}, b = { 1, 2 };");
        line("synchronized(this){ }", "synchronized (this) {}");
        line("switch(a){case 1->b();default->c();}", "switch (a) { case 1 -> b(); default -> c(); }");
        line("if (a instanceof B  b&&b.c) { }", "if (a instanceof B b && b.c) {}");
        line("assert a:\"b\";", "assert a : \"b\";");
        line("try(A a=b;C c=d){ }catch(E|F e){ }", "try (A a = b; C c = d) {} catch (E | F e) {}");
        line("x >>= 1; y = a >>> 2;", "x >>= 1; y = a >>> 2;");
    }

    #[test]
    fn spacing_of_declarations() {
        check(
            "@A(x=1,y={1,2})public class T<A extends B&C>extends D<A>implements E,F{\n@Override public<X>void go(final int...a)throws G,H{ }\nT(){ super( ); }\nint[]a()[]{ return null; }\n}\nenum E{A(1),B{ }}\nrecord R(int a,List<?extends B>b){ }\n@interface M{int a()default 1;}\n",
            "@A(x = 1, y = {1, 2}) public class T<A extends B & C> extends D<A> implements E, F {\n    @Override public <X> void go(final int... a) throws G, H {}\n    T() { super(); }\n    int[] a()[] { return null; }\n}\nenum E { A(1), B {} }\nrecord R(int a, List<? extends B> b) {}\n@interface M { int a() default 1; }\n",
        );
    }

    #[test]
    fn annotations_and_modifiers_on_their_own_lines() {
        check(
            "@A\n  @B(1)\npublic class T {\n@C\n      @D\n  private int a;\n@E // why\n void f() {\n@F\nint b;\n}\n}\n",
            "@A\n@B(1)\npublic class T {\n    @C\n    @D\n    private int a;\n    @E // why\n    void f() {\n        @F\n        int b;\n    }\n}\n",
        );
    }

    #[test]
    fn continued_lines_keep_their_distance() {
        check(
            "class T {\n  void f(int a,\n         int b) {\n    x.stream()\n        .map(y -> {\n          return y;\n        })\n        .toList();\n    return a\n      && b;\n  }\n}\n",
            "class T {\n    void f(int a,\n           int b) {\n        x.stream()\n            .map(y -> {\n                return y;\n            })\n            .toList();\n        return a\n          && b;\n    }\n}\n",
        );
        // Without any indent there is no distance to keep.
        check(
            "class T {\nint a = foo(1,\n2\n);\n}\n",
            "class T {\n    int a = foo(1,\n            2\n    );\n}\n",
        );
    }

    #[test]
    fn statements_without_braces() {
        check(
            "class T {\nvoid f() {\nif (a)\nb();\nelse if (c)\nd();\nelse\ne();\nfor (;;)\nwhile (a)\nb();\nouter:\nfor (;;) {\nbreak outer;\n}\n}\n}\n",
            "class T {\n    void f() {\n        if (a)\n            b();\n        else if (c)\n            d();\n        else\n            e();\n        for (;;)\n            while (a)\n                b();\n        outer:\n        for (;;) {\n            break outer;\n        }\n    }\n}\n",
        );
    }

    #[test]
    fn switches() {
        check(
            "class T {\nvoid f() {\nswitch (a) {\n// first\ncase 1:\ncase 2:\nb();\n  // falls through\ncase 3: {\nc();\n}\ndefault:\nd();\n// last\n}\nint x = switch (a) {\ncase 1 -> 2;\ncase 2 -> {\nyield 3;\n}\n// other\ndefault -> 4;\n};\n}\n}\n",
            "class T {\n    void f() {\n        switch (a) {\n            // first\n            case 1:\n            case 2:\n                b();\n                // falls through\n            case 3: {\n                c();\n            }\n            default:\n                d();\n                // last\n        }\n        int x = switch (a) {\n            case 1 -> 2;\n            case 2 -> {\n                yield 3;\n            }\n            // other\n            default -> 4;\n        };\n    }\n}\n",
        );
    }

    #[test]
    fn nested_bodies_in_arguments() {
        check(
            "class T {\nvoid f() {\nrun(new Runnable() {\npublic void run() {\ngo();\n}\n}, () -> {\ngo();\n});\nint[][] a = {\n{1, 2},\n{3, 4},\n};\n{\nb();\n}\n}\nstatic {\nc();\n}\n}\nenum E {\nA,\nB {\nvoid x() {}\n};\nint n;\n}\n",
            "class T {\n    void f() {\n        run(new Runnable() {\n            public void run() {\n                go();\n            }\n        }, () -> {\n            go();\n        });\n        int[][] a = {\n            {1, 2},\n            {3, 4},\n        };\n        {\n            b();\n        }\n    }\n    static {\n        c();\n    }\n}\nenum E {\n    A,\n    B {\n        void x() {}\n    };\n    int n;\n}\n",
        );
    }

    #[test]
    fn comments_and_strings_keep_their_content() {
        check(
            "class T {\n  /**\n   * Doc   with  gaps.\n     */\n  int a;   // lined up\n  int bcd; // lined up\n  /* free\n       form */\n  String s = \"a  ,b( c )\";\n  // int  x=1;\n  void f(/* none */) { }\n}\n// end",
            "class T {\n    /**\n     * Doc   with  gaps.\n     */\n    int a;   // lined up\n    int bcd; // lined up\n    /* free\n       form */\n    String s = \"a  ,b( c )\";\n    // int  x=1;\n    void f(/* none */) {}\n}\n// end\n",
        );
        let block = "\"\"\"\n   one\n     two  \\\n  \\\"\"\" {x,y}\n   \"\"\"";
        check(
            &format!("class T {{\nString s={block}+1;\n}}\n"),
            &format!("class T {{\n    String s = {block} + 1;\n}}\n"),
        );
    }

    #[test]
    fn broken_files_stay_as_they_are() {
        for src in ["class T {  int a=1 }", "class T {\nvoid f( {\n}", "}", "class T { void f() { a.  } }"] {
            assert_eq!(format(src), src);
        }
        assert_eq!(format(""), "");
    }

    #[test]
    fn windows_line_ends_stay() {
        check("class T {\r\nint a; // x\r\n/**\r\n* doc\r\n*/\r\nint b;\r\n}\r\n", "class T {\r\n    int a; // x\r\n    /**\r\n     * doc\r\n     */\r\n    int b;\r\n}\r\n");
    }

    #[test]
    fn only_the_chosen_lines_change() {
        let src = "class T {\n  int a=1;\n  void f() {\n  b( );\n      c( );\n  }\n}\n";
        assert_eq!(
            format_lines(src, 3..5),
            "class T {\n  int a=1;\n  void f() {\n      b();\n      c();\n  }\n}\n"
        );
        assert_eq!(format_lines(src, 1..2), src.replace("  int a=1;", "    int a = 1;"));
        assert_eq!(format_lines(src, 0..0), src);
        assert_eq!(format_lines(src, 0..7), format(src));
        // The brace would have to leave the chosen lines.
        let src = "class T\n{\n}";
        assert_eq!(format_lines(src, 1..2), src);
    }

    #[test]
    fn blank_space_at_both_ends() {
        check("\n\n  class T {\n}\n\n\n", "class T {\n}\n");
        check("class T {\n}", "class T {\n}\n");
        check("// only\n", "// only\n");
    }
}

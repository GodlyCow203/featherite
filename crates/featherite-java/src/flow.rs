//! What can be said about code without knowing any types: code that is never
//! reached, methods that end without a value, and names that nobody uses.

use std::collections::HashMap;

use tree_sitter::Node;

use crate::{
    checks::{Fix, Problem, Related, Rule, Severity},
    infer::{is_class, Code},
    source::{children, text},
};

pub fn check(code: &Code) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut names: HashMap<&str, usize> = HashMap::new();
    let mut stack = vec![code.tree.root_node()];
    let mut nodes = Vec::new();
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "identifier" | "type_identifier") {
            *names.entry(text(node, code.src)).or_default() += 1;
        }
        nodes.push(node);
        stack.extend(children(node));
    }
    for node in nodes {
        if code.is_stopped() {
            return out;
        }
        match node.kind() {
            "block" | "constructor_body" | "switch_block_statement_group" => unreachable(node, code.src, &mut out),
            "method_declaration" => {
                missing_return(node, code.src, &mut out);
                unused_private(node, node, &names, code.src, &mut out);
                unused_parameters(node, code.src, &mut out);
            }
            "field_declaration" => {
                for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                    unused_private(node, d, &names, code.src, &mut out);
                }
            }
            "local_variable_declaration" => locals(node, code, &mut out),
            _ => {}
        }
    }
    out
}

/// Whether the code behind a statement can be reached. `Maybe` if that takes
/// more than looking at the statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ends {
    Yes,
    No,
    Maybe,
}

impl Ends {
    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Yes, _) | (_, Self::Yes) => Self::Yes,
            (Self::No, Self::No) => Self::No,
            _ => Self::Maybe,
        }
    }

    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::No, _) | (_, Self::No) => Self::No,
            (Self::Yes, Self::Yes) => Self::Yes,
            _ => Self::Maybe,
        }
    }
}

/// `true` and `false`, and None for everything else.
fn constant(node: Option<Node>) -> Option<bool> {
    let mut node = node?;
    while matches!(node.kind(), "parenthesized_expression" | "condition") {
        node = children(node).into_iter().find(|c| !c.kind().ends_with("comment"))?;
    }
    match node.kind() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Whether a condition could be a constant, such as `DEBUG` or `1 < 2`.
fn may_be_constant(node: Option<Node>, src: &str) -> bool {
    let Some(node) = node else { return false };
    if node.kind() == "identifier" {
        return text(node, src).starts_with(char::is_uppercase);
    }
    let calls = ["method_invocation", "object_creation_expression", "update_expression", "assignment_expression", "instanceof_expression", "array_access"];
    !calls.contains(&node.kind()) && children(node).into_iter().all(|c| may_be_constant(Some(c), src))
}

/// Whether something in `node` jumps out of the loop or switch around it.
fn has_break(node: Node, label: Option<&str>, src: &str) -> bool {
    fn look(node: Node, label: Option<&str>, src: &str, nested: bool) -> bool {
        match node.kind() {
            "break_statement" => {
                let to = children(node).into_iter().find(|c| c.kind() == "identifier").map(|n| text(n, src));
                return match to {
                    None => !nested,
                    Some(to) => label == Some(to),
                };
            }
            "lambda_expression" | "class_body" => return false,
            _ => {}
        }
        let inner = nested || is_loop(node) || matches!(node.kind(), "switch_expression" | "switch_statement");
        children(node).into_iter().any(|c| look(c, label, src, inner))
    }
    children(node).into_iter().any(|c| look(c, label, src, false))
}

fn is_loop(node: Node) -> bool {
    matches!(node.kind(), "while_statement" | "do_statement" | "for_statement" | "enhanced_for_statement")
}

fn statements(block: Node) -> Vec<Node> {
    let all = children(block).into_iter();
    all.filter(|c| !c.kind().ends_with("comment") && c.kind() != "switch_label").collect()
}

fn ends_block(block: Node, src: &str) -> Ends {
    statements(block).into_iter().fold(Ends::Yes, |so_far, s| so_far.and(ends(s, src)))
}

fn ends(node: Node, src: &str) -> Ends {
    let label = node.parent().filter(|p| p.kind() == "labeled_statement");
    let label = label.and_then(|p| children(p).into_iter().next()).map(|n| text(n, src));
    let field = |name: &str| node.child_by_field_name(name);
    let endless = |condition: Option<Node>, always: bool| {
        if has_break(node, label, src) {
            return Ends::Yes;
        }
        match constant(condition) {
            Some(true) => Ends::No,
            None if always => Ends::No,
            None if may_be_constant(condition, src) => Ends::Maybe,
            _ => Ends::Yes,
        }
    };
    match node.kind() {
        "return_statement" | "throw_statement" | "break_statement" | "continue_statement" | "yield_statement" => Ends::No,
        "block" | "constructor_body" => ends_block(node, src),
        "if_statement" => match (field("consequence"), field("alternative")) {
            (Some(a), Some(b)) => ends(a, src).or(ends(b, src)),
            _ => Ends::Yes,
        },
        "while_statement" => endless(field("condition"), false),
        "for_statement" => endless(field("condition"), field("condition").is_none()),
        "do_statement" => {
            let body = field("body").map_or(Ends::Maybe, |b| ends(b, src));
            if has_break(node, label, src) {
                Ends::Yes
            } else if constant(field("condition")) == Some(true) {
                Ends::No
            } else if body == Ends::No && !mentions_kind(node, "continue_statement") {
                Ends::No
            } else if may_be_constant(field("condition"), src) {
                Ends::Maybe
            } else {
                Ends::Yes
            }
        }
        "labeled_statement" => children(node).into_iter().last().map_or(Ends::Maybe, |s| ends(s, src)),
        "synchronized_statement" => field("body").map_or(Ends::Maybe, |b| ends(b, src)),
        "try_statement" | "try_with_resources_statement" => {
            let parts = children(node);
            let mut all = field("body").map_or(Ends::Maybe, |b| ends(b, src));
            for c in parts.iter().filter(|p| p.kind() == "catch_clause") {
                all = all.or(c.child_by_field_name("body").map_or(Ends::Maybe, |b| ends(b, src)));
            }
            let last = parts.iter().find(|p| p.kind() == "finally_clause");
            let last = last.and_then(|f| children(*f).into_iter().find(|c| c.kind() == "block"));
            last.map_or(all, |b| all.and(ends(b, src)))
        }
        "expression_statement" => match children(node).first() {
            Some(s) if s.kind() == "switch_expression" => ends_switch(*s, label, src),
            _ => Ends::Yes,
        },
        "switch_expression" | "switch_statement" => ends_switch(node, label, src),
        _ => Ends::Yes,
    }
}

/// Whether the end of the statement can be reached for certain.
pub(crate) fn surely_ends(node: Node, src: &str) -> bool {
    ends(node, src) == Ends::Yes
}

/// Whether a loop is left with `break`.
pub(crate) fn breaks_out(node: Node, src: &str) -> bool {
    has_break(node, None, src)
}

/// Whether nothing behind the statement runs.
pub(crate) fn leaves(node: Node, src: &str) -> bool {
    ends(node, src) == Ends::No
}

fn ends_switch(node: Node, label: Option<&str>, src: &str) -> Ends {
    let Some(body) = node.child_by_field_name("body") else { return Ends::Maybe };
    if has_break(node, label, src) || children(body).iter().any(|g| has_break(*g, label, src)) {
        return Ends::Yes;
    }
    let groups: Vec<Node> = children(body).into_iter().filter(|c| c.kind().starts_with("switch_block_statement_group") || c.kind() == "switch_rule").collect();
    let is_default = |g: &Node| children(*g).iter().any(|l| l.kind() == "switch_label" && text(*l, src).contains("default"));
    if !groups.iter().any(is_default) {
        // A switch over all constants or types may still be complete.
        return Ends::Maybe;
    }
    if groups.iter().any(|g| g.kind() == "switch_rule") {
        return groups.iter().fold(Ends::No, |all, g| all.or(statements(*g).last().map_or(Ends::Yes, |s| ends(*s, src))));
    }
    groups.last().map_or(Ends::Yes, |g| ends_block(*g, src))
}

fn mentions_kind(node: Node, kind: &str) -> bool {
    node.kind() == kind || children(node).into_iter().any(|c| mentions_kind(c, kind))
}

fn unreachable(block: Node, src: &str, out: &mut Vec<Problem>) {
    let all = statements(block);
    for pair in all.windows(2) {
        let [before, after] = pair else { continue };
        if ends(*before, src) != Ends::No || is_class(*after) {
            continue;
        }
        let why = match before.kind() {
            "return_statement" => "`return` leaves the method",
            "throw_statement" => "`throw` leaves the method",
            "break_statement" => "`break` leaves the loop or switch",
            "continue_statement" => "`continue` goes on with the next round",
            "yield_statement" => "`yield` leaves the switch",
            _ if is_loop(*before) => "the loop never ends",
            _ => "every way through the statement leaves this place",
        };
        let last = all.last().unwrap_or(after);
        let range = after.start_byte()..last.end_byte();
        let fix = Fix { title: "Remove it".into(), range: before.end_byte()..range.end, text: String::new() };
        let details = format!("This code can never run, because {why} right before it. Java refuses to compile that.");
        let first_line = text(*before, src).lines().next().map_or(0, str::len);
        out.push(Problem {
            related: Some(Related { range: before.start_byte()..before.start_byte() + first_line, note: "nothing gets past this".into() }),
            fixes: vec![fix],
            ..Problem::new(Rule::Flow, range, Severity::Error, "This code is never reached".into()).explained(details)
        });
        return;
    }
}

fn missing_return(method: Node, src: &str, out: &mut Vec<Problem>) {
    let (Some(ty), Some(body)) = (method.child_by_field_name("type"), method.child_by_field_name("body")) else { return };
    if ty.kind() == "void_type" || ends(body, src) != Ends::Yes {
        return;
    }
    let name = method.child_by_field_name("name").map_or("", |n| text(n, src));
    let ty = text(ty, src);
    let empty = statements(body).is_empty();
    let details = match empty {
        true => format!("`{name}` promises a value of type `{ty}`, but has no code yet."),
        false => format!("`{name}` promises a value of type `{ty}`, but there is a way through it that ends here without `return`. Often that is the case after an `if` or a loop."),
    };
    let value = match ty {
        "boolean" => "false",
        "int" | "long" | "short" | "byte" | "char" | "double" | "float" => "0",
        _ => "null",
    };
    let end = body.end_byte() - 1;
    let line = src[..end].rfind('\n').map_or(0, |i| i + 1);
    let alone = src[line..end].trim().is_empty();
    let outer = &src[line..line + src[line..].len() - src[line..].trim_start_matches([' ', '\t']).len()];
    let step = if outer.contains('\t') { "\t" } else { "    " };
    let fix = match alone {
        true => Fix { title: format!("Add return {value}"), range: line..line, text: format!("{outer}{step}return {value};\n") },
        false => Fix { title: format!("Add return {value}"), range: end..end, text: format!(" return {value}; ") },
    };
    out.push(Problem {
        fixes: vec![fix],
        ..Problem::new(Rule::Flow, end..end + 1, Severity::Error, "A return is missing".into()).explained(details)
    });
}

fn modifiers<'a>(node: Node, src: &'a str) -> &'a str {
    children(node).into_iter().find(|c| c.kind() == "modifiers").map_or("", |m| text(m, src))
}

/// The whole lines of a declaration, with the comment in front.
fn declaration_lines(node: Node, src: &str) -> std::ops::Range<usize> {
    let mut first = node;
    while let Some(before) = first.prev_named_sibling().filter(|b| b.kind() == "block_comment" && text(*b, src).starts_with("/**")) {
        first = before;
    }
    let start = src[..first.start_byte()].rfind('\n').map_or(0, |i| i + 1);
    let end = src[node.end_byte()..].find('\n').map_or(src.len(), |i| node.end_byte() + i + 1);
    let alone = src[start..first.start_byte()].trim().is_empty() && src[node.end_byte()..end].trim().is_empty();
    if alone { start..end } else { first.start_byte()..node.end_byte() }
}

/// `declaration` has the modifiers, and `named` the name.
fn unused_private(declaration: Node, named: Node, names: &HashMap<&str, usize>, src: &str, out: &mut Vec<Problem>) {
    // Called or read by Java itself.
    const SPECIAL: [&str; 6] = ["serialVersionUID", "readObject", "writeObject", "readResolve", "writeReplace", "readObjectNoData"];
    let Some(name) = named.child_by_field_name("name") else { return };
    let (word, modifiers) = (text(name, src), modifiers(declaration, src));
    let private = modifiers.split_whitespace().any(|w| w == "private");
    // An annotation often means that something else uses it.
    if !private || modifiers.contains('@') || SPECIAL.contains(&word) || names.get(word).is_some_and(|n| *n > 1) {
        return;
    }
    let what = if declaration.kind() == "method_declaration" { "method" } else { "field" };
    let only = children(declaration).iter().filter(|c| c.kind() == "variable_declarator").count() < 2;
    let fix = only.then(|| Fix { title: format!("Remove the {what}"), range: declaration_lines(declaration, src), text: String::new() });
    let details = format!("The {what} is `private`, so only this file could use it, but nothing here does.");
    out.push(Problem {
        fixes: fix.into_iter().collect(),
        ..Problem::new(Rule::Unused, name.byte_range(), Severity::Warning, format!("The {what} '{word}' is never used")).explained(details)
    });
}

fn unused_parameters(method: Node, src: &str, out: &mut Vec<Problem>) {
    let modifiers = modifiers(method, src);
    let private = modifiers.split_whitespace().any(|w| w == "private");
    let (Some(list), Some(body)) = (method.child_by_field_name("parameters"), method.child_by_field_name("body")) else { return };
    // Others may be called from outside, or have to look like this.
    if !private || modifiers.contains('@') {
        return;
    }
    for p in children(list).into_iter().filter(|p| p.kind() == "formal_parameter") {
        let Some(name) = p.child_by_field_name("name") else { continue };
        let word = text(name, src);
        if word != "_" && count(body, word, src) == 0 {
            let details = format!("The method never reads `{word}`, so its callers could leave it out.");
            out.push(Problem::new(Rule::Unused, name.byte_range(), Severity::Warning, format!("The parameter '{word}' is never used")).explained(details));
        }
    }
}

fn count(node: Node, name: &str, src: &str) -> usize {
    let own = usize::from(node.kind() == "identifier" && text(node, src) == name);
    own + children(node).into_iter().map(|c| count(c, name, src)).sum::<usize>()
}

/// Whether leaving an expression out changes nothing else.
fn is_harmless(node: Node) -> bool {
    !matches!(node.kind(), "method_invocation" | "object_creation_expression" | "assignment_expression" | "update_expression" | "switch_expression")
        && children(node).into_iter().all(is_harmless)
}

/// Identifiers called `name`, except in classes that could mean their own.
fn uses<'t>(node: Node<'t>, name: &str, src: &str, out: &mut Vec<Node<'t>>) {
    if node.kind() == "identifier" && text(node, src) == name {
        let parent = node.parent();
        let member = parent.is_some_and(|p| {
            p.child_by_field_name("field") == Some(node) || (p.kind() == "method_invocation" && p.child_by_field_name("name") == Some(node))
        });
        if !member {
            out.push(node);
        }
    }
    children(node).into_iter().for_each(|c| uses(c, name, src, out));
}

fn is_written(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == "assignment_expression"
            && p.child_by_field_name("left") == Some(node)
            && p.child_by_field_name("operator").is_none_or(|o| o.kind() == "=")
    })
}

fn locals(declaration: Node, code: &Code, out: &mut Vec<Problem>) {
    let src = code.src;
    let Some(scope) = code.parent(declaration) else { return };
    let all: Vec<Node> = children(declaration).into_iter().filter(|c| c.kind() == "variable_declarator").collect();
    for d in &all {
        let Some(name) = d.child_by_field_name("name") else { continue };
        let word = text(name, src);
        if word == "_" || word.is_empty() {
            continue;
        }
        let mut found = Vec::new();
        uses(scope, word, src, &mut found);
        found.retain(|u| u.start_byte() > name.start_byte());
        twice(*d, name, word, declaration, code, out);
        let value = d.child_by_field_name("value");
        let read = found.iter().any(|u| !is_written(*u) || code.parent(*u).and_then(|a| code.parent(a)).is_some_and(|s| s.kind() != "expression_statement"));
        if !read {
            let (message, details) = match found.is_empty() {
                true => (format!("The variable '{word}' is never used"), format!("`{word}` gets a value, but nothing reads it.")),
                false => (format!("The value of '{word}' is never used"), format!("`{word}` is only written to. Nothing ever reads it.")),
            };
            let harmless = found.is_empty() && all.len() == 1 && value.is_none_or(is_harmless);
            let fix = harmless.then(|| Fix { title: "Remove the variable".into(), range: declaration_lines(declaration, src), text: String::new() });
            // A call may still be needed for what it does.
            let keep = value.filter(|v| found.is_empty() && all.len() == 1 && matches!(v.kind(), "method_invocation" | "object_creation_expression"));
            let keep = keep.map(|v| Fix { title: "Keep only the call".into(), range: declaration.start_byte()..v.start_byte(), text: String::new() });
            out.push(Problem {
                fixes: fix.into_iter().chain(keep).collect(),
                ..Problem::new(Rule::Unused, name.byte_range(), Severity::Warning, message).explained(details)
            });
        } else if let (None, Some(first)) = (value, found.first()) {
            let in_array = children(*d).iter().any(|c| c.kind() == "dimensions");
            // Something in front of it in a loop could run later, but sooner.
            if !is_written(*first) && !in_array && scope.kind() != "switch_block_statement_group" {
                let details = format!("`{word}` has no value yet when it is read here. Local variables don't start with one, unlike fields.");
                out.push(Problem {
                    related: Some(Related { range: declaration.byte_range(), note: "declared without a value".into() }),
                    ..Problem::new(Rule::Flow, first.byte_range(), Severity::Error, format!("'{word}' has no value yet")).explained(details)
                });
            }
        }
    }
}

/// The names that a declaration introduces.
fn declared(node: Node<'_>) -> Vec<Node<'_>> {
    let all = children(node).into_iter().filter(|c| c.kind() == "variable_declarator");
    all.filter_map(|c| c.child_by_field_name("name")).collect()
}

/// Another variable of the method with the same name.
fn twice(declarator: Node, name: Node, word: &str, declaration: Node, code: &Code, out: &mut Vec<Problem>) {
    let src = code.src;
    let same = |n: &Node| text(*n, src) == word && n.id() != name.id();
    let mut earlier = declared(declaration).into_iter().filter(|n| n.start_byte() < declarator.start_byte()).find(|n| same(n));
    let mut current = declaration;
    while let Some(parent) = code.parent(current).filter(|_| earlier.is_none()) {
        match parent.kind() {
            "block" | "constructor_body" | "switch_block_statement_group" => {
                let before = children(parent).into_iter().take_while(|c| c.id() != current.id());
                earlier = before.filter(|c| c.kind() == "local_variable_declaration").flat_map(declared).find(|n| same(n));
            }
            "for_statement" => {
                let init = children(parent).into_iter().filter(|c| c.kind() == "local_variable_declaration" && c.id() != current.id());
                earlier = init.flat_map(declared).find(|n| same(n));
            }
            "enhanced_for_statement" => earlier = parent.child_by_field_name("name").filter(|n| same(n)),
            "method_declaration" | "constructor_declaration" => {
                let all = parent.child_by_field_name("parameters").map_or_else(Vec::new, children);
                earlier = all.into_iter().filter_map(|p| p.child_by_field_name("name")).find(|n| same(n));
                break;
            }
            kind if kind.ends_with("_body") => break,
            _ => {}
        }
        current = parent;
    }
    let Some(earlier) = earlier else { return };
    let details = format!("This method already has a variable called `{word}` that can still be used here. Give one of them another name, or leave the type out to change the first one.");
    out.push(Problem {
        related: Some(Related { range: earlier.byte_range(), note: "the first one".into() }),
        ..Problem::new(Rule::Flow, name.byte_range(), Severity::Error, format!("'{word}' exists already")).explained(details)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{syntax::JavaParser, workspace::tests::project};
    use std::path::Path;

    fn problems(src: &str) -> Vec<Problem> {
        let ws = project(&[("T.java", src)]);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        assert!(!tree.root_node().has_error(), "{src}");
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        check(&code)
    }

    fn messages(src: &str) -> Vec<String> {
        problems(src).into_iter().map(|p| p.message).collect()
    }

    fn method(body: &str) -> String {
        format!("class T {{ int f(int a, boolean b) {{ {body} }} }}")
    }

    #[test]
    fn methods_need_a_return_on_every_way() {
        for body in [
            "",
            "if (b) return 1;",
            "while (b) { return 1; }",
            "for (int i = 0; i < a; i++) { return i; }",
            "while (true) { if (b) break; }",
            "try { return 1; } catch (Exception e) { g(); }",
            "switch (a) { case 1: return 1; default: g(); }",
            "switch (a) { case 1: return 1; default: break; }",
            "x: while (true) { while (true) { break x; } }",
            "do { g(); } while (g());",
            "Runnable r = () -> { return; }; g(r);",
        ] {
            assert_eq!(messages(&method(body)), ["A return is missing"], "{body}");
        }
    }

    #[test]
    fn complete_methods_are_fine() {
        for body in [
            "return 1;",
            "if (b) return 1; else return 2;",
            "if (b) { return 1; } else if (a > 1) { throw new Error(); } else { return 2; }",
            "while (true) { if (b) return 1; }",
            "for (;;) { g(); }",
            "do { g(); } while (true);",
            "while (true) { switch (a) { case 1: break; default: return 2; } }",
            "while (true) { while (b) { break; } }",
            "try { return 1; } finally { g(); }",
            "try { g(); } finally { return 1; }",
            "try { return 1; } catch (Exception e) { throw e; }",
            "synchronized (this) { return 1; }",
            "switch (a) { case 1: g(); default: return 1; }",
            "switch (a) { case 1 -> { return 1; } default -> throw new Error(); }",
            "return switch (a) { case 1 -> 2; default -> { yield 3; } };",
            // All constants may be there, and DEBUG may be a constant.
            "switch (a) { case A -> { return 1; } case B -> { return 2; } }",
            "while (DEBUG) { g(); }",
        ] {
            assert_eq!(messages(&method(body)), Vec::<String>::new(), "{body}");
        }
        assert!(messages("interface I { int f(); default void g() { } } abstract class A { abstract int f(); native int g(); A() { } }").is_empty());
    }

    #[test]
    fn code_behind_a_way_out_is_dead() {
        for body in [
            "return 1; g();",
            "throw new Error(); // why\n g();",
            "while (true) { } g();",
            "while (b) { continue; g(); } return 1;",
            "if (b) return 1; else return 2; g();",
            "switch (a) { case 1: return 1; g(); } return 2;",
        ] {
            assert!(messages(&method(body)).contains(&"This code is never reached".to_owned()), "{body}: {:?}", messages(&method(body)));
        }
        let src = method("return 1; g(); h();");
        let all = problems(&src);
        assert_eq!(&src[all[0].range.clone()], "g(); h();");
        assert_eq!(all[0].related.as_ref().map(|r| &src[r.range.clone()]), Some("return 1;"));
    }

    #[test]
    fn names_that_nobody_uses() {
        let shown = |src: &str| -> Vec<(String, String)> {
            let mut all: Vec<_> = problems(src).into_iter().map(|p| (src[p.range].to_owned(), p.message)).collect();
            all.sort();
            all
        };
        let src = "class T { private int a; private int b = 1; private void c(int d) { } @X private int e; private static final long serialVersionUID = 1L; public int f; void g() { int h = b; int i = 1; i = 2; int j; j = g(); int k = 0; k++; } }";
        let names: Vec<String> = shown(src).into_iter().map(|p| p.0).collect();
        assert_eq!(names, ["a", "c", "d", "h", "i", "j"]);
        assert!(messages("class T { void f() { int a = 1; Runnable r = () -> print(a); r.run(); for (int i = 0; i < 3; i++) { } int b; if ((b = 1) > 0) { } } }").is_empty());
    }

    #[test]
    fn unused_code_can_be_removed() {
        let src = "class T {\n    /** Old. */\n    private int a;\n\n    void f() {\n        int b = 1;\n        int c = g();\n    }\n}\n";
        let mut all = problems(src);
        all.sort_by_key(|p| p.range.start);
        let apply = |p: &Problem| {
            let mut out = src.to_owned();
            out.replace_range(p.fixes[0].range.clone(), &p.fixes[0].text);
            out
        };
        assert_eq!(apply(&all[0]), src.replace("    /** Old. */\n    private int a;\n", ""));
        assert_eq!(apply(&all[1]), src.replace("        int b = 1;\n", ""));
        assert_eq!(apply(&all[2]), src.replace("int c = g()", "g()"));
    }

    #[test]
    fn variables_that_are_wrong() {
        assert_eq!(messages("class T { void f(int a) { int a = 1; g(a); } }"), ["'a' exists already"]);
        assert_eq!(messages("class T { void f() { int a = 1; if (g(a)) { int a = 2; g(a); } } }"), ["'a' exists already"]);
        assert_eq!(messages("class T { void f() { int a; g(a); } }"), ["'a' has no value yet"]);
        for fine in [
            "int a; if (b) a = 1; else a = 2; g(a);",
            "if (b) { int a = 1; g(a); } int a = 2; g(a);",
            "for (int i = 0; i < 2; i++) { } for (int i = 0; i < 2; i++) { }",
            "int a = 1; g(a); new Object() { void h() { int a = 2; g(a); } };",
            "int[] a = { 1 }; g(a);",
        ] {
            assert!(messages(&format!("class T {{ void f(boolean b) {{ {fine} }} }}")).is_empty(), "{fine}: {:?}", messages(&format!("class T {{ void f(boolean b) {{ {fine} }} }}")));
        }
    }
}

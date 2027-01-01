//! Finds code that is likely to fail while running: values that can be null,
//! texts compared with `==`, and errors that are swallowed.

use tree_sitter::Node;

use crate::{
    checks::{Problem, Severity},
    classfile::NULLABLE,
    infer::Code,
    source::{children, text},
    types::Type,
};

pub fn check(code: &Code) -> Vec<Problem> {
    let mut out = Vec::new();
    visit(code, code.tree.root_node(), &mut out);
    out.sort_by_key(|p| p.range.start);
    out.dedup_by(|a, b| a.range == b.range);
    out
}

fn warn(node: Node, message: String, out: &mut Vec<Problem>) {
    out.push(Problem {
        range: node.byte_range(),
        message,
        severity: Severity::Warning,
        fixes: Vec::new(),
    });
}

fn visit(code: &Code, node: Node, out: &mut Vec<Problem>) {
    if code.is_stopped() {
        return;
    }
    match node.kind() {
        "method_invocation" | "field_access" => {
            if let Some(why) = node.child_by_field_name("object").and_then(|o| can_be_null(code, o)) {
                let name = node.child_by_field_name("name").or(node.child_by_field_name("field"));
                let what = name.map_or("", |n| text(n, code.src));
                warn(name.unwrap_or(node), format!("'{what}' may throw NullPointerException: {why}"), out);
            }
        }
        "local_variable_declaration" => follow(code, node, out),
        "if_statement" => inside_null_branch(code, node, out),
        "binary_expression" => compared_texts(code, node, out),
        "catch_clause" => {
            let empty = node.child_by_field_name("body").filter(|b| children(*b).is_empty());
            if let Some(body) = empty {
                warn(body, "The error is caught and ignored".into(), out);
            }
        }
        _ => {}
    }
    for child in children(node) {
        visit(code, child, out);
    }
}

/// Why an expression can be null, if that is known.
fn can_be_null(code: &Code, node: Node) -> Option<String> {
    match node.kind() {
        "null_literal" => Some("it is null".into()),
        "parenthesized_expression" => can_be_null(code, *children(node).first()?),
        "method_invocation" => {
            let call = code.call(node)?;
            let name = &call.method.name;
            let map_get = name == "get"
                && call.method.params.len() == 1
                && code
                    .ws
                    .hierarchy(&Type::class(call.owner.name.clone()))
                    .iter()
                    .any(|(c, _)| c.name == "java/util/Map");
            if map_get {
                return Some("the map may not contain the key".into());
            }
            // `getString("key", "default")` is only null if its default is.
            let method = &call.method;
            let has_default = method.params.len() > 1
                && method.params.last().is_some_and(|p| p.ty == method.ret)
                && node
                    .child_by_field_name("arguments")
                    .and_then(|a| children(a).pop())
                    .is_some_and(|last| last.kind() != "null_literal");
            (method.flags & NULLABLE != 0 && !has_default).then(|| format!("'{name}' can return null"))
        }
        _ => None,
    }
}

fn mentions(code: &Code, node: Node, name: &str) -> bool {
    (node.kind() == "identifier" && text(node, code.src) == name)
        || children(node).into_iter().any(|c| mentions(code, c, name))
}

/// The first use of `name` that fails if it is null.
fn use_of<'t>(code: &Code, node: Node<'t>, name: &str) -> Option<Node<'t>> {
    // Runs later, when the variable may have another value.
    if matches!(node.kind(), "lambda_expression" | "class_body") {
        return None;
    }
    let object = node.child_by_field_name("object");
    let used = matches!(node.kind(), "method_invocation" | "field_access")
        && object.is_some_and(|o| o.kind() == "identifier" && text(o, code.src) == name);
    if used {
        return node.child_by_field_name("name").or(node.child_by_field_name("field"));
    }
    children(node).into_iter().find_map(|c| use_of(code, c, name))
}

/// Looks at the statements right after `T x = <can be null>;`. Stops at the
/// first one that could check or change x, so this stays quiet when unsure.
fn follow(code: &Code, declaration: Node, out: &mut Vec<Problem>) {
    for d in children(declaration).into_iter().filter(|c| c.kind() == "variable_declarator") {
        let (Some(name), Some(value)) = (d.child_by_field_name("name"), d.child_by_field_name("value"))
        else {
            continue;
        };
        let Some(why) = can_be_null(code, value) else { continue };
        let name = text(name, code.src);
        let mut next = declaration.next_named_sibling();
        while let Some(statement) = next {
            next = statement.next_named_sibling();
            if statement.kind().ends_with("comment") || !mentions(code, statement, name) {
                continue;
            }
            let plain = matches!(
                statement.kind(),
                "expression_statement" | "local_variable_declaration" | "return_statement"
            );
            if plain && !is_guarded(code, statement, name) {
                if let Some(used) = use_of(code, statement, name) {
                    let what = text(used, code.src);
                    let message = format!("'{what}' may throw NullPointerException: {why}");
                    warn(used, message, out);
                }
            }
            break;
        }
    }
}

/// `x != null && x.go()`, `x == null ? a : x.b()`, `x = other` and passing x
/// to a method, which may check it.
fn is_guarded(code: &Code, node: Node, name: &str) -> bool {
    let is_name = |n: Node| n.kind() == "identifier" && text(n, code.src) == name;
    let here = match node.kind() {
        "binary_expression" | "instanceof_expression" => children(node).into_iter().any(is_name),
        "assignment_expression" => node.child_by_field_name("left").is_some_and(is_name),
        "argument_list" => children(node).into_iter().any(is_name),
        _ => false,
    };
    here || children(node).into_iter().any(|c| is_guarded(code, c, name))
}

fn inside_null_branch(code: &Code, node: Node, out: &mut Vec<Problem>) {
    let Some(condition) = node.child_by_field_name("condition") else { return };
    let Some(test) = children(condition).into_iter().next() else { return };
    let operator = test.child_by_field_name("operator").map(|o| text(o, code.src));
    if test.kind() != "binary_expression" || operator != Some("==") {
        return;
    }
    let parts = children(test);
    let name = match parts.as_slice() {
        [a, b] if b.kind() == "null_literal" && a.kind() == "identifier" => text(*a, code.src),
        [a, b] if a.kind() == "null_literal" && b.kind() == "identifier" => text(*b, code.src),
        _ => return,
    };
    let Some(body) = node.child_by_field_name("consequence") else { return };
    if !is_guarded(code, body, name) {
        if let Some(used) = use_of(code, body, name) {
            let what = text(used, code.src);
            warn(used, format!("'{what}' will throw NullPointerException: '{name}' is null here"), out);
        }
    }
}

fn compared_texts(code: &Code, node: Node, out: &mut Vec<Problem>) {
    let operator = node.child_by_field_name("operator").map(|o| text(o, code.src));
    if !matches!(operator, Some("==" | "!=")) {
        return;
    }
    let is_text = |side: &str| {
        let value = node.child_by_field_name(side).and_then(|n| code.value(n));
        value == Some(Type::class("java/lang/String"))
    };
    if is_text("left") && is_text("right") {
        warn(node, "Strings are compared with '==' instead of equals()".into(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, syntax::JavaParser, workspace::tests::project};
    use std::path::Path;

    fn found(body: &str) -> Vec<String> {
        let src = format!(
            "import java.util.*; class T {{ @Nullable String find() {{ return null; }} @Nullable String find(int key, String def) {{ return def; }} String name; void f(Map<String, String> map, String s, Object o) {{ {body} }} }}"
        );
        let mut files = LIBRARY.to_vec();
        files.push(("T.java", &src));
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&src));
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), &src, &tree);
        check(&code).into_iter().map(|p| p.message).collect()
    }

    #[test]
    fn null_values_that_are_used() {
        for body in [
            "find().trim();",
            "find(1, null).trim();",
            "map.get(s).trim();",
            "String x = null; x.trim();",
            "String x = find(); int n = x.length();",
            "if (s == null) { s.trim(); }",
        ] {
            let all = found(body);
            assert_eq!(all.len(), 1, "{body}: {all:?}");
            assert!(all[0].contains("NullPointerException"), "{all:?}");
        }
    }

    #[test]
    fn checked_values_are_fine() {
        for body in [
            "find(1, \"none\").trim();",
            "String x = find(); if (x != null) x.trim();",
            "String x = find(); if (x == null) return; x.trim();",
            "String x = null; x = s; x.trim();",
            "String x = find(); boolean b = x != null && x.length() > 1;",
            "String x = find(); int n = x == null ? 0 : x.length();",
            "String x = find(); check(x); x.trim();",
            "if (s == null) { s = name; s.trim(); }",
            "if (s != null) { s.trim(); }",
            "s.trim(); name.trim(); o.toString();",
        ] {
            assert_eq!(found(body), Vec::<String>::new(), "{body}");
        }
    }

    #[test]
    fn compared_strings_and_swallowed_errors() {
        assert!(found("boolean b = s == name;")[0].contains("equals()"));
        assert!(found("boolean b = s == null || s.equals(name) || o == s;").is_empty());
        assert!(found("try { s.trim(); } catch (Exception e) { }")[0].contains("ignored"));
        assert!(found("try { s.trim(); } catch (Exception e) { /* not important */ }").is_empty());
    }
}

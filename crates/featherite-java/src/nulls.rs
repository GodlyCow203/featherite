//! Finds code that is likely to fail while running: values that can be null,
//! texts compared with `==`, and errors that are swallowed.

use tree_sitter::Node;

use crate::{
    checks::{Fix, Problem, Related, Rule, Severity},
    classfile::NULLABLE,
    infer::Code,
    source::{children, text},
    types::{simple_name, Type},
};

pub fn check(code: &Code) -> Vec<Problem> {
    let mut out = Vec::new();
    visit(code, code.tree.root_node(), &mut out);
    out.sort_by_key(|p| p.range.start);
    out.dedup_by(|a, b| a.range == b.range);
    out
}

/// Why something is null, in a few words and with an explanation.
struct Why {
    short: String,
    long: String,
}

fn warn(node: Node, rule: Rule, message: String, details: String) -> Problem {
    Problem::new(rule, node.byte_range(), Severity::Warning, message).explained(details)
}

fn null_problem(used: Node, src: &str, why: &Why) -> Problem {
    let what = text(used, src);
    let details = format!(
        "{}\n\nUsing `{what}` of something that is null ends with a `NullPointerException`, which stops the program if nobody catches it.",
        why.long
    );
    warn(used, Rule::Null, format!("'{what}' may throw NullPointerException: {}", why.short), details)
}

/// The white space at the start of a line, and one step more.
fn indents(src: &str, at: usize) -> (&str, String) {
    let line = &src[src[..at].rfind('\n').map_or(0, |i| i + 1)..];
    let outer = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
    let step = if outer.contains('\t') { "\t" } else { "    " };
    (outer, format!("{outer}{step}"))
}

/// Puts `if (name != null) { }` around a statement.
fn guard(statement: Node, name: &str, src: &str) -> Option<Fix> {
    let code = text(statement, src);
    // More white space would change what is in a text block.
    if statement.kind() != "expression_statement" || code.contains("\"\"\"") {
        return None;
    }
    let (outer, inner) = indents(src, statement.start_byte());
    let code = code.replace('\n', &format!("\n{}", &inner[outer.len()..]));
    Some(Fix {
        title: format!("Only do this if {name} is not null"),
        range: statement.byte_range(),
        text: format!("if ({name} != null) {{\n{inner}{code}\n{outer}}}"),
    })
}

fn ignored_error(clause: Node, body: Node, src: &str) -> Problem {
    let parameter = children(clause).into_iter().find(|c| c.kind() == "catch_formal_parameter");
    let name = parameter.and_then(|p| p.child_by_field_name("name")).map(|n| text(n, src));
    let caught = parameter.and_then(|p| children(p).into_iter().find(|c| c.kind() == "catch_type"));
    let caught = caught.map_or("An error", |c| text(c, src));
    let details = format!(
        "If `{caught}` happens here, the program goes on as if nothing was wrong, and nobody finds out. That makes mistakes very hard to find.\n\nIf this is on purpose, write the reason as a comment between the brackets. Then this warning goes away."
    );
    let mut problem = warn(body, Rule::IgnoredError, "The error is caught and ignored".into(), details);
    // `_` can't be used as a value.
    if let Some(name) = name.filter(|n| *n != "_") {
        let (outer, inner) = indents(src, clause.start_byte());
        let fix = |title: &str, code: String| Fix {
            title: title.to_owned(),
            range: body.byte_range(),
            text: format!("{{\n{inner}{code}\n{outer}}}"),
        };
        problem.fixes.push(fix("Print the error", format!("{name}.printStackTrace();")));
        problem.fixes.push(fix("Throw it again", format!("throw new RuntimeException({name});")));
    }
    problem
}

fn visit(code: &Code, node: Node, out: &mut Vec<Problem>) {
    if code.is_stopped() {
        return;
    }
    match node.kind() {
        "method_invocation" | "field_access" => {
            if let Some(why) = node.child_by_field_name("object").and_then(|o| can_be_null(code, o)) {
                let name = node.child_by_field_name("name").or(node.child_by_field_name("field"));
                out.push(null_problem(name.unwrap_or(node), code.src, &why));
            }
        }
        "local_variable_declaration" => follow(code, node, out),
        "if_statement" => inside_null_branch(code, node, out),
        "binary_expression" => compared_texts(code, node, out),
        "catch_clause" => {
            let empty = node.child_by_field_name("body").filter(|b| children(*b).is_empty());
            if let Some(body) = empty {
                out.push(ignored_error(node, body, code.src));
            }
        }
        _ => {}
    }
    for child in children(node) {
        visit(code, child, out);
    }
}

/// Why an expression can be null, if that is known.
fn can_be_null(code: &Code, node: Node) -> Option<Why> {
    let why = |short: String, long: String| Some(Why { short, long });
    match node.kind() {
        "null_literal" => why("it is null".into(), "The value here is always `null`, which means that there is nothing.".into()),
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
                return why(
                    "the map may not contain the key".into(),
                    "`get` gives back null if the map has no value for the key. `getOrDefault` takes a value for that case.".into(),
                );
            }
            // `getString("key", "default")` is only null if its default is.
            let method = &call.method;
            let has_default = method.params.len() > 1
                && method.params.last().is_some_and(|p| p.ty == method.ret)
                && node
                    .child_by_field_name("arguments")
                    .and_then(|a| children(a).pop())
                    .is_some_and(|last| last.kind() != "null_literal");
            if method.flags & NULLABLE == 0 || has_default {
                return None;
            }
            let owner = simple_name(&call.owner.name);
            why(
                format!("'{name}' can return null"),
                format!("`{owner}.{name}` is marked as `@Nullable`. Its authors say that it can return null, for example if nothing was found."),
            )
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
                    let mut problem = null_problem(used, code.src, &why);
                    problem.related = Some(Related { range: d.byte_range(), note: format!("'{name}' gets its value here") });
                    problem.fixes.extend(guard(statement, name, code.src));
                    out.push(problem);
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
            let details = format!(
                "This code only runs if `{name}` is null, so using `{what}` of it always ends with a `NullPointerException`.\n\nMaybe `!=` was meant instead of `==`."
            );
            let message = format!("'{what}' will throw NullPointerException: '{name}' is null here");
            let mut problem = warn(used, Rule::Null, message, details);
            problem.related = Some(Related { range: test.byte_range(), note: format!("only true if '{name}' is null") });
            if let Some(sign) = test.child_by_field_name("operator") {
                problem.fixes.push(Fix { title: "Change == to !=".into(), range: sign.byte_range(), text: "!=".into() });
            }
            out.push(problem);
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
    if !is_text("left") || !is_text("right") {
        return;
    }
    let sign = operator.unwrap_or_default();
    let details = format!(
        "`{sign}` only looks whether both are the same object in memory. Two Strings with the same letters can be different objects, so the result can be wrong, and may even change from run to run.\n\n`equals` compares the letters."
    );
    let message = format!("Strings are compared with '{sign}' instead of equals()");
    let mut problem = warn(node, Rule::ComparedTexts, message, details);
    if let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) {
        // A text in quotes is never null, so it goes first.
        let (a, b) = if right.kind() == "string_literal" { (right, left) } else { (left, right) };
        let simple = ["identifier", "field_access", "method_invocation", "string_literal", "parenthesized_expression", "array_access"];
        let (a, b, is_simple) = (text(a, code.src), text(b, code.src), simple.contains(&a.kind()));
        let object = if is_simple { a.to_owned() } else { format!("({a})") };
        let not = if sign == "!=" { "!" } else { "" };
        problem.fixes.push(Fix {
            title: "Compare with equals()".into(),
            range: node.byte_range(),
            text: format!("{not}{object}.equals({b})"),
        });
    }
    out.push(problem);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, syntax::JavaParser, workspace::tests::project};
    use std::path::Path;

    fn found(body: &str) -> Vec<String> {
        problems(body).1.into_iter().map(|p| p.message).collect()
    }

    /// The first fix for some code, applied to it.
    fn fixed(body: &str) -> String {
        let (mut src, all) = problems(body);
        let fix = all[0].fixes[0].clone();
        src.replace_range(fix.range, &fix.text);
        let at = src.find("Object o) { ").unwrap() + 12;
        src[at..].strip_suffix(" } }").unwrap().to_owned()
    }

    fn problems(body: &str) -> (String, Vec<Problem>) {
        let src = format!(
            "import java.util.*; class T {{ @Nullable String find() {{ return null; }} @Nullable String find(int key, String def) {{ return def; }} String name; void f(Map<String, String> map, String s, Object o) {{ {body} }} }}"
        );
        let mut files = LIBRARY.to_vec();
        files.push(("T.java", &src));
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&src));
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), &src, &tree);
        let all = check(&code);
        assert!(all.iter().all(|p| !p.details.is_empty()), "{all:?}");
        drop(code);
        (src.clone(), all)
    }

    #[test]
    fn fixes_do_what_they_say() {
        for (body, after) in [
            ("boolean b = s == name;", "boolean b = s.equals(name);"),
            ("boolean b = s != \"x\";", "boolean b = !\"x\".equals(s);"),
            ("boolean b = s + name == s;", "boolean b = (s + name).equals(s);"),
            ("String x = find(); x.trim();", "String x = find(); if (x != null) {\n    x.trim();\n}"),
            ("if (s == null) { s.trim(); }", "if (s != null) { s.trim(); }"),
            ("try { s.trim(); } catch (Exception e) { }", "try { s.trim(); } catch (Exception e) {\n    e.printStackTrace();\n}"),
        ] {
            assert_eq!(fixed(body), after);
            assert!(found(after).is_empty(), "{after}");
        }
        let (src, all) = problems("String x = find(); x.trim();");
        assert_eq!(&src[all[0].related.clone().unwrap().range], "x = find()");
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

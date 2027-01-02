//! Code that works, but is probably not what was meant, or could be written
//! in a better way. Uses the types that `attr` worked out.

use std::{collections::HashMap, ops::Range};

use tree_sitter::Node;

use crate::{
    checks::{Fix, Problem, Rule, Severity},
    classfile::FINAL,
    infer::{arguments, boxed, unboxed, Code},
    source::{children, text},
    types::{simple_name, Type},
};

/// `types` has the type of every expression by its syntax node.
pub(crate) fn check(code: &Code, types: &HashMap<usize, Type>) -> Vec<Problem> {
    let mut checker = Checker { code, types, out: Vec::new() };
    let mut stack = vec![code.tree.root_node()];
    while let Some(node) = stack.pop() {
        if code.is_stopped() {
            break;
        }
        // Their contents follow other rules.
        if matches!(node.kind(), "package_declaration" | "import_declaration" | "module_declaration") || node.kind().ends_with("annotation") {
            continue;
        }
        if !node.has_error() {
            checker.look(node);
        }
        stack.extend(children(node));
    }
    let mut out = checker.out;
    out.sort_by_key(|p| (p.range.start, p.range.end));
    out.dedup_by(|a, b| a.range == b.range);
    out
}

struct Checker<'c, 'a> {
    code: &'c Code<'a>,
    types: &'c HashMap<usize, Type>,
    out: Vec<Problem>,
}

fn class_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Class { name, .. } => Some(name),
        _ => None,
    }
}

const STRING: &str = "java/lang/String";

impl Checker<'_, '_> {
    fn text(&self, node: Node) -> &str {
        text(node, self.code.src)
    }

    fn add(&mut self, rule: Rule, range: Range<usize>, severity: Severity, message: String, details: String) -> &mut Problem {
        self.out.push(Problem::new(rule, range, severity, message).explained(details));
        self.out.last_mut().expect("just added")
    }

    fn warn(&mut self, rule: Rule, node: Node, message: &str, details: String) -> &mut Problem {
        self.add(rule, node.byte_range(), Severity::Warning, message.to_owned(), details)
    }

    /// The type of an expression, if all of it is known.
    fn sure(&self, node: Node) -> Option<Type> {
        let clear = |t: &Type| !matches!(t, Type::Unknown | Type::Null | Type::Both(_) | Type::Var(_) | Type::Wildcard(_));
        self.types.get(&node.id()).filter(|t| clear(t)).cloned()
    }

    /// Whether an object could be both.
    fn clash(&self, a: &Type, b: &Type) -> bool {
        let ws = self.code.ws;
        let (Some(a), Some(b)) = (class_name(a), class_name(b)) else { return false };
        let kinds = |n: &str| -> Option<Vec<String>> {
            let all = ws.hierarchy(&Type::class(n));
            let known = all.iter().flat_map(|(c, _)| &c.supers).all(|s| class_name(s).is_none_or(|n| ws.class(n).is_some()));
            (known && !all.is_empty()).then(|| all.iter().map(|(c, _)| c.name.clone()).collect())
        };
        match (kinds(a), kinds(b)) {
            (Some(x), Some(y)) => !x.iter().any(|n| n == b) && !y.iter().any(|n| n == a),
            _ => false,
        }
    }

    fn look(&mut self, node: Node) {
        match node.kind() {
            "method_invocation" => {
                self.useless(node);
                self.equals(node);
                self.simpler_call(node);
            }
            "local_variable_declaration" | "field_declaration" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                    for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                        if let Some(value) = d.child_by_field_name("value").filter(|_| d.child_by_field_name("dimensions").is_none() && self.text(ty) != "var") {
                            self.divided(ty, value);
                            self.diamond(ty, value);
                        }
                    }
                }
            }
            "assignment_expression" => self.assignment(node),
            "if_statement" | "while_statement" | "do_statement" => {
                self.condition(node.child_by_field_name("condition"));
                self.empty_body(node);
                self.boolean_return(node);
            }
            "for_statement" | "ternary_expression" => self.condition(node.child_by_field_name("condition")),
            "binary_expression" => self.binary(node),
            "cast_expression" => self.cast(node),
            "method_declaration" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                }
            }
            "formal_parameter" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                }
            }
            _ => {}
        }
    }

    fn assignment(&mut self, node: Node) {
        let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else { return };
        if node.child_by_field_name("operator").is_some_and(|o| self.text(o) != "=") {
            return;
        }
        if self.text(left) == self.text(right) && matches!(left.kind(), "identifier" | "field_access") {
            let name = self.text(left).to_owned();
            let field = self.code.types_around(node).iter().any(|t| self.code.field_of(t, &name).is_some()) && self.code.local(node.start_byte(), &name).is_some();
            let fix = (field && left.kind() == "identifier").then(|| Fix { title: format!("Change to this.{name}"), range: left.byte_range(), text: format!("this.{name}") });
            self.warn(Rule::Suspicious, node, "The variable is assigned to itself", format!("`{name} = {name}` changes nothing. {}", if fix.is_some() { "Probably the field with the same name was meant." } else { "One side is probably wrong." })).fixes.extend(fix);
        }
    }

    fn condition(&mut self, condition: Option<Node>) {
        let Some(mut inner) = condition else { return };
        while inner.kind() == "parenthesized_expression" {
            let Some(next) = children(inner).into_iter().find(|c| !c.kind().ends_with("comment")) else { return };
            inner = next;
        }
        if inner.kind() == "assignment_expression" && inner.child_by_field_name("operator").is_none_or(|o| self.text(o) == "=") {
            let (Some(left), Some(right)) = (inner.child_by_field_name("left"), inner.child_by_field_name("right")) else { return };
            let range = left.end_byte()..right.start_byte();
            let fix = Fix { title: "Compare with ==".into(), range, text: " == ".into() };
            let details = "`=` stores a value, and `==` compares two values. Here, a comparison is probably meant.".to_owned();
            if matches!(right.kind(), "true" | "false") {
                self.warn(Rule::Suspicious, inner, "This stores a value instead of comparing", details).fixes.push(fix);
            }
        }
    }

    fn empty_body(&mut self, node: Node) {
        let body = node.child_by_field_name("consequence").or(node.child_by_field_name("body"));
        let Some(body) = body.filter(|b| self.text(*b) == ";" && node.kind() == "if_statement") else { return };
        let fix = Fix { title: "Remove the ;".into(), range: body.byte_range(), text: String::new() };
        let details = "The `;` is the whole body of this `if`. What follows always runs, no matter what the condition says.".to_owned();
        self.warn(Rule::Suspicious, body, "This ; ends the if", details).fixes.push(fix);
    }

    /// `if (x) return true; else return false;`
    fn boolean_return(&mut self, node: Node) {
        if node.kind() != "if_statement" {
            return;
        }
        let single = |n: Node| -> Option<bool> {
            let n = if n.kind() == "block" {
                match children(n).as_slice() {
                    [only] => *only,
                    _ => return None,
                }
            } else {
                n
            };
            match (n.kind(), children(n).as_slice()) {
                ("return_statement", [value]) if matches!(value.kind(), "true" | "false") => Some(value.kind() == "true"),
                _ => None,
            }
        };
        let (Some(yes), Some(condition)) = (node.child_by_field_name("consequence"), node.child_by_field_name("condition")) else { return };
        let other = node.child_by_field_name("alternative");
        let after = if other.is_none() { node.next_named_sibling() } else { None };
        let (Some(a), Some(b)) = (single(yes), other.or(after).and_then(single)) else { return };
        // An `else if` is part of a longer chain.
        if a == b || self.code.parent(node).is_some_and(|p| p.kind() == "if_statement") {
            return;
        }
        let Some(inner) = children(condition).into_iter().next().filter(|_| children(condition).len() == 1) else { return };
        let value = self.text(inner).to_owned();
        let simple = matches!(inner.kind(), "identifier" | "method_invocation" | "field_access" | "parenthesized_expression");
        let new = match (a, simple) {
            (true, _) => format!("return {value};"),
            (false, true) => format!("return !{value};"),
            (false, false) => format!("return !({value});"),
        };
        let range = node.start_byte()..other.or(after).map_or(node.end_byte(), |n| n.end_byte());
        let fix = Fix { title: "Return the condition".into(), range, text: new };
        let problem = self.add(Rule::Style, node.start_byte()..node.start_byte() + 2, Severity::Hint, "This can be one return".into(), "The condition is already `true` or `false`, so it can be returned directly.".into());
        problem.fixes.push(fix);
    }

    fn binary(&mut self, node: Node) {
        let (Some(left), Some(right), Some(operator)) = (node.child_by_field_name("left"), node.child_by_field_name("right"), node.child_by_field_name("operator")) else { return };
        let sign = self.text(operator).to_owned();
        let (a, b) = (self.text(left).to_owned(), self.text(right).to_owned());
        let simple = |n: Node| matches!(n.kind(), "identifier" | "field_access" | "this");
        if a == b && simple(left) && matches!(sign.as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "-" | "/") {
            // The usual test for NaN.
            let number = self.sure(left).map(|t| unboxed(&t));
            if sign != "-" && sign != "/" && !matches!(number, Some(Type::Primitive("double" | "float"))) {
                self.warn(Rule::Suspicious, node, "Both sides are the same", format!("`{a}` is compared with itself, so the result never changes. One side is probably wrong."));
            }
            return;
        }
        if matches!(sign.as_str(), "==" | "!=") {
            for (flag, other) in [(left, right), (right, left)] {
                if matches!(flag.kind(), "true" | "false") && self.sure(other) == Some(Type::Primitive("boolean")) {
                    let same = (flag.kind() == "true") == (sign == "==");
                    let text = self.text(other).to_owned();
                    let simple = matches!(other.kind(), "identifier" | "method_invocation" | "field_access" | "parenthesized_expression");
                    let new = match (same, simple) {
                        (true, _) => text,
                        (false, true) => format!("!{text}"),
                        (false, false) => format!("!({text})"),
                    };
                    let fix = Fix { title: format!("Change to {new}"), range: node.byte_range(), text: new };
                    self.add(Rule::Style, node.byte_range(), Severity::Hint, "The comparison is not needed".into(), "The value is already `true` or `false`.".into()).fixes.push(fix);
                    return;
                }
            }
            let types = (self.sure(left), self.sure(right));
            if let (Some(l), Some(r)) = &types {
                let wrapped = |t: &Type| matches!(t, Type::Class { .. }) && unboxed(t) != *t;
                if wrapped(l) && wrapped(r) && l == r && *l != Type::class("java/lang/Boolean") {
                    let not = if sign == "!=" { "!" } else { "" };
                    let fix = simple(left).then(|| Fix { title: "Compare with equals()".into(), range: node.byte_range(), text: format!("{not}{a}.equals({b})") });
                    let details = format!("`{l}` is an object, and `{sign}` only looks whether both are the same object. That works for small numbers such as 100, and then suddenly not anymore for larger ones.");
                    self.warn(Rule::ComparedTexts, node, &format!("{l} objects are compared with '{sign}'"), details).fixes.extend(fix);
                }
            }
            self.size(node, left, right, &sign);
        } else if matches!(sign.as_str(), ">" | "<") {
            self.size(node, left, right, &sign);
        }
    }

    /// `list.size() == 0`
    fn size(&mut self, node: Node, left: Node, right: Node, sign: &str) {
        if self.text(right) != "0" || left.kind() != "method_invocation" {
            return;
        }
        let empty = match sign {
            "==" => true,
            "!=" | ">" => false,
            _ => return,
        };
        let (Some(object), Some(name)) = (left.child_by_field_name("object"), left.child_by_field_name("name")) else { return };
        let asks = matches!(self.text(name), "size" | "length") && arguments(left).is_empty();
        let Some(ty) = self.sure(object).filter(|_| asks) else { return };
        if !self.code.ws.members(&ty).methods.iter().any(|(_, m)| m.name == "isEmpty" && m.params.is_empty() && m.ret == Type::Primitive("boolean")) {
            return;
        }
        let new = format!("{}{}.isEmpty()", if empty { "" } else { "!" }, self.text(object));
        let fix = Fix { title: format!("Change to {new}"), range: node.byte_range(), text: new };
        self.add(Rule::Style, node.byte_range(), Severity::Hint, "isEmpty() says this better".into(), format!("`{ty}` has `isEmpty()`, which is easier to read, and faster for some collections.")).fixes.push(fix);
    }

    /// `double x = a / b` with two whole numbers.
    fn divided(&mut self, ty: Node, value: Node) {
        if !matches!(self.text(ty), "double" | "float") || value.kind() != "binary_expression" || value.child_by_field_name("operator").is_none_or(|o| self.text(o) != "/") {
            return;
        }
        let (Some(left), Some(right)) = (value.child_by_field_name("left"), value.child_by_field_name("right")) else { return };
        let whole = |n: Node| self.sure(n).is_some_and(|t| matches!(unboxed(&t), Type::Primitive("int" | "long" | "short" | "byte")));
        if whole(left) && whole(right) {
            let to = self.text(ty).to_owned();
            let fix = Fix { title: format!("Divide as {to}"), range: left.start_byte()..left.start_byte(), text: format!("({to}) ") };
            self.warn(Rule::Suspicious, value, "The part behind the point gets lost", format!("Both numbers are whole, so the result is a whole number as well: `7 / 2` is `3`. It only becomes a `{to}` after that.")).fixes.push(fix);
        }
    }

    fn diamond(&mut self, ty: Node, value: Node) {
        if ty.kind() != "generic_type" || value.kind() != "object_creation_expression" || children(value).iter().any(|c| c.kind() == "class_body") {
            return;
        }
        let (Some(declared), Some(made)) = (type_arguments(ty), value.child_by_field_name("type").and_then(type_arguments)) else { return };
        if self.text(made) == "<>" || self.text(declared) != self.text(made) {
            return;
        }
        let fix = Fix { title: "Change to <>".into(), range: made.byte_range(), text: "<>".into() };
        self.add(Rule::Style, made.byte_range(), Severity::Hint, "Java knows these types already".into(), "They are the same as those of the variable, so `<>` is enough.".into()).fixes.push(fix);
    }

    fn raw(&mut self, ty: Node) {
        if ty.kind() != "type_identifier" {
            return;
        }
        let Some(Type::Class { name, .. }) = self.code.type_of_node(ty) else { return };
        let Some(class) = self.code.ws.class(&name).filter(|c| !c.type_params.is_empty()) else { return };
        let simple = simple_name(&name).to_owned();
        let params: Vec<&str> = class.type_params.iter().map(|p| p.name.as_str()).collect();
        let details = format!("`{simple}<{}>` says what is inside. Without that, Java can't check it, and wrong values only show up while the program runs.", params.join(", "));
        let fix = Fix { title: format!("Change to {simple}<{}>", vec!["?"; params.len()].join(", ")), range: ty.end_byte()..ty.end_byte(), text: format!("<{}>", vec!["?"; params.len()].join(", ")) };
        self.warn(Rule::Style, ty, &format!("'{simple}' is used without its types"), details).fixes.push(fix);
    }

    fn cast(&mut self, node: Node) {
        let (Some(ty), Some(value)) = (node.child_by_field_name("type"), node.child_by_field_name("value")) else { return };
        let (Some(to), Some(from)) = (self.code.type_of_node(ty), self.sure(value)) else { return };
        // Generic arguments may be the reason for it.
        let plain = |t: &Type| !matches!(t, Type::Class { args, .. } if !args.is_empty());
        if to == from && plain(&to) && self.text(ty) != "var" {
            let fix = Fix { title: "Remove the cast".into(), range: node.byte_range(), text: self.text(value).to_owned() };
            self.add(Rule::Style, node.start_byte()..value.start_byte(), Severity::Hint, "The cast is not needed".into(), format!("The value is {} already.", described(&from))).fixes.push(fix);
        }
    }

    /// `text.trim();` without using the result.
    fn useless(&mut self, node: Node) {
        const RETURNS_NEW: [&str; 18] = [
            "trim", "strip", "replace", "replaceAll", "substring", "toLowerCase", "toUpperCase", "concat", "repeat", "formatted", "split", "indent",
            "equals", "isEmpty", "length", "contains", "startsWith", "endsWith",
        ];
        if self.code.parent(node).is_none_or(|p| p.kind() != "expression_statement") {
            return;
        }
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        let word = self.text(name).to_owned();
        if !RETURNS_NEW.contains(&word.as_str()) || self.sure(object).as_ref().and_then(class_name) != Some(STRING) {
            return;
        }
        let keeps = object.kind() == "identifier" && self.sure(node).as_ref().and_then(class_name) == Some(STRING);
        let object_text = self.text(object).to_owned();
        let fix = keeps.then(|| Fix { title: format!("Store it in {object_text}"), range: node.start_byte()..node.start_byte(), text: format!("{object_text} = ") });
        self.warn(Rule::Suspicious, name, &format!("The result of '{word}' is not used"), "A String never changes. This method gives back a new value, and nobody takes it, so the line does nothing.".into()).fixes.extend(fix);
    }

    fn equals(&mut self, node: Node) {
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        let args = arguments(node);
        let [arg] = args.as_slice() else { return };
        if self.text(name) != "equals" {
            return;
        }
        let (Some(a), Some(b)) = (self.sure(object), self.sure(*arg)) else { return };
        let b = boxed(&b);
        let ws = self.code.ws;
        let is_final = |t: &Type| class_name(t).and_then(|n| ws.class(n)).is_some_and(|c| c.flags & FINAL != 0);
        // Others may have a subclass that is both.
        let both = (is_final(&a) || is_final(&b)) && matches!((&a, &b), (Type::Class { .. }, Type::Class { .. }));
        if both && self.clash(&a, &b) && self.clash(&b, &a) {
            self.warn(Rule::Suspicious, name, "This is never equal", format!("The left side is {}, and the right side is {}. Objects of different classes are practically never equal, so this is always `false`.", described(&a), described(&b)));
        }
    }

    fn simpler_call(&mut self, node: Node) {
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        if self.sure(object).as_ref().and_then(class_name) != Some(STRING) {
            return;
        }
        let args = arguments(node);
        let object_text = self.text(object).to_owned();
        match (self.text(name), args.as_slice()) {
            ("toString", []) => {
                let fix = Fix { title: "Remove toString()".into(), range: object.end_byte()..node.end_byte(), text: String::new() };
                self.add(Rule::Style, name.byte_range(), Severity::Hint, "It is a String already".into(), "`toString()` of a String gives back the same String.".into()).fixes.push(fix);
            }
            ("equals", [arg]) if self.text(*arg) == "\"\"" => {
                let fix = Fix { title: "Change to isEmpty()".into(), range: node.byte_range(), text: format!("{object_text}.isEmpty()") };
                self.add(Rule::Style, node.byte_range(), Severity::Hint, "isEmpty() says this better".into(), "`isEmpty()` does the same and is easier to read.".into()).fixes.push(fix);
            }
            _ => {}
        }
    }
}

fn type_arguments(node: Node<'_>) -> Option<Node<'_>> {
    children(node).into_iter().find(|c| c.kind() == "type_arguments")
}

fn described(ty: &Type) -> String {
    match ty {
        Type::Primitive("void") => "nothing (`void`)".into(),
        _ => format!("of type `{ty}`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, syntax::JavaParser, workspace::tests::project};
    use std::path::Path;

    const MORE: &[(&str, &str)] = &[
        ("ex1", "package java.lang; public class Throwable { public String getMessage() {} }"),
        ("ex2", "package java.lang; public class Exception extends Throwable { public Exception() {} public Exception(String s) {} }"),
        ("ex3", "package java.lang; public class RuntimeException extends Exception { public RuntimeException(Throwable t) {} }"),
        ("ex4", "package java.io; public class IOException extends Exception { public IOException() {} }"),
        ("cl", "package java.lang; public interface AutoCloseable { }"),
        ("db", "package java.lang; public final class Double { }"),
        ("bo", "package java.lang; public final class Boolean { }"),
        ("s2", "package lib; public final class Text { public static int count; private int secret; public final int size = 1; public boolean isEmpty() {} public int size() {} public static Text of(String s) {} public void add(int n, String s) {} public void add(Text t) {} public void read() throws java.io.IOException {} public int length; private void hidden() {} }"),
        ("s3", "package lib; public abstract class Shape { public abstract double area(); } class Hidden { }"),
    ];

    fn problems(src: &str) -> Vec<Problem> {
        let mut files = LIBRARY.to_vec();
        files.extend(MORE);
        files.push(("T.java", src));
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        assert!(!tree.root_node().has_error(), "{src}");
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        crate::analyze(&code)
    }

    fn class(body: &str) -> String {
        format!("import java.util.*; import java.io.IOException; import lib.*; class T {{ int count; static int total; final int fixed = 1; void go() {{ }} static void run(int n, String s, Text text, List<String> names, double d) {{ {body} }} }}")
    }

    /// What is marked, and the message.
    fn found(body: &str) -> Vec<(String, String)> {
        let src = class(body);
        problems(&src).into_iter().map(|p| (src[p.range].to_owned(), p.message)).collect()
    }

    fn one(body: &str, mark: &str, message: &str) {
        assert_eq!(found(body), [(mark.to_owned(), message.to_owned())], "{body}");
    }

    /// The code after the first fix.
    fn fixed(body: &str) -> String {
        let mut src = class(body);
        let all = problems(&src);
        let fix = all[0].fixes.first().unwrap_or_else(|| panic!("{all:?}")).clone();
        src.replace_range(fix.range, &fix.text);
        let at = src.find("double d) { ").unwrap() + 12;
        src[at..].strip_suffix(" } }").unwrap().to_owned()
    }

    #[test]
    fn names_that_do_not_exist() {
        one("int a = nme;", "nme", "Cannot find 'nme'");
        one("text.sizes();", "sizes", "There is no method 'sizes' in Text");
        one("nothing();", "nothing", "There is no method 'nothing' in T");
        one("int a = text.lenght;", "lenght", "There is no field 'lenght' in Text");
        assert_eq!(fixed("text.sizes();"), "text.size();");
        assert_eq!(fixed("int a = text.lenght;"), "int a = text.length;");
        assert_eq!(fixed("int a = naems.size();"), "int a = names.size();");
    }

    #[test]
    fn arguments_that_do_not_fit() {
        one("text.size(1);", "1", "'size' needs 0 arguments, not 1");
        one("text.add();", "()", "'add' can't be called with 0 arguments");
        one("text.add(s, s);", "s", "'add' needs int here, not String");
        one("Text.of(n);", "n", "'of' needs String here, not int");
        one("new Exception(n);", "n", "'Exception' needs String here, not int");
        assert_eq!(fixed("Text.of(n);"), "Text.of(String.valueOf(n));");
    }

    #[test]
    fn values_that_do_not_fit() {
        one("int a = s;", "s", "Needs int, but this is String");
        one("String a = n;", "n", "Needs String, but this is int");
        one("int a = d;", "d", "Needs int, but this is double");
        one("n = text;", "text", "Needs int, but this is Text");
        one("int a = null;", "null", "int can't be null");
        one("int a = names.forEach(null);", "names.forEach(null)", "Needs int, but this is void");
        one("if (n) { }", "n", "Needs a condition, but this is int");
        one("if (n = 1) { }", "n = 1", "This stores a value instead of comparing");
        one("return n;", "n", "A void method can't return a value");
        one("int a = (int) text;", "(int) text", "Text can never be int");
        one("int a = n * s;", "s", "'*' needs numbers, but this is String");
        assert_eq!(fixed("int a = s;"), "int a = Integer.parseInt(s);");
        assert_eq!(fixed("int a = d;"), "int a = (int) d;");
        assert_eq!(fixed("if (n = 1) { }"), "if (n == 1) { }");
    }

    #[test]
    fn objects_and_classes_are_different() {
        one("count = 1;", "count", "'count' needs an object of T");
        one("go();", "go", "'go' needs an object of T");
        one("Text.size();", "size", "'size' needs an object of Text");
        one("new Shape();", "Shape", "'Shape' is abstract");
        one("List<String> l = new List<>();", "List<>", "'List' is an interface");
        one("text.hidden();", "hidden", "'hidden' is private in Text");
        one("int a = text.secret;", "secret", "'secret' is private in Text");
        one("text.size = 2;", "size", "'size' is final");
        one("final int a = 1; a = 2;", "a", "'a' is final");
        one("n.trim();", "trim", "int has no methods");
        one("int a = new int[2].size;", "size", "Arrays have no field 'size'");
    }

    #[test]
    fn exceptions_need_a_plan() {
        one("text.read();", "read", "IOException is not handled");
        one("throw new IOException();", "new IOException()", "IOException is not handled");
        for fine in [
            "try { text.read(); } catch (IOException e) { }",
            "try { text.read(); } catch (Exception e) { }",
            "throw new RuntimeException(null);",
        ] {
            assert_eq!(found(fine), [], "{fine}");
        }
        let all = found("try { text.read(); } catch (IOException e) { text.read(); }");
        assert_eq!(all, [("read".to_owned(), "IOException is not handled".to_owned())], "the catch itself is not inside");
        let src = class("text.read();");
        let fixes = problems(&src).remove(0).fixes;
        let apply = |i: usize| {
            let mut out = src.clone();
            out.replace_range(fixes[i].range.clone(), &fixes[i].text);
            out
        };
        assert!(apply(0).contains("double d) throws IOException {"), "{}", apply(0));
        assert!(apply(1).contains("try {\n    text.read();\n} catch (IOException e) {"), "{}", apply(1));
        assert!((0..2).all(|i| problems(&apply(i)).is_empty()));
    }

    #[test]
    fn code_that_is_probably_wrong() {
        one("s.trim();", "trim", "The result of 'trim' is not used");
        one("if (n > 1); total = 2;", ";", "This ; ends the if");
        one("boolean b = n == n;", "n == n", "Both sides are the same");
        one("double a = n / 2;", "n / 2", "The part behind the point gets lost");
        one("n = n;", "n = n", "The variable is assigned to itself");
        assert_eq!(fixed("s.trim();"), "s = s.trim();");
        assert_eq!(fixed("double a = n / 2;"), "double a = (double) n / 2;");
    }

    #[test]
    fn simpler_ways_to_write_it() {
        assert_eq!(fixed("boolean b = text.size() == 0;"), "boolean b = text.isEmpty();");
        assert_eq!(fixed("boolean b = text.size() > 0;"), "boolean b = !text.isEmpty();");
        assert_eq!(fixed("String a = s.toString();"), "String a = s;");
        assert_eq!(fixed("int a = (int) n;"), "int a = n;");
        assert_eq!(fixed("if (text.isEmpty() == false) { }"), "if (!text.isEmpty()) { }");
        assert_eq!(fixed("List<String> a = new ArrayList<String>();"), "List<String> a = new ArrayList<>();");
        assert_eq!(fixed("List a = names;"), "List<?> a = names;");
        let src = "class T { boolean f(int a) { if (a > 1) return true; return false; } }";
        let all = problems(src);
        let mut after = src.to_owned();
        after.replace_range(all[0].fixes[0].range.clone(), &all[0].fixes[0].text);
        assert_eq!(after, "class T { boolean f(int a) { return a > 1; } }");
    }

    #[test]
    fn overriding_is_checked() {
        let of = |src: &str| -> Vec<String> { problems(src).into_iter().map(|p| p.message).collect() };
        assert_eq!(of("class T extends lib.Shape { @Override public double aera() { return 1; } public double area() { return 1; } }"), ["'aera' overrides nothing", "@Override is missing"]);
        assert!(of("class T extends lib.Shape { @Override public double area() { return 1; } @Override public String toString() { return null; } } record R(int a) { @Override public int a() { return 1; } }").is_empty());
    }

    #[test]
    fn working_code_is_left_alone() {
        for body in [
            "byte b = 1; char c = 65; long l = n; double e = n; float f = 1;",
            "Integer i = n; int j = i; Object o = n; Object[] p = { 1 }; o = names;",
            "String a = s + n; a += n; n += d; String b = null; if (b == null) { }",
            "var x = names.get(0); total = x.trim().length(); names.forEach(z -> z.trim().length());",
            "if (s instanceof String t && t.length() > 1) { } if (!(s instanceof String u)) return; total = u.length();",
            "total = 1; T t = new T(); t.count = 2; t.go(); Text.count = 1;",
            "Shape q = new Shape() { public double area() { return n; } }; q.area();",
            "for (String z : names) { total = z.length(); } List<String> l = new ArrayList<>();",
            "switch (n) { case 1: int k = 2; break; case 2: k = 3; }",
            "Runnable2 r = null; unknown.foo(); r.bar();",
            "int[] a = new int[2]; a[0] = a.length; a.clone();",
            "text.add(text); text.add(1, s); text.add(1, null);",
            "char c = s.length() > 1 ? 'a' : 'b'; int i = 'a'; i = c;",
        ] {
            let all: Vec<_> = found(body).into_iter().filter(|(_, m)| !m.contains("unknown") && !m.contains("used without")).collect();
            assert_eq!(all, [], "{body}");
        }
    }
}

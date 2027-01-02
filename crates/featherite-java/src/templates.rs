//! Suggestions that write more than a name: `sout`, `names.for`, methods to
//! override, and lambdas.

use tree_sitter::Node;

use crate::{
    checks::{indent_at, stub_head},
    classfile::{ABSTRACT, FINAL, PRIVATE, STATIC},
    complete::{plain, Item, Kind},
    infer::{boxed, unboxed, Code, Meaning},
    names::{has_override, hidden_bodies, members_of},
    source::{children, text},
    types::{simple_name, Type},
    workspace::Scope,
};

/// Code with a short name that somebody added, such as a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    pub label: String,
    pub about: String,
    /// `|` is where the cursor goes.
    pub code: String,
    /// Classes that it needs, with their packages.
    pub imports: Vec<String>,
    /// Belongs into a class, and not into a method.
    pub member: bool,
}

fn added(code: &Code, member: bool, outer: &str) -> Vec<Item> {
    let all = code.ws.snippets.iter().filter(|s| s.member == member);
    all.map(|s| Item { also_import: s.imports.clone(), ..template(&s.label, &s.about, &s.code, outer) }).collect()
}

/// `|` in `code` is where the cursor goes. Lines are indented like `outer`.
fn template(label: &str, about: &str, code: &str, outer: &str) -> Item {
    let step = if outer.contains('\t') { "\t" } else { "    " };
    let code = code.replace("    ", step).replace('\n', &format!("\n{outer}"));
    let (before, after) = code.split_once('|').unwrap_or((&code, ""));
    Item {
        detail: about.to_owned(),
        insert: format!("{before}{after}"),
        caret_back: after.chars().count(),
        ..plain(label.to_owned(), Kind::Template)
    }
}

/// Statements with a short name, where a statement can be.
pub(crate) fn statements(code: &Code, at: usize) -> Vec<Item> {
    let outer = indent_at(code.src, at);
    let all = [
        ("sout", "Print a line", "System.out.println(|);"),
        ("serr", "Print an error", "System.err.println(|);"),
        ("soutv", "Print a variable with its name", ""),
        ("fori", "Count in a loop", "for (int i = 0; i < |; i++) {\n    \n}"),
        ("iter", "Go through a collection", ""),
        ("ifn", "If a variable is null", ""),
        ("inn", "If a variable is not null", ""),
        ("trycatch", "Try and catch", "try {\n    |\n} catch (Exception e) {\n    throw new RuntimeException(e);\n}"),
        ("thr", "Throw an exception", "throw new |"),
    ];
    let locals = code.locals(at);
    let object = locals.iter().find(|l| matches!(l.ty, Some(Type::Class { .. } | Type::Array(_))));
    let many = locals.iter().find_map(|l| Some((l, code.element(l.ty.as_ref()?)?)));
    let mut out = Vec::new();
    for (name, about, body) in all {
        let body = match name {
            "soutv" => locals.first().map(|l| format!("System.out.println(\"{0} = \" + {0});|", l.name)),
            "iter" => many.as_ref().map(|(l, ty)| format!("for ({} {} : {}) {{\n    |\n}}", ty, element_name(&l.name, ty), l.name)),
            "ifn" => object.map(|l| format!("if ({} == null) {{\n    |\n}}", l.name)),
            "inn" => object.map(|l| format!("if ({} != null) {{\n    |\n}}", l.name)),
            _ => Some(body.to_owned()),
        };
        out.extend(body.map(|b| template(name, about, &b, &outer)));
    }
    out.extend(added(code, false, &outer));
    out
}

/// `names` holds a `name`.
fn element_name(many: &str, ty: &Type) -> String {
    let single = many.strip_suffix("ies").map(|s| format!("{s}y")).or_else(|| many.strip_suffix('s').map(str::to_owned));
    single.filter(|s| s.len() > 1 && s.chars().all(char::is_alphanumeric)).unwrap_or_else(|| variable_name(ty))
}

fn variable_name(ty: &Type) -> String {
    let name = match ty {
        Type::Class { name, .. } => simple_name(name).to_owned(),
        Type::Array(inner) => return variable_name(inner) + "s",
        Type::Primitive("boolean") => "is".into(),
        Type::Primitive(p) => p[..1].to_owned(),
        _ => "value".into(),
    };
    let mut chars = name.chars();
    let name: String = chars.next().into_iter().flat_map(char::to_lowercase).chain(chars).collect();
    match name.as_str() {
        "string" => "text".into(),
        "integer" | "long" | "double" | "float" | "short" | "byte" => "number".into(),
        "class" => "type".into(),
        "boolean" => "flag".into(),
        "object" => "value".into(),
        _ => name,
    }
}

/// `value.if` and the like, for a value in front of a dot. `node` is the name
/// behind it.
pub(crate) fn behind_value(code: &Code, node: Node, object: Node) -> Vec<Item> {
    let src = code.src;
    let (Some(Meaning::Value(ty)), Some(access)) = (code.meaning(object), code.parent(node)) else { return Vec::new() };
    if ty == Type::Primitive("void") || matches!(object.kind(), "super") {
        return Vec::new();
    }
    let e = text(object, src);
    // It goes, together with the dot.
    let before = src[object.start_byte()..node.start_byte()].chars().count();
    let outer = indent_at(src, object.start_byte());
    let statement = code.parent(access).is_some_and(|p| p.kind() == "expression_statement");
    let simple = matches!(object.kind(), "identifier" | "method_invocation" | "field_access" | "parenthesized_expression" | "this" | "array_access" | "string_literal");
    let boolean = unboxed(&ty) == Type::Primitive("boolean");
    let is_object = !matches!(ty, Type::Primitive(_));
    let mut out = Vec::new();
    let mut add = |name: &str, about: &str, body: String| {
        out.push(Item { before, ..template(name, about, &body, &outer) });
    };
    if boolean {
        let not = if simple { format!("!{e}|") } else { format!("!({e})|") };
        add("not", "The opposite", not);
    }
    add("par", "In brackets", format!("({e})|"));
    add("cast", "As another type", format!("((|) {e})"));
    if is_object && ty != Type::class("java/lang/String") {
        add("str", "As a String", format!("String.valueOf({e})|"));
    }
    if !statement {
        return out;
    }
    let all = code.ws.hierarchy(&ty);
    let throwable = all.iter().any(|(c, _)| c.name == "java/lang/Throwable");
    add("return", "Return it", format!("return {e};|"));
    add("sout", "Print it", format!("System.out.println({e});|"));
    let class = code.class_around(node);
    let scope = Scope { file: code.file, class: class.as_deref() };
    let type_name = crate::checks::type_text(code.ws, &ty, scope);
    let type_name = if type_name.contains('.') || type_name.contains('?') || matches!(ty, Type::Var(_)) { "var".to_owned() } else { type_name };
    let taken: Vec<String> = code.locals(node.start_byte()).into_iter().map(|l| l.name).collect();
    let free = |name: String| -> String {
        if !taken.contains(&name) && !crate::rename::RESERVED.contains(&name.as_str()) {
            return name;
        }
        (2..).map(|n| format!("{name}{n}")).find(|n| !taken.contains(n)).expect("numbers don't end")
    };
    add("var", "Store it in a variable", format!("{type_name} {} = {e};|", free(result_name(object, src).unwrap_or_else(|| variable_name(&ty)))));
    if boolean {
        add("if", "If it is true", format!("if ({e}) {{\n    |\n}}"));
        add("while", "While it is true", format!("while ({e}) {{\n    |\n}}"));
    }
    if is_object {
        add("null", "If it is null", format!("if ({e} == null) {{\n    |\n}}"));
        add("notnull", "If it is not null", format!("if ({e} != null) {{\n    |\n}}"));
    }
    if let Some(element) = code.element(&ty) {
        let name = free(element_name(if object.kind() == "identifier" { e } else { "" }, &element));
        let shown = crate::checks::type_text(code.ws, &element, scope);
        let shown = if shown.contains(['.', '?']) { "var".to_owned() } else { shown };
        add("for", "Go through it", format!("for ({shown} {name} : {e}) {{\n    |\n}}"));
    }
    let count = match &ty {
        Type::Array(_) => Some(format!("{e}.length")),
        Type::Primitive("int" | "short" | "byte" | "long") => Some(e.to_owned()),
        _ if all.iter().any(|(c, _)| c.name == "java/util/Collection" || c.name == "java/util/List") => Some(format!("{e}.size()")),
        _ => None,
    };
    if let Some(count) = count {
        add("fori", "Count up to it", format!("for (int i = 0; i < {count}; i++) {{\n    |\n}}"));
    }
    if throwable {
        add("throw", "Throw it", format!("throw {e};|"));
    }
    add("try", "Try and catch", format!("try {{\n    {e};|\n}} catch (Exception e) {{\n    throw new RuntimeException(e);\n}}"));
    out
}

/// `player.getName()` is a `name`.
fn result_name(value: Node, src: &str) -> Option<String> {
    let name = text(value.child_by_field_name("name").filter(|_| value.kind() == "method_invocation")?, src);
    let rest = ["get", "find", "create", "to"].iter().find_map(|p| name.strip_prefix(p)).filter(|r| r.starts_with(char::is_uppercase))?;
    let mut chars = rest.chars();
    Some(chars.next().into_iter().flat_map(char::to_lowercase).chain(chars).collect())
}

/// What can be written directly inside of a class: methods to override, and
/// getters and setters of its fields.
pub(crate) fn members(code: &Code, node: Node) -> Vec<Item> {
    let hidden = hidden_bodies(code, node);
    let outer = indent_at(code.src, node.start_byte());
    let mut out = vec![
        template("psvm", "The method where a program starts", "public static void main(String[] args) {\n    |\n}", &outer),
        template("main", "The method where a program starts", "public static void main(String[] args) {\n    |\n}", &outer),
        template("psfs", "A constant text", "public static final String |", &outer),
        template("psfi", "A constant number", "public static final int |", &outer),
    ];
    out.extend(added(code, true, &outer));
    let Some(name) = code.class_around(node) else { return out };
    let Some(class) = code.ws.class(&name) else { return out };
    let scope = Scope { file: code.file, class: Some(&name) };
    let own: Vec<(String, usize)> = match hidden.first() {
        None => class.methods.iter().map(|m| (m.name.clone(), m.params.len())).collect(),
        Some(body) => {
            let all = members_of(*body).into_iter().filter(|m| m.kind() == "method_declaration");
            all.filter_map(|m| Some((text(m.child_by_field_name("name")?, code.src).to_owned(), children(m.child_by_field_name("parameters")?).len()))).collect()
        }
    };
    let supers = match hidden.first() {
        None => class.supers.clone(),
        Some(body) => crate::names::super_types(code, *body),
    };
    // An annotation in front is there already.
    let annotated = code.parent(node).is_some_and(|d| has_override(code.src, d));
    let object = [Type::object()];
    for ty in supers.iter().chain(&object) {
        for (owner, m) in &code.ws.members(ty).methods {
            let key = (m.name.clone(), m.params.len());
            if m.name == "<init>" || m.flags & (STATIC | FINAL | PRIVATE) != 0 || own.contains(&key) || out.iter().any(|i| i.label == m.name && i.params == m.params_text()) {
                continue;
            }
            let head = stub_head(code.ws, m, scope);
            let needed = m.flags & ABSTRACT != 0;
            let args: Vec<&str> = m.params.iter().map(|p| p.name.as_str()).collect();
            let call = format!("super.{}({});", m.name, args.join(", "));
            let body = match (&m.ret, needed) {
                (Type::Primitive("void"), true) => "|".to_owned(),
                (Type::Primitive("void"), false) => format!("{call}|"),
                (Type::Primitive("boolean"), true) => "return false;|".into(),
                (Type::Primitive(_), true) => "return 0;|".into(),
                (_, true) => "return null;|".into(),
                (_, false) => format!("return {call}|"),
            };
            let front = if annotated { "" } else { "@Override\n" };
            let item = template(&m.name, "", &format!("{front}{head} {{\n    {body}\n}}"), &outer);
            out.push(Item {
                params: m.params_text(),
                detail: format!("override, from {}", simple_name(&owner.name)),
                deprecated: m.deprecated,
                // Those that are missing come first.
                flags: m.flags & ABSTRACT,
                ..item
            });
        }
    }
    if hidden.is_empty() {
        for f in class.fields.iter().filter(|f| f.flags & STATIC == 0) {
            let mut chars = f.name.chars();
            let capital: String = chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect();
            let ty = crate::checks::type_text(code.ws, &f.ty, scope);
            let getter = format!("{}{capital}", if f.ty == Type::Primitive("boolean") { "is" } else { "get" });
            if !own.iter().any(|m| m.0 == getter) {
                out.push(Item { params: "()".into(), ..template(&getter, "getter", &format!("public {ty} {getter}() {{\n    return {};\n}}|", f.name), &outer) });
            }
            let setter = format!("set{capital}");
            if f.flags & FINAL == 0 && !own.iter().any(|m| m.0 == setter) {
                out.push(Item { params: format!("({ty} {})", f.name), ..template(&setter, "setter", &format!("public void {setter}({ty} {0}) {{\n    this.{0} = {0};\n}}|", f.name), &outer) });
            }
        }
    }
    out
}

/// `(a, b) -> ` where a function is expected.
pub(crate) fn lambda(code: &Code, at: usize, expected: &Type) -> Option<Item> {
    let function = code.functional_method(expected)?;
    let taken: Vec<String> = code.locals(at).into_iter().map(|l| l.name).collect();
    let mut names: Vec<String> = Vec::new();
    for p in &function.params {
        // Names such as `t` from a library say nothing.
        let name = if p.name.len() > 2 { p.name.clone() } else { variable_name(&boxed(&crate::infer::without_wildcard(p.ty.clone()))) };
        let used = |n: &String| taken.contains(n) || names.contains(n) || crate::rename::RESERVED.contains(&n.as_str());
        let name = if used(&name) { (2..).map(|n| format!("{name}{n}")).find(|n| !used(n))? } else { name };
        names.push(name);
    }
    let params = match names.as_slice() {
        [one] => one.clone(),
        all => format!("({})", all.join(", ")),
    };
    Some(Item { detail: format!("for {expected}"), insert: format!("{params} -> "), ..plain(format!("{params} -> "), Kind::Template) })
}

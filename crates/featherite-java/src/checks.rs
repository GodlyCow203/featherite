//! Quick checks that don't need javac. A missed problem is fine, a false one
//! is not: whenever something could not be worked out, nothing is reported.

use std::{collections::HashSet, ops::Range};

use tree_sitter::Node;

use crate::{
    classfile::{ABSTRACT, ANNOTATION, INTERFACE, PROTECTED, PUBLIC, STATIC, VARARGS},
    complete::import_edit,
    infer::{is_class, Code},
    model::{ClassInfo, Method},
    names::{
        class_named, creation_qualifier, hidden_bodies, is_known, is_listed, is_type_parameter, local_class, members_of,
        see, super_types, Found,
    },
    navigate::Target,
    rename::RESERVED,
    source::{children, text},
    types::{simple_name, Bound, Type},
    usages::{inherited_all, is_declaration, mentions},
    workspace::{Scope, Workspace},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// One replacement that solves a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub range: Range<usize>,
    pub message: String,
    pub severity: Severity,
    /// Different ways to solve it, the most likely one first.
    pub fixes: Vec<Fix>,
}

/// More imports than this are no help in choosing one.
const MAX_IMPORTS: usize = 8;

/// All problems of a file, in source order.
pub fn check(code: &Code) -> Vec<Problem> {
    // Without the JDK nearly everything would look unknown.
    check_with(code, code.ws.class_path().contains("java/lang/Object"))
}

fn check_with(code: &Code, has_libraries: bool) -> Vec<Problem> {
    let mut out = Vec::new();
    unused_imports(code, &mut out);
    if has_libraries {
        let mut names = Vec::new();
        collect_names(code.tree.root_node(), &mut names);
        unknown_classes(code, &names, &mut out);
        missing_methods(code, &mut out);
        deprecated(code, &names, &mut out);
    }
    out.sort_by_key(|p| p.range.start);
    out
}

/// Every identifier outside of package and import lines.
fn collect_names<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "identifier" | "type_identifier" => out.push(node),
            "package_declaration" | "import_declaration" | "module_declaration" => {}
            _ => stack.extend(children(node).into_iter().rev()),
        }
    }
}

fn unused_imports(code: &Code, out: &mut Vec<Problem>) {
    let root = code.tree.root_node();
    // In broken code, names may be missing from the tree.
    if root.has_error() {
        return;
    }
    let all = children(root);
    let imports: Vec<Node> = all.iter().filter(|n| n.kind() == "import_declaration").copied().collect();
    // Comments count as well, since Javadoc uses imports for its links.
    let rest = {
        let (mut rest, mut end) = (String::new(), 0);
        for i in &imports {
            rest.push_str(&code.src[end..i.start_byte()]);
            rest.push('\n');
            end = i.end_byte();
        }
        rest + &code.src[end..]
    };
    let mut seen = HashSet::new();
    for import in imports {
        let parts = children(import);
        let Some(path) = parts.iter().find(|c| c.kind().ends_with("identifier")) else { continue };
        let wildcard = parts.iter().any(|c| c.kind() == "asterisk");
        let path = text(*path, code.src);
        let is_static = import.children(&mut import.walk()).any(|c| c.kind() == "static");
        let again = !seen.insert((path, is_static, wildcard));
        let name = path.rsplit('.').next().unwrap_or(path).trim();
        if !again && (wildcard || mentions(&rest, name)) {
            continue;
        }
        let message = if again { "This is imported twice." } else { "This import is not used." };
        out.push(Problem {
            range: import.byte_range(),
            message: message.to_owned(),
            severity: Severity::Warning,
            fixes: vec![Fix {
                title: "Remove the import".to_owned(),
                range: whole_line(code.src, import.byte_range()),
                text: String::new(),
            }],
        });
    }
}

/// Extends a range to its full line, if nothing else is on that line.
fn whole_line(src: &str, range: Range<usize>) -> Range<usize> {
    let start = src[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let end = src[range.end..].find('\n').map_or(src.len(), |i| range.end + i + 1);
    let alone = src[start..range.start].trim().is_empty() && src[range.end..end].trim().is_empty();
    if alone { start..end } else { range }
}

/// Whether the code right around a node has a syntax error, which may turn
/// any word into a type.
fn is_broken(code: &Code, node: Node) -> bool {
    let mut current = node;
    while let Some(parent) = code.parent(current) {
        if parent.is_error() {
            return true;
        }
        if matches!(parent.kind(), "block" | "class_body" | "interface_body" | "program" | "enum_body") {
            break;
        }
        current = parent;
    }
    current.has_error()
}

fn unknown_classes(code: &Code, names: &[Node], out: &mut Vec<Problem>) {
    if !wildcards_known(code) {
        return;
    }
    let mut supers_known: Vec<(usize, bool)> = Vec::new();
    for node in names {
        if code.is_stopped() {
            return;
        }
        let name = text(*node, code.src);
        let Some(parent) = code.parent(*node) else { continue };
        let first = parent.named_child(0) == Some(*node);
        let uppercase = name.starts_with(char::is_uppercase);
        let annotation = parent.kind().ends_with("annotation") && first;
        let qualifier = matches!(parent.kind(), "method_invocation" | "field_access")
            && parent.child_by_field_name("object") == Some(*node);
        let is_type = node.kind() == "type_identifier" && parent.kind() != "type_parameter";
        // `a.b.C` starts with a package, which looks like a type.
        let scoped = parent.kind() == "scoped_type_identifier";
        if !(is_type || annotation || qualifier)
            || (scoped && !(first && uppercase))
            || (qualifier && !uppercase)
            || name == "var"
        {
            continue;
        }
        if class_named(code, *node, name).is_some()
            || is_type_parameter(code, *node, name)
            || local_class(code, *node, name).is_some()
            || code.file.imports.iter().any(|i| i.path.rsplit('.').next() == Some(name))
            || in_qualified_creation(code, *node)
            || is_broken(code, *node)
        {
            continue;
        }
        if qualifier && !matches!(see(code, *node).found, Found::Unknown) {
            continue;
        }
        // The class could be nested in a super type that was not found.
        if !all_supers_known(code, *node, &mut supers_known) {
            continue;
        }
        let candidates = candidates(code, name, annotation);
        // Without a candidate, a qualifier could be a field that is missing.
        if qualifier && candidates.is_empty() {
            continue;
        }
        let fixes = candidates.iter().filter_map(|class| {
            let class = class.replace(['/', '$'], ".");
            let (at, line) = import_edit(code.src, &class)?;
            Some(Fix { title: format!("Import {class}"), range: at..at, text: line })
        });
        out.push(Problem {
            range: node.byte_range(),
            message: format!("The class \"{name}\" was not found."),
            severity: Severity::Error,
            fixes: fixes.collect(),
        });
    }
}

/// Whether the node is the class in `outer.new Inner()`, which is looked up
/// in the type of `outer`.
fn in_qualified_creation(code: &Code, node: Node) -> bool {
    let mut current = node;
    while let Some(parent) = code.parent(current).filter(|p| {
        matches!(p.kind(), "generic_type" | "scoped_type_identifier" | "object_creation_expression")
    }) {
        if parent.child_by_field_name("type") == Some(current) {
            return creation_qualifier(parent).is_some();
        }
        current = parent;
    }
    false
}

/// Whether every `import a.b.*` leads to something that is known.
fn wildcards_known(code: &Code) -> bool {
    code.file.imports.iter().filter(|i| i.wildcard).all(|i| {
        let package = i.path.replace('.', "/");
        let own = || code.ws.files().any(|(_, f)| f.package == package);
        code.ws.qualified(&i.path).is_some_and(|class| is_known(code.ws, &Type::class(class)))
            || code.ws.class_path().in_package(&package).next().is_some()
            || own()
    })
}

fn all_supers_known(code: &Code, node: Node, known: &mut Vec<(usize, bool)>) -> bool {
    let mut current = code.parent(node);
    while let Some(n) = current {
        if is_class(n) && is_listed(code, n) {
            let id = n.start_byte();
            let result = known.iter().find(|(at, _)| *at == id).map(|(_, k)| *k);
            let result = result.unwrap_or_else(|| {
                let class = code.class_around(n);
                let result = class.is_some_and(|c| is_known(code.ws, &Type::class(c)));
                known.push((id, result));
                result
            });
            // A name in the `extends` part itself is not inherited.
            let in_body =
                n.child_by_field_name("body").is_some_and(|b| b.byte_range().contains(&node.start_byte()));
            if !result && in_body {
                return false;
            }
        }
        current = code.parent(n);
    }
    hidden_bodies(code, node).into_iter().all(|body| {
        let declared = body.kind() == "class_body" || !has_unread_super(code, body);
        let supers = super_types(code, body);
        declared
            && (body.kind() != "class_body" || !supers.is_empty())
            && supers.iter().all(|t| is_known(code.ws, t))
    })
}

fn has_unread_super(code: &Code, class: Node) -> bool {
    let wanted = children(class)
        .into_iter()
        .filter(|c| matches!(c.kind(), "superclass" | "super_interfaces" | "extends_interfaces"))
        .count();
    wanted > super_types(code, class).len()
}

/// Classes called `name` that could be imported, the most likely one first.
fn candidates(code: &Code, name: &str, annotation: bool) -> Vec<String> {
    const INTERNAL: [&str; 5] = ["sun/", "com/sun/", "jdk/", "org/graalvm/", "META-INF/"];
    let usable = |class: &str| {
        if INTERNAL.iter().any(|p| class.starts_with(p)) || !class.contains('/') {
            return false;
        }
        let parts = class.match_indices('$').map(|(i, _)| &class[..i]).chain([class]);
        let public = parts.clone().all(|c| code.ws.class(c).is_some_and(|c| c.flags & PUBLIC != 0));
        let kind = code.ws.class(class).is_some_and(|c| !annotation || c.flags & ANNOTATION != 0);
        public && kind
    };
    let rank = |class: &str| match class {
        c if c.starts_with("java/util/") => 1,
        c if c.starts_with("java/") => 2,
        c if code.ws.source_of(c).is_some() => 0,
        _ => 3,
    };
    let exact = code.ws.classes_with_prefix(name).filter(|c| simple_name(c) == name);
    let mut found: Vec<String> = exact.filter(|c| usable(c)).map(str::to_owned).collect();
    found.sort_by_key(|c| (rank(c), c.contains('$'), c.len()));
    found.truncate(MAX_IMPORTS);
    found
}

fn missing_methods(code: &Code, out: &mut Vec<Problem>) {
    // Lombok writes methods that are not in the source.
    if code.file.imports.iter().any(|i| i.path.starts_with("lombok")) {
        return;
    }
    let mut stack = vec![code.tree.root_node()];
    while let Some(node) = stack.pop() {
        stack.extend(children(node));
        if matches!(node.kind(), "class_declaration" | "enum_declaration" | "record_declaration")
            && is_listed(code, node)
            && !node.has_error()
        {
            out.extend(missing_in(code, node));
        }
    }
}

fn missing_in(code: &Code, node: Node) -> Option<Problem> {
    let name = code.class_around(node)?;
    let class = code.ws.class(&name)?;
    if class.flags & (ABSTRACT | INTERFACE) != 0 || !is_known(code.ws, &Type::class(&name)) {
        return None;
    }
    let body = node.child_by_field_name("body")?;
    let constant_with_body = |m: &Node| {
        m.kind() == "enum_constant" && m.child_by_field_name("body").is_some()
    };
    // The constants of an enum may have the methods instead.
    if members_of(body).iter().any(constant_with_body) {
        return None;
    }
    let missing = missing_from(code.ws, &class)?;
    let first = missing.first()?;
    let scope = Scope { file: code.file, class: Some(&name) };
    let shown = |(owner, m): &(String, Method)| {
        let types: Vec<String> = m.params.iter().map(|p| p.ty.to_string()).collect();
        format!("{}({}) from {}", m.name, types.join(", "), simple_name(owner))
    };
    let more = match missing.len() {
        1 => String::new(),
        2 => " and one more method".to_owned(),
        n => format!(" and {} more methods", n - 1),
    };
    let message = format!("\"{}\" has to implement {}{more}.", simple_name(&name), shown(first));
    let title = match missing.len() {
        1 => format!("Implement {}", first.1.name),
        n => format!("Implement {n} methods"),
    };
    let fix = insert_stubs(code, body, &missing, scope, title);
    let range = node.child_by_field_name("name")?.byte_range();
    Some(Problem { range, message, severity: Severity::Error, fixes: fix.into_iter().collect() })
}

/// Abstract methods without an implementation. Methods with the same name
/// and number of parameters count as one, since a type may be known by
/// different names.
fn missing_from(ws: &Workspace, class: &ClassInfo) -> Option<Vec<(String, Method)>> {
    let all = inherited_all(ws, &class.name);
    let concrete: HashSet<(&str, usize)> = all
        .iter()
        .filter(|(_, m)| m.flags & (ABSTRACT | STATIC) == 0)
        .map(|(_, m)| (m.name.as_str(), m.params.len()))
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (owner, m) in &all {
        let key = (m.name.as_str(), m.params.len());
        if m.flags & ABSTRACT != 0 && !concrete.contains(&key) && seen.insert(key) {
            // Nobody outside the package can implement such a method.
            let package = |c: &str| c.rsplit_once('/').map(|(p, _)| p.to_owned());
            if m.flags & (PUBLIC | PROTECTED) == 0 && package(owner) != package(&class.name) {
                return None;
            }
            out.push((owner.clone(), m.clone()));
        }
    }
    Some(out)
}

fn insert_stubs(
    code: &Code,
    body: Node,
    missing: &[(String, Method)],
    scope: Scope,
    title: String,
) -> Option<Fix> {
    let src = code.src;
    let close = body.end_byte().checked_sub(1).filter(|i| src[*i..].starts_with('}'))?;
    let line_of = |at: usize| src[..at].rfind('\n').map_or(0, |i| i + 1);
    let indent_of = |at: usize| {
        let line = &src[line_of(at)..];
        line[..line.len() - line.trim_start_matches([' ', '\t']).len()].to_owned()
    };
    let class = code.parent(body)?;
    let outer = indent_of(class.start_byte());
    let inner = if outer.contains('\t') { format!("{outer}\t") } else { format!("{outer}    ") };
    let step = &inner[outer.len()..];
    let mut stubs = Vec::new();
    for (_, m) in missing {
        let head = stub_head(code.ws, m, scope);
        let value = match &m.ret {
            Type::Primitive("void") => None,
            Type::Primitive("boolean") => Some("false"),
            Type::Primitive(_) => Some("0"),
            _ => Some("null"),
        };
        let line = value.map_or_else(String::new, |v| format!("{inner}{step}return {v};\n"));
        stubs.push(format!("{inner}@Override\n{inner}{head} {{\n{line}{inner}}}\n"));
    }
    let stubs = stubs.join("\n");
    let before = &src[body.start_byte() + 1..close];
    let content_end = body.start_byte() + 1 + before.trim_end().len();
    let empty = before.trim().is_empty();
    // A constant list without `;` can't be followed by methods.
    let unfinished_enum = body.kind() == "enum_body"
        && !children(body).iter().any(|c| c.kind() == "enum_body_declarations");
    let text = match (empty, unfinished_enum) {
        (_, true) => format!(";\n\n{stubs}{outer}"),
        (true, _) => format!("\n{stubs}{outer}"),
        (false, _) => format!("\n\n{stubs}{outer}"),
    };
    // A line comment at the end would swallow what follows it.
    let ends_in_comment = children(body).last().is_some_and(|c| c.kind() == "line_comment");
    let text = if unfinished_enum && ends_in_comment { format!("\n{text}") } else { text };
    Some(Fix { title, range: content_end..close, text })
}

fn stub_head(ws: &Workspace, m: &Method, scope: Scope) -> String {
    let access = match m.flags {
        f if f & PUBLIC != 0 => "public ",
        f if f & PROTECTED != 0 => "protected ",
        _ => "",
    };
    let shown = |t: &Type| type_text(ws, t, scope);
    let type_params: Vec<String> = m
        .type_params
        .iter()
        .map(|p| match &p.bound {
            bound if *bound == Type::object() => p.name.clone(),
            bound => format!("{} extends {}", p.name, shown(bound)),
        })
        .collect();
    let generic = if type_params.is_empty() {
        String::new()
    } else {
        format!("<{}> ", type_params.join(", "))
    };
    let mut used: Vec<String> = Vec::new();
    let last = m.params.len().wrapping_sub(1);
    let mut params = Vec::new();
    for (i, p) in m.params.iter().enumerate() {
        let mut name = p.name.clone();
        let mut number = 2;
        while RESERVED.contains(&name.as_str()) || used.contains(&name) || name.is_empty() {
            name = format!("{}{number}", p.name);
            if p.name.is_empty() {
                name = format!("value{number}");
            }
            number += 1;
        }
        params.push(match &p.ty {
            Type::Array(inner) if i == last && m.flags & VARARGS != 0 => {
                format!("{}... {name}", shown(inner))
            }
            ty => format!("{} {name}", shown(ty)),
        });
        used.push(name);
    }
    format!("{access}{generic}{} {}({})", shown(&m.ret), m.name, params.join(", "))
}

/// A type the way it has to be written at a place, with the full name of
/// classes that are not imported there.
fn type_text(ws: &Workspace, ty: &Type, scope: Scope) -> String {
    match ty {
        Type::Class { name, args } => {
            let mut text = class_text(ws, name, scope);
            if !args.is_empty() {
                let args: Vec<String> = args.iter().map(|a| type_text(ws, a, scope)).collect();
                text.push_str(&format!("<{}>", args.join(", ")));
            }
            text
        }
        Type::Array(inner) => format!("{}[]", type_text(ws, inner, scope)),
        Type::Wildcard(Bound::Extends(t)) => format!("? extends {}", type_text(ws, t, scope)),
        Type::Wildcard(Bound::Super(t)) => format!("? super {}", type_text(ws, t, scope)),
        _ => ty.to_string(),
    }
}

fn class_text(ws: &Workspace, class: &str, scope: Scope) -> String {
    // `Map.Entry` works if only Map is imported.
    let start = class.rfind('/').map_or(0, |i| i + 1);
    let own = class[start..].replace('$', ".");
    let parts: Vec<&str> = own.split('.').collect();
    (0..parts.len())
        .rev()
        .map(|i| parts[i..].join("."))
        .find(|short| ws.resolve_class(short, scope).as_deref() == Some(class))
        .unwrap_or_else(|| class.replace(['/', '$'], "."))
}

fn deprecated(code: &Code, names: &[Node], out: &mut Vec<Problem>) {
    let here = |class: &str| class.split('$').next().map(str::to_owned);
    for node in names {
        if code.is_stopped() {
            return;
        }
        if is_declaration(*node) || is_silenced(code, *node) {
            continue;
        }
        let seen = see(code, *node);
        if !seen.sure {
            continue;
        }
        let Found::Target(target) = &seen.found else { continue };
        let (class, is_it) = match target {
            Target::Local { .. } => continue,
            Target::Class(class) => (class, code.ws.class(class).is_some_and(|c| c.deprecated)),
            Target::Field { class, field } => (class, field.deprecated),
            Target::Method { class, method } => {
                let of_class = method.name == "<init>"
                    && code.ws.class(class).is_some_and(|c| c.deprecated);
                (class, method.deprecated || of_class)
            }
        };
        // Java allows it inside of the class itself.
        if !is_it || code.class_around(*node).as_deref().and_then(here) == here(class) {
            continue;
        }
        out.push(Problem {
            range: node.byte_range(),
            message: format!("\"{}\" is deprecated.", target.name()),
            severity: Severity::Warning,
            fixes: Vec::new(),
        });
    }
}

/// Whether a declaration around the node is deprecated as well, or asks for
/// no warnings.
fn is_silenced(code: &Code, node: Node) -> bool {
    let mut current = code.parent(node);
    while let Some(n) = current {
        // They come first. A class body can have thousands of other children.
        let modifiers = n.named_child(0).filter(|c| c.kind() == "modifiers");
        for a in modifiers.map_or_else(Vec::new, children) {
            let name = a.child_by_field_name("name").map_or("", |n| text(n, code.src));
            let arguments = a.child_by_field_name("arguments").map_or("", |n| text(n, code.src));
            let silent = ["deprecation", "removal", "all"]
                .iter()
                .any(|word| arguments.contains(&format!("\"{word}\"")));
            if name.ends_with("Deprecated") || (name.ends_with("SuppressWarnings") && silent) {
                return true;
            }
        }
        current = code.parent(n);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, usages::tests::read, workspace::tests::project};
    use std::path::Path;

    const MORE: &[(&str, &str)] = &[
        ("Runnable", "package java.lang; public interface Runnable { void run(); }"),
        ("Deprecated", "package java.lang; public @interface Deprecated {}"),
        ("Suppress", "package java.lang; public @interface SuppressWarnings { String[] value(); }"),
        ("awt", "package java.awt; public class List {}"),
        ("Record", "package java.lang; public abstract class Record {}"),
        ("Enum", "package java.lang; public abstract class Enum<E> {}"),
    ];

    fn problems_in(files: &[(&str, &str)], has_libraries: bool) -> Vec<Problem> {
        let mut all = LIBRARY.to_vec();
        all.extend(MORE);
        all.extend(files);
        let ws = project(&all);
        let (path, src) = files[0];
        let (tree, _) = read(src);
        let code = Code::new(&ws, ws.file(Path::new(path)).unwrap(), src, &tree);
        check_with(&code, has_libraries)
    }

    fn problems(src: &str) -> Vec<Problem> {
        problems_in(&[("T.java", src)], true)
    }

    fn clean(src: &str) {
        assert_eq!(problems(src), [], "in {src}");
    }

    /// The name each problem is at, and its message.
    fn shown(src: &str) -> Vec<(String, String)> {
        problems(src).into_iter().map(|p| (src[p.range].to_owned(), p.message)).collect()
    }

    fn fixed(src: &str, fix: &Fix) -> String {
        let mut out = src.to_owned();
        out.replace_range(fix.range.clone(), &fix.text);
        out
    }

    #[test]
    fn unknown_classes_offer_imports() {
        let src = "package p;\n\nclass T {\n    List<String> l;\n}\n";
        let found = problems(src);
        assert_eq!(found.len(), 1);
        assert_eq!(&src[found[0].range.clone()], "List");
        assert_eq!(found[0].severity, Severity::Error);
        let titles: Vec<_> = found[0].fixes.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(titles, ["Import java.util.List", "Import java.awt.List"]);
        let after = fixed(src, &found[0].fixes[0]);
        assert_eq!(after, "package p;\n\nimport java.util.List;\n\nclass T {\n    List<String> l;\n}\n");
        clean(&after);
    }

    #[test]
    fn unknown_classes_in_all_places() {
        let names = |src: &str| -> Vec<String> { shown(src).into_iter().map(|p| p.0).collect() };
        assert_eq!(names("class T { Strng s; void f(Objct o) { new Foo(); Bar[] b = (Baz) null; } }"), ["Strng", "Objct", "Foo", "Bar", "Baz"]);
        assert_eq!(names("@Missing class T { }"), ["Missing"]);
        assert_eq!(names("class T { int f() { return List.of(1).size(); } }"), ["List"]);
        assert_eq!(names("class T { Map.Entry<String, String> e; }"), ["Map"]);
    }

    #[test]
    fn names_that_only_look_unknown() {
        clean("class T { class In {} In a = new T().new In(); Object b = missing.new Deep<String>(); }");
        clean("import java.util.Map; class T { void f() { class L implements Map.Entry<String, String>, Outer.A { public String getKey() { return null; } public String getValue() { return null; } B b; } } } interface Outer { class B {} interface A extends Outer {} }");
        clean("import java.util.*; class T<X> { List<X> l; Map.Entry<X, X> e; <Y> Y f(Y y) { var z = y; return z; } }");
        clean("class T { java.util.List<String> l; void f() { class L { L next; } L l = new L(); } }");
        clean("class T { class In { Deep d; class Deep {} } In.Deep d; Object o = missing.thing(); }");
        // The import shows that only the library is missing.
        clean("import gone.Foo; class T { Foo f; Foo.Bar g; }");
        // Each of these may bring in the class.
        clean("import gone.*; class T { Foo f; }");
        clean("import static gone.Names.*; class T { Foo f; }");
        clean("class T extends gone.Base { Foo f; class In { Foo g; } }");
        clean("class T { void f() { new gone.Base() { Foo f; }; } }");
        // A constant or field that can't be seen looks like a class.
        clean("class T { void f() { Unknown.go(); } }");
    }

    #[test]
    fn unfinished_code_has_no_unknown_classes() {
        clean("class T { void f() { Strng } }");
        clean("class T { Strng }");
    }

    #[test]
    fn nothing_is_unknown_without_libraries() {
        let src = "class T implements Runnable { Foo f; }";
        assert_eq!(problems_in(&[("T.java", src)], false), []);
        let jar = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.jar");
        let (class_path, _) = crate::classpath::ClassPath::load(None, &[jar]);
        let (tree, file) = read(src);
        let mut ws = Workspace::new(class_path);
        ws.set_file(Path::new("T.java"), file);
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        assert_eq!(check(&code), []);
    }

    #[test]
    fn unused_imports_can_be_removed() {
        let src = "package p;\n\nimport java.util.List;\nimport java.util.Map;\n\nclass T { Map<String, String> m; }\n";
        let found = problems(src);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Warning);
        let after = fixed(src, &found[0].fixes[0]);
        assert_eq!(after, "package p;\n\nimport java.util.Map;\n\nclass T { Map<String, String> m; }\n");
        let two = "import java.util.List; import java.util.Map; class T { Map<String, String> m; }";
        assert_eq!(fixed(two, &problems(two)[0].fixes[0]), " import java.util.Map; class T { Map<String, String> m; }");
        assert_eq!(shown("import java.util.Map; import java.util.Map; class T { Map<String, String> m; }").len(), 1);
    }

    #[test]
    fn imports_used_in_other_ways() {
        clean("import java.util.List; /** See {@link List}. */ class T { }");
        clean("import java.util.Map.Entry; class T { Entry<String, String> e; }");
        clean("import static java.lang.String.valueOf; class T { String s = valueOf(1); }");
        clean("import java.util.*; import static java.lang.String.*; class T { }");
        clean("import java.util.List; class T { void f( }");
        assert_eq!(shown("import static java.lang.String.valueOf; class T { }").len(), 1);
    }

    #[test]
    fn missing_methods_get_stubs() {
        let src = "package p;\n\nclass T implements Runnable {\n    int a;\n}\n";
        let found = problems(src);
        assert_eq!(found[0].message, "\"T\" has to implement run() from Runnable.");
        let after = fixed(src, &found[0].fixes[0]);
        assert_eq!(after, "package p;\n\nclass T implements Runnable {\n    int a;\n\n    @Override\n    public void run() {\n    }\n}\n");
        clean(&after);
    }

    #[test]
    fn stubs_fit_where_they_are_put() {
        let fix = |src: &str| {
            let found = problems(src);
            let fix = found.iter().flat_map(|p| &p.fixes).find(|f| f.title.starts_with("Implement"));
            let after = fixed(src, fix.unwrap_or_else(|| panic!("no fix in {src}: {found:?}")));
            clean(&after);
            after
        };
        // Types that are not imported get their full name.
        assert_eq!(
            fix("class T implements java.util.Map<String, int[]> {}"),
            "class T implements java.util.Map<String, int[]> {\n    @Override\n    public int[] get(String key) {\n        return null;\n    }\n\n    @Override\n    public java.util.List<Entry<String, int[]>> entries() {\n        return null;\n    }\n}"
        );
        let after = fix("import java.util.*;\nclass T {\n    class In implements Map<String, String> {\n    }\n}");
        assert!(after.contains("\n        @Override\n        public List<Entry<String, String>> entries() {\n            return null;\n        }\n    }\n}"), "{after}");
        assert!(fix("enum E implements Runnable { A, B }").contains("A, B;\n\n    @Override"));
        assert!(fix("enum E implements Runnable {\n    A, B // last\n}").contains("// last\n;\n\n    @Override"));
        let other = "interface H { java.util.Map.Entry<String, String> one(); }";
        let after = fix(&format!("import java.util.Map; class T implements H {{}} {other}"));
        assert!(after.contains("public Map.Entry<String, String> one()"), "{after}");
        let after = fix(&format!("class T implements H {{}} {other}"));
        assert!(after.contains("public java.util.Map.Entry<String, String> one()"), "{after}");
        let after = fix("class T extends B {} abstract class B { protected abstract <X extends Runnable> boolean go(X x, String... s); abstract long n(int n, int m); }");
        assert!(after.contains("protected <X extends Runnable> boolean go(X x, String... s) {\n        return false;"), "{after}");
        assert!(after.contains("    long n(int n, int m) {\n        return 0;"), "{after}");
    }

    #[test]
    fn nothing_is_missing() {
        clean("abstract class T implements Runnable { }");
        clean("interface T extends Runnable { }");
        clean("class B { public void run() {} } class T extends B implements Runnable { }");
        clean("interface D extends Runnable { default void run() {} } class T implements D { }");
        clean("import java.util.function.*; class T<X> implements Function<X, String> { public String apply(X x) { return null; } }");
        clean("record T(int a) implements H { } interface H { int a(); }");
        clean("enum E implements Runnable { A { public void run() {} } }");
        clean("enum E { A { void go() {} }; abstract void go(); }");
        clean("class T extends gone.Base implements Runnable { }");
        clean("import lombok.Getter; @Getter class T implements H { int a; } interface H { int getA(); }");
        clean("class T implements S { } interface S { static void go() {} private void in() {} }");
        clean("class T implements Runnable { public void run( }");
    }

    #[test]
    fn interface_from_another_file_with_default_methods() {
        let other = ("H.java", "public interface H { default void a() {} void b(); }");
        let found = problems_in(&[("T.java", "class T implements H { public void b() {} }"), other], true);
        assert_eq!(found, []);
        let found = problems_in(&[("T.java", "class T implements H { public void a() {} }"), other], true);
        assert!(found[0].message.contains("b() from H"));
    }

    #[test]
    fn deprecated_members() {
        let old = "class Old { @Deprecated Old() {} Old(int a) {} @Deprecated int n; @Deprecated void go() {} void go(int a) {} void own() { go(); } } @Deprecated class Gone { }";
        let names = |body: &str| -> Vec<String> {
            let src = format!("class T {{ {body} }} {old}");
            problems(&src)
                .into_iter()
                .map(|p| {
                    assert_eq!(p.severity, Severity::Warning);
                    src[p.range].to_owned()
                })
                .collect()
        };
        assert_eq!(names("void f(Old o) { o.go(); o.go(1); o.n = 1; }"), ["go", "n"]);
        assert_eq!(names("Object a = new Old(), b = new Old(1);"), ["Old"]);
        assert_eq!(names("Gone g;"), ["Gone"]);
        assert_eq!(names("@Deprecated void f(Old o) { o.go(); }"), [""; 0]);
        assert_eq!(names("@SuppressWarnings(\"deprecation\") void f(Old o) { o.go(); }"), [""; 0]);
    }
}

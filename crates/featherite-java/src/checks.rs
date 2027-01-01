//! Quick checks that don't need javac. A missed problem is fine, a false one
//! is not: whenever something could not be worked out, nothing is reported.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use tree_sitter::Node;

use crate::{
    classfile::{ABSTRACT, ANNOTATION, FINAL, INTERFACE, PROTECTED, PUBLIC, STATIC, VARARGS},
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
    /// Only a suggestion.
    Hint,
}

/// One replacement that solves a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub range: Range<usize>,
    pub text: String,
}

/// What was checked. Settings turn some of these off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    Syntax,
    UnusedImport,
    UnknownClass,
    MissingMethods,
    Deprecated,
    Null,
    ComparedTexts,
    IgnoredError,
    /// Ways through the code: dead code, missing values.
    Flow,
    /// Names that don't exist, and types that don't fit.
    Types,
    /// Exceptions that nobody handles.
    Exceptions,
    Unused,
    /// Works, but there is a better way to write it.
    Style,
    /// Probably not what was meant.
    Suspicious,
    /// From the Java compiler itself.
    Compiler,
    Spelling,
    #[default]
    Other,
}

/// Another place that has to do with a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub range: Range<usize>,
    /// A few words next to the code there.
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub rule: Rule,
    pub range: Range<usize>,
    /// One short line.
    pub message: String,
    /// Why it is a problem and what to do, as Markdown.
    pub details: String,
    pub related: Option<Related>,
    pub severity: Severity,
    /// Different ways to solve it, the most likely one first.
    pub fixes: Vec<Fix>,
}

impl Problem {
    pub fn new(rule: Rule, range: Range<usize>, severity: Severity, message: String) -> Self {
        Self { rule, range, message, details: String::new(), related: None, severity, fixes: Vec::new() }
    }

    pub fn explained(mut self, details: String) -> Self {
        self.details = details;
        self
    }
}

/// More methods than this are not listed one by one.
const MAX_METHODS: usize = 12;

/// Looking for similar names takes time, so it is only done for the first.
const MAX_SIMILAR: usize = 10;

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
    long_letters(code, &mut out);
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
    let mut seen: HashMap<_, Range<usize>> = HashMap::new();
    for import in imports {
        let parts = children(import);
        let Some(path) = parts.iter().find(|c| c.kind().ends_with("identifier")) else { continue };
        let wildcard = parts.iter().any(|c| c.kind() == "asterisk");
        let path = text(*path, code.src);
        let is_static = import.children(&mut import.walk()).any(|c| c.kind() == "static");
        let first = seen.get(&(path, is_static, wildcard)).cloned();
        let again = first.is_some();
        seen.entry((path, is_static, wildcard)).or_insert(import.byte_range());
        let name = path.rsplit('.').next().unwrap_or(path).trim();
        if !again && (wildcard || mentions(&rest, name)) {
            continue;
        }
        let message = if again { "This is imported twice." } else { "This import is not used." };
        let details = match (again, path.rsplit_once('.')) {
            (true, _) => format!("`{path}` is already imported further up, so this line does nothing."),
            (_, Some((package, _))) => format!(
                "Nothing in this file uses `{name}` from `{package}`. The program stays the same without this line."
            ),
            _ => format!("Nothing in this file uses `{name}`."),
        };
        out.push(Problem {
            related: first.map(|range| Related { range, note: "first imported here".into() }),
            fixes: vec![Fix {
                title: "Remove the import".to_owned(),
                range: whole_line(code.src, import.byte_range()),
                text: String::new(),
            }],
            ..Problem::new(Rule::UnusedImport, import.byte_range(), Severity::Warning, message.to_owned()).explained(details)
        });
    }
}

/// `'abc'` looks like a text in other languages.
fn long_letters(code: &Code, out: &mut Vec<Problem>) {
    let mut stack = vec![code.tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() != "character_literal" {
            stack.extend(children(node));
            continue;
        }
        let letters = text(node, code.src).trim_matches('\'');
        if letters.contains('\\') || letters.chars().count() < 2 {
            continue;
        }
        let details = "`'a'` is a `char`. A text with any length needs double quotes: `\"like this\"`.";
        let message = "Single quotes hold exactly one letter".to_owned();
        out.push(Problem {
            fixes: vec![Fix {
                title: "Change to double quotes".into(),
                range: node.byte_range(),
                text: format!("\"{}\"", letters.replace('"', "\\\"")),
            }],
            ..Problem::new(Rule::Syntax, node.byte_range(), Severity::Error, message).explained(details.into())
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
    let mut similar_to: HashMap<&str, Vec<String>> = HashMap::new();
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
        let dotted = |class: &String| class.replace(['/', '$'], ".");
        let list = |classes: &[String]| classes.iter().map(|c| format!("- `{}`\n", dotted(c))).collect::<String>();
        let mut similar = Vec::new();
        let details = match candidates.as_slice() {
            [] => {
                if similar_to.contains_key(name) || similar_to.len() < MAX_SIMILAR {
                    similar.clone_from(similar_to.entry(name).or_insert_with(|| similar_classes(code, name, annotation)));
                }
                let unknown = "Neither this project nor its libraries have a class with this name.";
                let next = "If it comes from a library, add that library to the build file and load the project again.";
                match similar.is_empty() {
                    true => format!("{unknown}\n\n{next}"),
                    false => format!("{unknown} These are written almost the same:\n\n{}\n{next}", list(&similar)),
                }
            }
            [one] => format!("The class exists as `{}`, but this file doesn't import it.", dotted(one)),
            several => format!(
                "{} classes have this name, and this file imports none of them. Choose the one you mean:\n\n{}",
                several.len(),
                list(several)
            ),
        };
        let imports = candidates.iter().filter_map(|class| {
            let class = class.replace(['/', '$'], ".");
            let (at, line) = import_edit(code.src, &class)?;
            Some(Fix { title: format!("Import {class}"), range: at..at, text: line })
        });
        let changes = similar.iter().map(|class| {
            let name = simple_name(class).to_owned();
            Fix { title: format!("Change to {name}"), range: node.byte_range(), text: name }
        });
        let message = match candidates.is_empty() {
            true => format!("The class '{name}' does not exist"),
            false => format!("The class '{name}' is not imported"),
        };
        out.push(Problem {
            fixes: imports.chain(changes).collect(),
            ..Problem::new(Rule::UnknownClass, node.byte_range(), Severity::Error, message).explained(details)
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

pub(crate) fn all_supers_known(code: &Code, node: Node, known: &mut Vec<(usize, bool)>) -> bool {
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

/// How many letters have to be added, removed, changed or swapped.
fn difference(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1).min(row[j - 1] + 1).min(rows[i - 1][j - 1] + same);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// The names that `name` could be a typing mistake of, the closest first.
pub(crate) fn similar<'n>(name: &str, all: impl Iterator<Item = &'n str>) -> Vec<String> {
    let length = name.chars().count();
    let most = match length {
        0..=2 => return Vec::new(),
        3..=5 => 1,
        _ => 2,
    };
    let (lower, mut found) = (name.to_lowercase(), Vec::new());
    for other in all {
        let close = difference(&other.to_lowercase(), &lower);
        if other != name && close <= most && !found.iter().any(|(_, n)| n == other) {
            found.push((close, other.to_owned()));
        }
    }
    found.sort();
    found.into_iter().take(3).map(|(_, n)| n).collect()
}

/// Classes that `name` could be a typing mistake of.
fn similar_classes(code: &Code, name: &str, annotation: bool) -> Vec<String> {
    let length = name.chars().count();
    let Some(first) = name.chars().next().filter(|_| length > 2) else { return Vec::new() };
    let most = if length < 6 { 1 } else { 2 };
    let mut found: Vec<(usize, &str)> = code
        .ws
        .classes_with_prefix(first.encode_utf8(&mut [0; 4]))
        .filter(|c| simple_name(c).chars().count().abs_diff(length) <= most)
        .map(|c| (difference(simple_name(c), name), c))
        .filter(|(n, _)| (1..=most).contains(n))
        .collect();
    found.sort_by_key(|(n, c)| (*n, rank(code, c), c.len()));
    let mut names = HashSet::new();
    let found = found.into_iter().map(|(_, c)| c).filter(|c| is_usable(code, c, annotation) && names.insert(simple_name(c)));
    found.take(3).map(str::to_owned).collect()
}

/// Whether everybody can import a class.
fn is_usable(code: &Code, class: &str, annotation: bool) -> bool {
    const INTERNAL: [&str; 5] = ["sun/", "com/sun/", "jdk/", "org/graalvm/", "META-INF/"];
    if INTERNAL.iter().any(|p| class.starts_with(p)) || !class.contains('/') {
        return false;
    }
    let parts = class.match_indices('$').map(|(i, _)| &class[..i]).chain([class]);
    let public = parts.clone().all(|c| code.ws.class(c).is_some_and(|c| c.flags & PUBLIC != 0));
    let kind = code.ws.class(class).is_some_and(|c| !annotation || c.flags & ANNOTATION != 0);
    public && kind
}

fn rank(code: &Code, class: &str) -> u8 {
    match class {
        c if c.starts_with("java/util/") => 1,
        c if c.starts_with("java/") => 2,
        c if code.ws.source_of(c).is_some() => 0,
        _ => 3,
    }
}

/// Classes called `name` that could be imported, the most likely one first.
fn candidates(code: &Code, name: &str, annotation: bool) -> Vec<String> {
    let exact = code.ws.classes_with_prefix(name).filter(|c| simple_name(c) == name);
    let mut found: Vec<String> = exact.filter(|c| is_usable(code, c, annotation)).map(str::to_owned).collect();
    found.sort_by_key(|c| (rank(code, c), c.contains('$'), c.len()));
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
    let message = format!("'{}' has to implement {}{more}", simple_name(&name), shown(first));
    let title = match missing.len() {
        1 => format!("Implement {}", first.1.name),
        n => format!("Implement {n} methods"),
    };
    let fix = insert_stubs(code, body, &missing, scope, title);
    let range = node.child_by_field_name("name")?.byte_range();
    let list: String = missing
        .iter()
        .take(MAX_METHODS)
        .map(|m| format!("- `{} {}`\n", m.1.ret, shown(m).replace(" from ", "` from `")))
        .collect();
    let rest = match missing.len().saturating_sub(MAX_METHODS) {
        0 => String::new(),
        n => format!("- and {n} more\n"),
    };
    let own = simple_name(&name);
    let mut details = format!("These methods are promised, but `{own}` has no code for them:\n\n{list}{rest}");
    let mut fixes: Vec<Fix> = fix.into_iter().collect();
    let keyword = node.children(&mut node.walk()).find(|c| c.kind() == "class").map(|c| c.start_byte());
    if let Some(at) = keyword.filter(|_| class.flags & FINAL == 0) {
        details += "\nWrite them here, or make the class `abstract` if its subclasses should do that.";
        fixes.push(Fix { title: format!("Make {own} abstract"), range: at..at, text: "abstract ".into() });
    }
    Some(Problem { fixes, ..Problem::new(Rule::MissingMethods, range, Severity::Error, message).explained(details) })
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

pub(crate) fn stub_head(ws: &Workspace, m: &Method, scope: Scope) -> String {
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

/// The white space at the start of the line around `at`.
pub(crate) fn indent_at(src: &str, at: usize) -> String {
    let line = &src[src[..at].rfind('\n').map_or(0, |i| i + 1)..];
    line[..line.len() - line.trim_start_matches([' ', '\t']).len()].to_owned()
}

/// A type the way it has to be written at a place, with the full name of
/// classes that are not imported there.
pub(crate) fn type_text(ws: &Workspace, ty: &Type, scope: Scope) -> String {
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
        let what = match target {
            Target::Class(class) => format!("`{}`", class.replace(['/', '$'], ".")),
            _ => format!("`{}`", target.describe(code.ws)),
        };
        let details = format!(
            "{what} still works, but its authors advise against using it, and a later version may not have it anymore.\n\nIts description usually says what to use instead."
        );
        let message = format!("'{}' is deprecated", target.name());
        out.push(Problem::new(Rule::Deprecated, node.byte_range(), Severity::Warning, message).explained(details));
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
    fn typing_mistakes_lead_to_the_right_class() {
        assert_eq!(["Lsit", "List", "Lis", "Set"].map(|w| difference("List", w)), [1, 0, 1, 3]);
        let src = "class T {\n    Strnig s;\n}\n";
        let found = problems(src);
        assert_eq!(found.len(), 1);
        assert!(found[0].details.contains("`java.lang.String`"), "{}", found[0].details);
        assert_eq!(found[0].fixes[0].title, "Change to String");
        clean(&fixed(src, &found[0].fixes[0]));
    }

    #[test]
    fn single_quotes_are_for_one_letter() {
        let src = "class T {\n    String s = 'a \"b\"';\n}\n";
        let found = problems(src);
        assert_eq!(found.len(), 1, "{found:?}");
        let after = fixed(src, &found[0].fixes[0]);
        assert!(after.contains(r#"s = "a \"b\"";"#), "{after}");
        clean(&after);
        clean("class T {\n    char a = 'a', b = '\\n', c = '\\u00e4', d = 'ü', e = '\"';\n}\n");
    }

    #[test]
    fn every_problem_says_why() {
        let src = "import java.util.List;\nimport java.util.List;\n\nclass T implements Runnable {\n    Xyzzy x;\n}\n";
        let found = problems(src);
        assert!(found.len() >= 3, "{found:?}");
        for p in &found {
            assert!(!p.details.is_empty(), "{p:?}");
        }
        let twice = found.iter().find(|p| p.message.contains("twice")).unwrap();
        assert_eq!(twice.related.as_ref().unwrap().range, 0..22);
        let methods = found.iter().find(|p| p.rule == Rule::MissingMethods).unwrap();
        assert!(methods.details.contains("- `void run()` from `Runnable`"), "{}", methods.details);
        assert!(fixed(src, &methods.fixes[1]).contains("\nabstract class T"));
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
        assert_eq!(found[0].message, "'T' has to implement run() from Runnable");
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

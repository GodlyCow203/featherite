//! Code completion.

use std::{cmp::Reverse, collections::HashSet, path::Path};

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::{
    classfile::{ANNOTATION, PRIVATE, PROTECTED, PUBLIC, STATIC},
    infer::{Code, Meaning},
    model::ClassInfo,
    source::{children, SourceFile},
    syntax::{self, JavaParser},
    types::{simple_name, Type},
    workspace::{Scope, Workspace},
};

const MAX_ITEMS: usize = 60;
const MAX_CLASSES: usize = 400;
/// Stands in for the word being typed, so unfinished code still parses.
const MARK: &str = "featheriteCaret";

const KEYWORDS: &[&str] = &[
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "continue",
    "default", "do", "double", "else", "enum", "extends", "false", "final", "finally", "float",
    "for", "if", "implements", "import", "instanceof", "int", "interface", "long", "new", "null",
    "package", "private", "protected", "public", "record", "return", "short", "static", "super",
    "switch", "synchronized", "this", "throw", "throws", "true", "try", "var", "void", "volatile",
    "while", "yield",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Local,
    Field,
    Method,
    Class,
    Package,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// Shown after the label, such as the parameters of a method.
    pub params: String,
    /// The type, or the package of a class.
    pub detail: String,
    pub insert: String,
    /// How many chars the cursor moves back after inserting.
    pub caret_back: usize,
    pub kind: Kind,
    pub deprecated: bool,
    /// Full name of a class that has to be imported.
    pub import: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completions {
    /// Byte offset where the word being completed starts.
    pub start: usize,
    pub items: Vec<Item>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// How well `name` fits what was typed. "gOP" finds getOnlinePlayers.
fn quality(typed: &str, name: &str) -> Option<i32> {
    if name.starts_with(typed) {
        return Some(3);
    }
    if name.get(..typed.len()).is_some_and(|n| n.eq_ignore_ascii_case(typed)) {
        return Some(2);
    }
    let humps: String = name
        .char_indices()
        .filter(|(i, c)| *i == 0 || c.is_uppercase())
        .map(|(_, c)| c)
        .collect();
    let fits = typed.len() > 1 && humps.to_lowercase().starts_with(&typed.to_lowercase());
    fits.then_some(1)
}

pub fn complete(ws: &mut Workspace, path: &Path, src: &str, at: usize) -> Completions {
    complete_from(ws, path, src, at, None)
}

/// `known` is a slightly older version of the text, which saves reading all
/// of the file again.
pub fn complete_from(
    ws: &mut Workspace,
    path: &Path,
    src: &str,
    at: usize,
    known: Option<(&Rope, &Tree)>,
) -> Completions {
    let start = src[..at].rfind(|c| !is_word(c)).map_or(0, |i| {
        i + src[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = at + src[at..].find(|c| !is_word(c)).unwrap_or(src.len() - at);
    let typed = &src[start..at];
    let mut out = Completions { start, items: Vec::new() };
    if typed.starts_with(|c: char| c.is_ascii_digit()) {
        return out;
    }
    let (patched, tree) = parse_with_mark(src, start, end, known);
    ws.set_file(path, SourceFile::read(&tree, &patched));
    let Some(file) = ws.file(path) else { return out };
    let code = Code::new(ws, file, &patched, &tree);
    let Some(node) = code.node_at(start + 1).filter(|n| n.kind().ends_with("identifier")) else {
        return out; // inside a comment or a string
    };
    let call_follows = src[end..].starts_with('(');
    let mut finder = Finder { code: &code, node, typed, call_follows, found: Vec::new() };
    finder.run();
    let mut found = finder.found;
    found.sort_by(|a, b| {
        let key = |f: &Found| {
            (Reverse(f.quality), f.distance, f.item.deprecated, f.item.label.len())
        };
        key(a).cmp(&key(b)).then_with(|| a.item.label.cmp(&b.item.label))
    });
    let mut seen = HashSet::new();
    out.items = found
        .into_iter()
        .filter(|f| f.item.label != MARK)
        .filter(|f| {
            f.item.kind != Kind::Class || f.class.as_ref().is_none_or(|c| is_accessible(&code, node, c))
        })
        .map(|f| f.item)
        .filter(|i| seen.insert((i.label.clone(), i.params.clone(), i.import.clone())))
        .take(MAX_ITEMS)
        .collect();
    out
}

fn is_accessible(code: &Code, node: Node, class: &str) -> bool {
    let Some(info) = code.ws.class(class) else { return false };
    let wants_annotation = node.parent().is_some_and(|p| p.kind().ends_with("annotation"));
    (info.flags & PUBLIC != 0 || package_of(class) == code.file.package)
        && (!wants_annotation || info.flags & ANNOTATION != 0)
}

fn package_of(class: &str) -> &str {
    class.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Tries a few ways to finish the statement and keeps the one that parses best.
fn parse_with_mark(src: &str, start: usize, end: usize, known: Option<(&Rope, &Tree)>) -> (String, Tree) {
    let mut parser = JavaParser::default();
    let mut best: Option<(usize, String, Tree)> = None;
    // The variants are nearly the same, so only the first one is read in full.
    let mut last = known.map(|(rope, tree)| (rope.clone(), tree.clone()));
    for finish in ["", ";", "()", "();", " x;", ");", "() {}"] {
        let text = format!("{}{MARK}{finish}{}", &src[..start], &src[end..]);
        let rope = Rope::from_str(&text);
        let tree = match &last {
            Some((before, old)) => parser.parse_again(old, before, &rope),
            None => parser.parse(&rope),
        };
        last = Some((rope, tree.clone()));
        let errors = syntax::errors(&tree).len();
        if best.as_ref().is_none_or(|b| errors < b.0) {
            best = Some((errors, text, tree));
        }
        if errors == 0 {
            break;
        }
    }
    let (_, text, tree) = best.expect("at least one variant was parsed");
    (text, tree)
}

/// Which members can be used in a place.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// After a value, as in `name.trim()`.
    Instance,
    /// After a class name, as in `Math.max()`.
    Static,
    /// Without a qualifier.
    Any,
}

impl Access {
    fn allows(self, flags: u16) -> bool {
        match self {
            Self::Instance => flags & STATIC == 0,
            Self::Static => flags & STATIC != 0,
            Self::Any => true,
        }
    }
}

struct Found {
    quality: i32,
    /// Lower is closer: own members come before inherited ones.
    distance: u32,
    item: Item,
    class: Option<String>,
}

struct Finder<'a> {
    code: &'a Code<'a>,
    node: Node<'a>,
    typed: &'a str,
    call_follows: bool,
    found: Vec<Found>,
}

impl Finder<'_> {
    fn add(&mut self, distance: u32, item: Item, class: Option<String>) {
        if let Some(quality) = quality(self.typed, &item.label) {
            self.found.push(Found { quality, distance, item, class });
        }
    }

    fn run(&mut self) {
        let Some(parent) = self.node.parent() else { return };
        let is = |field: &str| parent.child_by_field_name(field) == Some(self.node);
        let object = match parent.kind() {
            "field_access" if is("field") => parent.child_by_field_name("object"),
            "method_invocation" if is("name") => parent.child_by_field_name("object"),
            "scoped_identifier" | "scoped_type_identifier" | "method_reference" => {
                children(parent).into_iter().next().filter(|first| *first != self.node)
            }
            _ => None,
        };
        if let Some(object) = object {
            match self.code.meaning(object) {
                Some(Meaning::Value(ty)) => self.members(&ty, Access::Instance),
                Some(Meaning::Class(class)) => {
                    self.members(&Type::class(&class), Access::Static);
                    self.nested(&class);
                }
                Some(Meaning::Package(package)) => self.package(&package),
                None => {}
            }
            return;
        }
        let names_something = match parent.kind() {
            "variable_declarator" | "formal_parameter" | "enhanced_for_statement" => is("name"),
            "method_declaration" | "class_declaration" | "interface_declaration"
            | "enum_declaration" | "record_declaration" => is("name"),
            _ => false,
        };
        if names_something {
            return self.suggest_name(parent);
        }
        if parent.kind().ends_with("annotation") {
            return self.classes();
        }
        self.unqualified();
    }

    /// Offers `playerListener` for a variable of type PlayerListener.
    fn suggest_name(&mut self, parent: Node) {
        let owner = if parent.kind() == "variable_declarator" { parent.parent() } else { Some(parent) };
        let Some(ty) = owner.and_then(|o| o.child_by_field_name("type")) else { return };
        let Some(Type::Class { name, .. }) = crate::source::read_type(ty, self.code.src) else { return };
        let simple = name.rsplit('.').next().unwrap_or(&name);
        for (i, _) in simple.char_indices().filter(|(_, c)| c.is_uppercase()) {
            let mut word: Vec<char> = simple[i..].chars().collect();
            word[0] = word[0].to_ascii_lowercase();
            let label: String = word.into_iter().collect();
            if !KEYWORDS.contains(&label.as_str()) {
                let item = Item { detail: simple.to_owned(), ..plain(label, Kind::Local) };
                self.add(i as u32, item, None);
            }
        }
    }

    fn unqualified(&mut self) {
        for local in self.code.locals(self.node.start_byte()) {
            let detail = local.ty.map_or_else(String::new, |t| t.to_string());
            self.add(0, Item { detail, ..plain(local.name, Kind::Local) }, None);
        }
        for (i, ty) in self.code.types_around(self.node).iter().enumerate() {
            self.members_at(ty, Access::Any, 1 + i as u32 * 4);
        }
        if !self.typed.is_empty() {
            for word in KEYWORDS {
                self.add(2, plain((*word).to_owned(), Kind::Keyword), None);
            }
            self.classes();
        }
    }

    fn members(&mut self, ty: &Type, access: Access) {
        if matches!(ty, Type::Array(_)) && access == Access::Instance {
            let item = Item { detail: "int".into(), ..plain("length".into(), Kind::Field) };
            self.add(0, item, None);
            return self.members_at(&Type::object(), access, 1);
        }
        let ty = self.code.with_bounds(ty, Some(self.node));
        self.members_at(&ty, access, 0);
    }

    fn members_at(&mut self, ty: &Type, access: Access, distance: u32) {
        let members = self.code.ws.members(ty);
        let own = match ty {
            Type::Class { name, .. } => name.as_str(),
            _ => "",
        };
        let rank = |owner: &ClassInfo| match owner.name.as_str() {
            "java/lang/Object" => distance + 3,
            name if name == own => distance,
            _ => distance + 1,
        };
        for (owner, f) in members.fields.iter().cloned() {
            if access.allows(f.flags) && self.visible(&owner, f.flags) {
                let item = Item {
                    detail: f.ty.to_string(),
                    deprecated: f.deprecated,
                    ..plain(f.name, Kind::Field)
                };
                self.add(rank(&owner), item, None);
            }
        }
        for (owner, m) in members.methods.iter().cloned() {
            if m.name == "<init>"
                || !access.allows(m.flags)
                || !self.visible(&owner, m.flags)
            {
                continue;
            }
            let (insert, caret_back) = if self.call_follows || self.in_method_reference() {
                (m.name.clone(), 0)
            } else {
                (format!("{}()", m.name), usize::from(!m.params.is_empty()))
            };
            let item = Item {
                params: m.params_text(),
                detail: m.ret.to_string(),
                insert,
                caret_back,
                deprecated: m.deprecated,
                ..plain(m.name, Kind::Method)
            };
            self.add(rank(&owner), item, None);
        }
    }

    fn in_method_reference(&self) -> bool {
        self.node.parent().is_some_and(|p| p.kind() == "method_reference")
    }

    fn visible(&self, owner: &ClassInfo, flags: u16) -> bool {
        if flags & PUBLIC != 0 {
            return true;
        }
        let Some(here) = self.code.class_around(self.node) else { return false };
        let outermost = |c: &str| c.split('$').next().unwrap_or(c).to_owned();
        if flags & PRIVATE != 0 {
            return outermost(&here) == outermost(&owner.name);
        }
        let subclass = || {
            let all = self.code.ws.hierarchy(&Type::class(&here));
            all.iter().any(|(c, _)| c.name == owner.name)
        };
        package_of(&here) == package_of(&owner.name) || (flags & PROTECTED != 0 && subclass())
    }

    fn nested(&mut self, class: &str) {
        let all: Vec<String> = self
            .code
            .ws
            .classes_with_prefix(self.typed)
            .filter(|n| n.rsplit_once('$').is_some_and(|(outer, _)| outer == class))
            .map(str::to_owned)
            .collect();
        for name in all {
            self.add(1, plain(simple_name(&name).to_owned(), Kind::Class), Some(name));
        }
    }

    fn package(&mut self, package: &str) {
        let ws = self.code.ws;
        let classes: Vec<String> = ws.class_path().in_package(package).map(str::to_owned).collect();
        for name in classes {
            self.add(1, plain(simple_name(&name).to_owned(), Kind::Class), Some(name));
        }
        for name in ws.packages_in(package) {
            self.add(0, plain(name, Kind::Package), None);
        }
    }

    fn classes(&mut self) {
        let code = self.code;
        let class = code.class_around(self.node);
        let scope = Scope { file: code.file, class: class.as_deref() };
        let names: Vec<String> = code
            .ws
            .classes_with_prefix(self.typed)
            .take(MAX_CLASSES)
            .map(str::to_owned)
            .collect();
        for name in names {
            // Nested classes are offered through the class around them.
            let in_this_file = code.file.classes.iter().any(|c| c.name == name);
            if name.contains('$') && !in_this_file {
                continue;
            }
            let simple = simple_name(&name);
            let meaning = code.ws.resolve_class(simple, scope);
            let full = name.replace(['/', '$'], ".");
            let (insert, import) = match &meaning {
                Some(m) if *m == name => (simple.to_owned(), None),
                Some(_) => (full.clone(), None), // the short name is taken
                None => (simple.to_owned(), Some(full.clone())),
            };
            let distance = match name.as_str() {
                _ if in_this_file => 1,
                _ if meaning.as_ref() == Some(&name) => 2,
                n if code.ws.source_of(n).is_some() => 3,
                n if n.starts_with("java/util/") || n.starts_with("java/lang/") => 4,
                n if ["sun/", "com/sun/", "jdk/"].iter().any(|p| n.starts_with(p)) => 9,
                _ => 5,
            };
            let item = Item {
                detail: package_of(&name).replace('/', "."),
                insert,
                import,
                ..plain(simple.to_owned(), Kind::Class)
            };
            self.add(distance, item, Some(name));
        }
    }
}

fn plain(label: String, kind: Kind) -> Item {
    Item {
        insert: label.clone(),
        label,
        params: String::new(),
        detail: String::new(),
        caret_back: 0,
        kind,
        deprecated: false,
        import: None,
    }
}

/// Where and what to insert to import `class`, keeping imports in order.
/// None if it is already imported.
pub fn import_edit(src: &str, class: &str) -> Option<(usize, String)> {
    let tree = JavaParser::default().parse(&Rope::from_str(src));
    let (mut package_end, mut after) = (None, None);
    let mut first = None;
    for node in children(tree.root_node()) {
        match node.kind() {
            "package_declaration" => package_end = Some(node.end_byte()),
            "import_declaration" => {
                let text = &src[node.byte_range()];
                let path = text.trim_start_matches("import").trim_end_matches(';').trim();
                if path == class {
                    return None;
                }
                if path.starts_with("static ") {
                    continue;
                }
                first.get_or_insert(node.start_byte());
                if path < class {
                    after = Some(node.end_byte());
                }
            }
            _ => {}
        }
    }
    Some(match (after, first, package_end) {
        (Some(at), _, _) => (at, format!("\nimport {class};")),
        (None, Some(at), _) => (at, format!("import {class};\n")),
        (None, None, Some(at)) => (at, format!("\n\nimport {class};")),
        (None, None, None) => (0, format!("import {class};\n\n")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, workspace::tests::project};

    fn run(src: &str) -> Completions {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        let mut files = LIBRARY.to_vec();
        files.push(("o", "package other; public class Helper { public static int ONE; int hidden; public void help(int a) {} public static class Part {} }"));
        files.push(("T.java", &src));
        let mut ws = project(&files);
        complete(&mut ws, Path::new("T.java"), &src, at)
    }

    fn labels(src: &str) -> Vec<String> {
        run(src).items.into_iter().map(|i| i.label).collect()
    }

    fn in_method(body: &str) -> String {
        format!("import java.util.*; class T {{ private int count; void go(List<String> names) {{ {body} }} void other() {{}} }}")
    }

    #[test]
    fn members_after_a_dot() {
        let l = labels(&in_method("names.get(0).|"));
        assert_eq!(l, ["trim", "length", "toString"], "private and static members are left out");
    }

    #[test]
    fn works_before_other_statements() {
        let l = labels(&in_method("names.get(0).tr|\n int x = 3;"));
        assert_eq!(l, ["trim"]);
        let l = labels(&in_method("names.|\n names.size();"));
        assert!(l.contains(&"stream".to_owned()), "{l:?}");
    }

    #[test]
    fn lambda_parameters_complete() {
        assert_eq!(labels(&in_method("names.forEach(n -> n.le|)")), ["length"]);
        assert_eq!(labels(&in_method("names.stream().map(n -> n.trim()).forEach(n -> { n.le| });")), ["length"]);
    }

    #[test]
    fn locals_come_before_members() {
        let l = labels(&in_method("int counter = 0; co|"));
        assert_eq!(l[..3], ["counter", "count", "continue"]);
        assert!(!labels(&in_method("|; int later = 0;")).contains(&"later".to_owned()));
    }

    #[test]
    fn unknown_classes_are_imported() {
        let c = run(&in_method("Hel|"));
        assert_eq!(c.items[0].label, "Helper");
        assert_eq!(c.items[0].import.as_deref(), Some("other.Helper"));
        let c = run(&in_method("Lis|"));
        assert_eq!((c.items[0].label.as_str(), &c.items[0].import), ("List", &None));
    }

    #[test]
    fn static_access_lists_static_members_and_nested_classes() {
        let l = labels("import other.Helper; class T { int x = Helper.|; }");
        assert_eq!(l, ["ONE", "Part"]);
    }

    #[test]
    fn method_calls_place_the_cursor() {
        let item = |src: String| run(&src).items.remove(0);
        let get = item(in_method("names.ge|"));
        assert_eq!((get.insert.as_str(), get.caret_back), ("get()", 1));
        assert_eq!((get.params.as_str(), get.detail.as_str()), ("(int index)", "String"));
        assert_eq!(item(in_method("names.siz|")).caret_back, 0);
        assert_eq!(item(in_method("names.ge|(0)")).insert, "get");
    }

    #[test]
    fn annotations_and_names() {
        let c = labels("class T { @Over| void f() {} }");
        assert_eq!(c, ["Override"]);
        let c = labels("import java.util.*; class T { ArrayList<String> |; }");
        assert!(c.contains(&"arrayList".to_owned()) && c.contains(&"list".to_owned()), "{c:?}");
    }

    #[test]
    fn nothing_inside_strings_comments_and_numbers() {
        assert!(labels(&in_method("String s = \"na|\";")).is_empty());
        assert!(labels(&in_method("// na|\n")).is_empty());
        assert!(labels(&in_method("int x = 12|;")).is_empty());
    }

    #[test]
    fn camel_case_initials_match() {
        assert_eq!(quality("gOP", "getOnlinePlayers"), Some(1));
        assert_eq!(quality("getO", "getOnlinePlayers"), Some(3));
        assert_eq!(quality("x", "getOnlinePlayers"), None);
    }

    #[test]
    fn imports_are_inserted_in_order() {
        let apply = |src: &str, class: &str| {
            let (at, text) = import_edit(src, class).unwrap();
            format!("{}{text}{}", &src[..at], &src[at..])
        };
        let src = "package p;\n\nimport a.A;\nimport c.C;\n\nclass T {}";
        assert_eq!(apply(src, "b.B"), "package p;\n\nimport a.A;\nimport b.B;\nimport c.C;\n\nclass T {}");
        assert_eq!(apply("import c.C;", "b.B"), "import b.B;\nimport c.C;");
        assert_eq!(apply("package p;\n\nclass T {}", "b.B"), "package p;\n\nimport b.B;\n\nclass T {}");
        assert_eq!(apply("class T {}", "b.B"), "import b.B;\n\nclass T {}");
        assert_eq!(import_edit(src, "a.A"), None);
    }
}

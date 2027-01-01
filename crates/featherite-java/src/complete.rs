//! Code completion.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::Path,
};

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::{
    classfile::{ABSTRACT, ANNOTATION, ENUM, FINAL, INTERFACE, PRIVATE, PROTECTED, PUBLIC, STATIC},
    infer::{Code, Meaning},
    model::ClassInfo,
    source::{children, SourceFile},
    syntax::{self, JavaParser},
    types::{simple_name, Type},
    workspace::{Scope, Workspace},
};

const MAX_ITEMS: usize = 60;
const MAX_CLASSES: usize = 80;
/// Class files that are read at most to see who can use them.
const MAX_READ: usize = 240;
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
    /// Of a class, as in its class file. Tells interfaces and enums apart.
    pub flags: u16,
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
    if name == typed {
        return Some(4);
    }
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
            (Reverse(f.quality), f.distance, Reverse(f.uses), f.item.deprecated, f.item.label.len())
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
        .map(|f| {
            let class = f.class.and_then(|c| code.ws.class(&c));
            Item { flags: class.map_or(0, |c| c.flags), ..f.item }
        })
        // Classes with the same name differ in what is inserted.
        .filter(|i| seen.insert((i.label.clone(), i.params.clone(), i.import.clone(), i.insert.clone())))
        .take(MAX_ITEMS)
        .collect();
    out
}

fn is_accessible(code: &Code, node: Node, class: &str) -> bool {
    let Some(info) = code.ws.class(class) else { return false };
    let wants_annotation = node.parent().is_some_and(|p| p.kind().ends_with("annotation"));
    if wants_annotation && info.flags & ANNOTATION == 0 {
        return false;
    }
    let outermost = |c: &str| c.split('$').next().unwrap_or(c).to_owned();
    if code.file.classes.iter().any(|c| outermost(&c.name) == outermost(class)) {
        return true;
    }
    let same_package = package_of(class) == code.file.package;
    // A class inside of a hidden one is hidden as well.
    let parts = class.match_indices('$').map(|(i, _)| &class[..i]).chain([class]);
    parts.into_iter().all(|part| {
        let flags = code.ws.class(part).map_or(0, |c| c.flags);
        flags & PUBLIC != 0 || (same_package && flags & PRIVATE == 0)
    })
}

/// Java's own classes that nearly every file uses.
const EVERYDAY: [&str; 12] = [
    "String", "Object", "Integer", "Math", "System", "Boolean", "Double", "Long", "Override", "Exception", "Runnable", "Thread",
];

/// How often the project imports each class, and something of each package.
#[derive(Default)]
struct Habits<'a> {
    classes: HashMap<&'a str, usize>,
    packages: HashMap<&'a str, usize>,
}

impl<'a> Habits<'a> {
    fn of(ws: &'a Workspace) -> Self {
        let mut habits = Self::default();
        for import in ws.files().flat_map(|(_, f)| &f.imports).filter(|i| !i.is_static) {
            if import.wildcard {
                *habits.packages.entry(&import.path).or_default() += 1;
                continue;
            }
            *habits.classes.entry(&import.path).or_default() += 1;
            if let Some((package, _)) = import.path.rsplit_once('.') {
                *habits.packages.entry(package).or_default() += 1;
            }
        }
        habits
    }
}

/// What kind of class a place needs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Any,
    /// After `new`.
    Complete,
    /// After `implements`.
    Interface,
    /// After `extends` of a class.
    Extendable,
    /// After `throws`, `catch (` and `throw new`.
    Throwable,
}

impl Need {
    fn at(node: Node) -> Self {
        let mut current = node;
        while let Some(parent) = current.parent() {
            match parent.kind() {
                // `List` in `new ArrayList<List>` can be anything.
                "type_arguments" => return Self::Any,
                "generic_type" | "type_list" | "scoped_type_identifier" => current = parent,
                "object_creation_expression" if parent.child_by_field_name("type") == Some(current) => {
                    let thrown = parent.parent().is_some_and(|p| p.kind() == "throw_statement");
                    return if thrown { Self::Throwable } else { Self::Complete };
                }
                "super_interfaces" | "extends_interfaces" => return Self::Interface,
                "superclass" => return Self::Extendable,
                "throws" | "catch_type" => return Self::Throwable,
                _ => return Self::Any,
            }
        }
        Self::Any
    }

    fn fits(self, ws: &Workspace, class: &ClassInfo) -> bool {
        let is = |flag: u16| class.flags & flag != 0;
        match self {
            _ if is(ANNOTATION) => false,
            Self::Any => true,
            Self::Complete => !is(ABSTRACT) && !is(INTERFACE) && !is(ENUM),
            Self::Interface => is(INTERFACE),
            Self::Extendable => !is(INTERFACE) && !is(FINAL) && !is(ENUM),
            Self::Throwable => {
                ws.hierarchy(&Type::class(&class.name)).iter().any(|(c, _)| c.name == "java/lang/Throwable")
                    && !is(ABSTRACT)
            }
        }
    }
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
    /// How often the project uses a class.
    uses: usize,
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
        self.add_used(distance, 0, item, class);
    }

    fn add_used(&mut self, distance: u32, uses: usize, item: Item, class: Option<String>) {
        if let Some(quality) = quality(self.typed, &item.label) {
            self.found.push(Found { quality, distance, uses, item, class });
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
        let habits = Habits::of(code.ws);
        let need = Need::at(self.node);
        let for_annotation = self.node.parent().is_some_and(|p| p.kind().ends_with("annotation"));
        // First what the names alone tell, since there can be thousands.
        let mut names: Vec<_> = code
            .ws
            .classes_with_prefix(self.typed)
            .filter_map(|name| {
                let (distance, uses) = self.closeness(name, &habits);
                let simple = simple_name(name);
                Some(((Reverse(quality(self.typed, simple)?), distance, Reverse(uses), simple.len()), name))
            })
            .collect();
        names.sort_unstable();
        let fitting = names.into_iter().take(MAX_READ).filter(|(_, name)| is_accessible(code, self.node, name));
        let names: Vec<_> = fitting.take(MAX_CLASSES).map(|((_, distance, uses, _), name)| (distance, uses.0, name.to_owned())).collect();
        for (distance, uses, name) in names {
            let simple = simple_name(&name);
            let resolved = |short: &str| code.ws.resolve_class(short, scope);
            let full = name.replace(['/', '$'], ".");
            let outer = name.rsplit_once('$').map(|(outer, _)| outer);
            let (insert, import) = match (resolved(simple), outer) {
                (Some(m), _) if m == name => (simple.to_owned(), None),
                // `Map.Entry` is what people write, unless the project does it
                // in another way.
                (_, Some(outer)) if habits.classes.get(full.as_str()).is_none() => {
                    let first = simple_name(outer.split('$').next().unwrap_or(outer));
                    let top = &name[..name.find('$').unwrap_or(name.len())];
                    let short = name[name.rfind('/').map_or(0, |i| i + 1)..].replace('$', ".");
                    match resolved(first) {
                        Some(m) if m == top => (short, None),
                        Some(_) => (full.clone(), None),
                        None => (short, Some(top.replace('/', "."))),
                    }
                }
                (Some(_), _) => (full.clone(), None), // the short name is taken
                (None, _) => (simple.to_owned(), Some(full.clone())),
            };
            let fits = for_annotation || code.ws.class(&name).is_some_and(|c| need.fits(code.ws, &c));
            let item = Item {
                detail: full.strip_suffix(simple).unwrap_or_default().trim_end_matches('.').to_owned(),
                insert,
                import,
                ..plain(simple.to_owned(), Kind::Class)
            };
            self.add_used(if fits { distance } else { distance + 20 }, uses, item, Some(name));
        }
    }

    /// How likely a class is meant, and how often the project imports it.
    fn closeness(&self, name: &str, habits: &Habits) -> (u32, usize) {
        let file = self.code.file;
        let dotted = name.replace(['/', '$'], ".");
        let uses = habits.classes.get(dotted.as_str()).copied().unwrap_or(0);
        let package = package_of(name);
        let nested = name.contains('$');
        let known = habits.packages.get(package.replace('/', ".").as_str()).copied().unwrap_or(0);
        let starts = |all: &[&str]| all.iter().any(|p| name.starts_with(p));
        let distance = match name {
            _ if file.classes.iter().any(|c| c.name == name) => 1,
            _ if file.imports.iter().any(|i| !i.is_static && !i.wildcard && i.path == dotted) => 1,
            _ if package == "java/lang" && !nested && EVERYDAY.contains(&simple_name(name)) => 1,
            _ if uses > 0 => 2,
            _ if package == file.package && !nested => 2,
            _ if self.code.ws.source_of(name).is_some() => if nested { 4 } else { 3 },
            _ if starts(&["sun/", "com/sun/", "jdk/", "org/graalvm/"]) => 12,
            // Copies of libraries inside of others, and parts nobody should use.
            _ if ["/internal/", "/shaded/", "/relocated/", "/impl/", "/shade/", "/repackaged/"].iter().any(|p| name.contains(p)) => 11,
            _ if starts(&["java/awt/", "javax/", "java/applet/", "java/rmi/", "java/beans/", "org/omg/"]) && known == 0 => 9,
            _ if nested => 8,
            _ if starts(&["java/util/", "java/lang/", "java/io/", "java/nio/file/", "java/time/"]) || known > 0 => 5,
            _ => 6,
        };
        // Among classes that nobody used yet, known packages come first.
        (distance, if uses > 0 { uses } else { known })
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
        flags: 0,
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

    /// Classes called List in three packages, one of them nested.
    fn with_lists(src: &str) -> Vec<Item> {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        let mut files = LIBRARY.to_vec();
        files.extend([
            ("awt", "package java.awt; public class List { }"),
            ("own", "package own; public class Lists { public static class List { } private static class ListKey { } }"),
            ("user", "package user; import java.awt.List; import java.util.Map; class User { }"),
            ("T.java", &src),
        ]);
        complete(&mut project(&files), Path::new("T.java"), &src, at).items
    }

    #[test]
    fn all_classes_with_the_same_name_are_offered() {
        let shown = |items: Vec<Item>| -> Vec<_> {
            let lists = items.into_iter().filter(|i| i.label == "List");
            lists.map(|i| (i.detail, i.insert, i.import)).collect()
        };
        let all = shown(with_lists("import java.util.List; class T { List| }"));
        assert_eq!(all[0], ("java.util".into(), "List".into(), None), "what is imported here comes first");
        assert!(all.contains(&("java.awt".into(), "java.awt.List".into(), None)), "{all:?}");
        assert!(all.contains(&("own.Lists".into(), "Lists.List".into(), Some("own.Lists".into()))), "{all:?}");
        assert_eq!(all.len(), 3);
        // The project only ever used the other one.
        let all = shown(with_lists("class T { List| }"));
        assert_eq!(all[0], ("java.awt".into(), "List".into(), Some("java.awt.List".into())));
        assert!(with_lists("class T { ListK| }").is_empty(), "private classes stay hidden");
    }

    #[test]
    fn classes_fit_their_place() {
        let first = |src: &str| with_lists(src)[0].detail.clone();
        assert_eq!(first("class T { Object o = new List|(); }"), "java.awt");
        assert_eq!(first("class T implements List| { }"), "java.util");
        assert_eq!(first("class T extends List| { }"), "java.awt");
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

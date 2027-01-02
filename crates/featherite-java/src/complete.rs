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
    templates,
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
    /// Writes more than a name.
    Template,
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
    /// More of them, for templates.
    pub also_import: Vec<String>,
    /// Of a class, as in its class file. Tells interfaces and enums apart.
    pub flags: u16,
    /// How many chars in front of the word go as well.
    pub before: usize,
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

/// How well `name` fits what was typed. Both "gOP" and "getonpl" find
/// getOnlinePlayers, and so does "players".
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
    if typed.len() < 2 {
        return None;
    }
    let (typed, name) = (typed.as_bytes(), name.as_bytes());
    if fits_humps(typed, name, 0) {
        return Some(1);
    }
    let inside = typed.len() > 2 && name.windows(typed.len()).any(|w| w.eq_ignore_ascii_case(typed));
    inside.then_some(0)
}

/// Whether the typed letters are the starts of words in the name, in order.
fn fits_humps(typed: &[u8], name: &[u8], from: usize) -> bool {
    if typed.is_empty() {
        return true;
    }
    let starts_word = |i: usize| i == 0 || name[i].is_ascii_uppercase() && !name[i - 1].is_ascii_uppercase() || name[i - 1] == b'_' || name[i].is_ascii_digit() && !name[i - 1].is_ascii_digit();
    // The first word has to be there.
    let words = (from..name.len()).filter(|i| starts_word(*i)).take(if from == 0 { 1 } else { usize::MAX });
    for start in words {
        let same = typed.iter().zip(&name[start..]).take_while(|(a, b)| a.eq_ignore_ascii_case(b)).count();
        if (1..=same).rev().any(|n| fits_humps(&typed[n..], name, start + n)) {
            return true;
        }
    }
    false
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
    let expected = expected(&code, node);
    let mut finder = Finder { code: &code, node, typed, call_follows, expected, found: Vec::new() };
    finder.run();
    let place = Place::of(&finder);
    let mut found: Vec<(i32, Found)> = finder.found.into_iter().map(|f| (place.weight(&f), f)).collect();
    found.sort_by(|(x, a), (y, b)| {
        let key = |f: &Found| (Reverse(f.uses), f.item.label.len());
        x.cmp(y).then_with(|| key(a).cmp(&key(b))).then_with(|| a.item.label.cmp(&b.item.label))
    });
    let found = found.into_iter().map(|(_, f)| f);
    let mut seen = HashSet::new();
    out.items = found
        .filter(|f| f.item.label != MARK)
        .filter(|f| {
            f.item.kind != Kind::Class || f.class.as_ref().is_none_or(|c| is_accessible(&code, node, c))
        })
        .map(|f| {
            let class = f.class.and_then(|c| code.ws.class(&c));
            let flags = if f.item.kind == Kind::Template || f.item.detail.starts_with("override") { 0 } else { class.map_or(0, |c| c.flags) };
            Item { flags, ..f.item }
        })
        // Classes with the same name differ in what is inserted.
        .filter(|i| seen.insert((i.label.clone(), i.params.clone(), i.import.clone(), i.insert.clone())))
        .take(MAX_ITEMS)
        .collect();
    out
}

/// The type that fits where the unfinished expression is.
fn expected(code: &Code, node: Node) -> Option<Type> {
    let mut top = node;
    while let Some(parent) = code.parent(top) {
        let is = |field: &str| parent.child_by_field_name(field) == Some(top);
        match parent.kind() {
            "field_access" if is("field") => top = parent,
            "method_invocation" if is("name") => top = parent,
            "object_creation_expression" if is("type") => top = parent,
            "generic_type" => top = parent,
            "parenthesized_expression" => top = parent,
            "if_statement" | "while_statement" | "do_statement" | "for_statement" | "ternary_expression" if is("condition") => {
                return Some(Type::Primitive("boolean"));
            }
            "unary_expression" => return code.src[parent.byte_range()].starts_with('!').then_some(Type::Primitive("boolean")),
            "binary_expression" => {
                let operator = parent.child_by_field_name("operator").map_or("", |o| &code.src[o.byte_range()]);
                let other = if is("left") { "right" } else { "left" };
                return match operator {
                    "&&" | "||" => Some(Type::Primitive("boolean")),
                    "+" => None,
                    _ => parent.child_by_field_name(other).and_then(|o| code.value(o)).filter(|t| *t != Type::object()),
                };
            }
            "enhanced_for_statement" | "expression_statement" => return None,
            _ => {
                let ty = code.target_type(top)?;
                return Some(ty).filter(|t| *t != Type::object() && !matches!(t, Type::Var(_) | Type::Wildcard(_)));
            }
        }
    }
    None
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
    // At the end of a line, the next one is not part of this. Without the
    // `;`, `p` in front of `x = 1;` would look like a type.
    let ends = src[end..].split('\n').next().is_none_or(|l| l.trim().is_empty());
    let tries = if ends { [";", "", "()", "();", " x;", ");", "() {}"] } else { ["", ";", "()", "();", " x;", ");", "() {}"] };
    for finish in tries {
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
    /// Whether its type is what the place needs. True if nobody knows.
    fits: bool,
    item: Item,
    class: Option<String>,
}

/// Words that can start or be part of a value.
const VALUE_WORDS: &[&str] = &["new", "this", "null", "true", "false", "super", "switch", "instanceof", "int", "long", "double", "boolean", "float", "char", "byte", "short"];
/// Words that stand at the start of a class or file, or behind something.
const ELSEWHERE: &[&str] = &["package", "import", "extends", "implements", "throws", "instanceof", "public", "private", "protected", "abstract", "volatile"];

/// Where something is being typed, and what that makes likely.
struct Place<'a> {
    typed: &'a str,
    /// Behind a dot, where only members of one thing are.
    dotted: bool,
    /// At the start of a statement, and not in the middle of one.
    start: bool,
    /// The method up to the cursor.
    before: &'a str,
    /// The statement up to the cursor.
    statement: &'a str,
}

impl<'a> Place<'a> {
    fn of(finder: &Finder<'a>) -> Self {
        let (code, node) = (finder.code, finder.node);
        let at = node.start_byte();
        let (mut method, mut statement) = (None, None);
        let mut up = code.parent(node);
        while let Some(n) = up {
            let kind = n.kind();
            if statement.is_none() && (kind.ends_with("_statement") || kind.ends_with("_declaration")) {
                statement = Some(n.start_byte());
            }
            if matches!(kind, "method_declaration" | "constructor_declaration" | "class_body" | "static_initializer") {
                method = Some(n.start_byte());
                break;
            }
            up = code.parent(n);
        }
        let parent = code.parent(node);
        let dotted = matches!(parent.map_or("", |p| p.kind()), "field_access" | "method_invocation" | "scoped_identifier" | "scoped_type_identifier" | "method_reference")
            && code.src[..at].trim_end().ends_with(['.', ':']);
        let start = code.src[..at].trim_end().ends_with(['{', '}', ';']) || statement == Some(at);
        Self { typed: finder.typed, dotted, start, before: &code.src[method.unwrap_or(0)..at], statement: &code.src[statement.unwrap_or(at)..at] }
    }

    /// How many lines ago a name was last there. None if it never was.
    fn last_seen(&self, name: &str) -> Option<usize> {
        let whole = |i: usize| !self.before[..i].ends_with(is_word) && !self.before[i + name.len()..].starts_with(is_word);
        let at = self.before.rmatch_indices(name).map(|(i, _)| i).find(|i| whole(*i))?;
        Some(self.before[at..].matches('\n').count())
    }

    /// Lower is better.
    fn weight(&self, f: &Found) -> i32 {
        let quality = match f.quality {
            3.. => 0,
            2 => 15,
            1 => 60,
            _ => 90,
        };
        let distance = f.distance as i32;
        let label = f.item.label.as_str();
        let old = if f.item.deprecated { 5 } else { 0 };
        if self.dotted {
            return quality * 100 + if f.fits { 0 } else { 1000 } + distance * 10 + old;
        }
        let exact = label == self.typed;
        let weight = match f.item.kind {
            Kind::Local => {
                let seen = self.last_seen(label).map_or(8, |lines| (lines / 2).min(6) as i32);
                let plain = matches!(f.item.detail.as_str(), "int" | "long" | "double" | "float" | "boolean" | "char" | "byte" | "short" | "String");
                let again = self.statement.split(|c| !is_word(c)).any(|w| w == label);
                seen + if f.fits { 0 } else { 9 } + if self.start && plain { 5 } else { 0 } + if again { 4 } else { 0 }
            }
            Kind::Field | Kind::Method => {
                let seen = self.last_seen(label).is_some();
                let base = if distance == 0 { 2 } else { 9 + (distance - 1) * 3 };
                base + if f.fits { 0 } else { 12 } - if seen { 4 } else { 0 }
            }
            Kind::Keyword => {
                let usual = match label {
                    _ if exact && self.typed.len() > 1 => -5,
                    "return" | "if" | "for" if self.start => 10,
                    "new" | "this" | "null" | "true" | "false" if !self.start => 12,
                    "super" | "switch" | "instanceof" => 17,
                    _ if VALUE_WORDS.contains(&label) && self.start => 17,
                    _ if VALUE_WORDS.contains(&label) => 26,
                    _ => 20,
                };
                usual + if f.fits { 0 } else { 15 }
            }
            Kind::Class => {
                // Nobody means the class `plugins_de` from inside of the JDK.
                let odd = !label.starts_with(char::is_uppercase) && distance > 1;
                (if distance == 0 { 2 } else { 9 + distance * 3 }) + if odd { 60 } else { 0 }
            }
            Kind::Template if exact => -5,
            Kind::Template if distance == 0 => 1,
            Kind::Template => 16,
            Kind::Package => 30,
        };
        quality + weight + old
    }
}

struct Finder<'a> {
    code: &'a Code<'a>,
    node: Node<'a>,
    typed: &'a str,
    call_follows: bool,
    /// The type that the place needs.
    expected: Option<Type>,
    found: Vec<Found>,
}

impl Finder<'_> {
    fn add(&mut self, distance: u32, item: Item, class: Option<String>) {
        self.add_used(distance, 0, item, class);
    }

    fn add_used(&mut self, distance: u32, uses: usize, item: Item, class: Option<String>) {
        if let Some(quality) = quality(self.typed, &item.label) {
            self.found.push(Found { quality, distance, uses, fits: true, item, class });
        }
    }

    /// Something that has a type, which may be the one that is needed.
    fn add_typed(&mut self, distance: u32, uses: usize, item: Item, ty: Option<&Type>) {
        let Some(quality) = quality(self.typed, &item.label) else { return };
        let fits = match (&self.expected, ty) {
            (Some(wanted), Some(ty)) => *ty != Type::Primitive("void") && self.code.accepts(wanted, ty) >= 0,
            _ => true,
        };
        self.found.push(Found { quality, distance, uses, fits, item, class: None });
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
                Some(Meaning::Value(ty)) => {
                    self.members(&ty, Access::Instance);
                    let in_access = matches!(parent.kind(), "field_access" | "method_invocation");
                    if in_access && !self.call_follows {
                        for item in templates::behind_value(self.code, self.node, object) {
                            self.add(6, item, None);
                        }
                    }
                }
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
        if parent.kind() == "switch_label" {
            self.constants_of_switch(parent);
        }
        let in_class = parent.kind() == "field_declaration" && parent.parent().is_some_and(|b| matches!(b.kind(), "class_body" | "enum_body_declarations"));
        if in_class {
            for item in templates::members(self.code, self.node) {
                let distance = if item.flags != 0 { 0 } else if item.kind == Kind::Template && item.params.is_empty() { 1 } else { 3 };
                self.add(distance, item, None);
            }
            if !self.typed.is_empty() {
                // Nothing can be called here.
                for word in ["public", "private", "protected", "static", "final", "abstract", "void", "class", "interface", "enum", "record", "boolean", "int", "long", "double", "float", "char", "byte", "short", "synchronized", "volatile", "transient"] {
                    self.add(2, plain(word.to_owned(), Kind::Keyword), None);
                }
                self.classes();
            }
            return;
        }
        if parent.kind() == "expression_statement" && !self.typed.is_empty() {
            for item in templates::statements(self.code, self.node.start_byte()) {
                self.add(1, item, None);
            }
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

    /// `case |` takes the constants of an enum by their names alone.
    fn constants_of_switch(&mut self, label: Node) {
        let mut up = self.code.parent(label);
        while let Some(n) = up.filter(|n| !matches!(n.kind(), "switch_expression" | "switch_statement")) {
            up = self.code.parent(n);
        }
        let ty = up.and_then(|s| s.child_by_field_name("condition")).and_then(|c| self.code.value(c));
        let Some(ty) = ty else { return };
        for (_, f) in self.code.ws.members(&ty).fields.iter().filter(|(_, f)| f.flags & ENUM != 0) {
            self.add(0, Item { detail: ty.to_string(), ..plain(f.name.clone(), Kind::Field) }, None);
        }
    }

    /// What goes well with the type that is needed here.
    fn expected_values(&mut self) {
        let Some(wanted) = self.expected.clone() else { return };
        if let Some(item) = templates::lambda(self.code, self.node.start_byte(), &wanted) {
            self.add(0, item, None);
        }
        let Type::Class { name, .. } = &wanted else { return };
        let Some(class) = self.code.ws.class(name).filter(|c| c.flags & ENUM != 0) else { return };
        let simple = simple_name(name).to_owned();
        let around = self.code.class_around(self.node);
        let scope = Scope { file: self.code.file, class: around.as_deref() };
        let full = name.replace(['/', '$'], ".");
        let (front, import) = match self.code.ws.resolve_class(&simple, scope) {
            Some(known) if known == *name => (simple.clone(), None),
            Some(_) => (full, None),
            None => (simple.clone(), Some(full)),
        };
        for f in class.fields.iter().filter(|f| f.flags & ENUM != 0) {
            let item = Item { detail: simple.clone(), insert: format!("{front}.{}", f.name), import: import.clone(), ..plain(f.name.clone(), Kind::Field) };
            self.add(1, item, None);
        }
    }

    /// The variable whose value is being written.
    fn being_declared(&self) -> Option<&str> {
        let mut up = self.code.parent(self.node);
        while let Some(n) = up {
            match n.kind() {
                "variable_declarator" => return n.child_by_field_name("name").map(|n| &self.code.src[n.byte_range()]),
                "lambda_expression" | "class_body" | "block" => return None,
                _ => up = self.code.parent(n),
            }
        }
        None
    }

    fn unqualified(&mut self) {
        // After `new`, only classes make sense.
        if Need::at(self.node) != Need::Any {
            return self.classes();
        }
        self.expected_values();
        let own = self.being_declared().map(str::to_owned);
        for local in self.code.locals(self.node.start_byte()).into_iter().filter(|l| own.as_ref() != Some(&l.name)) {
            let detail = local.ty.as_ref().map_or_else(String::new, ToString::to_string);
            self.add_typed(0, 0, Item { detail, ..plain(local.name, Kind::Local) }, local.ty.as_ref());
        }
        for (i, ty) in self.code.types_around(self.node).iter().enumerate() {
            self.members_at(ty, Access::Any, 1 + i as u32 * 4);
        }
        self.imported_members();
        if !self.typed.is_empty() {
            let start = self.node.parent().is_some_and(|p| p.kind() == "expression_statement");
            for word in KEYWORDS.iter().filter(|w| if start { !ELSEWHERE.contains(w) } else { VALUE_WORDS.contains(w) }) {
                let ty = matches!(*word, "true" | "false").then_some(Type::Primitive("boolean"));
                self.add_typed(2, 0, plain((*word).to_owned(), Kind::Keyword), ty.as_ref());
            }
            self.classes();
        }
    }

    /// What `import static` brings.
    fn imported_members(&mut self) {
        for import in self.code.file.imports.iter().filter(|i| i.is_static) {
            let (class, only) = if import.wildcard { (import.path.as_str(), None) } else {
                match import.path.rsplit_once('.') {
                    Some((class, name)) => (class, Some(name)),
                    None => continue,
                }
            };
            let scope = Scope { file: self.code.file, class: None };
            let Some(class) = self.code.ws.resolve_class(class, scope) else { continue };
            let before = self.found.len();
            self.members_at(&Type::class(&class), Access::Static, 1);
            let all = self.found.split_off(before);
            self.found.extend(all.into_iter().filter(|f| only.is_none_or(|n| n == f.item.label)));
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
        // What the project uses elsewhere counts more than where it is from.
        let rank = |owner: &ClassInfo, uses: usize| match owner.name.as_str() {
            "java/lang/Object" => distance + 3,
            _ if uses > 0 && access != Access::Any => distance,
            name if name == own => distance + u32::from(access != Access::Any),
            _ => distance + 1 + u32::from(access != Access::Any),
        };
        // With the same thing in front of the dot, it says even more.
        let front = self.code.src[..self.node.start_byte()].trim_end().strip_suffix('.').and_then(|s| crate::source::in_front(s, s.len()));
        let used = |name: &str| {
            if access == Access::Any {
                return 0;
            }
            let pair = front.map_or(0, |f| self.code.ws.times_used(&format!("{f}.{name}")));
            pair * 50 + self.code.ws.times_used(name)
        };
        let mut found: Vec<(u32, usize, Item, Type)> = Vec::new();
        for (owner, f) in members.fields.iter().cloned() {
            if access.allows(f.flags) && self.visible(&owner, f.flags) {
                let item = Item {
                    detail: f.ty.to_string(),
                    deprecated: f.deprecated,
                    ..plain(f.name.clone(), Kind::Field)
                };
                let uses = used(&item.label);
                let ty = f.ty;
                found.push((rank(&owner, uses), uses, item, ty));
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
                ..plain(m.name.clone(), Kind::Method)
            };
            let uses = used(&item.label);
            found.push((rank(&owner, uses), uses, item, m.ret));
        }
        for (distance, uses, item, ty) in found {
            self.add_typed(distance, uses, item, Some(&ty));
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
        let letter = self.typed.chars().next().map_or(0, char::len_utf8);
        // In `new |`, the class that is needed, and the usual ones for it.
        let wanted: Vec<String> = match (&self.expected, need) {
            (Some(Type::Class { name, .. }), Need::Complete) => {
                let usual: &[&str] = match name.as_str() {
                    "java/util/List" | "java/util/Collection" | "java/lang/Iterable" => &["java/util/ArrayList", "java/util/LinkedList"],
                    "java/util/Map" => &["java/util/HashMap", "java/util/LinkedHashMap", "java/util/TreeMap"],
                    "java/util/Set" => &["java/util/HashSet", "java/util/LinkedHashSet", "java/util/TreeSet"],
                    "java/util/Queue" | "java/util/Deque" => &["java/util/ArrayDeque", "java/util/LinkedList"],
                    _ => &[],
                };
                usual.iter().map(|n| (*n).to_owned()).chain([name.clone()]).filter(|n| code.ws.has_class(n)).collect()
            }
            _ => Vec::new(),
        };
        let all: Box<dyn Iterator<Item = &str>> = match letter {
            0 => Box::new(wanted.iter().map(String::as_str)),
            _ => Box::new(code.ws.classes_with_prefix(&self.typed[..letter])),
        };
        let mut names: Vec<_> = all
            .filter_map(|name| {
                let simple = simple_name(name);
                let quality = quality(self.typed, simple)?;
                let (distance, uses) = match wanted.iter().position(|w| w == name) {
                    Some(at) => (0, 100 - at),
                    None => self.closeness(name, &habits),
                };
                Some(((Reverse(quality), distance, Reverse(uses), simple.len()), name))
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

pub(crate) fn plain(label: String, kind: Kind) -> Item {
    Item {
        insert: label.clone(),
        label,
        params: String::new(),
        detail: String::new(),
        caret_back: 0,
        kind,
        deprecated: false,
        import: None,
        also_import: Vec::new(),
        flags: 0,
        before: 0,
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

    /// Without the templates, which have tests of their own.
    fn labels(src: &str) -> Vec<String> {
        run(src).items.into_iter().filter(|i| i.kind != Kind::Template || i.label.ends_with("-> ") || i.detail.starts_with("override")).map(|i| i.label).collect()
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
    fn letters_of_words_are_enough() {
        for (typed, name, expected) in [
            ("get", "getName", Some(3)),
            ("GET", "getName", Some(2)),
            ("gOP", "getOnlinePlayers", Some(1)),
            ("getonpl", "getOnlinePlayers", Some(1)),
            ("plis", "PlayerListener", Some(1)),
            ("players", "getOnlinePlayers", Some(0)),
            ("xy", "getOnlinePlayers", None),
            ("on", "getOnlinePlayers", None),
            ("npe", "NullPointerException", Some(1)),
            ("maxg", "MAX_GUESTS", Some(1)),
            ("", "a", Some(3)),
        ] {
            assert_eq!(quality(typed, name), expected, "{typed} in {name}");
        }
    }

    #[test]
    fn what_fits_the_place_comes_first() {
        let first = |body: &str| labels(&in_method(body))[0].clone();
        assert_eq!(first("String s = names.get(0).|;"), "trim");
        assert_eq!(first("int a = names.get(0).|;"), "length");
        assert_eq!(first("int zahl = 1; String text = null; zahl = |;"), "zahl");
        assert_eq!(first("int zahl = 1; String text = null; text = |;"), "text");
        assert_eq!(first("List<String> l = new |;"), "ArrayList");
        assert_eq!(first("names.forEach(|);"), "text -> ");
        // The project calls it somewhere else.
        assert_eq!(first("names.size(); names.size(); names.|;"), "size");
    }

    /// The text after choosing a suggestion, with the cursor as `|`.
    fn chosen(src: &str, label: &str) -> String {
        let at = src.find('|').unwrap();
        let done = run(src);
        let item = done.items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label}: {:?}", done.items.iter().map(|i| &i.label).collect::<Vec<_>>()));
        let src = src.replacen('|', "", 1);
        let start = src[..done.start].char_indices().rev().nth(item.before.wrapping_sub(1)).map_or(done.start, |(i, _)| i);
        let caret = item.insert.chars().count() - item.caret_back;
        let cut = item.insert.char_indices().nth(caret).map_or(item.insert.len(), |(i, _)| i);
        format!("{}{}|{}{}", &src[..start], &item.insert[..cut], &item.insert[cut..], &src[at..])
    }

    fn body_after(body: &str, label: &str) -> String {
        let all = chosen(&in_method(body), label);
        all.split_once("names) { ").unwrap().1.rsplit_once(" } void other").unwrap().0.to_owned()
    }

    #[test]
    fn templates_of_plugins_fit_their_place() {
        use crate::templates::Snippet;
        let labels = |src: &str| -> Vec<Item> {
            let at = src.find('|').unwrap();
            let src = src.replacen('|', "", 1);
            let mut files = LIBRARY.to_vec();
            files.push(("T.java", &src));
            let mut ws = project(&files);
            let one = |label: &str, member| Snippet { label: label.into(), code: "go(|);".into(), imports: vec!["a.B".into(), "a.C".into()], member, ..Snippet::default() };
            ws.snippets = vec![one("zap", false), one("zoom", true)];
            complete(&mut ws, Path::new("T.java"), &src, at).items
        };
        let inside = labels(&in_method("z|"));
        assert_eq!((inside[0].label.as_str(), inside[0].insert.as_str(), inside[0].caret_back), ("zap", "go();", 2));
        assert_eq!(inside[0].also_import.len(), 2);
        assert!(inside.iter().all(|i| i.label != "zoom"));
        assert!(labels("class T { z| }").iter().any(|i| i.label == "zoom"));
    }

    #[test]
    fn variables_come_first_with_a_single_letter() {
        let first = |body: &str| labels(&in_method(body))[0].clone();
        assert_eq!(first("String player = \"\"; p|"), "player");
        assert_eq!(first("String player = \"\"; player.trim();\n p|\n player.trim();"), "player");
        // The next line is not part of this one.
        assert_eq!(first("int i = 0; String player = \"\"; p|\n i = 5;"), "player");
        assert_eq!(first("String player = \"\"; other(p|)"), "player");
        assert_eq!(first("String player = \"\"; int a = p|;"), "player", "it may go on with .length()");
        // The one that was used last is more likely.
        assert_eq!(first("String part = \"\", pair = \"\";\n\n\n\n\n\n pair.trim();\n return p|;"), "pair");
        // A variable has no value inside of its own.
        assert_ne!(first("int count = 1; String copy = co|;"), "copy");
        // Words that can't stand in a value.
        let all = labels(&in_method("String a = p|;"));
        assert!(!all.iter().any(|l| l == "package" || l == "private"), "{all:?}");
    }

    #[test]
    fn short_names_become_statements() {
        assert_eq!(body_after("so|", "sout"), "System.out.println(|);");
        assert_eq!(body_after("ite|", "iter"), "for (String name : names) {\n    |\n}");
        assert_eq!(body_after("names.size().fori|", "fori"), "for (int i = 0; i < names.size(); i++) {\n    |\n}");
        assert_eq!(body_after("names.fo|", "for"), "for (String name : names) {\n    |\n}");
        assert_eq!(body_after("names.get(0).nu|", "null"), "if (names.get(0) == null) {\n    |\n}");
        assert_eq!(body_after("names.get(0).va|", "var"), "String text = names.get(0);|");
        assert_eq!(body_after("names.ret|", "return"), "return names;|");
        let inside: Vec<String> = run(&in_method("int a = names.size().|;")).items.into_iter().map(|i| i.label).collect();
        assert!(!inside.contains(&"return".to_owned()) && inside.contains(&"par".to_owned()), "{inside:?}");
    }

    #[test]
    fn methods_are_overridden() {
        let src = "import java.util.*;\nclass T extends Base {\n    private String name;\n    |\n}\nabstract class Base { abstract int find(List<String> in); void stop(int a) { } }";
        let all = labels(src);
        assert_eq!(all[0], "find", "what is missing comes first: {all:?}");
        assert!(chosen(src, "find").contains("    @Override\n    int find(List<String> in) {\n        return 0;|\n    }\n"), "{}", chosen(src, "find"));
        assert!(chosen(src, "stop").contains("super.stop(a);|"), "{}", chosen(src, "stop"));
        assert!(chosen(src, "getName").contains("public String getName() {\n        return name;\n    }|"));
        assert!(chosen(src, "setName").contains("this.name = name;"));
        let src = "class T { Object o = new Object() { to| }; }";
        assert!(chosen(src, "toString").contains("public String toString() {"), "{}", chosen(src, "toString"));
    }

    #[test]
    fn enum_constants_are_offered_where_they_fit() {
        let of = |body: &str| format!("class T {{ void f(Color c) {{ {body} }} }} enum Color {{ RED, GREEN }}");
        assert_eq!(chosen(&of("f(|);"), "RED"), of("f(Color.RED|);"));
        assert_eq!(chosen(&of("switch (c) { case |: }"), "GREEN"), of("switch (c) { case GREEN|: }"));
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

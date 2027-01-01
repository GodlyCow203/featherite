//! Renames a declaration together with everything that refers to it, or
//! explains why that is not safe.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ops::Range,
    path::{Path, PathBuf},
};

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::{
    classfile::{PRIVATE, STATIC},
    infer::Code,
    names::{declared_in_earlier_case, declares_variable, has_override, hidden_bodies, see, Found},
    navigate::Target,
    source::{text, SourceFile},
    syntax::JavaParser,
    types::simple_name,
    usages::{identifiers, inherited_named, mentions, search, Group, Usage},
    workspace::Workspace,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub path: PathBuf,
    /// Byte range in the text before any edit.
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renaming {
    /// Sorted by file and position.
    pub edits: Vec<Edit>,
    /// A class and its file have the same name, so the file moves as well.
    /// The edits use the old path.
    pub move_file: Option<(PathBuf, PathBuf)>,
}

pub(crate) const RESERVED: &[&str] = &[
    "_", "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class",
    "const", "continue", "default", "do", "double", "else", "enum", "extends", "false", "final",
    "finally", "float", "for", "goto", "if", "implements", "import", "instanceof", "int",
    "interface", "long", "native", "new", "null", "package", "private", "protected", "public",
    "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this", "throw",
    "throws", "transient", "true", "try", "void", "volatile", "while",
];

/// Words that are only special in some places. Java forbids them as class
/// names, and some can't be called as a method.
const RESTRICTED: &[&str] = &["permits", "record", "sealed", "var", "when", "yield"];

type Sources<'a> = &'a dyn Fn(&Path) -> Option<String>;

/// Renames what the name at byte offset `at` of `path` refers to. `sources`
/// has to return the same text that the workspace knows. Mentions in comments
/// and strings stay as they are.
pub fn rename(
    ws: &Workspace,
    sources: Sources,
    path: &Path,
    at: usize,
    new_name: &str,
) -> Result<Renaming, String> {
    let src = sources(path).ok_or("The file can't be read.")?;
    let file = ws.file(path).ok_or("This file is not part of the project.")?;
    let tree = JavaParser::default().parse(&Rope::from_str(&src));
    let code = Code::new(ws, file, &src, &tree);
    let node = code.node_at(at).filter(|n| n.kind().ends_with("identifier"));
    let node = node.ok_or("There is no name here.")?;
    let old = text(node, &src);

    let seen = see(&code, node);
    if !seen.sure && !matches!(seen.found, Found::Unknown) && seen.rivals.len() != 1 {
        return Err(format!("It is not clear which \"{old}\" is meant here. Try it at the declaration."));
    }
    let target = match seen.found {
        Found::Target(Target::Method { class, method }) if method.name == "<init>" => {
            Target::Class(class)
        }
        Found::Target(target) => target,
        Found::Hidden(at) => {
            let inside = hidden_bodies(&code, code.node_at(at).unwrap_or(node));
            if inside.first().is_none_or(|b| b.kind() != "class_body") {
                return Err("Classes declared inside a method and their members can't be renamed yet.".into());
            }
            Target::Local { name: old.to_owned(), at, ty: None }
        }
        Found::Unrelated => return Err(format!("\"{old}\" can't be renamed here.")),
        Found::Unknown => return Err(format!("It is not known what \"{old}\" refers to.")),
    };
    check_name(new_name, &target)?;
    if new_name == old {
        return Err(format!("It is already called \"{old}\"."));
    }

    let group = Group::new(ws, sources, path, &target);
    check_declared_here(ws, &group)?;
    check_clash(ws, &group, new_name)?;
    check_overrides(ws, sources, &group)?;
    let move_file = moved_file(ws, sources, &target, new_name)?;

    let found = search(ws, sources, &group);
    let (usages, doubts) = (found.usages, found.doubts);
    if let Some((path, at)) = doubts.first() {
        return Err(format!(
            "It is not clear whether \"{old}\" in {} is meant as well.",
            place(sources, path, *at)
        ));
    }
    let declared = usages.iter().any(|u| u.declaration);
    if !declared {
        return Err(format!("The declaration of \"{old}\" was not found."));
    }

    let change = Change { ws, sources, group: &group, usages: &usages, new_name, target: &target };
    change.check()?;
    let edits = usages
        .iter()
        .map(|u| Edit { path: u.path.clone(), range: u.range.clone(), text: new_name.to_owned() })
        .collect();
    Ok(Renaming { edits, move_file })
}

fn check_name(name: &str, target: &Target) -> Result<(), String> {
    let mut chars = name.chars();
    let starts = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
    if !starts || !chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
        return Err(format!("\"{name}\" is not a valid Java name."));
    }
    let restricted = match target {
        Target::Class(_) => RESTRICTED.contains(&name),
        Target::Method { .. } => name == "yield",
        _ => false,
    };
    if RESERVED.contains(&name) || restricted {
        return Err(format!("\"{name}\" is a reserved word in Java."));
    }
    Ok(())
}

fn place(sources: Sources, path: &Path, at: usize) -> String {
    let line = sources(path).map_or(0, |src| src[..at].matches('\n').count() + 1);
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{file}:{line}")
}

fn shown(class: &str) -> &str {
    simple_name(class)
}

fn check_declared_here(ws: &Workspace, group: &Group) -> Result<(), String> {
    let name = &group.name;
    for target in &group.targets {
        let class = match target {
            Target::Class(c) | Target::Field { class: c, .. } | Target::Method { class: c, .. } => c,
            Target::Local { .. } => continue,
        };
        let Some(info) = ws.class(class).filter(|_| ws.source_of(class).is_some()) else {
            return Err(if group.targets.len() == 1 {
                format!("\"{name}\" is declared in a library.")
            } else {
                format!("\"{name}\" overrides a method of {}, which is in a library.", shown(class))
            });
        };
        let lombok = || {
            let file = ws.source_of(class).and_then(|p| ws.file(p));
            file.is_some_and(|f| f.imports.iter().any(|i| i.path.starts_with("lombok")))
        };
        if matches!(target, Target::Field { field, .. } if field.flags & STATIC == 0) && lombok() {
            return Err(format!("Lombok may generate methods from the name of \"{name}\", so it can't be renamed safely."));
        }
        if let Target::Method { method, .. } = target {
            let generated = method.at == info.at && matches!(name.as_str(), "values" | "valueOf");
            if generated {
                return Err(format!("\"{name}\" is generated by Java for every enum."));
            }
        }
    }
    Ok(())
}

fn check_clash(ws: &Workspace, group: &Group, new: &str) -> Result<(), String> {
    for target in &group.targets {
        match target {
            Target::Local { .. } => {}
            Target::Class(class) => check_class_clash(ws, class, new)?,
            Target::Field { class, .. } => {
                if ws.class(class).is_some_and(|c| c.fields.iter().any(|f| f.name == new)) {
                    return Err(format!("{} already has a field called \"{new}\".", shown(class)));
                }
            }
            Target::Method { .. } => {}
        }
    }
    let methods: Vec<(&str, &crate::model::Method)> = group
        .targets
        .iter()
        .filter_map(|t| match t {
            Target::Method { class, method } => Some((class.as_str(), method)),
            _ => None,
        })
        .collect();
    if methods.is_empty() {
        return Ok(());
    }
    for class in ws.files().flat_map(|(_, f)| &f.classes) {
        let ours: Vec<_> = inherited_named(ws, &class.name, &group.name)
            .into_iter()
            .filter(|(c, m, _)| methods.iter().any(|(class, o)| class == c && o.at == m.at))
            .collect();
        if ours.is_empty() {
            continue;
        }
        for (owner, other, signature) in inherited_named(ws, &class.name, new) {
            let same = ours.iter().any(|(c, m, s)| {
                // Private methods of another class can't be overridden.
                let apart = (other.flags | m.flags) & PRIVATE != 0 && *c != owner;
                *s == signature && !apart
            });
            if same {
                return Err(format!(
                    "{} already has a method \"{new}\" with the same parameters.",
                    shown(&owner)
                ));
            }
        }
    }
    Ok(())
}

fn check_class_clash(ws: &Workspace, class: &str, new: &str) -> Result<(), String> {
    let renamed = renamed_class(class, new);
    if ws.has_class(&renamed) {
        return Err(format!("There already is a class \"{}\".", renamed.replace(['/', '$'], ".")));
    }
    let own = class.rsplit('/').next().unwrap_or(class);
    let outer = own.rsplit_once('$').map_or("", |(outer, _)| outer);
    let inside = format!("{class}$");
    let nested = ws.files().flat_map(|(_, f)| &f.classes).filter_map(|c| c.name.strip_prefix(&inside));
    if outer.split('$').any(|n| n == new) || nested.flat_map(|n| n.split('$')).any(|n| n == new) {
        return Err(format!("A class can't have the same name as the class around it, \"{new}\"."));
    }
    Ok(())
}

fn renamed_class(class: &str, new: &str) -> String {
    let start = class.rfind(['/', '$']).map_or(0, |i| i + 1);
    format!("{}{new}", &class[..start])
}

/// A method marked with @Override whose original is unknown belongs to a
/// library that is missing from the class path.
fn check_overrides(ws: &Workspace, sources: Sources, group: &Group) -> Result<(), String> {
    let mut declared: BTreeMap<&Path, Vec<(usize, bool)>> = BTreeMap::new();
    for target in &group.targets {
        let Target::Method { class, method } = target else { continue };
        let (Some(path), Some(at)) = (ws.source_of(class), method.at) else { continue };
        let all = inherited_named(ws, class, &method.name);
        let original = all.iter().any(|(c, m, _)| {
            c != class
                && m.flags & (STATIC | PRIVATE) == 0
                && group.targets.iter().any(|t| {
                    t.same_as(&Target::Method { class: c.clone(), method: m.clone() })
                })
        });
        declared.entry(path).or_default().push((at, original));
    }
    for (path, at) in &group.spots {
        declared.entry(path).or_default().push((*at, false));
    }
    for (path, methods) in declared {
        let src = sources(path).ok_or_else(|| format!("{} can't be read.", path.display()))?;
        let tree = JavaParser::default().parse(&Rope::from_str(&src));
        for (at, original) in methods {
            let name = tree.root_node().named_descendant_for_byte_range(at, at);
            let method = name.and_then(|n| n.parent()).filter(|m| m.kind() == "method_declaration");
            let accessor = method.and_then(|m| m.parent()?.parent());
            let of_record = accessor.is_some_and(|c| c.kind() == "record_declaration");
            if !original && !of_record && method.is_some_and(|m| has_override(&src, m)) {
                return Err(format!("\"{}\" overrides a method that could not be found.", group.name));
            }
        }
    }
    Ok(())
}

fn moved_file(
    ws: &Workspace,
    sources: Sources,
    target: &Target,
    new: &str,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let Target::Class(class) = target else { return Ok(None) };
    let Some(path) = ws.source_of(class).filter(|_| !class.contains('$')) else { return Ok(None) };
    if path.file_stem().is_none_or(|stem| stem != simple_name(class)) {
        return Ok(None);
    }
    let to = path.with_file_name(format!("{new}.java"));
    let same_folder_entry = to.to_string_lossy().eq_ignore_ascii_case(&path.to_string_lossy());
    if !same_folder_entry && (ws.file(&to).is_some() || sources(&to).is_some() || to.exists()) {
        return Err(format!("There already is a file called {new}.java."));
    }
    Ok(Some((path.to_owned(), to)))
}

/// Carries out the change on a copy, and compares what every name with the
/// old or the new spelling means before and after.
struct Change<'a> {
    ws: &'a Workspace,
    sources: Sources<'a>,
    group: &'a Group,
    target: &'a Target,
    usages: &'a [Usage],
    new_name: &'a str,
}

struct Changed {
    src: String,
    tree: Tree,
}

impl Change<'_> {
    fn check(&self) -> Result<(), String> {
        let (old, new) = (self.group.name.as_str(), self.new_name);
        let touched: BTreeSet<&Path> = self.usages.iter().map(|u| u.path.as_path()).collect();
        let mut parser = JavaParser::default();
        let mut before: BTreeMap<&Path, Changed> = BTreeMap::new();
        let mut after: BTreeMap<&Path, Changed> = BTreeMap::new();
        let mut files = Vec::new();
        for (path, file) in self.ws.files() {
            let unreadable = || format!("{} can't be read.", path.display());
            let src = (self.sources)(path).ok_or_else(unreadable)?;
            if !mentions(&src, old) && !mentions(&src, new) {
                continue;
            }
            let tree = parser.parse(&Rope::from_str(&src));
            if touched.contains(path) && SourceFile::read(&tree, &src) != *file {
                return Err(format!("{} changed in the meantime. Try again.", path.display()));
            }
            if touched.contains(path) {
                let changed = self.apply(path, &src);
                let tree = parser.parse(&Rope::from_str(&changed));
                files.push((path.to_owned(), SourceFile::read(&tree, &changed)));
                after.insert(path, Changed { src: changed, tree });
            } else {
                after.insert(path, Changed { src: src.clone(), tree: tree.clone() });
            }
            before.insert(path, Changed { src, tree });
        }
        let ws = self.ws.with_files(files);
        for (path, was) in &before {
            let is = &after[path];
            let (Some(old_file), Some(new_file)) = (self.ws.file(path), ws.file(path)) else {
                continue;
            };
            let old_code = Code::new(self.ws, old_file, &was.src, &was.tree);
            let new_code = Code::new(&ws, new_file, &is.src, &is.tree);
            self.compare(path, &old_code, &new_code)?;
        }
        Ok(())
    }

    fn compare(&self, path: &Path, old: &Code, new: &Code) -> Result<(), String> {
        self.check_variables(path, new)?;
        let edited: HashSet<usize> = self.in_file(path).map(|u| u.range.start).collect();
        let mut nodes = identifiers(old.tree.root_node(), old.src, &self.group.name);
        nodes.extend(identifiers(old.tree.root_node(), old.src, self.new_name));
        for node in nodes {
            let at = node.start_byte();
            let moved = self.moved(path, at);
            let after: Option<Node> = new.node_at(moved).filter(|n| n.start_byte() == moved);
            let (was, is) = (see(old, node), after.map(|n| see(new, n)));
            let same = is.is_some_and(|is| {
                let clear = is.sure || !was.sure;
                clear && self.same(path, &was.found, &is.found)
            });
            if same {
                continue;
            }
            let at = place(self.sources, path, at);
            return Err(if edited.contains(&node.start_byte()) {
                format!("At {at}, \"{}\" would mean something else.", self.new_name)
            } else {
                format!("\"{}\" at {at} would then mean something else.", text(node, old.src))
            });
        }
        Ok(())
    }

    /// Java allows no variable inside the reach of another one with the same
    /// name, except in the body of an anonymous or local class.
    fn check_variables(&self, path: &Path, new: &Code) -> Result<(), String> {
        for (p, at) in &self.group.spots {
            if p != path {
                continue;
            }
            let at = self.moved(path, *at);
            for node in identifiers(new.tree.root_node(), new.src, self.new_name) {
                if !declares_variable(node) {
                    continue;
                }
                let here = node.start_byte();
                let bodies = hidden_bodies(new, node);
                let other = outer_variable(new, node, self.new_name)
                    .or_else(|| declared_in_earlier_case(new, node, self.new_name));
                let Some(other) = other else { continue };
                let pair = (here == at || other == at) && here != other;
                let apart = bodies.iter().any(|b| !b.byte_range().contains(&other));
                if pair && !apart && matches!(see(new, node).found, Found::Target(Target::Local { .. })) {
                    return Err(format!("There already is a variable called \"{}\" here.", self.new_name));
                }
            }
        }
        Ok(())
    }

    fn in_file<'b>(&'b self, path: &'b Path) -> impl Iterator<Item = &'b Usage> {
        self.usages.iter().filter(move |u| u.path == path)
    }

    fn apply(&self, path: &Path, src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        let mut end = 0;
        for u in self.in_file(path) {
            out.push_str(&src[end..u.range.start]);
            out.push_str(self.new_name);
            end = u.range.end;
        }
        out.push_str(&src[end..]);
        out
    }

    /// Where a position ends up after the change.
    fn moved(&self, path: &Path, at: usize) -> usize {
        let earlier = self.in_file(path).filter(|u| u.range.start < at).count();
        at + earlier * self.new_name.len() - earlier * self.group.name.len()
    }

    /// Whether `is` is what `was` has to become.
    fn same(&self, path: &Path, was: &Found, is: &Found) -> bool {
        match (was, is) {
            (Found::Hidden(a), Found::Hidden(b)) => self.moved(path, *a) == *b,
            (Found::Unrelated, Found::Unrelated) | (Found::Unknown, Found::Unknown) => true,
            (Found::Target(a), Found::Target(b)) => self.after(path, a).same_as(b),
            _ => false,
        }
    }

    fn after(&self, path: &Path, target: &Target) -> Target {
        let ours = self.group.has(path, &Found::Target(target.clone()));
        let at = |class: &str, at: Option<usize>| {
            Some(self.ws.source_of(class).map_or(at?, |p| self.moved(p, at.unwrap_or(0))))
        };
        let mut out = target.clone();
        match &mut out {
            Target::Local { at, .. } => *at = self.moved(path, *at),
            Target::Class(class) => *class = self.class_after(class),
            Target::Field { class, field } => {
                field.at = at(class, field.at);
                *class = self.class_after(class);
                if ours {
                    field.name = self.new_name.to_owned();
                }
            }
            Target::Method { class, method } => {
                method.at = at(class, method.at);
                *class = self.class_after(class);
                if ours && method.name != "<init>" {
                    method.name = self.new_name.to_owned();
                }
            }
        }
        out
    }

    fn class_after(&self, class: &str) -> String {
        let Target::Class(renamed) = self.target else { return class.to_owned() };
        match class.strip_prefix(renamed.as_str()) {
            Some(rest) if rest.is_empty() || rest.starts_with('$') => {
                format!("{}{rest}", renamed_class(renamed, self.new_name))
            }
            _ => class.to_owned(),
        }
    }
}

/// Position of a variable `name` that is in reach where `declared` declares
/// another one.
fn outer_variable(code: &Code, declared: Node, name: &str) -> Option<usize> {
    let here = declared.start_byte();
    let all = variables(code, declared, name);
    all.into_iter().find(|at| *at != here)
}

/// Positions of all variables called `name` in reach at a declaration. Looks
/// from each block around it, as the closest variable hides the others.
fn variables(code: &Code, declared: Node, name: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut current = Some(declared);
    while let Some(node) = current {
        if let Some(local) = code.local(node.start_byte(), name) {
            if !out.contains(&local.at) {
                out.push(local.at);
            }
        }
        current = node.parent();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, usages::tests::{read, unmark}, workspace::tests::project};

    const RECORD: (&str, &str) = ("Rec.java", "package java.lang; public abstract class Record {}");

    fn run(files: &[(&str, &str)], path: &str, at: usize, new: &str) -> Result<Renaming, String> {
        let mut all = LIBRARY.to_vec();
        all.push(RECORD);
        all.extend(files);
        let ws = project(&all);
        let sources =
            |path: &Path| all.iter().find(|f| Path::new(f.0) == path).map(|f| f.1.to_owned());
        rename(&ws, &sources, Path::new(path), at, new)
    }

    fn apply(src: &str, path: &str, edits: &[Edit]) -> String {
        let mut out = src.to_owned();
        for e in edits.iter().rev().filter(|e| e.path == Path::new(path)) {
            out.replace_range(e.range.clone(), &e.text);
        }
        out
    }

    /// Renames from every marked name in turn. All marked names have to
    /// change, and nothing else.
    fn renames(files: &[(&str, &str)], new: &str) -> Option<(PathBuf, PathBuf)> {
        let plain: Vec<_> = files.iter().map(|(path, src)| (*path, unmark(src))).collect();
        let sources: Vec<(&str, &str)> = plain.iter().map(|(p, (src, _))| (*p, src.as_str())).collect();
        let mut moved = None;
        for (path, (_, ranges)) in &plain {
            for (r, _) in ranges {
                let done = run(&sources, path, r.start, new)
                    .unwrap_or_else(|e| panic!("from {} in {path}: {e}", r.start));
                for w in done.edits.windows(2) {
                    let in_order = (&w[0].path, w[0].range.end) <= (&w[1].path, w[1].range.start);
                    assert!(w[0].path != w[1].path || in_order, "edits overlap: {w:?}");
                    assert!(w[0].path <= w[1].path);
                }
                for ((path, src), (_, marked)) in sources.iter().zip(files) {
                    let mut wanted = String::new();
                    for (i, part) in marked.split(['«', '»']).enumerate() {
                        wanted.push_str(if i % 2 == 0 { part } else { new });
                    }
                    assert_eq!(apply(src, path, &done.edits), wanted, "from {}", r.start);
                }
                moved = done.move_file;
            }
        }
        moved
    }

    /// Tries to rename what is at `|` and returns the reason against it.
    fn refuses(files: &[(&str, &str)], new: &str) -> String {
        let (path, src) = files.iter().find(|f| f.1.contains('|')).expect("one file has a mark");
        let at = src.find('|').unwrap();
        let plain: Vec<(&str, String)> = files.iter().map(|f| (f.0, f.1.replacen('|', "", 1))).collect();
        let sources: Vec<(&str, &str)> = plain.iter().map(|(p, s)| (*p, s.as_str())).collect();
        run(&sources, path, at, new).expect_err("this must be refused")
    }

    fn refuses_in(src: &str, new: &str, reason: &str) {
        let error = refuses(&[("T.java", src)], new);
        assert!(error.contains(reason), "{error:?} for {src}");
    }

    #[test]
    fn bad_names() {
        for name in ["", "1a", "a b", "a-b", "a.b", "class", "true", "null", "_", "int", "é!"] {
            let error = refuses(&[("T.java", "class T { int a|b; }")], name);
            assert!(error.contains("valid Java name") || error.contains("reserved"), "{name}: {error}");
        }
        refuses_in("class |T { }", "record", "reserved");
        refuses_in("class T { int a|b; }", "ab", "already called");
        renames(&[("T.java", "class T { int «ab»; }")], "größe");
        renames(&[("T.java", "class T { int «ab»; }")], "record");
    }

    #[test]
    fn local_variables() {
        renames(&[("T.java", "class T { int n; void f(int «n») { «n»++; this.n = «n»; l(() -> «n»); } void g(int n) {} }")], "count");
        renames(&[("T.java", "class T { void f() { for (int «i» = 0; «i» < 3; «i»++) { } for (int i = 0;;) { } } }")], "index");
        renames(&[("T.java", "class T { void f(Object o) { if (!(o instanceof String «s»)) return; «s».trim(); } }")], "text");
        renames(&[("T.java", "class T { void f() { try { } catch (Error «e») { throw «e»; } try { } catch (Error e) { throw e; } } }")], "error");
        renames(&[("T.java", "class T { void f() { { int a = 1; } int «b» = 2; «b»++; } }")], "a");
        renames(&[("T.java", "class T { int f(int... «a») { return «a».length + «a»[0]; } }")], "b");
    }

    #[test]
    fn local_variable_that_clashes() {
        refuses_in("class T { void f(int |a, int b) { a++; } }", "b", "already is a variable");
        refuses_in("class T { void f(int |a) { { int b = a; } } }", "b", "already is a variable");
        refuses_in("class T { void f(int b) { { int |a = b; } } }", "b", "already is a variable");
        refuses_in("class T { void f(int b) { l(|a -> a); } }", "b", "already is a variable");
        refuses_in("class T { void f(int |a) { l(b -> a); } }", "b", "already is a variable");
        refuses_in("class T { void f(int x) { switch (x) { case 1: int b = 1; break; case 2: int |a = 2; } } }", "b", "already is a variable");
        refuses_in("class T { void f(Object o, int |a) { if (o instanceof String b) { } } }", "b", "already is a variable");
        refuses_in("class T { void f() { l((|a, b) -> a); } }", "b", "already is a variable");
    }

    #[test]
    fn local_variable_that_would_capture_a_field() {
        refuses_in("class T { int b; void f(int |a) { b = a; } }", "b", "something else");
        refuses_in("class T { int b; void f() { b = 1; int |a = 2; b = 3; } }", "b", "something else");
        // Not used where the variable is in reach, or qualified.
        renames(&[("T.java", "class T { int b; void f(int «a») { this.b = «a»; } void g() { b = 1; } }")], "b");
        renames(&[("T.java", "class T { int b; void f() { b = 1; int «a» = 2; } }")], "b");
        refuses_in("class T { void f(int |a) { U.go(a); } } class U { static void go(int i) {} }", "U", "something else");
    }

    #[test]
    fn local_variable_in_an_anonymous_class() {
        let run = ("I.java", "interface I { void go(); }");
        // `a` would mean the field of the anonymous class.
        let src = "class T { void f(int |b) { new I() { int a; public void go() { a = b; } }; } }";
        let error = refuses(&[run, ("T.java", src)], "a");
        assert!(error.contains("something else"), "{error}");
        renames(&[run, ("T.java", "class T { void f(int a) { new I() { public void go() { int «b» = 1; «b»++; } }; } }")], "a");
        renames(&[run, ("T.java", "class T { int n; void f() { new I() { int «n»; public void go() { «n»++; } }; n++; } }")], "m");
    }

    #[test]
    fn fields() {
        renames(
            &[
                ("A.java", "package a; public class A { public int «size» = 1; public int size() { return «size»; } void f(int size) { this.«size» = size; } }"),
                ("B.java", "package b; class B extends a.A { int x = «size» + super.«size»; int f(a.A o) { return o.«size» + o.size(); } }"),
            ],
            "length",
        );
        refuses_in("class T { int |a; int b; }", "b", "already has a field");
        refuses_in("class T { int |a; void f(int b) { a = b; } }", "b", "something else");
        renames(&[("T.java", "class T { int «a»; void f(int b) { this.«a» = b; } }")], "b");
        refuses_in("class T { int |a; class In { int b; int f() { return a; } } }", "b", "something else");
        refuses_in("class T { int b; class In { int |a; int f() { return b; } } }", "b", "something else");
    }

    #[test]
    fn field_hidden_by_or_hiding_an_inherited_one() {
        let b = ("B.java", "class B extends A { int y; int f(B o) { return o.x + y; } }");
        let error = refuses(&[("A.java", "class A { int |x; }"), b], "y");
        assert!(error.contains("something else"), "{error}");
        let a = ("A.java", "class A { int x; }");
        let error = refuses(&[a, ("B.java", "class B extends A { int |y; int f() { return x; } }")], "x");
        assert!(error.contains("something else"), "{error}");
    }

    #[test]
    fn static_imports_follow() {
        renames(
            &[
                ("E.java", "package e; public class E { public static int «MAX»; public static void max() {} }"),
                ("U.java", "package u; import static e.E.«MAX»; class U { int a = «MAX»; }"),
                ("V.java", "package v; import static e.E.*; class V { int a = «MAX»; int MIN; }"),
            ],
            "LIMIT",
        );
        let e = ("E.java", "package e; public class E { public static int |MAX; }");
        let u = ("U.java", "package u; import static e.E.*; class U { int LIMIT; int a = MAX; }");
        assert!(refuses(&[e, u], "LIMIT").contains("something else"));
        let e = ("E.java", "package e; public class E { public static void |go() {} public static void go(int i) {} }");
        let u = ("U.java", "package u; import static e.E.go; class U { void f() { go(); go(1); } }");
        assert!(refuses(&[e, u], "run").contains("not clear"));
    }

    #[test]
    fn methods_with_overrides() {
        renames(
            &[
                ("I.java", "interface I<T> { void «go»(T t); void go(); }"),
                ("A.java", "class A implements I<String> { @Override public void «go»(String s) { go(); } public void go() {} }"),
                ("B.java", "class B extends A { @Override public void «go»(String s) { super.«go»(s); } }"),
                ("U.java", "class U { void f(I<String> i) { i.«go»(\"\"); new I<Integer>() { public void «go»(Integer n) { «go»(1); } public void go() {} }; } void go(String s) {} }"),
            ],
            "run",
        );
        renames(&[("T.java", "class T { int go; void «go»() { go = 1; l(this::«go»); T.this.«go»(); } }")], "run");
        renames(&[("E.java", "enum E { A { int «calc»() { return 1; } }; abstract int «calc»(); int calc; }")], "compute");
    }

    #[test]
    fn methods_that_clash() {
        refuses_in("class T { void |a(int i) {} void b(int j) {} }", "b", "already has a method");
        renames(&[("T.java", "class T { void «a»(int i) { «a»(1); } void b(String j) { b(\"\"); } void b() { b(); } }")], "b");
        let b = ("B.java", "class B extends A { void b() {} }");
        assert!(refuses(&[("A.java", "class A { void |a() {} }"), b], "b").contains("already has"));
        let a = ("A.java", "class A { void b() {} }");
        assert!(refuses(&[a, ("B.java", "class B extends A { void |a() {} }")], "b").contains("already has"));
        refuses_in("class T { String |name() { return null; } }", "toString", "already has a method");
        let a = ("A.java", "class A { private void b() {} }");
        renames(&[a, ("B.java", "class B extends A { void «a»() { «a»(); } }")], "b");
    }

    #[test]
    fn renamed_overload_that_would_win() {
        // g(1) would pick the renamed method instead of g(long).
        refuses_in("class T { void |f(int i) {} void g(long l) {} void h() { g(1); } }", "g", "something else");
        // Java looks for a() only in the innermost class that has an a.
        refuses_in("class T { void |f() {} class In { void a(int i) {} void g() { f(); } } }", "a", "something else");
    }

    #[test]
    fn overrides_of_missing_methods() {
        let missing = "class T extends gone.Base { @Override public void |run() {} }";
        refuses_in(missing, "go", "overrides a method that could not be found");
        refuses_in("class T { void f() { new gone.Base() { @Override public void |run() {} }; } }", "go", "could not be found");
    }

    #[test]
    fn unclear_names_stop_it() {
        let a = ("A.java", "class A { void |go() {} }");
        let u = ("U.java", "class U { void f(Missing m) { m.make().go(); } }");
        let error = refuses(&[a, u], "run");
        assert!(error.contains("U.java:1"), "{error}");
        // With an argument it can't be this method.
        renames(&[("A.java", "class A { void «go»() {} }"), ("U.java", "class U { void f(Missing m) { m.make().go(1); } }")], "run");
        renames(&[("A.java", "class A { private void «go»() {} }"), ("U.java", "class U { void f(Missing m) { m.go(); } }")], "run");
        refuses_in("class T { void |go(String s) {} void go(Integer s) {} void f() { go(null); } }", "run", "not clear");
        refuses_in("class T { void f() { missing.|go(); } }", "run", "not known");
    }

    #[test]
    fn classes() {
        let moved = renames(
            &[
                ("a/A.java", "package a; /** A */ public class «A»<T> { public «A»() {} public static int N; public static class In {} String s = \"A\"; }"),
                ("b/B.java", "package b; import a.«A»; import a.«A».In; import static a.«A».N; class B extends «A»<String> { «A»<String>[] x = new «A»<>(); int n = «A».N; a.«A» y; Object o = «A».class; <A> void f(A a) {} @Mark(«A».class) void g() { l(«A»::new); } }"),
                ("c/A.java", "package c; class A { A a; }"),
            ],
            "Base",
        );
        assert_eq!(moved, Some(("a/A.java".into(), "a/Base.java".into())));
        renames(&[("A.java", "class «A» { int A; void f() { A++; l(«A»::new); l(A::renew); «A» a; } }")], "B");
        let moved = renames(&[("T.java", "class T { «In» a; static class «In» { In2 b; } class In2 {} T.«In» c; }")], "Inner");
        assert_eq!(moved, None);
        renames(&[("P.java", "record «P»(int x) { «P» { } static «P» of() { return new «P»(1); } }")], "Point");
        renames(&[("M.java", "@interface «M» { }"), ("U.java", "@«M» class U { @«M»() int M; }")], "Mark");
    }

    #[test]
    fn classes_that_clash() {
        let other = ("B.java", "package p; class B {}");
        assert!(refuses(&[("A.java", "package p; class |A {}"), other], "B").contains("already is a class"));
        refuses_in("class T { class |A {} class B {} }", "B", "already is a class");
        refuses_in("class T { class |A {} }", "T", "same name as the class around it");
        refuses_in("class |T { class A {} }", "A", "same name as the class around it");
        // `String` in the same package would no longer be java.lang.String.
        let u = ("U.java", "package p; class U { String s; }");
        assert!(refuses(&[("A.java", "package p; class |A {}"), u], "String").contains("something else"));
        // B is imported from somewhere else where A is used.
        let b = ("b/B.java", "package b; public class B {}");
        let u = ("U.java", "package u; import b.B; import p.*; class U { B b; A a; }");
        assert!(refuses(&[("A.java", "package p; public class |A {}"), b, u], "B").contains("something else"));
        refuses_in("class |A { } class U { <T> void f(T t, A a) { } }", "T", "something else");
        let taken = ("B.java", "package q; class Other {}");
        assert!(refuses(&[("A.java", "package p; class |A {}"), taken], "B").contains("file called"));
    }

    #[test]
    fn classes_declared_in_methods_are_left_alone() {
        refuses_in("class T { void f() { class |L {} } }", "M", "inside a method");
        refuses_in("class T { void f() { class L { int |a; } } }", "b", "inside a method");
        refuses_in("class T { void f() { record R(int |a) {} } }", "b", "inside a method");
        renames(&[("T.java", "class T { int «a»; void f() { record R(int a) {} R r = new R(1); r.a(); «a»++; } }")], "b");
        refuses_in("class |A { void f() { class B {} A a; } }", "B", "something else");
    }

    #[test]
    fn record_components() {
        renames(
            &[
                ("P.java", "record P(int «x», int y) { P { if («x» < 0) «x» = 0; } int twice() { return «x» + this.«x» + «x»(); } }"),
                ("U.java", "class U { int f(P p) { return p.«x»() + p.y(); } }"),
            ],
            "left",
        );
        renames(
            &[("H.java", "interface H { int «x»(); }"), ("Q.java", "record Q(int «x») implements H { Q(int «x») { this.«x» = «x»; } @Override public int «x»() { return «x»; } }")],
            "left",
        );
        refuses_in("record P(int |x, int y) { }", "y", "already has a field");
        refuses_in("record P(int |x) { int y() { return 1; } }", "y", "already has a method");
        refuses_in("record P(int |x) { }", "toString", "already has a method");
    }

    #[test]
    fn enums() {
        renames(
            &[
                ("E.java", "public enum E { «RED»(1), BLUE(2); E(int i) {} }"),
                ("U.java", "class U { int RED; int f(E e) { switch (e) { case «RED»: return RED; case BLUE: return 2; } return E.«RED».hashCode(); } }"),
            ],
            "GREEN",
        );
        refuses_in("enum E { |RED, BLUE }", "BLUE", "already has a field");
        refuses_in("enum E { RED; E f() { return |valueOf(\"\"); } }", "of", "generated");
    }

    #[test]
    fn fields_that_lombok_reads() {
        refuses_in("import lombok.Getter; @Getter class T { int |a; }", "b", "Lombok");
        renames(&[("T.java", "import lombok.Getter; @Getter class T { static int «A»; }")], "B");
    }

    #[test]
    fn library_declarations_stay() {
        let jar = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.jar");
        let refuse = |marked: &str, new: &str| {
            let at = marked.find('|').unwrap();
            let src = marked.replacen('|', "", 1);
            let (_, file) = read(&src);
            let mut ws = Workspace::new(crate::classpath::ClassPath::load(None, std::slice::from_ref(&jar)).0);
            ws.set_file(Path::new("T.java"), file);
            rename(&ws, &|p| (p == Path::new("T.java")).then(|| src.clone()), Path::new("T.java"), at, new).unwrap_err()
        };
        assert!(refuse("class T { fixture.Sam|ple s; }", "X").contains("library"));
        assert!(refuse("class T extends fixture.Sample { double |area(double w, long h) {} }", "x").contains("library"));
        // List can't be found here, but the method is overridden all the same.
        let group = "import java.util.*; class T extends fixture.Sample { public Map |group(List v, int size) {} }";
        assert!(refuse(group, "x").contains("library"));
        let clash = "class T extends fixture.Sample { void |go(double w, long h) {} }";
        assert!(refuse(clash, "area").contains("already has a method"));
    }

    #[test]
    fn stale_or_unreadable_files() {
        let ws = project(&[("T.java", "class T { int a; }")]);
        let other = |_: &Path| Some("class T { long b; int a; }".to_owned());
        let error = rename(&ws, &other, Path::new("T.java"), 23, "x").unwrap_err();
        assert!(!error.is_empty());
        assert!(rename(&ws, &|_| None, Path::new("T.java"), 14, "x").is_err());
    }
}

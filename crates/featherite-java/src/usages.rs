//! Finds every place that refers to a declaration.

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
};

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::{
    classfile::{PRIVATE, STATIC},
    infer::{arguments, is_class, Code},
    model::{ClassInfo, Field, Method},
    names::{declares_variable, hidden_bodies, is_listed, members_of, see, signature, takes, Found},
    navigate::Target,
    source::{children, params, text},
    syntax::JavaParser,
    types::Type,
    workspace::Workspace,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub path: PathBuf,
    /// Byte range of the name.
    pub range: Range<usize>,
    pub declaration: bool,
}

/// Every place that refers to `target`, including its declaration, sorted by
/// file and position. `current` is the file the target was found in, which
/// only matters for local variables. `sources` has to return the same text
/// that the workspace knows.
pub fn find_usages(
    ws: &Workspace,
    sources: &dyn Fn(&Path) -> Option<String>,
    current: &Path,
    target: &Target,
) -> Vec<Usage> {
    let group = Group::new(ws, sources, current, target);
    search(ws, sources, &group).usages
}

/// Usages, and the places that have the name but may mean something else.
pub fn find_with_doubts(
    ws: &Workspace,
    sources: &dyn Fn(&Path) -> Option<String>,
    current: &Path,
    target: &Target,
) -> (Vec<Usage>, Vec<(PathBuf, usize)>) {
    let group = Group::new(ws, sources, current, target);
    let Search { usages, mut doubts } = search(ws, sources, &group);
    doubts.retain(|(path, at)| !usages.iter().any(|u| u.path == *path && u.range.start == *at));
    (usages, doubts)
}

/// Like `navigate::target_at`, but also knows the members of anonymous and
/// local classes. Those are returned as `Target::Local`, since nothing
/// outside of the file can refer to them.
pub fn target_at(code: &Code, at: usize) -> Option<Target> {
    let node = code.node_at(at).filter(|n| n.kind().ends_with("identifier"))?;
    match see(code, node).found {
        Found::Target(target) => Some(target),
        Found::Hidden(at) => {
            Some(Target::Local { name: text(node, code.src).to_owned(), at, ty: None })
        }
        Found::Unrelated | Found::Unknown => None,
    }
}

/// Declarations that always have the same name, such as a method and the
/// methods that override it.
pub(crate) struct Group {
    pub name: String,
    pub targets: Vec<Target>,
    /// Local variables and members of anonymous classes.
    pub spots: Vec<(PathBuf, usize)>,
}

impl Group {
    pub fn new(
        ws: &Workspace,
        sources: &dyn Fn(&Path) -> Option<String>,
        current: &Path,
        target: &Target,
    ) -> Self {
        let name = target.name().to_owned();
        let mut group = Self { name, targets: Vec::new(), spots: Vec::new() };
        let mut target = target.clone();
        if let Target::Local { at, .. } = target {
            match component_of_parameter(ws, sources, current, at) {
                Some(field) => target = field,
                None => {
                    group.spots.push((current.to_owned(), at));
                    return group;
                }
            }
        }
        if let Target::Method { class, method } = &target {
            let generated = ws.class(class).and_then(|c| {
                let field = c.fields.iter().find(|f| f.name == method.name)?.clone();
                (is_component(&c, &field) && method.params.is_empty())
                    .then(|| Target::Field { class: class.clone(), field })
            });
            group.targets = family(ws, class, method);
            target = generated.unwrap_or(target);
        }
        if let Target::Field { class, field } = &target {
            if let Some(info) = ws.class(class).filter(|c| is_component(c, field)) {
                group.spots = component_spots(ws, sources, class, &field.name);
                let accessor =
                    info.methods.iter().find(|m| m.name == field.name && m.params.is_empty());
                if let Some(accessor) = accessor {
                    group.targets = family(ws, class, accessor);
                }
            }
        }
        if !group.targets.iter().any(|t| t.same_as(&target)) {
            group.targets.push(target);
        }
        // A method can be the accessor of several records at once.
        for t in group.targets.clone() {
            let Target::Method { class, method } = t else { continue };
            let Some(info) = ws.class(&class).filter(|_| method.params.is_empty()) else { continue };
            let Some(field) = info.fields.iter().find(|f| f.name == method.name) else { continue };
            let field_target = Target::Field { class: class.clone(), field: field.clone() };
            if is_component(&info, field) && !group.targets.iter().any(|t| t.same_as(&field_target)) {
                group.spots.extend(component_spots(ws, sources, &class, &field.name));
                group.targets.push(field_target);
            }
        }
        group
    }

    pub fn has(&self, path: &Path, found: &Found) -> bool {
        let at = match found {
            Found::Hidden(at) | Found::Target(Target::Local { at, .. }) => at,
            Found::Target(target) => return self.has_target(target),
            Found::Unrelated | Found::Unknown => return false,
        };
        self.spots.iter().any(|(p, a)| p == path && a == at)
    }

    fn has_target(&self, target: &Target) -> bool {
        self.targets.iter().any(|t| match (t, target) {
            (Target::Class(a), Target::Method { class: b, method }) => {
                method.name == "<init>" && a == b
            }
            _ => t.same_as(target),
        })
    }

    /// Whether a name that could not be worked out may belong to this group.
    fn may_be(&self, ws: &Workspace, path: &Path, code: &Code, node: Node) -> bool {
        let role = Role::of(node);
        let spot = |(p, at): &(PathBuf, usize)| {
            p == path && role == Role::Variable && same_member(code, node, *at)
        };
        if self.spots.iter().any(spot) {
            return true;
        }
        self.targets.iter().any(|t| match t {
            Target::Local { .. } => false,
            // A top-level class is always found if a name can mean it.
            Target::Class(class) => class.contains('$') && role != Role::Method,
            Target::Field { class, field } => {
                matches!(role, Role::Variable | Role::Member | Role::Import)
                    && in_reach(ws, path, class, field.flags)
            }
            Target::Method { class, method } => {
                let count = node.parent().filter(|p| p.kind() == "method_invocation");
                let count = count.map(|call| arguments(call).len());
                matches!(role, Role::Method | Role::Import)
                    && in_reach(ws, path, class, method.flags)
                    && count.is_none_or(|n| takes(method, n))
            }
        })
    }
}

/// Private members can only be used in the file that declares them.
fn in_reach(ws: &Workspace, path: &Path, class: &str, flags: u16) -> bool {
    flags & PRIVATE == 0 || ws.source_of(class) == Some(path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Method,
    /// A name without a qualifier.
    Variable,
    /// A name after a dot.
    Member,
    Type,
    Import,
}

impl Role {
    fn of(node: Node) -> Self {
        let Some(parent) = node.parent() else { return Self::Variable };
        let is = |field: &str| parent.child_by_field_name(field) == Some(node);
        match parent.kind() {
            _ if node.kind() == "type_identifier" => Self::Type,
            "method_invocation" | "method_declaration" | "annotation_type_element_declaration"
                if is("name") => Self::Method,
            "method_reference" if parent.named_child(0) != Some(node) => Self::Method,
            "element_value_pair" if is("key") => Self::Method,
            "field_access" if is("field") => Self::Member,
            "scoped_identifier" => Self::Import,
            _ => Self::Variable,
        }
    }
}

/// Whether both positions are inside the same outermost method or field.
fn same_member(code: &Code, node: Node, at: usize) -> bool {
    let mut member = node;
    let mut current = node;
    while let Some(parent) = current.parent() {
        if is_class(current) && is_listed(code, current) {
            break;
        }
        member = current;
        current = parent;
    }
    // Two steps down from the class lies its body, which holds the members.
    let body = member;
    children(body)
        .into_iter()
        .find(|m| m.byte_range().contains(&node.start_byte()))
        .is_none_or(|m| m.byte_range().contains(&at))
}

pub(crate) struct Search {
    pub usages: Vec<Usage>,
    /// Names that may or may not belong to the group.
    pub doubts: Vec<(PathBuf, usize)>,
}

pub(crate) fn search(
    ws: &Workspace,
    sources: &dyn Fn(&Path) -> Option<String>,
    group: &Group,
) -> Search {
    let mut out = Search { usages: Vec::new(), doubts: Vec::new() };
    let mut parser = JavaParser::default();
    for (path, file) in ws.files() {
        // Locals stay in their file.
        if group.targets.is_empty() && group.spots.iter().all(|(p, _)| p != path) {
            continue;
        }
        let Some(src) = sources(path).filter(|src| mentions(src, &group.name)) else { continue };
        let tree = parser.parse(&Rope::from_str(&src));
        let code = Code::new(ws, file, &src, &tree);
        for node in identifiers(tree.root_node(), &src, &group.name) {
            let seen = see(&code, node);
            let hit = group.has(path, &seen.found);
            let agreed = !seen.rivals.is_empty()
                && seen.rivals.iter().all(|t| group.has_target(t) == hit);
            let unknown = matches!(seen.found, Found::Unknown);
            if hit {
                let declaration = is_declaration(node);
                out.usages.push(Usage { path: path.to_owned(), range: node.byte_range(), declaration });
            }
            let doubtful = unknown || !(seen.sure || agreed);
            if doubtful && (hit || group.may_be(ws, path, &code, node)) {
                out.doubts.push((path.to_owned(), node.start_byte()));
            }
        }
        let mut calls = Vec::new();
        constructor_calls(tree.root_node(), &mut calls);
        for call in calls {
            if let Some(range) = constructor_usage(&code, group, call) {
                out.usages.push(Usage { path: path.to_owned(), range, declaration: false });
            }
        }
    }
    out.usages.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
    out.usages.dedup_by(|a, b| a.path == b.path && a.range == b.range);
    out.doubts.sort();
    out
}

/// `this(1)`, `super(1)` and `RED(1)` run a constructor without naming it.
fn constructor_usage(code: &Code, group: &Group, call: Node) -> Option<Range<usize>> {
    let wanted = |t: &Target| matches!(t, Target::Method { method, .. } if method.name == "<init>");
    if !group.targets.iter().any(wanted) || !hidden_bodies(code, call).is_empty() {
        return None;
    }
    let run = code.call(call)?;
    let target = Target::Method { class: run.owner.name.clone(), method: run.method };
    let name = call.child_by_field_name("constructor").or(call.child_by_field_name("name"))?;
    group.targets.iter().any(|t| t.same_as(&target)).then(|| name.byte_range())
}

fn constructor_calls<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if matches!(node.kind(), "explicit_constructor_invocation" | "enum_constant") {
        out.push(node);
    }
    for child in children(node) {
        constructor_calls(child, out);
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Whether `word` appears in `src` as a whole word.
pub(crate) fn mentions(src: &str, word: &str) -> bool {
    !word.is_empty()
        && src.match_indices(word).any(|(i, _)| {
            !src[..i].ends_with(is_word) && !src[i + word.len()..].starts_with(is_word)
        })
}

/// All identifiers below `node` that read `name`, in source order.
pub(crate) fn identifiers<'t>(node: Node<'t>, src: &str, name: &str) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "identifier" | "type_identifier") && text(node, src) == name {
            out.push(node);
        }
        stack.extend(children(node).into_iter().rev());
    }
    out
}

pub(crate) fn is_declaration(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    let named = parent.child_by_field_name("name") == Some(node);
    declares_variable(node)
        || (named
            && (is_class(parent)
                || matches!(
                    parent.kind(),
                    "method_declaration"
                        | "constructor_declaration"
                        | "compact_constructor_declaration"
                        | "annotation_type_element_declaration"
                        | "enum_constant"
                )))
}

/// Every method called `name` in the super types of `class` and itself, with
/// the signature it has there.
pub(crate) fn inherited_named(
    ws: &Workspace,
    class: &str,
    name: &str,
) -> Vec<(String, Method, Vec<String>)> {
    inherited(ws, class, |m| m.name == name)
        .map(|(owner, declared, seen)| (owner, declared, signature(&seen)))
        .collect()
}

/// Every method of a class and its super types, including overridden ones,
/// with type arguments filled in.
pub(crate) fn inherited_all(ws: &Workspace, class: &str) -> Vec<(String, Method)> {
    inherited(ws, class, |_| true).map(|(owner, _, seen)| (owner, seen)).collect()
}

/// The class of each method, the method as declared, and as `class` sees it.
fn inherited(
    ws: &Workspace,
    class: &str,
    wanted: impl Fn(&Method) -> bool,
) -> impl Iterator<Item = (String, Method, Method)> {
    let params = ws.class(class).map_or_else(Vec::new, |c| c.type_params.clone());
    let args = params.into_iter().map(|p| Type::Var(p.name)).collect();
    let mut out = Vec::new();
    for (owner, vars) in ws.hierarchy(&Type::Class { name: class.to_owned(), args }) {
        for m in owner.methods.iter().filter(|m| wanted(m)) {
            let mut vars = vars.clone();
            for p in &m.type_params {
                vars.remove(&p.name);
            }
            let mut seen = m.clone();
            for p in &mut seen.params {
                p.ty = p.ty.substitute(&vars);
            }
            seen.ret = seen.ret.substitute(&vars);
            out.push((owner.name.clone(), m.clone(), seen));
        }
    }
    out.into_iter()
}

/// A method with everything in the project that overrides it or that it
/// overrides. Two interfaces count as well if one class implements both.
pub(crate) fn family(ws: &Workspace, class: &str, method: &Method) -> Vec<Target> {
    let single = Target::Method { class: class.to_owned(), method: method.clone() };
    if method.name == "<init>" || method.flags & (STATIC | PRIVATE) != 0 {
        return vec![single];
    }
    let mut related: Vec<Vec<Target>> = Vec::new();
    for class in ws.files().flat_map(|(_, f)| &f.classes) {
        let mut by_signature: HashMap<Vec<String>, Vec<Target>> = HashMap::new();
        for (owner, m, key) in inherited_named(ws, &class.name, &method.name) {
            if m.params.len() == method.params.len() && m.flags & (STATIC | PRIVATE) == 0 {
                by_signature.entry(key).or_default().push(Target::Method { class: owner, method: m });
            }
        }
        related.extend(by_signature.into_values().filter(|g| g.len() > 1));
    }
    let mut family = vec![single];
    loop {
        let before = family.len();
        for group in &related {
            if group.iter().any(|t| family.iter().any(|f| f.same_as(t))) {
                for t in group {
                    if !family.iter().any(|f| f.same_as(t)) {
                        family.push(t.clone());
                    }
                }
            }
        }
        if family.len() == before {
            return family;
        }
    }
}

fn is_component(class: &ClassInfo, field: &Field) -> bool {
    let record = class.supers.first() == Some(&Type::class("java/lang/Record"));
    record && field.at.is_some() && field.flags & STATIC == 0
}

fn class_node<'t>(tree: &'t Tree, at: usize) -> Option<Node<'t>> {
    let name = tree.root_node().named_descendant_for_byte_range(at, at)?;
    name.parent().filter(|p| is_class(*p))
}

/// Where a record component is declared, together with the parameter of a
/// written out constructor, which has to have the same name.
fn component_spots(
    ws: &Workspace,
    sources: &dyn Fn(&Path) -> Option<String>,
    class: &str,
    name: &str,
) -> Vec<(PathBuf, usize)> {
    let find = || {
        let path = ws.source_of(class)?;
        let src = sources(path)?;
        let tree = JavaParser::default().parse(&Rope::from_str(&src));
        let record = class_node(&tree, ws.class(class)?.at?)?;
        let lists = [Some(record), canonical_constructor(record, &src)];
        let mut out = Vec::new();
        for p in lists.into_iter().flatten().filter_map(|n| n.child_by_field_name("parameters")) {
            let named = children(p).into_iter().filter_map(parameter_name);
            let found = named.filter(|n| text(*n, &src) == name);
            out.extend(found.map(|n| (path.to_owned(), n.start_byte())));
        }
        Some(out)
    };
    find().unwrap_or_default()
}

fn parameter_name(p: Node) -> Option<Node> {
    p.child_by_field_name("name").or_else(|| {
        let declarator = children(p).into_iter().find(|c| c.kind() == "variable_declarator")?;
        declarator.child_by_field_name("name")
    })
}

fn canonical_constructor<'t>(record: Node<'t>, src: &str) -> Option<Node<'t>> {
    let wanted: Vec<Type> = params(record, src).0.into_iter().map(|p| p.ty).collect();
    members_of(record).into_iter().find(|m| {
        m.kind() == "constructor_declaration"
            && params(*m, src).0.iter().map(|p| &p.ty).eq(wanted.iter())
    })
}

/// The record component that a parameter belongs to.
fn component_of_parameter(
    ws: &Workspace,
    sources: &dyn Fn(&Path) -> Option<String>,
    path: &Path,
    at: usize,
) -> Option<Target> {
    let src = sources(path)?;
    let tree = JavaParser::default().parse(&Rope::from_str(&src));
    let code = Code::new(ws, ws.file(path)?, &src, &tree);
    let node = tree.root_node().named_descendant_for_byte_range(at, at)?;
    let mut list = node.parent()?;
    while list.kind() != "formal_parameters" {
        if !matches!(list.kind(), "formal_parameter" | "spread_parameter" | "variable_declarator") {
            return None;
        }
        list = list.parent()?;
    }
    let owner = list.parent()?;
    let record = match owner.kind() {
        "record_declaration" => owner,
        "constructor_declaration" => {
            let record = owner.parent()?.parent()?;
            let canonical = canonical_constructor(record, &src);
            (record.kind() == "record_declaration" && canonical == Some(owner)).then_some(record)?
        }
        _ => return None,
    };
    if !is_listed(&code, record) {
        return None;
    }
    let class = code.class_around(record)?;
    let name = text(node, &src);
    let field = ws.class(&class)?.fields.iter().find(|f| f.name == name)?.clone();
    Some(Target::Field { class, field })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, source::SourceFile, workspace::tests::project};

    /// Reads a file the way the workspace expects it.
    pub(crate) fn read(src: &str) -> (Tree, SourceFile) {
        let tree = JavaParser::default().parse(&Rope::from_str(src));
        let file = SourceFile::read(&tree, src);
        (tree, file)
    }

    /// Removes the marks around names and returns where they were, and
    /// whether the mark was `«»` rather than `‹›`.
    pub(crate) fn unmark(src: &str) -> (String, Vec<(Range<usize>, bool)>) {
        let (mut out, mut ranges) = (String::new(), Vec::new());
        let mut start = 0;
        for c in src.chars() {
            match c {
                '«' | '‹' => start = out.len(),
                '»' | '›' => ranges.push((start..out.len(), c == '»')),
                c => out.push(c),
            }
        }
        (out, ranges)
    }

    /// All names in `«»` belong together: starting from any of them has to
    /// find exactly the others. Names in `‹›` are found as well, but mean
    /// something narrower themselves, such as one constructor of a class.
    fn check(files: &[(&str, &str)]) {
        let plain: Vec<(&str, String, Vec<(Range<usize>, bool)>)> = files
            .iter()
            .map(|(path, src)| {
                let (src, ranges) = unmark(src);
                (*path, src, ranges)
            })
            .collect();
        let mut all = LIBRARY.to_vec();
        all.extend(plain.iter().map(|(path, src, _)| (*path, src.as_str())));
        let ws = project(&all);
        let sources = |path: &Path| {
            all.iter().find(|f| Path::new(f.0) == path).map(|f| f.1.to_owned())
        };
        let mut wanted: Vec<(PathBuf, Range<usize>)> = plain
            .iter()
            .flat_map(|(path, _, ranges)| ranges.iter().map(move |r| (PathBuf::from(path), r.0.clone())))
            .collect();
        wanted.sort_by(|a, b| (&a.0, a.1.start).cmp(&(&b.0, b.1.start)));
        assert!(!wanted.is_empty());
        for (path, src, ranges) in &plain {
            let path = Path::new(path);
            let tree = JavaParser::default().parse(&Rope::from_str(src));
            let code = Code::new(&ws, ws.file(path).unwrap(), src, &tree);
            for (r, _) in ranges.iter().filter(|r| r.1) {
                let target = target_at(&code, r.start)
                    .unwrap_or_else(|| panic!("nothing found at {:?} in {src}", &src[r.start..]));
                let found = find_usages(&ws, &sources, path, &target);
                let found: Vec<_> = found.into_iter().map(|u| (u.path, u.range)).collect();
                assert_eq!(found, wanted, "from {} in {}", r.start, path.display());
            }
        }
    }

    #[test]
    fn locals_stay_in_their_scope() {
        check(&[("T.java", "class T { int a; void f(int «a») { «a»++; int b = this.a; } int g() { return a; } }")]);
        check(&[("T.java", "class T { int «a»; void f(int a) { a++; int b = this.«a»; } int g() { return «a»; } }")]);
        check(&[("T.java", "class T { void f() { for (int i = 0; i < 1; i++) {} for (int «i» = 0; «i» < 1; «i»++) { g(«i»); } } }")]);
        check(&[("T.java", "class T { void f(Object o) { if (o instanceof String s) s.trim(); else if (o instanceof String «s» && «s».length() > 1) { «s».trim(); } } }")]);
        check(&[("T.java", "class T { void f(java.util.List<String> l) { l.forEach(«x» -> «x».trim()); l.forEach(x -> x.trim()); } }")]);
    }

    #[test]
    fn variables_reach_later_cases() {
        check(&[("T.java", "class T { int x; void f(int a) { switch (a) { case 1: int «x» = 1; break; case 2: «x» = 2; break; } x = 3; } }")]);
    }

    #[test]
    fn labels_and_annotation_keys_are_something_else() {
        check(&[("T.java", "class T { int «go»; void f() { go: while (true) { «go»++; break go; } } @Named(go = 1) void g() {} } @interface Named { int go(); }")]);
        check(&[("T.java", "class T { int go; @Named(«go» = 1) void g() {} } @interface Named { int «go»(); }")]);
    }

    #[test]
    fn fields_across_files() {
        check(&[
            ("A.java", "package a; public class A { public int «size»; int size() { return «size»; } }"),
            ("B.java", "package b; import a.A; class B extends A { void f(A x) { x.«size» = 1; «size»++; super.«size»++; int q = x.size(); } }"),
            ("C.java", "package c; class C { int size; int f(int[] size) { return size.length; } }"),
        ]);
    }

    #[test]
    fn static_imports_and_enum_constants() {
        check(&[
            ("E.java", "package e; public enum E { «RED», BLUE; static E first() { return «RED»; } }"),
            ("U.java", "package u; import static e.E.«RED»; import e.E; class U { E a = «RED», b = E.«RED»; void f(E x) { switch (x) { case «RED»: break; case BLUE -> {} } } }"),
        ]);
    }

    #[test]
    fn overriding_methods_belong_together() {
        check(&[
            ("I.java", "interface I<T> { void «go»(T t); void go(); }"),
            ("A.java", "class A implements I<String> { public void «go»(String s) {} public void go() {} void f() { «go»(\"a\"); go(); } }"),
            ("B.java", "class B extends A { public void «go»(String s) { super.«go»(s); } void go(int i) {} }"),
            ("U.java", "class U { void f(I<Integer> i, B b) { i.«go»(1); b.«go»(\"\"); b.go(1); b.go(); } void go(String s) {} }"),
        ]);
    }

    #[test]
    fn one_class_can_tie_two_super_types_together() {
        check(&[
            ("I.java", "interface I { void «run»(); }"),
            ("A.java", "class A { public void «run»() {} }"),
            ("B.java", "class B extends A implements I { }"),
            ("C.java", "class C { void run() {} }"),
        ]);
    }

    #[test]
    fn private_and_static_methods_stand_alone() {
        check(&[
            ("A.java", "class A { private void «go»() {} static void s() {} void f() { «go»(); } }"),
            ("B.java", "class B extends A { void go() {} static void s() {} void f() { go(); } }"),
        ]);
    }

    #[test]
    fn methods_of_anonymous_classes() {
        let i = ("I.java", "interface I { void «go»(); }");
        check(&[
            i,
            ("A.java", "class A { void go() {} void f() { go(); I i = new I() { int n; public void «go»() { «go»(); n++; } }; i.«go»(); } }"),
        ]);
        check(&[
            ("I.java", "interface I { void go(); }"),
            ("A.java", "class A { int n; void f() { n++; I i = new I() { int «n»; public void go() { «n»++; this.«n»++; } }; n--; } }"),
        ]);
        check(&[("E.java", "enum E { A { int «calc»() { return 1; } }, B { int «calc»() { return 2; } }; abstract int «calc»(); }")]);
    }

    #[test]
    fn classes_declared_in_methods() {
        check(&[
            ("P.java", "class P { int «a»; int b() { return «a»; } void f() { record R(int a) {} R r = new R(1); r.a(); class L { int a; int g() { return a; } } } }"),
        ]);
        check(&[
            ("R.java", "class «R» { }"),
            ("P.java", "class P { «R» x; void f() { record R(int a) {} R r = new R(1); } }"),
        ]);
    }

    #[test]
    fn classes_with_constructors_and_imports() {
        check(&[
            ("A.java", "package a; public class «A»<T> { public ‹A›() {} public static int N; public static class In {} }"),
            ("B.java", "package b; import a.«A»; import a.«A».In; import static a.«A».N; class B extends «A»<String> { «A»<String> x = new ‹A›<>(); int n = «A».N; a.«A» y; Object o = «A».class; <A> void f(A a) {} }"),
            ("C.java", "package c; class C { A a; }"),
        ]);
    }

    #[test]
    fn inner_classes_created_from_a_value() {
        check(&[("T.java", "class T { class «In» {} «In» f(T t) { return t.new «In»(); } } class U { class In {} In f() { return this.new In(); } }")]);
        check(&[("T.java", "class T { class In {} } class U { class «In» {} Object f(T t) { t.new In(); return new U().new «In»(); } }")]);
    }

    #[test]
    fn annotations_and_records_are_classes_too() {
        check(&[
            ("M.java", "@interface «M» {}"),
            ("U.java", "class U { int M; @«M» void f() {} }"),
        ]);
        check(&[("P.java", "record «P»(int x) { «P» { } static «P» of() { return new «P»(1); } }")]);
    }

    #[test]
    fn record_components_have_an_accessor() {
        let lang = ("Rec.java", "package java.lang; public abstract class Record {}");
        check(&[
            lang,
            ("P.java", "record P(int «x», int y) { P { if («x» < 0) «x» = 0; } int twice() { return «x» + this.«x» + «x»(); } }"),
            ("U.java", "class U { int f(P p) { return p.«x»() + p.y(); } }"),
        ]);
        check(&[
            lang,
            ("H.java", "interface H { int «x»(); }"),
            ("P.java", "record P(int «x») implements H { P(int «x») { this.«x» = «x»; } }"),
            ("Q.java", "record Q(int «x») implements H { public int «x»() { return «x»; } }"),
        ]);
    }

    #[test]
    fn constructors_are_found_by_what_runs_them() {
        let files = [
            ("A.java", "class A { A(int i) {} A() { this(1); } }"),
            ("B.java", "class B extends A { B() { super(2); } A a = new A(3), b = new A(); }"),
        ];
        let mut all = LIBRARY.to_vec();
        all.extend(files);
        let ws = project(&all);
        let sources =
            |path: &Path| all.iter().find(|f| Path::new(f.0) == path).map(|f| f.1.to_owned());
        let path = Path::new("A.java");
        let (tree, _) = read(files[0].1);
        let code = Code::new(&ws, ws.file(path).unwrap(), files[0].1, &tree);
        let target = target_at(&code, 10).unwrap();
        let found: Vec<String> = find_usages(&ws, &sources, path, &target)
            .into_iter()
            .map(|u| sources(&u.path).unwrap()[u.range.start..].chars().take(7).collect())
            .collect();
        assert_eq!(found, ["A(int i", "this(1)", "super(2", "A(3), b"]);
    }

    #[test]
    fn library_members_are_found_in_the_project() {
        let src = "class T { void f(String s) { s.trim().trim(); } String trim() { return trim(); } }";
        let mut all = LIBRARY.to_vec();
        all.push(("T.java", src));
        let ws = project(&all);
        let sources = |path: &Path| (path == Path::new("T.java")).then(|| src.to_owned());
        let (tree, _) = read(src);
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        let target = target_at(&code, src.find("trim").unwrap()).unwrap();
        let found = find_usages(&ws, &sources, Path::new("T.java"), &target);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|u| !u.declaration));
    }

    #[test]
    fn whole_words_only() {
        assert!(mentions("a.size()", "size"));
        assert!(!mentions("sizes resize _size $size", "size"));
        assert!(mentions("sizes + size", "size"));
    }
}

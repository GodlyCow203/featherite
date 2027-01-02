//! Everything Featherite knows about a project: its own sources plus the
//! class path. Answers what a name means and which members a type has.

use std::{
    cell::RefCell,
    collections::{hash_map::Entry, HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    classfile::ClassFile,
    classpath::ClassPath,
    model::{ClassInfo, Field, Method},
    source::{Import, SourceFile},
    types::{simple_name, Type, TypeParam},
};

#[derive(Default)]
pub struct Workspace {
    /// Templates that plugins bring.
    pub snippets: Vec<crate::templates::Snippet>,
    class_path: Rc<ClassPath>,
    files: HashMap<PathBuf, SourceFile>,
    /// Which file declares each source class.
    declared_in: HashMap<String, PathBuf>,
    /// Classes looked up so far. Cleared when a source file changes.
    cache: RefCell<HashMap<String, Option<Rc<ClassInfo>>>>,
    /// Members worked out so far. Cleared on any change.
    members: RefCell<HashMap<Type, Rc<Members>>>,
    /// Names behind a dot, in each file and in all of them.
    used_in: HashMap<PathBuf, HashMap<Box<str>, u32>>,
    used: HashMap<Box<str>, u32>,
}

/// Keeps long sessions from collecting every type ever looked at.
const MAX_REMEMBERED: usize = 2_000;

/// Where a name is being used, which decides what it can refer to.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub file: &'a SourceFile,
    /// Internal name of the innermost class around the position.
    pub class: Option<&'a str>,
}

pub struct Members {
    pub fields: Vec<(Rc<ClassInfo>, Field)>,
    pub methods: Vec<(Rc<ClassInfo>, Method)>,
}

impl Workspace {
    pub fn new(class_path: ClassPath) -> Self {
        Self { class_path: Rc::new(class_path), ..Self::default() }
    }

    /// Several workspaces can use the same libraries.
    pub fn sharing(class_path: Rc<ClassPath>) -> Self {
        Self { class_path, ..Self::default() }
    }

    pub fn set_class_path(&mut self, class_path: ClassPath) {
        self.class_path = Rc::new(class_path);
        self.members.borrow_mut().clear();
        self.cache.borrow_mut().clear();
    }

    /// Classes of libraries are now those that this file can see.
    pub fn look_from(&self, file: &Path) {
        if self.class_path.look_from(file) {
            self.cache.borrow_mut().clear();
        }
    }

    pub fn class_path(&self) -> &ClassPath {
        &self.class_path
    }

    /// Adds a file, or replaces what was known about it.
    pub fn set_file(&mut self, path: &Path, mut file: SourceFile) {
        // Kept apart, as it changes with nearly every edit.
        let used = std::mem::take(&mut file.used).0;
        self.count_used(path, used);
        if self.files.get(path) == Some(&file) {
            return;
        }
        self.forget(path);
        self.members.borrow_mut().clear();
        for class in &file.classes {
            self.cache.borrow_mut().remove(&class.name);
            self.declared_in.insert(class.name.clone(), path.to_owned());
        }
        self.files.insert(path.to_owned(), file);
    }

    fn count_used(&mut self, path: &Path, new: HashMap<Box<str>, u32>) {
        for (name, n) in &new {
            *self.used.entry(name.clone()).or_default() += n;
        }
        let old = if new.is_empty() { self.used_in.remove(path) } else { self.used_in.insert(path.to_owned(), new) };
        for (name, n) in old.into_iter().flatten() {
            if let Some(all) = self.used.get_mut(&name) {
                *all -= n;
            }
        }
    }

    /// How often the project calls or reads a member with this name.
    pub fn times_used(&self, name: &str) -> usize {
        self.used.get(name).copied().unwrap_or(0) as usize
    }

    pub fn remove_file(&mut self, path: &Path) {
        self.forget(path);
        self.count_used(path, HashMap::new());
    }

    fn forget(&mut self, path: &Path) {
        self.members.borrow_mut().clear();
        // Library classes don't depend on the project, so they stay loaded.
        let declared = &self.declared_in;
        self.cache.borrow_mut().retain(|name, c| c.is_some() && !declared.contains_key(name));
        if self.files.remove(path).is_some() {
            self.declared_in.retain(|_, p| p != path);
        }
    }

    pub fn file(&self, path: &Path) -> Option<&SourceFile> {
        self.files.get(path)
    }

    /// The project's own files, in no particular order.
    pub fn files(&self) -> impl Iterator<Item = (&Path, &SourceFile)> {
        self.files.iter().map(|(path, file)| (path.as_path(), file))
    }

    /// The same project with some files read anew, to try out a change.
    pub(crate) fn with_files(&self, changed: impl IntoIterator<Item = (PathBuf, SourceFile)>) -> Self {
        let mut ws = Self { class_path: self.class_path.clone(), ..Self::default() };
        ws.files = self.files.clone();
        ws.files.extend(changed);
        for (path, file) in &ws.files {
            ws.declared_in.extend(file.classes.iter().map(|c| (c.name.clone(), path.clone())));
        }
        ws
    }

    /// The source file that declares a class, if it is part of the project.
    pub fn source_of(&self, class: &str) -> Option<&Path> {
        self.declared_in.get(class).map(PathBuf::as_path)
    }

    pub fn has_class(&self, name: &str) -> bool {
        self.declared_in.contains_key(name) || self.class_path.contains(name)
    }

    /// Names of all classes, the project's own first, that start with `prefix`.
    pub fn classes_with_prefix<'a>(&'a self, prefix: &str) -> impl Iterator<Item = &'a str> {
        let lower = prefix.to_lowercase();
        let mut own: Vec<&str> = self
            .declared_in
            .keys()
            .map(String::as_str)
            .filter(|n| simple_name(n).to_lowercase().starts_with(&lower))
            .collect();
        own.sort_unstable();
        let libraries = self.class_path.with_prefix(prefix);
        own.into_iter().chain(libraries.filter(|n| !self.declared_in.contains_key(*n)))
    }

    /// Names of the packages directly inside a package.
    pub fn packages_in(&self, package: &str) -> Vec<String> {
        let prefix = format!("{package}/");
        let own = self.declared_in.keys().map(String::as_str);
        let mut out: Vec<String> = own
            .chain(self.class_path.below(&prefix))
            .filter_map(|n| n.strip_prefix(&prefix)?.split_once('/'))
            .map(|(first, _)| first.to_owned())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    pub fn class(&self, name: &str) -> Option<Rc<ClassInfo>> {
        if let Some(known) = self.cache.borrow().get(name) {
            return known.clone();
        }
        // Filled in first, so a class that extends itself can't loop forever.
        self.cache.borrow_mut().insert(name.to_owned(), None);
        let class = self.load(name).map(Rc::new);
        self.cache.borrow_mut().insert(name.to_owned(), class.clone());
        class
    }

    fn load(&self, name: &str) -> Option<ClassInfo> {
        let Some(path) = self.declared_in.get(name) else {
            return self.class_path.class(name).map(|c: ClassFile| c.into());
        };
        let file = &self.files[path];
        let mut class = file.classes.iter().find(|c| c.name == name)?.clone();
        let scope = Scope { file, class: Some(name) };
        // Super types are looked up from outside, as the class isn't complete.
        let outer = Scope { file, class: name.rsplit_once('$').map(|(o, _)| o) };
        let class_vars = self.type_vars(scope);
        let fix = |t: &Type, scope: Scope, vars: &[String]| self.resolve_type(t, scope, vars);
        for p in &mut class.type_params {
            p.bound = fix(&p.bound, outer, &class_vars);
            p.also = p.also.iter().map(|t| fix(t, outer, &class_vars)).collect();
        }
        for t in &mut class.supers {
            *t = fix(t, outer, &class_vars);
        }
        for p in class.permits.iter_mut().flatten() {
            if !file.classes.iter().any(|c| c.name == *p) {
                if let Some(full) = self.resolve_class(p, scope) {
                    *p = full;
                }
            }
        }
        for f in &mut class.fields {
            f.ty = fix(&f.ty, scope, &class_vars);
        }
        for m in &mut class.methods {
            let mut vars = class_vars.clone();
            vars.extend(m.type_params.iter().map(|p| p.name.clone()));
            for p in &mut m.type_params {
                p.bound = fix(&p.bound, scope, &vars);
                p.also = p.also.iter().map(|t| fix(t, scope, &vars)).collect();
            }
            for p in &mut m.params {
                p.ty = fix(&p.ty, scope, &vars);
            }
            m.ret = fix(&m.ret, scope, &vars);
            m.throws = m.throws.iter().map(|t| fix(t, scope, &vars)).collect();
            if m.throws.iter().any(|t| matches!(t, Type::Var(_))) {
                m.throws.clear();
            }
        }
        Some(class)
    }

    /// Type parameters of the classes around a position.
    pub fn type_vars(&self, scope: Scope) -> Vec<String> {
        let mut vars = Vec::new();
        let mut class = scope.class;
        while let Some(name) = class {
            if let Some(c) = scope.file.classes.iter().find(|c| c.name == name) {
                vars.extend(c.type_params.iter().map(|p: &TypeParam| p.name.clone()));
            }
            class = name.rsplit_once('$').map(|(outer, _)| outer);
        }
        vars
    }

    /// Turns the names written in source into internal class names.
    pub fn resolve_type(&self, ty: &Type, scope: Scope, vars: &[String]) -> Type {
        ty.map_classes(&mut |name| {
            if vars.iter().any(|v| v == name) {
                Type::Var(name.to_owned())
            } else if name.contains('/') {
                Type::class(name)
            } else {
                Type::class(self.resolve_class(name, scope).unwrap_or_else(|| name.to_owned()))
            }
        })
    }

    /// Finds the class that `name`, such as `Map.Entry`, means at a position.
    pub fn resolve_class(&self, name: &str, scope: Scope) -> Option<String> {
        let (first, rest) = name.split_once('.').map_or((name, None), |(f, r)| (f, Some(r)));
        if let Some(class) = self.resolve_simple(first, scope) {
            return match rest {
                None => Some(class),
                Some(rest) => rest.split('.').try_fold(class, |c, n| self.nested(&c, n)),
            };
        }
        rest.and_then(|_| self.qualified(name))
    }

    fn resolve_simple(&self, name: &str, scope: Scope) -> Option<String> {
        let mut around = scope.class;
        while let Some(class) = around {
            if simple_name(class) == name {
                return Some(class.to_owned());
            }
            if let Some(found) = self.nested(class, name) {
                return Some(found);
            }
            around = class.rsplit_once('$').map(|(outer, _)| outer);
        }
        let in_package = |package: &str| {
            let full = if package.is_empty() { name.to_owned() } else { format!("{package}/{name}") };
            self.has_class(&full).then_some(full)
        };
        let named = |i: &&Import| !i.wildcard && i.path.rsplit('.').next() == Some(name);
        // `import static a.B.C` can also bring in a nested class.
        if let Some(found) = scope.file.imports.iter().filter(named).find_map(|i| self.qualified(&i.path)) {
            return Some(found);
        }
        in_package(&scope.file.package)
            .or_else(|| in_package("java/lang"))
            .or_else(|| {
                scope.file.imports.iter().filter(|i| i.wildcard).find_map(|i| {
                    in_package(&i.path.replace('.', "/"))
                        .or_else(|| self.nested(&self.qualified(&i.path)?, name))
                })
            })
    }

    /// Looks up a full name such as `java.util.Map.Entry`, where the source
    /// does not say which part is the package.
    pub fn qualified(&self, dotted: &str) -> Option<String> {
        let mut name = dotted.replace('.', "/");
        loop {
            if self.has_class(&name) {
                return Some(name);
            }
            let slash = name.rfind('/')?;
            name.replace_range(slash..=slash, "$");
        }
    }

    /// A nested class, including ones inherited from super types.
    fn supers_outside(&self, class: &str) -> Vec<Type> {
        let file = self.declared_in.get(class).and_then(|p| self.files.get(p));
        let info = file.and_then(|f| Some((f, f.classes.iter().find(|c| c.name == class)?)));
        let Some((file, info)) = info else { return Vec::new() };
        let scope = Scope { file, class: None };
        let outer = class.rsplit_once('$').map(|(o, _)| o);
        let found = info.supers.iter().filter_map(|t| match t {
            Type::Class { name, .. } if name.contains('/') => Some(Type::class(name.clone())),
            Type::Class { name, .. } => {
                // Most are not in the class around, which may be read as well.
                let beside = outer.map(|o| format!("{o}${name}")).filter(|n| self.has_class(n));
                beside.or_else(|| self.resolve_class(name, scope)).map(Type::class)
            }
            _ => None,
        });
        found.collect()
    }

    pub(crate) fn nested(&self, class: &str, name: &str) -> Option<String> {
        let mut seen = HashSet::new();
        let mut queue = vec![class.to_owned()];
        while let Some(class) = queue.pop() {
            let nested = format!("{class}${name}");
            if self.has_class(&nested) {
                return Some(nested);
            }
            if seen.insert(class.clone()) {
                let supers = match self.class(&class) {
                    Some(info) => info.supers.clone(),
                    // It is being read right now, but what it builds on can
                    // be looked up from outside.
                    None => self.supers_outside(&class),
                };
                queue.extend(supers.iter().rev().filter_map(|t| match t {
                    Type::Class { name, .. } => Some(name.clone()),
                    _ => None,
                }));
            }
        }
        None
    }

    /// Every super type of `ty` including itself, with type arguments filled
    /// in: for `List<String>` that contains `Collection<String>`.
    pub fn hierarchy(&self, ty: &Type) -> Vec<(Rc<ClassInfo>, HashMap<String, Type>)> {
        let mut out: Vec<(Rc<ClassInfo>, HashMap<String, Type>)> = Vec::new();
        let mut queue = std::collections::VecDeque::from([ty.clone()]);
        let mut seen = HashSet::new();
        while let Some(ty) = queue.pop_front() {
            let Type::Class { name, args } = ty.readable() else { continue };
            if !seen.insert(name.clone()) {
                continue;
            }
            let Some(class) = self.class(&name) else { continue };
            let vars: HashMap<_, _> = class
                .type_params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    // A raw type falls back to the bound of its parameter.
                    let arg = args.get(i).cloned().unwrap_or_else(|| match &p.bound {
                        Type::Class { name, .. } => Type::class(name.clone()),
                        _ => Type::object(),
                    });
                    (p.name.clone(), arg)
                })
                .collect();
            queue.extend(class.supers.iter().map(|t| t.substitute(&vars)));
            out.push((class, vars));
        }
        // Interfaces don't list Object as a super type, but have its methods.
        if !out.is_empty() && !seen.contains("java/lang/Object") {
            out.extend(self.class("java/lang/Object").map(|c| (c, HashMap::new())));
        }
        out
    }

    /// Fields and methods of a type, without the ones that are overridden.
    pub fn members(&self, ty: &Type) -> Rc<Members> {
        if let Some(known) = self.members.borrow().get(ty) {
            return known.clone();
        }
        let members = Rc::new(self.collect_members(ty));
        let mut remembered = self.members.borrow_mut();
        if remembered.len() >= MAX_REMEMBERED {
            remembered.clear();
        }
        remembered.insert(ty.clone(), members.clone());
        members
    }

    fn collect_members(&self, ty: &Type) -> Members {
        let mut out = Members { fields: Vec::new(), methods: Vec::new() };
        let mut fields = HashSet::new();
        let mut methods: HashMap<(String, Vec<String>), usize> = HashMap::new();
        for (depth, (class, vars)) in self.hierarchy(ty).into_iter().enumerate() {
            for f in &class.fields {
                if fields.insert(f.name.clone()) {
                    let ty = f.ty.substitute(&vars);
                    out.fields.push((class.clone(), Field { ty, ..f.clone() }));
                }
            }
            for m in &class.methods {
                if m.name.starts_with('<') && (depth > 0 || m.name != "<init>") {
                    continue;
                }
                let mut vars = vars.clone();
                for p in &m.type_params {
                    vars.remove(&p.name);
                }
                let mut m = m.clone();
                for p in &mut m.params {
                    p.ty = p.ty.substitute(&vars);
                }
                m.ret = m.ret.substitute(&vars);
                let key: Vec<String> = m.params.iter().map(|p| erased(&p.ty)).collect();
                match methods.entry((m.name.clone(), key)) {
                    Entry::Vacant(free) => {
                        free.insert(out.methods.len());
                        out.methods.push((class.clone(), m));
                    }
                    // Two interfaces can have it. The more exact result counts.
                    Entry::Occupied(known) => {
                        let old = &mut out.methods[*known.get()].1;
                        if let (Type::Class { name: old_ret, .. }, Type::Class { name: new_ret, .. }) = (&old.ret, &m.ret) {
                            let better = old_ret != new_ret && self.hierarchy(&m.ret).iter().skip(1).any(|(c, _)| c.name == *old_ret);
                            if better && old_ret != "java/lang/Object" {
                                old.ret = m.ret;
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

pub(crate) fn erased(ty: &Type) -> String {
    match ty {
        Type::Class { name, .. } => name.clone(),
        Type::Array(inner) => format!("{}[]", erased(inner)),
        other => other.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::syntax::JavaParser;

    /// A project without a JDK; tests declare the library classes they need.
    pub(crate) fn project(files: &[(&str, &str)]) -> Workspace {
        let mut ws = Workspace::default();
        for (path, src) in files {
            let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
            ws.set_file(Path::new(path), SourceFile::read(&tree, src));
        }
        ws
    }

    fn resolve(ws: &Workspace, path: &str, class: &str, name: &str) -> Option<String> {
        let file = ws.file(Path::new(path)).unwrap();
        ws.resolve_class(name, Scope { file, class: Some(class) })
    }

    const LIBRARY: (&str, &str) = (
        "L.java",
        "package lib; public interface Map<K, V> { V get(K key); interface Entry<K, V> {} }",
    );

    #[test]
    fn names_resolve_through_imports_packages_and_nesting() {
        let ws = project(&[
            LIBRARY,
            ("B.java", "package p; class Base { static class Inner {} }"),
            ("A.java", "package p; import lib.Map; class A extends Base { class Own {} }"),
            ("W.java", "package q; import lib.*; import lib.Map.*; class W {}"),
        ]);
        let a = |n| resolve(&ws, "A.java", "p/A", n);
        assert_eq!(a("Map.Entry").as_deref(), Some("lib/Map$Entry"));
        assert_eq!(a("Own").as_deref(), Some("p/A$Own"));
        assert_eq!(a("Inner").as_deref(), Some("p/Base$Inner"));
        assert_eq!(a("lib.Map").as_deref(), Some("lib/Map"));
        assert_eq!(a("Nope"), None);
        let w = |n| resolve(&ws, "W.java", "q/W", n);
        assert_eq!(w("Map").as_deref(), Some("lib/Map"));
        assert_eq!(w("Entry").as_deref(), Some("lib/Map$Entry"));
    }

    #[test]
    fn inherited_members_have_type_arguments_filled_in() {
        let ws = project(&[
            LIBRARY,
            ("S.java", "package java.lang; public class String {}"),
            (
                "N.java",
                "package p; import lib.Map; abstract class Names<T> implements Map<String, T[]> { T one; }",
            ),
        ]);
        let ty = Type::Class { name: "p/Names".into(), args: vec![Type::Primitive("int")] };
        let members = ws.members(&ty);
        assert_eq!(members.fields[0].1.ty.to_string(), "int");
        let get = members.methods.iter().find(|m| m.1.name == "get").unwrap();
        assert_eq!(format!("{}{}", get.1.ret, get.1.params_text()), "int[](String key)");
        assert_eq!(get.0.name, "lib/Map");
    }

    #[test]
    fn overridden_methods_appear_once() {
        let ws = project(&[
            ("A.java", "class A { A copy() {} void x(int a) {} }"),
            ("B.java", "class B extends A { B copy() {} void x(long a) {} }"),
        ]);
        let members = ws.members(&Type::class("B"));
        let copies: Vec<_> = members.methods.iter().filter(|m| m.1.name == "copy").collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].1.ret.to_string(), "B");
        assert_eq!(members.methods.iter().filter(|m| m.1.name == "x").count(), 2);
    }

    #[test]
    fn the_more_exact_result_of_two_interfaces_counts() {
        let ws = project(&[
            ("V.java", "interface View {} interface Store extends View {}"),
            ("A.java", "interface A { View get(); } interface B { Store get(); } interface C extends A, B {} interface D extends B, A {}"),
        ]);
        for class in ["C", "D"] {
            let members = ws.members(&Type::class(class));
            let get: Vec<_> = members.methods.iter().filter(|m| m.1.name == "get").map(|m| m.1.ret.to_string()).collect();
            assert_eq!(get, ["Store"], "{class}");
        }
    }

    #[test]
    fn types_of_an_interface_are_known_in_the_class() {
        let ws = project(&[("K.java", "interface K { enum Kind { A } void f(Kind k); }"), ("C.java", "class C implements K { public void f(Kind k) {} }")]);
        let class = ws.class("C").unwrap();
        assert_eq!(class.methods[0].params[0].ty, Type::class("K$Kind"));
    }

    #[test]
    fn edits_replace_old_declarations() {
        let mut ws = project(&[("A.java", "class Old {}")]);
        let src = "class New extends New {}";
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        ws.set_file(Path::new("A.java"), SourceFile::read(&tree, src));
        assert!(!ws.has_class("Old"));
        assert_eq!(ws.hierarchy(&Type::class("New")).len(), 1);
    }
}

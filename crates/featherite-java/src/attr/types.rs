//! What types mean: which one is a kind of which, what fits where, and the
//! bounds from which type arguments are worked out. Follows chapters 4, 5
//! and 18 of the Java Language Specification. `Unknown` fits everywhere.

use std::{collections::HashMap, rc::Rc};

use super::Attr;
use crate::{
    classfile::{ABSTRACT, FINAL, INTERFACE, PRIVATE, STATIC, SYNTHETIC},
    infer::{boxed, unboxed},
    model::{ClassInfo, Field, Method},
    types::{Bound, Type, TypeParam},
};

const MAX_DEPTH: u32 = 24;

/// A class as one of the super types of a type.
pub(super) struct Super {
    pub class: Rc<ClassInfo>,
    pub ty: Type,
    pub vars: HashMap<String, Type>,
    /// Used without its type arguments.
    pub raw: bool,
}

/// All super types, the type itself first.
pub(super) struct Supers {
    pub all: Vec<Super>,
    /// False if one was not found, so there may be more members.
    pub complete: bool,
}

/// A method as a member of some type.
#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub owner: Rc<ClassInfo>,
    /// Its own type parameters are called `~T`, so they can't be mixed up.
    pub m: Method,
    pub raw: bool,
}

/// A type argument that is being worked out. Written as `Var("?1")`.
#[derive(Clone, Debug, Default)]
pub(super) struct Unsolved {
    pub declared: Vec<Type>,
    pub equal: Vec<Type>,
    pub lower: Vec<Type>,
    pub upper: Vec<Type>,
}

/// A wildcard that was given a name, as `Var("#1")`.
#[derive(Clone, Debug)]
pub(super) struct Captured {
    pub upper: Type,
    pub lower: Option<Type>,
}

pub(super) fn is_numeric(ty: &Type) -> bool {
    matches!(ty, Type::Primitive("byte" | "short" | "char" | "int" | "long" | "float" | "double"))
}

pub(super) fn is_integral(ty: &Type) -> bool {
    matches!(ty, Type::Primitive("byte" | "short" | "char" | "int" | "long"))
}

pub(super) fn is_reference(ty: &Type) -> bool {
    !matches!(ty, Type::Primitive(_) | Type::Unknown)
}

pub(super) fn mentions(ty: &Type, wanted: &impl Fn(&Type) -> bool) -> bool {
    wanted(ty)
        || match ty {
            Type::Class { args, .. } => args.iter().any(|a| mentions(a, wanted)),
            Type::Array(t) | Type::Wildcard(Bound::Extends(t) | Bound::Super(t)) => mentions(t, wanted),
            Type::Both(all) => all.iter().any(|a| mentions(a, wanted)),
            _ => false,
        }
}

pub(super) fn has_unknown(ty: &Type) -> bool {
    mentions(ty, &|t| *t == Type::Unknown)
}

pub(super) fn is_open(ty: &Type) -> bool {
    mentions(ty, &|t| matches!(t, Type::Var(n) if n.starts_with('?')))
}

pub(super) fn map(ty: &Type, f: &mut impl FnMut(&Type) -> Option<Type>) -> Type {
    if let Some(new) = f(ty) {
        return new;
    }
    match ty {
        Type::Class { name, args } => Type::Class { name: name.clone(), args: args.iter().map(|a| map(a, f)).collect() },
        Type::Array(t) => Type::Array(Box::new(map(t, f))),
        Type::Wildcard(Bound::Extends(t)) => Type::Wildcard(Bound::Extends(Box::new(map(t, f)))),
        Type::Wildcard(Bound::Super(t)) => Type::Wildcard(Bound::Super(Box::new(map(t, f)))),
        Type::Both(all) => Type::Both(all.iter().map(|a| map(a, f)).collect()),
        other => other.clone(),
    }
}

/// `int` into `long`, but not the other way round.
pub(super) fn widens(from: &str, to: &str) -> bool {
    const ORDER: [&str; 6] = ["byte", "short", "int", "long", "float", "double"];
    let rank = |n: &str| ORDER.iter().position(|o| *o == n);
    match (from, to) {
        _ if from == to => true,
        ("char", _) => rank(to).is_some_and(|t| t >= 2),
        _ => matches!((rank(from), rank(to)), (Some(f), Some(t)) if f <= t),
    }
}

impl Attr<'_, '_> {
    pub(super) fn class(&self, name: &str) -> Option<Rc<ClassInfo>> {
        self.local_classes.get(name).cloned().or_else(|| self.code.ws.class(name))
    }

    pub(super) fn is_interface(&self, ty: &Type) -> bool {
        matches!(ty, Type::Class { name, .. } if self.class(name).is_some_and(|c| c.flags & INTERFACE != 0))
    }

    pub(super) fn is_raw(&self, ty: &Type) -> bool {
        matches!(ty, Type::Class { name, args } if args.is_empty() && self.class(name).is_some_and(|c| !c.type_params.is_empty()))
    }

    pub(super) fn upper_bounds(&self, name: &str) -> Vec<Type> {
        if let Some(n) = name.strip_prefix('#') {
            return n.parse::<usize>().ok().and_then(|n| self.captured.borrow().get(n).map(|c| vec![c.upper.clone()])).unwrap_or_default();
        }
        if let Some(n) = name.strip_prefix('?') {
            return n.parse::<usize>().ok().and_then(|n| self.unsolved.borrow().get(n).map(|u| u.declared.clone())).unwrap_or_default();
        }
        self.type_var(name).map_or_else(|| vec![Type::Unknown], |p| std::iter::once(p.bound).chain(p.also).collect())
    }

    /// The types whose members a type has: a class, an array or `Object`.
    pub(super) fn bases(&self, ty: &Type) -> Vec<Type> {
        fn add(attr: &Attr, ty: &Type, depth: u32, out: &mut Vec<Type>) {
            match ty {
                _ if depth > MAX_DEPTH => {}
                Type::Var(name) => attr.upper_bounds(name).iter().for_each(|b| add(attr, b, depth + 1, out)),
                Type::Wildcard(Bound::Extends(t)) => add(attr, t, depth + 1, out),
                Type::Wildcard(_) => out.push(Type::object()),
                Type::Both(all) => all.iter().for_each(|b| add(attr, b, depth + 1, out)),
                other => out.push(other.clone()),
            }
        }
        let mut out = Vec::new();
        add(self, ty, 0, &mut out);
        out
    }

    /// Every super type with its type arguments filled in.
    pub(super) fn supers(&self, ty: &Type) -> Rc<Supers> {
        if let Some(known) = self.known_supers.borrow().get(ty) {
            return known.clone();
        }
        let found = Rc::new(self.find_supers(ty));
        // Those of type variables depend on where they are.
        if !mentions(ty, &|t| matches!(t, Type::Var(_))) {
            self.known_supers.borrow_mut().insert(ty.clone(), found.clone());
        }
        found
    }

    fn find_supers(&self, ty: &Type) -> Supers {
        let mut out = Supers { all: Vec::new(), complete: true };
        let mut queue: std::collections::VecDeque<(Type, bool)> = self.bases(ty).into_iter().map(|t| (t, false)).collect();
        while let Some((ty, erase)) = queue.pop_front() {
            let (name, args) = match &ty {
                Type::Class { name, args } => (name.as_str(), args.as_slice()),
                Type::Array(_) => {
                    queue.push_back((Type::object(), false));
                    queue.push_back((Type::class("java/lang/Cloneable"), false));
                    queue.push_back((Type::class("java/io/Serializable"), false));
                    continue;
                }
                Type::Unknown => {
                    out.complete = false;
                    continue;
                }
                _ => continue,
            };
            if out.all.iter().any(|s| s.class.name == name) {
                continue;
            }
            let Some(class) = self.class(name) else {
                out.complete = false;
                continue;
            };
            out.complete &= !self.adds_members(name);
            let raw = erase || (args.is_empty() && !class.type_params.is_empty());
            let mut vars = HashMap::new();
            self.outer_vars(name, &mut vars);
            for (i, p) in class.type_params.iter().enumerate() {
                let arg = if raw { self.erased(&p.bound) } else { args.get(i).cloned().unwrap_or(Type::Unknown) };
                vars.insert(p.name.clone(), arg);
            }
            for t in &class.supers {
                let t = if raw { self.erased(t) } else { t.substitute(&vars) };
                queue.push_back((t, raw));
            }
            if class.flags & INTERFACE != 0 {
                queue.push_back((Type::object(), false));
            }
            let ty = if raw { Type::class(name) } else { ty.clone() };
            out.all.push(Super { class, ty, vars, raw });
        }
        // Object is the last one, as everything else replaces its methods.
        if let Some(i) = out.all.iter().position(|s| s.class.name == "java/lang/Object") {
            let object = out.all.remove(i);
            out.all.push(object);
        }
        out
    }

    /// Lombok writes methods that are not in the source.
    pub(super) fn adds_members(&self, class: &str) -> bool {
        let file = self.code.ws.source_of(class).and_then(|p| self.code.ws.file(p));
        file.is_some_and(|f| f.imports.iter().any(|i| i.path.starts_with("lombok")))
    }

    /// An inner class can use the type parameters of the classes around it.
    /// They are only known from the inside.
    fn outer_vars(&self, class: &str, vars: &mut HashMap<String, Type>) {
        let mut name = class;
        while let Some((outer, _)) = name.rsplit_once('$') {
            name = outer;
            if self.is_inside(outer) {
                continue;
            }
            for p in self.class(outer).iter().flat_map(|c| &c.type_params) {
                vars.entry(p.name.clone()).or_insert(Type::Unknown);
            }
        }
    }

    pub(super) fn is_complete(&self, ty: &Type) -> bool {
        self.supers(ty).complete
    }

    /// `ty` seen as the class `name`, with the type arguments that it has
    /// then. An empty list means that it is used raw.
    pub(super) fn as_super(&self, ty: &Type, name: &str) -> Option<Type> {
        self.supers(ty).all.iter().find(|s| s.class.name == name).map(|s| s.ty.clone())
    }

    pub(super) fn is_kind_of(&self, ty: &Type, name: &str) -> bool {
        self.as_super(ty, name).is_some()
    }

    pub(super) fn erased(&self, ty: &Type) -> Type {
        match ty {
            Type::Class { name, .. } => Type::class(name.clone()),
            Type::Array(t) => Type::Array(Box::new(self.erased(t))),
            Type::Both(all) => all.first().map_or(Type::Unknown, |t| self.erased(t)),
            Type::Var(_) | Type::Wildcard(_) => match self.bases(ty).first() {
                Some(t) if !matches!(t, Type::Var(_) | Type::Wildcard(_)) => self.erased(t),
                _ => Type::Unknown,
            },
            other => other.clone(),
        }
    }

    /// Gives every `?` a name, so that two of them are never the same.
    pub(super) fn capture(&self, ty: &Type) -> Type {
        let Type::Class { name, args } = ty else { return ty.clone() };
        if !args.iter().any(|a| matches!(a, Type::Wildcard(_))) {
            return ty.clone();
        }
        let Some(class) = self.class(name).filter(|c| c.type_params.len() == args.len()) else { return ty.clone() };
        let first = self.captured.borrow().len();
        let mut new = Vec::new();
        for (i, a) in args.iter().enumerate() {
            new.push(match a {
                Type::Wildcard(_) => Type::Var(format!("#{}", first + i)),
                other => other.clone(),
            });
            self.captured.borrow_mut().push(Captured { upper: Type::object(), lower: None });
        }
        let vars: HashMap<String, Type> = class.type_params.iter().map(|p| p.name.clone()).zip(new.iter().cloned()).collect();
        for (i, (a, p)) in args.iter().zip(&class.type_params).enumerate() {
            let Type::Wildcard(bound) = a else { continue };
            let declared: Vec<Type> = std::iter::once(&p.bound).chain(&p.also).map(|t| t.substitute(&vars)).filter(|t| *t != Type::object()).collect();
            let (own, lower) = match bound {
                Bound::Extends(t) => (Some((**t).clone()), None),
                Bound::Super(t) => (None, Some((**t).clone())),
                Bound::Any => (None, None),
            };
            let mut uppers: Vec<Type> = own.into_iter().chain(declared).collect();
            uppers.dedup();
            let upper = match uppers.len() {
                0 => Type::object(),
                1 => uppers.remove(0),
                _ => Type::Both(uppers),
            };
            self.captured.borrow_mut()[first + i] = Captured { upper, lower };
        }
        Type::Class { name: name.clone(), args: new }
    }

    /// Takes back the names of `?`, to show a type or to keep it.
    pub(super) fn released(&self, ty: &Type) -> Type {
        self.release(ty, 0)
    }

    fn release(&self, ty: &Type, depth: u32) -> Type {
        let captured = |name: &str| name.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()).and_then(|n| self.captured.borrow().get(n).cloned());
        match ty {
            _ if depth > 6 => Type::Unknown,
            Type::Var(name) => match captured(name) {
                Some(c) => self.release(&c.upper, depth + 1),
                None => ty.clone(),
            },
            Type::Class { name, args } => {
                let args = args.iter().map(|a| match a {
                    Type::Var(v) => match captured(v) {
                        Some(Captured { lower: Some(l), .. }) => Type::Wildcard(Bound::Super(Box::new(self.release(&l, depth + 1)))),
                        Some(c) if c.upper == Type::object() => Type::Wildcard(Bound::Any),
                        Some(c) => Type::Wildcard(Bound::Extends(Box::new(self.release(&c.upper, depth + 1)))),
                        None => a.clone(),
                    },
                    other => self.release(other, depth + 1),
                });
                Type::Class { name: name.clone(), args: args.collect() }
            }
            Type::Array(t) => Type::Array(Box::new(self.release(t, depth + 1))),
            Type::Wildcard(Bound::Extends(t)) => Type::Wildcard(Bound::Extends(Box::new(self.release(t, depth + 1)))),
            Type::Wildcard(Bound::Super(t)) => Type::Wildcard(Bound::Super(Box::new(self.release(t, depth + 1)))),
            Type::Both(all) => match all.first() {
                // The other ones are only rules of the class.
                Some(first) if depth > 0 => self.release(first, depth + 1),
                _ => Type::Both(all.iter().map(|t| self.release(t, depth + 1)).collect()),
            },
            other => other.clone(),
        }
    }

    pub(super) fn shown(&self, ty: &Type) -> String {
        self.released(ty).to_string()
    }

    fn deeper<T>(&self, otherwise: T, f: impl FnOnce() -> T) -> T {
        if self.depth.get() > MAX_DEPTH {
            return otherwise;
        }
        self.depth.set(self.depth.get() + 1);
        let out = f();
        self.depth.set(self.depth.get() - 1);
        out
    }

    pub(super) fn same(&self, a: &Type, b: &Type) -> bool {
        match (a, b) {
            _ if a == b => true,
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Var(v), other) | (other, Type::Var(v)) if v.starts_with('?') => self.add_bound(v, other, 0),
            (Type::Class { name: n, args: x }, Type::Class { name: m, args: y }) => {
                n == m && (x.is_empty() || y.is_empty() || x.len() == y.len() && x.iter().zip(y).all(|(x, y)| self.same(x, y)))
            }
            (Type::Array(x), Type::Array(y)) => self.same(x, y),
            (Type::Wildcard(Bound::Any), Type::Wildcard(Bound::Extends(t))) | (Type::Wildcard(Bound::Extends(t)), Type::Wildcard(Bound::Any)) => **t == Type::object(),
            (Type::Wildcard(Bound::Extends(x)), Type::Wildcard(Bound::Extends(y))) | (Type::Wildcard(Bound::Super(x)), Type::Wildcard(Bound::Super(y))) => self.same(x, y),
            (Type::Both(x), Type::Both(y)) => x.len() == y.len() && x.iter().all(|x| y.iter().any(|y| self.same(x, y))),
            _ => false,
        }
    }

    /// Whether every `from` is a `to`, without boxing.
    pub(super) fn is_sub(&self, from: &Type, to: &Type) -> bool {
        self.deeper(true, || self.is_sub_inner(from, to))
    }

    fn is_sub_inner(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            _ if from == to => true,
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Primitive(_), _) | (_, Type::Primitive(_)) => false,
            (_, Type::Var(v)) if v.starts_with('?') => match from {
                Type::Null => true,
                _ => self.add_bound(v, from, 1),
            },
            (Type::Var(v), _) if v.starts_with('?') => self.add_bound(v, to, -1),
            (Type::Null, _) => true,
            (_, Type::Null) => false,
            (_, Type::Both(all)) => all.iter().all(|t| self.is_sub(from, t)),
            (_, Type::Var(v)) if v.starts_with('#') => {
                let lower = v[1..].parse::<usize>().ok().and_then(|n| self.captured.borrow().get(n).and_then(|c| c.lower.clone()));
                lower.is_some_and(|l| self.is_sub(from, &l)) || matches!(from, Type::Var(f) if self.upper_bounds(f).iter().any(|b| self.is_sub(b, to)))
                    || matches!(from, Type::Both(all) if all.iter().any(|t| self.is_sub(t, to)))
            }
            (Type::Var(v), _) => self.upper_bounds(v).iter().any(|b| self.is_sub(b, to)),
            (Type::Both(all), _) => all.iter().any(|t| self.is_sub(t, to)),
            (Type::Wildcard(Bound::Extends(t)), _) => self.is_sub(t, to),
            (Type::Wildcard(_), _) => *to == Type::object(),
            (_, Type::Wildcard(Bound::Super(t))) => self.is_sub(from, t),
            (_, Type::Wildcard(_) | Type::Var(_)) => false,
            (Type::Array(f), Type::Array(t)) => match (&**f, &**t) {
                (Type::Primitive(a), Type::Primitive(b)) => a == b,
                (f, t) => self.is_sub(f, t),
            },
            (Type::Array(_), Type::Class { name, .. }) => matches!(name.as_str(), "java/lang/Object" | "java/lang/Cloneable" | "java/io/Serializable") || self.class(name).is_none(),
            (_, Type::Array(_)) => false,
            (Type::Class { .. }, Type::Class { name, args }) => {
                if name == "java/lang/Object" || self.class(name).is_none() {
                    return true;
                }
                let supers = self.supers(from);
                let Some(found) = supers.all.iter().find(|s| s.class.name == *name) else { return !supers.complete };
                let Type::Class { args: own, .. } = &found.ty else { return true };
                // Mixing in raw types is only worth a warning.
                own.is_empty() || args.is_empty() || own.len() != args.len() || own.iter().zip(args).all(|(o, a)| self.contains(a, o))
            }
        }
    }

    /// Whether the type argument `by` allows `arg`.
    fn contains(&self, by: &Type, arg: &Type) -> bool {
        match (by, arg) {
            (Type::Unknown, _) | (_, Type::Unknown) | (Type::Wildcard(Bound::Any), _) => true,
            (Type::Wildcard(Bound::Extends(b)), Type::Wildcard(Bound::Extends(a))) => self.is_sub(a, b),
            (Type::Wildcard(Bound::Extends(b)), Type::Wildcard(_)) => **b == Type::object() || matches!(&**b, Type::Var(v) if v.starts_with('?')),
            (Type::Wildcard(Bound::Extends(b)), a) => self.is_sub(a, b),
            (Type::Wildcard(Bound::Super(b)), Type::Wildcard(Bound::Super(a))) => self.is_sub(b, a),
            (Type::Wildcard(Bound::Super(_)), Type::Wildcard(_)) => false,
            (Type::Wildcard(Bound::Super(b)), a) => self.is_sub(b, a),
            (b, a) => self.same(b, a),
        }
    }

    /// Whether a value of type `from` can be stored as `to`.
    pub(super) fn fits(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            _ if from == to => true,
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Primitive("void"), _) | (_, Type::Primitive("void")) => false,
            (Type::Primitive(f), Type::Primitive(t)) => widens(f, t),
            (Type::Primitive(_), _) => self.is_sub(&boxed(from), to),
            (_, Type::Primitive(t)) => match self.unboxed(from) {
                Type::Primitive(f) => widens(f, t),
                Type::Unknown => true,
                _ => false,
            },
            _ => self.is_sub(from, to),
        }
    }

    /// Like `fits`, without boxing.
    pub(super) fn fits_strictly(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Primitive(f), Type::Primitive(t)) => widens(f, t) && *f != "void",
            _ => self.is_sub(from, to),
        }
    }

    /// The simple value in a wrapper, also if a type parameter stands for it.
    pub(super) fn unboxed(&self, ty: &Type) -> Type {
        match ty {
            Type::Var(_) | Type::Both(_) | Type::Wildcard(_) => {
                let bases = self.bases(ty);
                if bases.contains(&Type::Unknown) {
                    return Type::Unknown;
                }
                bases.iter().map(unboxed).find(|t| matches!(t, Type::Primitive(_))).unwrap_or_else(|| ty.clone())
            }
            _ => unboxed(ty),
        }
    }

    /// Whether a cast could work.
    pub(super) fn castable(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Primitive("void"), _) | (_, Type::Primitive("void")) => false,
            (Type::Primitive(_), Type::Primitive(_)) => from == to || is_numeric(from) && is_numeric(to),
            (Type::Primitive(_), _) => self.is_sub(&boxed(from), to),
            (Type::Null, Type::Primitive(_)) => false,
            (_, Type::Primitive(t)) => match self.unboxed(from) {
                Type::Primitive(f) => widens(f, t),
                _ => self.is_sub(&boxed(to), from),
            },
            _ => self.deeper(true, || self.castable_objects(from, to)),
        }
    }

    fn castable_objects(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            _ if self.is_sub(from, to) || self.is_sub(to, from) => true,
            (Type::Both(all), _) => all.iter().all(|t| self.castable(t, to)),
            (_, Type::Both(all)) => all.iter().all(|t| self.castable(from, t)),
            (Type::Var(v), _) => self.upper_bounds(v).iter().all(|t| self.castable(t, to)),
            (_, Type::Var(v)) => self.upper_bounds(v).iter().all(|t| self.castable(from, t)),
            (Type::Wildcard(_), _) | (_, Type::Wildcard(_)) => true,
            (Type::Array(a), Type::Array(b)) => match (&**a, &**b) {
                (Type::Primitive(a), Type::Primitive(b)) => a == b,
                (Type::Primitive(_), _) | (_, Type::Primitive(_)) => false,
                (a, b) => self.castable(a, b),
            },
            (Type::Array(_), _) | (_, Type::Array(_)) => false,
            (Type::Class { name: f, .. }, Type::Class { name: t, .. }) => {
                let (Some(fc), Some(tc)) = (self.class(f), self.class(t)) else { return true };
                if !self.is_complete(from) || !self.is_complete(to) {
                    return true;
                }
                // The same class with arguments that can never be equal.
                if let (Some(a), b) = (self.as_super(from, t), to) {
                    return !self.distinct(&a, b);
                }
                if let (a, Some(b)) = (from, self.as_super(to, f)) {
                    return !self.distinct(a, &b);
                }
                let interface = |c: &ClassInfo| c.flags & INTERFACE != 0;
                let related = match (interface(&fc), interface(&tc)) {
                    (false, false) => false,
                    (true, false) => tc.flags & FINAL == 0,
                    (false, true) => fc.flags & FINAL == 0,
                    (true, true) => true,
                };
                related && self.supers(from).all.iter().all(|s| self.as_super(to, &s.class.name).is_none_or(|o| !self.distinct(&s.ty, &o)))
            }
            _ => true,
        }
    }

    /// Whether two types of the same class can never be the same.
    fn distinct(&self, a: &Type, b: &Type) -> bool {
        let (Type::Class { args: x, .. }, Type::Class { args: y, .. }) = (a, b) else { return false };
        let plain = |t: &Type| matches!(t, Type::Class { .. } | Type::Array(_));
        x.len() == y.len()
            && x.iter().zip(y).any(|(x, y)| match (x, y) {
                _ if has_unknown(x) || has_unknown(y) => false,
                (x, y) if plain(x) && plain(y) => match (x, y) {
                    (Type::Class { name: n, args: p }, Type::Class { name: m, args: q }) => n != m || (!p.is_empty() && !q.is_empty() && self.distinct(x, y)),
                    _ => !mentions(x, &|t| matches!(t, Type::Var(_))) && !mentions(y, &|t| matches!(t, Type::Var(_))) && x != y,
                },
                (Type::Wildcard(Bound::Extends(b)), a) | (a, Type::Wildcard(Bound::Extends(b))) if plain(a) && plain(b) => !self.castable(a, b),
                _ => false,
            })
    }

    /// Notes a fact about a type argument: 0 for "is", 1 for "is at least"
    /// and -1 for "is at most". Returns false if it can't be true.
    fn add_bound(&self, var: &str, ty: &Type, direction: i8) -> bool {
        let Some(n) = var[1..].parse::<usize>().ok() else { return true };
        if matches!(ty, Type::Primitive(_)) {
            return false;
        }
        if has_unknown(ty) || matches!(ty, Type::Var(v) if v == var) {
            return true;
        }
        let known = {
            let mut all = self.unsolved.borrow_mut();
            let Some(u) = all.get_mut(n) else { return true };
            let list = match direction {
                0 => &mut u.equal,
                1 => &mut u.lower,
                _ => &mut u.upper,
            };
            if list.contains(ty) || list.len() > 12 {
                return true;
            }
            list.push(ty.clone());
            u.clone()
        };
        let as_written = |b: &Type| mentions(b, &|t| matches!(t, Type::Var(v) if v.starts_with('~')));
        match direction {
            0 => {
                known.equal.iter().filter(|e| *e != ty).all(|e| self.same(e, ty))
                    && known.lower.iter().all(|l| self.is_sub(l, ty))
                    && known.upper.iter().all(|u| self.is_sub(ty, u))
                    && known.declared.iter().filter(|d| !as_written(d)).all(|d| self.is_sub(ty, d))
            }
            1 => {
                known.equal.iter().all(|e| self.is_sub(ty, e))
                    && known.upper.iter().all(|u| self.is_sub(ty, u))
                    && known.declared.iter().filter(|d| !as_written(d)).all(|d| self.is_sub(ty, d))
            }
            _ => known.equal.iter().all(|e| self.is_sub(e, ty)) && known.lower.iter().all(|l| self.is_sub(l, ty)),
        }
    }

    /// Starts to work out the type parameters of a method or class.
    pub(super) fn open_params(&self, params: &[TypeParam]) -> HashMap<String, Type> {
        let first = self.unsolved.borrow().len();
        let vars: HashMap<String, Type> = params.iter().enumerate().map(|(i, p)| (p.name.clone(), Type::Var(format!("?{}", first + i)))).collect();
        for p in params {
            let declared = std::iter::once(&p.bound).chain(&p.also).filter(|b| **b != Type::object()).map(|b| b.substitute(&vars)).collect();
            self.unsolved.borrow_mut().push(Unsolved { declared, ..Unsolved::default() });
        }
        vars
    }

    /// What is known about an open type argument so far, or None.
    pub(super) fn solution(&self, var: &str) -> Option<Type> {
        self.solve(var, 0)
    }

    fn solve(&self, var: &str, depth: u32) -> Option<Type> {
        if depth > 8 {
            return None;
        }
        let n = var.strip_prefix('?')?.parse::<usize>().ok()?;
        let u = self.unsolved.borrow().get(n).cloned()?;
        let closed = |t: &Type| -> Option<Type> {
            let mut fine = true;
            let new = map(t, &mut |t| match t {
                Type::Var(v) if v.starts_with('?') => {
                    let found = self.solve(v, depth + 1);
                    fine &= found.is_some();
                    Some(found.unwrap_or(Type::Unknown))
                }
                _ => None,
            });
            fine.then_some(new)
        };
        // Lists grow while others are looked at, so this is a copy.
        if let Some(t) = u.equal.iter().find_map(closed) {
            return Some(t);
        }
        let lower: Vec<Type> = u.lower.iter().filter_map(closed).collect();
        if !lower.is_empty() {
            return Some(self.common(&lower));
        }
        let mut upper: Vec<Type> = u.upper.iter().filter_map(closed).filter(|t| *t != Type::object()).collect();
        if upper.is_empty() {
            return None;
        }
        let all = upper.clone();
        upper.retain(|t| !all.iter().any(|o| o != t && self.is_sub(o, t)));
        upper.dedup();
        match upper.len() {
            0 => all.into_iter().next(),
            1 => upper.pop(),
            _ => Some(Type::Both(upper)),
        }
    }

    /// The solution, or else what the declaration allows.
    pub(super) fn settle(&self, var: &str) -> Type {
        if let Some(found) = self.solution(var) {
            return found;
        }
        let declared = self.upper_bounds(var);
        match declared.as_slice() {
            // Java takes Object. But it may be said later what it is.
            [] => Type::Unknown,
            [one] if !is_open(one) => one.clone(),
            [one] => self.erased(&map(one, &mut |t| matches!(t, Type::Var(v) if v.starts_with('?')).then_some(Type::Unknown))),
            many => Type::Both(many.iter().map(|t| map(t, &mut |t| matches!(t, Type::Var(v) if v.starts_with('?')).then_some(Type::Unknown))).collect()),
        }
    }

    /// Fills in what was worked out.
    pub(super) fn closed(&self, ty: &Type) -> Type {
        map(ty, &mut |t| match t {
            Type::Var(v) if v.starts_with('?') => Some(self.settle(v)),
            _ => None,
        })
    }

    /// Fills in what is known, and leaves holes for the rest.
    pub(super) fn so_far(&self, ty: &Type) -> Type {
        map(ty, &mut |t| match t {
            Type::Var(v) if v.starts_with('?') => Some(self.solution(v).unwrap_or(Type::Unknown)),
            _ => None,
        })
    }

    /// The most exact type that all of these are.
    pub(super) fn common(&self, all: &[Type]) -> Type {
        let mut all: Vec<Type> = all.iter().filter(|t| **t != Type::Null).cloned().collect();
        all.dedup();
        match all.as_slice() {
            [] => return Type::Null,
            [one] => return one.clone(),
            _ => {}
        }
        if all.contains(&Type::Unknown) {
            return Type::Unknown;
        }
        if let Some(t) = all.iter().find(|t| all.iter().all(|o| self.is_sub(o, t))) {
            return t.clone();
        }
        self.deeper(Type::Unknown, || {
            if let Some(parts) = all.iter().map(|t| if let Type::Array(i) = t { Some((**i).clone()) } else { None }).collect::<Option<Vec<_>>>() {
                if parts.iter().all(is_reference) {
                    return Type::Array(Box::new(self.common(&parts)));
                }
            }
            let first = self.supers(&all[0]);
            if all.iter().any(|t| !self.is_complete(t)) {
                return Type::Unknown;
            }
            let shared: Vec<&Super> = first.all.iter().filter(|s| all.iter().all(|t| self.is_kind_of(t, &s.class.name))).collect();
            let names: Vec<&str> = shared.iter().map(|s| s.class.name.as_str()).collect();
            let least: Vec<&&Super> = shared
                .iter()
                .filter(|s| !names.iter().any(|n| *n != s.class.name && *n != "java/lang/Object" && self.is_kind_of(&Type::class(*n), &s.class.name)))
                .collect();
            let found: Vec<Type> = least
                .iter()
                .map(|s| {
                    let seen: Vec<Type> = all.iter().filter_map(|t| self.as_super(t, &s.class.name)).collect();
                    let args: Vec<&Vec<Type>> = seen.iter().filter_map(|t| if let Type::Class { args, .. } = t { Some(args) } else { None }).collect();
                    if args.iter().any(|a| a.is_empty()) {
                        return Type::class(s.class.name.clone());
                    }
                    let merged = (0..args[0].len()).map(|i| {
                        let own: Vec<Type> = args.iter().map(|a| a[i].clone()).collect();
                        if own.iter().all(|t| *t == own[0]) {
                            return own[0].clone();
                        }
                        // `Comparable<? extends Comparable<...>>` never ends.
                        let plain: Option<Vec<Type>> = own.iter().map(|t| match t {
                            Type::Wildcard(Bound::Extends(t)) => Some((**t).clone()),
                            Type::Wildcard(_) => None,
                            other => Some(other.clone()),
                        }).collect();
                        match plain {
                            Some(p) if self.depth.get() < 3 => Type::Wildcard(Bound::Extends(Box::new(self.common(&p)))),
                            _ => Type::Wildcard(Bound::Any),
                        }
                    });
                    Type::Class { name: s.class.name.clone(), args: merged.collect() }
                })
                .collect();
            match found.len() {
                0 => Type::object(),
                1 => found.into_iter().next().unwrap_or(Type::Unknown),
                _ => {
                    let without: Vec<Type> = found.iter().filter(|t| **t != Type::object()).cloned().collect();
                    if without.len() == 1 { without.into_iter().next().unwrap_or(Type::Unknown) } else { Type::Both(without) }
                }
            }
        })
    }

    /// Whether code here can use a member with these flags.
    pub(super) fn accessible(&self, owner: &str, flags: u16) -> bool {
        use crate::classfile::{PROTECTED, PUBLIC};
        if flags & PUBLIC != 0 {
            return true;
        }
        let Some(here) = self.class_name() else { return true };
        let outermost = |c: &str| c.split('$').next().unwrap_or(c).to_owned();
        if flags & PRIVATE != 0 {
            return outermost(here) == outermost(owner);
        }
        let package = |c: &str| c.rsplit_once('/').map_or(String::new(), |(p, _)| p.to_owned());
        package(here) == package(owner) || flags & PROTECTED != 0 && self.class_names().any(|c| self.is_kind_of(&Type::class(c), owner))
    }

    fn prefixed(m: &Method) -> Method {
        if m.type_params.is_empty() {
            return m.clone();
        }
        let vars: HashMap<String, Type> = m.type_params.iter().map(|p| (p.name.clone(), Type::Var(format!("~{}", p.name)))).collect();
        let fix = |t: &Type| t.substitute(&vars);
        let mut m = m.clone();
        for p in &mut m.type_params {
            p.name = format!("~{}", p.name);
            p.bound = fix(&p.bound);
            p.also = p.also.iter().map(fix).collect();
        }
        m.params.iter_mut().for_each(|p| p.ty = fix(&p.ty));
        m.ret = fix(&m.ret);
        m.throws = m.throws.iter().map(fix).collect();
        m
    }

    /// A method as a super type has it.
    pub(super) fn as_member(&self, s: &Super, m: &Method) -> Method {
        let mut m = Self::prefixed(m);
        // Erased, unless it does not depend on an object.
        let erase = s.raw && m.flags & STATIC == 0;
        let of_method: HashMap<String, Type> = if erase { m.type_params.iter().map(|p| (p.name.clone(), self.erased(&p.bound.substitute(&s.vars)))).collect() } else { HashMap::new() };
        let fix = |t: &Type| {
            let t = t.substitute(&s.vars);
            if erase { self.erased(&t.substitute(&of_method)) } else { t }
        };
        m.params.iter_mut().for_each(|p| p.ty = fix(&p.ty));
        m.ret = fix(&m.ret);
        m.throws = m.throws.iter().map(fix).collect();
        if erase {
            m.type_params.clear();
        }
        for p in &mut m.type_params {
            p.bound = p.bound.substitute(&s.vars);
            p.also = p.also.iter().map(|t| t.substitute(&s.vars)).collect();
        }
        m
    }

    fn same_exactly(&self, a: &Type, b: &Type) -> bool {
        match (a, b) {
            (Type::Unknown, _) | (_, Type::Unknown) => true,
            (Type::Class { name: n, args: x }, Type::Class { name: m, args: y }) => n == m && x.len() == y.len() && x.iter().zip(y).all(|(x, y)| self.same_exactly(x, y)),
            (Type::Array(x), Type::Array(y)) => self.same_exactly(x, y),
            _ => a == b,
        }
    }

    /// Like `erased`, where the parameters of a method are `~T`.
    pub(super) fn erased_in(&self, ty: &Type, params: &[TypeParam]) -> Type {
        match ty {
            Type::Var(v) => match params.iter().find(|p| p.name == *v) {
                Some(p) => self.erased_in(&p.bound, params),
                None => self.erased(ty),
            },
            Type::Array(t) => Type::Array(Box::new(self.erased_in(t, params))),
            _ => self.erased(ty),
        }
    }

    /// Methods with a name, without those that are replaced by another.
    pub(super) fn methods(&self, ty: &Type, name: &str) -> Vec<Candidate> {
        let key = (ty.clone(), name.to_owned());
        if let Some(known) = self.known_methods.borrow().get(&key) {
            return known.to_vec();
        }
        let supers = self.supers(ty);
        let mut out: Vec<Candidate> = Vec::new();
        for (i, s) in supers.all.iter().enumerate() {
            let interface = s.class.flags & INTERFACE != 0;
            for m in s.class.methods.iter().filter(|m| m.name == name && m.flags & SYNTHETIC == 0) {
                // Static methods of interfaces are not inherited.
                if i > 0 && (interface && m.flags & STATIC != 0 || name == "<init>") {
                    continue;
                }
                let new = Candidate { owner: s.class.clone(), m: self.as_member(s, m), raw: s.raw };
                let hidden = new.m.flags & PRIVATE != 0;
                let same = out.iter().position(|o| !hidden && o.m.flags & PRIVATE == 0 && self.overrides(&o.m, &new.m));
                match same {
                    None => out.push(new),
                    Some(n) => {
                        let old = &out[n];
                        let related = self.is_kind_of(&Type::class(old.owner.name.clone()), &new.owner.name);
                        let concrete = |c: &Candidate| c.m.flags & ABSTRACT == 0;
                        let of_object = new.owner.name == "java/lang/Object" && old.owner.flags & INTERFACE != 0;
                        let closer = (!related || of_object) && (!concrete(old) && concrete(&new) || concrete(old) == concrete(&new) && old.m.ret != new.m.ret && !is_open(&new.m.ret) && self.is_sub(&new.m.ret, &old.m.ret));
                        if closer {
                            out[n] = new;
                        }
                    }
                }
            }
        }
        if !mentions(ty, &|t| matches!(t, Type::Var(_))) {
            self.known_methods.borrow_mut().insert(key, out.as_slice().into());
        }
        out
    }

    /// Whether `a` has the same parameters as `b`, or those of its erasure.
    pub(super) fn overrides(&self, a: &Method, b: &Method) -> bool {
        if a.params.len() != b.params.len() || a.name != b.name {
            return false;
        }
        let rename: HashMap<String, Type> = b.type_params.iter().map(|p| p.name.clone()).zip(a.type_params.iter().map(|p| Type::Var(p.name.clone()))).collect();
        let exact = a.type_params.len() == b.type_params.len() && a.params.iter().zip(&b.params).all(|(x, y)| self.same_exactly(&x.ty, &y.ty.substitute(&rename)));
        exact || a.type_params.is_empty() && a.params.iter().zip(&b.params).all(|(x, y)| x.ty == self.erased_in(&y.ty, &b.type_params))
    }

    pub(super) fn field(&self, ty: &Type, name: &str) -> Option<(Rc<ClassInfo>, Field)> {
        let supers = self.supers(ty);
        let s = supers.all.iter().find(|s| s.class.fields.iter().any(|f| f.name == name))?;
        let f = s.class.fields.iter().find(|f| f.name == name)?;
        let plain = f.ty.substitute(&s.vars);
        let ty = if s.raw && f.flags & STATIC == 0 { self.erased(&plain) } else { plain };
        Some((s.class.clone(), Field { ty, ..f.clone() }))
    }

    /// A class declared inside another one or in something that it extends.
    pub(super) fn nested(&self, class: &str, name: &str) -> Option<String> {
        let supers = self.supers(&Type::class(class));
        let find = |owner: &str| {
            let full = format!("{owner}${name}");
            (self.local_classes.contains_key(&full) || self.code.ws.has_class(&full)).then_some(full)
        };
        supers.all.iter().find_map(|s| find(&s.class.name))
    }

    /// The one method that a lambda for this interface writes.
    pub(super) fn function(&self, ty: &Type) -> Result<Method, NoFunction> {
        let ty = match ty {
            Type::Both(all) => all.iter().find(|t| self.function(t).is_ok()).unwrap_or(ty),
            other => other,
        };
        let Type::Class { name, .. } = ty else { return Err(if *ty == Type::Unknown { NoFunction::Unsure } else { NoFunction::NoInterface }) };
        let Some(class) = self.class(name) else { return Err(NoFunction::Unsure) };
        if class.flags & INTERFACE == 0 {
            return Err(if self.is_complete(ty) { NoFunction::NoInterface } else { NoFunction::Unsure });
        }
        let ty = self.without_wildcards(ty);
        let supers = self.supers(&ty);
        if !supers.complete {
            return Err(NoFunction::Unsure);
        }
        let object = self.class("java/lang/Object");
        let of_object = |m: &Method| object.iter().flat_map(|o| &o.methods).any(|o| o.name == m.name && o.params.len() == m.params.len() && o.flags & crate::classfile::PUBLIC != 0);
        let mut found: Vec<(String, Method)> = Vec::new();
        for s in supers.all.iter().filter(|s| s.class.flags & INTERFACE != 0) {
            for m in s.class.methods.iter().filter(|m| m.flags & (STATIC | PRIVATE | SYNTHETIC) == 0 && m.name != "<clinit>") {
                let m = self.as_member(s, m);
                let replaced = found.iter().any(|(owner, f)| self.overrides(f, &m) && (self.is_kind_of(&Type::class(owner.clone()), &s.class.name) || f.flags & ABSTRACT != 0));
                if !replaced && !(m.flags & ABSTRACT != 0 && of_object(&m)) {
                    found.push((s.class.name.clone(), m));
                }
            }
        }
        found.retain(|(_, m)| m.flags & ABSTRACT != 0);
        match found.len() {
            0 => Err(NoFunction::None),
            1 => found.pop().map(|f| f.1).ok_or(NoFunction::None),
            n => Err(NoFunction::Several(n)),
        }
    }

    /// `Function<? super A, ? extends B>` as `Function<A, B>`.
    pub(super) fn without_wildcards(&self, ty: &Type) -> Type {
        let Type::Class { name, args } = ty else { return ty.clone() };
        let Some(class) = self.class(name) else { return ty.clone() };
        let args = args.iter().enumerate().map(|(i, a)| match a {
            Type::Wildcard(Bound::Extends(t) | Bound::Super(t)) => (**t).clone(),
            Type::Wildcard(Bound::Any) => class.type_params.get(i).map_or_else(Type::object, |p| if mentions(&p.bound, &|t| matches!(t, Type::Var(_))) { Type::Unknown } else { p.bound.clone() }),
            other => other.clone(),
        });
        Type::Class { name: name.clone(), args: args.collect() }
    }

    /// What a loop gets out of a collection or array.
    pub(super) fn element(&self, ty: &Type) -> Option<Type> {
        if let Some(Type::Array(t)) = self.bases(ty).first() {
            return Some((**t).clone());
        }
        match self.as_super(ty, "java/lang/Iterable")? {
            Type::Class { args, .. } => Some(match args.into_iter().next() {
                None => Type::object(),
                Some(Type::Wildcard(Bound::Extends(t))) => *t,
                Some(Type::Wildcard(_)) => Type::object(),
                Some(other) => other,
            }),
            _ => None,
        }
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoFunction {
    /// It is a class, or no class at all.
    NoInterface,
    None,
    Several(usize),
    Unsure,
}

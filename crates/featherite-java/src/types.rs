//! Java types, and the descriptor and signature strings in class files.

use std::{collections::HashMap, fmt, iter::Peekable, str::Chars};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    /// Includes void.
    Primitive(&'static str),
    Class {
        /// Internal name, such as `java/util/Map$Entry`.
        name: String,
        args: Vec<Type>,
    },
    Array(Box<Type>),
    /// A type parameter, such as `T`.
    Var(String),
    Wildcard(Bound),
    /// The type of `null`.
    Null,
    /// Could not be worked out. Fits everywhere, so nothing is reported.
    Unknown,
    /// Several at once, as in `T extends A & B`.
    Both(Vec<Type>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Bound {
    Any,
    Extends(Box<Type>),
    Super(Box<Type>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeParam {
    pub name: String,
    pub bound: Type,
    /// Further ones, as in `T extends A & B`.
    pub also: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MethodType {
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Type>,
    pub ret: Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassType {
    pub type_params: Vec<TypeParam>,
    /// The superclass first, then the interfaces.
    pub supers: Vec<Type>,
}

pub fn simple_name(internal: &str) -> &str {
    internal.rsplit(['/', '$']).next().unwrap_or(internal)
}

impl Type {
    pub fn class(name: impl Into<String>) -> Self {
        Self::Class { name: name.into(), args: Vec::new() }
    }

    pub fn object() -> Self {
        Self::class("java/lang/Object")
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut c = text.chars().peekable();
        let t = read_type(&mut c)?;
        c.next().is_none().then_some(t)
    }

    /// Replaces type parameters with the types they stand for.
    pub fn substitute(&self, vars: &HashMap<String, Type>) -> Self {
        match self {
            Self::Var(name) => vars.get(name).cloned().unwrap_or_else(|| self.clone()),
            Self::Array(inner) => Self::Array(Box::new(inner.substitute(vars))),
            Self::Class { name, args } => Self::Class {
                name: name.clone(),
                args: args.iter().map(|a| a.substitute(vars)).collect(),
            },
            Self::Wildcard(Bound::Extends(t)) => {
                Self::Wildcard(Bound::Extends(Box::new(t.substitute(vars))))
            }
            Self::Wildcard(Bound::Super(t)) => {
                Self::Wildcard(Bound::Super(Box::new(t.substitute(vars))))
            }
            Self::Both(all) => Self::Both(all.iter().map(|t| t.substitute(vars)).collect()),
            _ => self.clone(),
        }
    }

    /// Changes every class name inside this type. Returning `Type::Var` turns
    /// a name from source into a type parameter.
    pub fn map_classes(&self, f: &mut impl FnMut(&str) -> Type) -> Self {
        match self {
            Self::Class { name, args } => {
                let args: Vec<_> = args.iter().map(|a| a.map_classes(f)).collect();
                match f(name) {
                    Self::Class { name, .. } => Self::Class { name, args },
                    other => other,
                }
            }
            Self::Array(inner) => Self::Array(Box::new(inner.map_classes(f))),
            Self::Wildcard(Bound::Extends(t)) => {
                Self::Wildcard(Bound::Extends(Box::new(t.map_classes(f))))
            }
            Self::Wildcard(Bound::Super(t)) => {
                Self::Wildcard(Bound::Super(Box::new(t.map_classes(f))))
            }
            _ => self.clone(),
        }
    }

    /// What you get when reading a value of this type: `? extends T` is a T.
    pub fn readable(self) -> Self {
        match self {
            Self::Wildcard(Bound::Extends(t)) => *t,
            Self::Wildcard(_) => Self::object(),
            other => other,
        }
    }
}

/// Written the way it appears in source, with simple class names.
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Primitive(name) => f.write_str(name),
            // Those of other methods have a sign in front.
            Self::Var(name) => f.write_str(name.trim_start_matches('~')),
            Self::Array(inner) => write!(f, "{inner}[]"),
            Self::Null => f.write_str("null"),
            Self::Unknown => f.write_str("?"),
            Self::Both(all) => {
                let all: Vec<String> = all.iter().map(ToString::to_string).collect();
                f.write_str(&all.join(" & "))
            }
            Self::Wildcard(Bound::Any) => f.write_str("?"),
            Self::Wildcard(Bound::Extends(t)) => write!(f, "? extends {t}"),
            Self::Wildcard(Bound::Super(t)) => write!(f, "? super {t}"),
            Self::Class { name, args } => {
                f.write_str(simple_name(name))?;
                for (i, arg) in args.iter().enumerate() {
                    f.write_str(if i == 0 { "<" } else { ", " })?;
                    write!(f, "{arg}")?;
                }
                if args.is_empty() { Ok(()) } else { f.write_str(">") }
            }
        }
    }
}

impl MethodType {
    pub fn parse(text: &str) -> Option<Self> {
        let mut c = text.chars().peekable();
        let type_params = read_type_params(&mut c)?;
        (c.next()? == '(').then_some(())?;
        let mut params = Vec::new();
        while c.next_if_eq(&')').is_none() {
            params.push(read_type(&mut c)?);
        }
        Some(Self { type_params, params, ret: read_type(&mut c)? })
    }
}

impl ClassType {
    pub fn parse(text: &str) -> Option<Self> {
        let mut c = text.chars().peekable();
        let type_params = read_type_params(&mut c)?;
        let mut supers = Vec::new();
        while c.peek().is_some() {
            supers.push(read_type(&mut c)?);
        }
        Some(Self { type_params, supers })
    }
}

type Input<'a> = Peekable<Chars<'a>>;

fn read_type(c: &mut Input) -> Option<Type> {
    Some(match c.next()? {
        'B' => Type::Primitive("byte"),
        'C' => Type::Primitive("char"),
        'D' => Type::Primitive("double"),
        'F' => Type::Primitive("float"),
        'I' => Type::Primitive("int"),
        'J' => Type::Primitive("long"),
        'S' => Type::Primitive("short"),
        'Z' => Type::Primitive("boolean"),
        'V' => Type::Primitive("void"),
        '[' => Type::Array(Box::new(read_type(c)?)),
        'T' => Type::Var(read_until(c, ';')?),
        '*' => Type::Wildcard(Bound::Any),
        '+' => Type::Wildcard(Bound::Extends(Box::new(read_type(c)?))),
        '-' => Type::Wildcard(Bound::Super(Box::new(read_type(c)?))),
        'L' => {
            let (mut name, mut args) = (String::new(), Vec::new());
            loop {
                match c.next()? {
                    ';' => break,
                    '<' => {
                        args.clear();
                        while c.next_if_eq(&'>').is_none() {
                            args.push(read_type(c)?);
                        }
                    }
                    // Outer<String>.Inner: the arguments belonged to Outer
                    '.' => {
                        name.push('$');
                        args.clear();
                    }
                    other => name.push(other),
                }
            }
            Type::Class { name, args }
        }
        _ => return None,
    })
}

fn read_until(c: &mut Input, end: char) -> Option<String> {
    let mut out = String::new();
    loop {
        match c.next()? {
            ch if ch == end => return Some(out),
            ch => out.push(ch),
        }
    }
}

fn read_type_params(c: &mut Input) -> Option<Vec<TypeParam>> {
    let mut params = Vec::new();
    if c.next_if_eq(&'<').is_none() {
        return Some(params);
    }
    while c.next_if_eq(&'>').is_none() {
        let name = read_until(c, ':')?;
        let mut bound = None;
        // An empty class bound is followed by the interface bounds.
        if !matches!(c.peek()?, ':' | '>') {
            bound = Some(read_type(c)?);
        }
        let mut also = Vec::new();
        while c.next_if_eq(&':').is_some() {
            let interface = read_type(c)?;
            match bound {
                None => bound = Some(interface),
                Some(_) => also.push(interface),
            }
        }
        params.push(TypeParam { name, bound: bound.unwrap_or_else(Type::object), also });
    }
    Some(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> String {
        Type::parse(text).unwrap().to_string()
    }

    #[test]
    fn types_read_like_source() {
        assert_eq!(shown("I"), "int");
        assert_eq!(shown("[[Ljava/lang/String;"), "String[][]");
        assert_eq!(
            shown("Ljava/util/Map<TK;+Ljava/util/List<*>;>;"),
            "Map<K, ? extends List<?>>"
        );
        assert_eq!(shown("Ljava/util/function/Consumer<-TT;>;"), "Consumer<? super T>");
        assert_eq!(Type::parse("Ljava/lang/String"), None);
        assert_eq!(Type::parse("II"), None);
    }

    #[test]
    fn inner_class_of_a_generic_class() {
        let t = Type::parse("La/Outer<Ljava/lang/String;>.Inner<TT;>;").unwrap();
        let Type::Class { name, args } = t else { panic!() };
        assert_eq!(name, "a/Outer$Inner");
        assert_eq!(args, [Type::Var("T".into())]);
    }

    #[test]
    fn method_with_bounded_type_parameters() {
        let m = MethodType::parse(
            "<T:Ljava/lang/Object;U::Ljava/lang/Comparable<TU;>;>(TT;[I)Ljava/util/List<TU;>;",
        )
        .unwrap();
        assert_eq!(m.type_params[0].bound, Type::object());
        assert_eq!(m.type_params[1].bound.to_string(), "Comparable<U>");
        assert_eq!(m.params.len(), 2);
        assert_eq!(m.ret.to_string(), "List<U>");
    }

    #[test]
    fn class_signature_lists_super_types() {
        let c = ClassType::parse("<E:Ljava/lang/Object;>Ljava/lang/Object;Ljava/util/List<TE;>;");
        let c = c.unwrap();
        assert_eq!(c.type_params[0].name, "E");
        assert_eq!(c.supers[1].to_string(), "List<E>");
    }

    #[test]
    fn substitution_reaches_nested_types() {
        let vars = HashMap::from([("E".to_owned(), Type::class("java/lang/String"))]);
        let t = Type::parse("Ljava/util/List<+[TE;>;").unwrap().substitute(&vars);
        assert_eq!(t.to_string(), "List<? extends String[]>");
        let Type::Class { args, .. } = t else { panic!() };
        assert_eq!(args[0].clone().readable().to_string(), "String[]");
    }
}

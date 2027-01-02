//! One description of a class, whether it comes from a .class file or from
//! source code.

use crate::{
    classfile::{ClassFile, Member, STATIC, VARARGS},
    types::{ClassType, MethodType, Type, TypeParam},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassInfo {
    /// Internal name, such as `java/util/Map$Entry`.
    pub name: String,
    pub flags: u16,
    pub deprecated: bool,
    pub type_params: Vec<TypeParam>,
    /// The superclass first, then the interfaces.
    pub supers: Vec<Type>,
    pub fields: Vec<Field>,
    /// Constructors are called `<init>`.
    pub methods: Vec<Method>,
    /// The only classes that extend this one, if it is sealed.
    pub permits: Option<Vec<String>>,
    /// Byte offset of the name. Only known for source code.
    pub at: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub flags: u16,
    pub deprecated: bool,
    pub at: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub ret: Type,
    /// Exceptions it declares. Empty if one is a type parameter.
    pub throws: Vec<Type>,
    pub flags: u16,
    pub deprecated: bool,
    pub at: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
}

impl Method {
    pub fn is_static(&self) -> bool {
        self.flags & STATIC != 0
    }

    /// `(String name, int... counts)`
    pub fn params_text(&self) -> String {
        let last = self.params.len().wrapping_sub(1);
        let params = self.params.iter().enumerate().map(|(i, p)| match &p.ty {
            Type::Array(inner) if i == last && self.flags & VARARGS != 0 => {
                format!("{inner}... {}", p.name)
            }
            ty => format!("{ty} {}", p.name),
        });
        format!("({})", params.collect::<Vec<_>>().join(", "))
    }
}

impl From<ClassFile> for ClassInfo {
    fn from(c: ClassFile) -> Self {
        let generic = c.signature.as_deref().and_then(ClassType::parse);
        let ty = generic.unwrap_or_else(|| ClassType {
            type_params: Vec::new(),
            supers: c.super_name.iter().chain(&c.interfaces).map(Type::class).collect(),
        });
        Self {
            name: c.name,
            flags: c.flags,
            deprecated: c.deprecated,
            type_params: ty.type_params,
            supers: ty.supers,
            fields: c.fields.into_iter().filter_map(field).collect(),
            methods: c.methods.into_iter().filter_map(method).collect(),
            permits: Some(c.permits).filter(|p| !p.is_empty()),
            at: None,
        }
    }
}

fn field(m: Member) -> Option<Field> {
    let ty = m.signature.as_deref().and_then(Type::parse).or_else(|| Type::parse(&m.descriptor))?;
    Some(Field { name: m.name, ty, flags: m.flags, deprecated: m.deprecated, at: None })
}

fn method(m: Member) -> Option<Method> {
    let ty = m
        .signature
        .as_deref()
        .and_then(MethodType::parse)
        .or_else(|| MethodType::parse(&m.descriptor))?;
    let named = m.params.len() == ty.params.len();
    let params = ty.params.into_iter().enumerate().map(|(i, ty)| Param {
        name: if named { m.params[i].clone() } else { guess_name(&ty) },
        ty,
    });
    // `<X extends Throwable> ... throws X` depends on the call.
    let generic = m.signature.as_deref().is_some_and(|s| s.contains("^T"));
    let throws = if generic { Vec::new() } else { m.throws.iter().map(Type::class).collect() };
    Some(Method {
        name: m.name,
        type_params: ty.type_params,
        params: params.collect(),
        ret: ty.ret,
        throws,
        flags: m.flags,
        deprecated: m.deprecated,
        at: None,
    })
}

/// Libraries often leave out parameter names, so make one from the type.
fn guess_name(ty: &Type) -> String {
    match ty {
        Type::Primitive(name) => name[..1].to_owned(),
        Type::Array(inner) => format!("{}s", guess_name(inner)),
        Type::Var(name) => name.to_lowercase(),
        Type::Wildcard(_) | Type::Null | Type::Unknown | Type::Both(_) => "value".to_owned(),
        Type::Class { name, .. } => {
            let simple = crate::types::simple_name(name);
            let mut chars = simple.chars();
            chars.next().map_or_else(String::new, |c| c.to_lowercase().chain(chars).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_class_becomes_readable_members() {
        let bytes = include_bytes!("../tests/fixtures/classes/Sample.class");
        let c = ClassInfo::from(ClassFile::parse(bytes).unwrap());
        assert_eq!(c.type_params[0].bound.to_string(), "Comparable<T>");
        assert_eq!(c.supers.len(), 2);
        assert_eq!(c.fields[1].ty.to_string(), "List<? super T>");
        let show = |n: &str| {
            let m = c.methods.iter().find(|m| m.name == n).unwrap();
            format!("{} {}{}", m.ret, m.name, m.params_text())
        };
        assert_eq!(show("group"), "Map<String, T[]> group(List<T> values, int size)");
        assert_eq!(show("old"), "void old(String... names)");
    }

    #[test]
    fn missing_parameter_names_are_guessed() {
        assert_eq!(guess_name(&Type::class("org/bukkit/Location")), "location");
        assert_eq!(guess_name(&Type::parse("[Ljava/lang/String;").unwrap()), "strings");
    }
}

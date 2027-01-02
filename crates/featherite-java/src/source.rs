//! Finds the classes, members and imports declared in a Java source file.
//! Types keep the names used in the source; `workspace` resolves them.

use std::collections::HashMap;

use tree_sitter::{Node, Tree};

use crate::{
    classfile::{
        ABSTRACT, ANNOTATION, ENUM, FINAL, INTERFACE, NULLABLE, PRIVATE, PROTECTED, PUBLIC, STATIC, VARARGS,
    },
    model::{ClassInfo, Field, Method, Param},
    types::{Bound, Type, TypeParam},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceFile {
    /// With slashes, such as `dev/sample`. Empty for the default package.
    pub package: String,
    pub imports: Vec<Import>,
    /// Nested classes are listed on their own, after the class around them.
    pub classes: Vec<ClassInfo>,
    /// How often each name follows a dot.
    pub used: Used,
}

/// Two versions of a file with the same declarations are equal, no matter
/// what their methods call.
#[derive(Clone, Debug, Default)]
pub struct Used(pub HashMap<Box<str>, u32>);

impl PartialEq for Used {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Used {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// As written, without a trailing `.*`.
    pub path: String,
    pub is_static: bool,
    pub wildcard: bool,
}

pub fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

pub fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|c| c.kind() == kind)
}

/// The name in front of a dot: `names` in `names.get`, and `find` in
/// `find(a, b).get`.
pub(crate) fn in_front(src: &str, dot: usize) -> Option<&str> {
    const FAR: usize = 400;
    let bytes = src.as_bytes();
    // Calls are often continued in the next line.
    let mut end = src[..dot].trim_end().len();
    if bytes.get(end.checked_sub(1)?) == Some(&b')') {
        let mut depth = 0;
        let open = (end.saturating_sub(FAR)..end).rev().find(|i| {
            depth += match bytes[*i] {
                b')' => 1,
                b'(' => -1,
                _ => 0,
            };
            depth == 0
        });
        end = open?;
    }
    let length = bytes[..end].iter().rev().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
    (length > 0).then(|| &src[end - length..end])
}

/// A quick look at the text is enough to know what people call.
fn after_dots(src: &str) -> Used {
    let bytes = src.as_bytes();
    let is_part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out: HashMap<Box<str>, u32> = HashMap::new();
    for (i, _) in src.match_indices('.') {
        let length = bytes[i + 1..].iter().take_while(|b| is_part(**b)).count();
        if length > 1 && bytes[i + 1].is_ascii_lowercase() {
            let member = &src[i + 1..i + 1 + length];
            *out.entry(member.into()).or_default() += 1;
            if let Some(before) = in_front(src, i) {
                *out.entry(format!("{before}.{member}").into()).or_default() += 1;
            }
        }
    }
    Used(out)
}

impl SourceFile {
    pub fn read(tree: &Tree, src: &str) -> Self {
        let mut file = Self { used: after_dots(src), ..Self::default() };
        for node in children(tree.root_node()) {
            match node.kind() {
                "package_declaration" => {
                    let name = children(node).into_iter().find(|c| c.kind().ends_with("identifier"));
                    file.package = name.map_or_else(String::new, |n| text(n, src).replace('.', "/"));
                }
                "import_declaration" => {
                    if let Some(path) = children(node).into_iter().find(|c| c.kind().ends_with("identifier")) {
                        file.imports.push(Import {
                            path: text(path, src).to_owned(),
                            is_static: node.children(&mut node.walk()).any(|c| c.kind() == "static"),
                            wildcard: child_of_kind(node, "asterisk").is_some(),
                        });
                    }
                }
                _ => {
                    let prefix = match file.package.as_str() {
                        "" => String::new(),
                        package => format!("{package}/"),
                    };
                    read_class(node, src, &prefix, 0, &mut file.classes);
                }
            }
        }
        permit_all(&mut file.classes);
        file
    }
}

/// Without `permits`, a sealed class allows those of the same file.
pub(crate) fn permit_all(all: &mut [ClassInfo]) {
    let extends = |c: &ClassInfo, name: &str| {
        c.supers.iter().any(|t| matches!(t, Type::Class { name: n, .. } if n.rsplit(['.', '/', '$']).next() == Some(crate::types::simple_name(name))))
    };
    for i in 0..all.len() {
        if all[i].permits.as_ref().is_some_and(Vec::is_empty) {
            let found = all.iter().filter(|c| extends(c, &all[i].name)).map(|c| c.name.clone()).collect();
            all[i].permits = Some(found);
        }
    }
}

pub(crate) fn read_class(node: Node, src: &str, prefix: &str, extra_flags: u16, out: &mut Vec<ClassInfo>) {
    let kind_flags = match node.kind() {
        "class_declaration" => 0,
        "interface_declaration" => INTERFACE | ABSTRACT,
        "enum_declaration" => {
            let open = node.child_by_field_name("body").is_some_and(|b| {
                children(b).iter().any(|c| c.kind() == "enum_constant" && c.child_by_field_name("body").is_some())
            });
            ENUM | STATIC | if open { 0 } else { FINAL }
        }
        "record_declaration" => FINAL | STATIC,
        "annotation_type_declaration" => INTERFACE | ABSTRACT | ANNOTATION,
        _ => return,
    };
    let Some(name) = node.child_by_field_name("name") else { return };
    let (flags, deprecated) = modifiers(node, src);
    let mut class = ClassInfo {
        name: format!("{prefix}{}", text(name, src)),
        flags: flags | kind_flags | extra_flags,
        deprecated,
        type_params: type_params(node, src),
        supers: Vec::new(),
        fields: Vec::new(),
        methods: Vec::new(),
        permits: None,
        at: Some(name.start_byte()),
    };
    let sealed = child_of_kind(node, "modifiers").is_some_and(|m| m.children(&mut m.walk()).any(|c| c.kind() == "sealed"));
    if let Some(list) = child_of_kind(node, "permits").filter(|_| sealed) {
        let all = children(list).into_iter().flat_map(children).filter_map(|t| read_type(t, src));
        class.permits = Some(all.filter_map(|t| if let Type::Class { name, .. } = t { Some(name) } else { None }).collect());
    } else if sealed {
        class.permits = Some(Vec::new());
    }
    let own_type = Type::Class {
        name: class.name.clone(),
        args: class.type_params.iter().map(|p| Type::Var(p.name.clone())).collect(),
    };
    let parent = match node.kind() {
        "enum_declaration" => {
            Type::Class { name: "java/lang/Enum".into(), args: vec![own_type.clone()] }
        }
        "record_declaration" => Type::class("java/lang/Record"),
        _ => node
            .child_by_field_name("superclass")
            .and_then(|s| read_type(children(s).into_iter().next()?, src))
            .unwrap_or_else(Type::object),
    };
    class.supers.push(parent);
    let interfaces = children(node)
        .into_iter()
        .filter(|c| matches!(c.kind(), "super_interfaces" | "extends_interfaces"))
        .filter_map(|c| child_of_kind(c, "type_list"));
    for list in interfaces {
        class.supers.extend(children(list).into_iter().filter_map(|t| read_type(t, src)));
    }

    let mut nested = Vec::new();
    if node.kind() == "record_declaration" {
        let parts = params(node, src).0;
        for p in &parts {
            let at = Some(name.start_byte());
            class.fields.push(Field {
                name: p.name.clone(),
                ty: p.ty.clone(),
                flags: PRIVATE | FINAL,
                deprecated: false,
                at,
            });
            class.methods.push(synthetic_method(&p.name, Vec::new(), p.ty.clone(), PUBLIC, at));
        }
        let at = Some(name.start_byte());
        class.methods.push(synthetic_method("<init>", parts, Type::Primitive("void"), PUBLIC, at));
    }
    if let Some(body) = node.child_by_field_name("body") {
        let in_interface = kind_flags & INTERFACE != 0;
        let prefix = format!("{}$", class.name);
        let mut members = children(body);
        if let Some(rest) = child_of_kind(body, "enum_body_declarations") {
            members.extend(children(rest));
        }
        read_members(members, src, in_interface, &prefix, &own_type, &mut class, &mut nested);
    }
    if node.kind() == "enum_declaration" {
        let flags = PUBLIC | STATIC;
        let array = Type::Array(Box::new(own_type.clone()));
        class.methods.push(synthetic_method("values", Vec::new(), array, flags, class.at));
        let param = Param { name: "name".into(), ty: Type::class("java/lang/String") };
        class.methods.push(synthetic_method("valueOf", vec![param], own_type, flags, class.at));
    }
    let needs_constructor = node.kind() == "class_declaration"
        && !class.methods.iter().any(|m| m.name == "<init>");
    if needs_constructor {
        let access = class.flags & (PUBLIC | PROTECTED | PRIVATE);
        let void = Type::Primitive("void");
        class.methods.push(synthetic_method("<init>", Vec::new(), void, access, class.at));
    }
    out.push(class);
    out.append(&mut nested);
}

/// Adds the members of a class body to a class.
pub(crate) fn read_members(members: Vec<Node>, src: &str, in_interface: bool, prefix: &str, own_type: &Type, class: &mut ClassInfo, nested: &mut Vec<ClassInfo>) {
    for member in members {
        match member.kind() {
            "enum_constant" => {
                if let Some(n) = member.child_by_field_name("name") {
                    class.fields.push(Field {
                        name: text(n, src).to_owned(),
                        ty: own_type.clone(),
                        flags: PUBLIC | STATIC | FINAL | ENUM,
                        deprecated: modifiers(member, src).1,
                        at: Some(n.start_byte()),
                    });
                }
            }
            "field_declaration" | "constant_declaration" => {
                let extra = if in_interface { PUBLIC | STATIC | FINAL } else { 0 };
                read_fields(member, src, extra, &mut class.fields);
            }
            "method_declaration" | "constructor_declaration" | "annotation_type_element_declaration" => {
                if let Some(mut m) = read_method(member, src) {
                    if in_interface && m.flags & PRIVATE == 0 {
                        m.flags |= PUBLIC;
                    }
                    if in_interface && member.child_by_field_name("body").is_none() {
                        m.flags |= ABSTRACT;
                    }
                    // A record's accessor or constructor written by hand
                    // takes the place of the generated one.
                    let generated = |o: &Method| {
                        o.at == class.at && o.name == m.name && o.params.len() == m.params.len()
                    };
                    class.methods.retain(|o| !generated(o));
                    class.methods.push(m);
                }
            }
            _ => {
                let extra = if in_interface { PUBLIC | STATIC } else { 0 };
                read_class(member, src, prefix, extra, nested);
            }
        }
    }
}

fn synthetic_method(name: &str, params: Vec<Param>, ret: Type, flags: u16, at: Option<usize>) -> Method {
    Method {
        name: name.to_owned(),
        type_params: Vec::new(),
        params,
        ret,
        throws: Vec::new(),
        flags,
        deprecated: false,
        at,
    }
}

fn modifiers(node: Node, src: &str) -> (u16, bool) {
    let Some(list) = child_of_kind(node, "modifiers") else { return (0, false) };
    let (mut flags, mut deprecated) = (0, false);
    for child in list.children(&mut list.walk()) {
        match child.kind() {
            "public" => flags |= PUBLIC,
            "private" => flags |= PRIVATE,
            "protected" => flags |= PROTECTED,
            "static" => flags |= STATIC,
            "final" => flags |= FINAL,
            "abstract" => flags |= ABSTRACT,
            "marker_annotation" | "annotation" => {
                let name = child.child_by_field_name("name").map_or("", |n| text(n, src));
                if name.rsplit('.').next() == Some("Nullable") {
                    flags |= NULLABLE;
                }
                deprecated |= child
                    .child_by_field_name("name")
                    .is_some_and(|n| matches!(text(n, src), "Deprecated" | "java.lang.Deprecated"));
            }
            _ => {}
        }
    }
    (flags, deprecated)
}

fn type_params(node: Node, src: &str) -> Vec<TypeParam> {
    let Some(list) = child_of_kind(node, "type_parameters") else { return Vec::new() };
    let read = |p: Node| {
        let name = children(p).into_iter().find(|c| c.kind().ends_with("identifier"))?;
        let all = child_of_kind(p, "type_bound").map_or_else(Vec::new, children);
        let mut all = all.into_iter().filter_map(|b| read_type(b, src));
        let bound = all.next().unwrap_or_else(Type::object);
        Some(TypeParam { name: text(name, src).to_owned(), bound, also: all.collect() })
    };
    children(list).into_iter().filter_map(read).collect()
}

/// The parameters, and whether the last one is `...`.
pub(crate) fn params(node: Node, src: &str) -> (Vec<Param>, bool) {
    let Some(list) = node.child_by_field_name("parameters") else { return (Vec::new(), false) };
    let (mut out, mut varargs) = (Vec::new(), false);
    for p in children(list) {
        match p.kind() {
            "formal_parameter" => {
                let (Some(n), Some(t)) = (
                    p.child_by_field_name("name"),
                    p.child_by_field_name("type").and_then(|t| read_type(t, src)),
                ) else {
                    continue;
                };
                out.push(Param { name: text(n, src).to_owned(), ty: with_dimensions(t, p, src) });
            }
            "spread_parameter" => {
                let parts = children(p);
                let name = child_of_kind(p, "variable_declarator")
                    .and_then(|d| d.child_by_field_name("name"));
                let ty = parts.into_iter().find_map(|c| read_type(c, src));
                if let (Some(n), Some(t)) = (name, ty) {
                    varargs = true;
                    out.push(Param { name: text(n, src).to_owned(), ty: Type::Array(Box::new(t)) });
                }
            }
            _ => {}
        }
    }
    (out, varargs)
}

fn read_method(node: Node, src: &str) -> Option<Method> {
    let name = node.child_by_field_name("name")?;
    let (mut flags, deprecated) = modifiers(node, src);
    let (params, varargs) = params(node, src);
    if varargs {
        flags |= VARARGS;
    }
    let throws = child_of_kind(node, "throws").map_or_else(Vec::new, children);
    let throws = throws.into_iter().filter_map(|t| read_type(t, src)).collect();
    let constructor = node.kind() == "constructor_declaration";
    let ret = if constructor {
        Type::Primitive("void")
    } else {
        with_dimensions(read_type(node.child_by_field_name("type")?, src)?, node, src)
    };
    Some(Method {
        name: if constructor { "<init>".to_owned() } else { text(name, src).to_owned() },
        type_params: type_params(node, src),
        params,
        ret,
        throws,
        flags,
        deprecated,
        at: Some(name.start_byte()),
    })
}

fn read_fields(node: Node, src: &str, extra: u16, out: &mut Vec<Field>) {
    let Some(ty) = node.child_by_field_name("type").and_then(|t| read_type(t, src)) else { return };
    let (flags, deprecated) = modifiers(node, src);
    for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
        if let Some(n) = d.child_by_field_name("name") {
            out.push(Field {
                name: text(n, src).to_owned(),
                ty: with_dimensions(ty.clone(), d, src),
                flags: flags | extra,
                deprecated,
                at: Some(n.start_byte()),
            });
        }
    }
}

/// Handles the old style where the brackets follow the name: `int x[]`.
pub(crate) fn with_dimensions(ty: Type, node: Node, src: &str) -> Type {
    let count = node
        .child_by_field_name("dimensions")
        .map_or(0, |d| text(d, src).matches('[').count());
    (0..count).fold(ty, |t, _| Type::Array(Box::new(t)))
}

/// Class names stay as written, such as `Map.Entry`.
pub fn read_type(node: Node, src: &str) -> Option<Type> {
    Some(match node.kind() {
        "type_identifier" | "scoped_type_identifier" | "identifier" | "scoped_identifier" => {
            // In `A<String>.B`, the arguments of A are not kept.
            let mut depth = 0;
            let plain = text(node, src).chars().filter(|c| {
                depth += i32::from(*c == '<');
                let keep = depth == 0 && !c.is_whitespace();
                depth -= i32::from(*c == '>');
                keep
            });
            Type::class(plain.collect::<String>())
        }
        "void_type" => Type::Primitive("void"),
        "boolean_type" => Type::Primitive("boolean"),
        "integral_type" => Type::Primitive(match text(node, src) {
            "byte" => "byte",
            "short" => "short",
            "char" => "char",
            "long" => "long",
            _ => "int",
        }),
        "floating_point_type" => {
            Type::Primitive(if text(node, src) == "float" { "float" } else { "double" })
        }
        "generic_type" => {
            let parts = children(node);
            let Type::Class { name, .. } = read_type(*parts.first()?, src)? else { return None };
            let args = child_of_kind(node, "type_arguments").map_or_else(Vec::new, children);
            Type::Class { name, args: args.into_iter().filter_map(|a| read_type(a, src)).collect() }
        }
        "array_type" => {
            let element = read_type(node.child_by_field_name("element")?, src)?;
            with_dimensions(element, node, src)
        }
        "annotated_type" => read_type(children(node).into_iter().next_back()?, src)?,
        "wildcard" => {
            let bound = children(node).into_iter().find_map(|c| read_type(c, src));
            let is_super = node.children(&mut node.walk()).any(|c| c.kind() == "super");
            Type::Wildcard(match bound {
                None => Bound::Any,
                Some(t) if is_super => Bound::Super(Box::new(t)),
                Some(t) => Bound::Extends(Box::new(t)),
            })
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::JavaParser;

    fn read(src: &str) -> SourceFile {
        SourceFile::read(&JavaParser::default().parse(&ropey::Rope::from_str(src)), src)
    }

    fn methods(c: &ClassInfo) -> Vec<String> {
        c.methods.iter().map(|m| format!("{} {}{}", m.ret, m.name, m.params_text())).collect()
    }

    #[test]
    fn what_is_called_on_what() {
        let used = read("class A { void f() { a.go(); b(c.d(1), 2)\n  .go(); x.y; } }").used.0;
        let count = |name: &str| used.get(name).copied().unwrap_or(0);
        assert_eq!((count("go"), count("a.go"), count("b.go"), count("c.go")), (2, 1, 1, 0));
    }

    #[test]
    fn package_and_imports() {
        let f = read("package a.b;\nimport java.util.List;\nimport java.io.*;\nimport static java.lang.Math.max;\nimport static x.Y.*;");
        assert_eq!(f.package, "a/b");
        let imports: Vec<_> =
            f.imports.iter().map(|i| (i.path.as_str(), i.is_static, i.wildcard)).collect();
        assert_eq!(
            imports,
            [
                ("java.util.List", false, false),
                ("java.io", false, true),
                ("java.lang.Math.max", true, false),
                ("x.Y", true, true),
            ]
        );
    }

    #[test]
    fn class_with_members_and_nested_types() {
        let src = "package p; public class A<T extends Number> extends B<T> implements C, D {
            static final int X = 1, Y[] = {};
            @Deprecated protected <U> Map.Entry<U, ? extends T> go(final int a, String... rest) {}
            A(int n) {}
            interface In { int f(); }
        }";
        let f = read(src);
        let a = &f.classes[0];
        assert_eq!(a.name, "p/A");
        assert_eq!(a.type_params[0].bound.to_string(), "Number");
        let supers: Vec<_> = a.supers.iter().map(Type::to_string).collect();
        assert_eq!(supers, ["B<T>", "C", "D"]);
        assert_eq!(a.fields[1].ty.to_string(), "int[]");
        assert!(a.fields[0].flags & STATIC != 0);
        assert_eq!(methods(a)[0], "Map.Entry<U, ? extends T> go(int a, String... rest)");
        assert!(a.methods[0].deprecated);
        assert_eq!(methods(a)[1], "void <init>(int n)");
        assert_eq!(&src[a.at.unwrap()..][..1], "A");
        assert_eq!(f.classes[1].name, "p/A$In");
        assert!(f.classes[1].methods[0].flags & PUBLIC != 0);
    }

    #[test]
    fn enums_and_records_get_their_generated_members() {
        let f = read("enum E { A, B; int n; } record R(int x, String y) { public int x() { return 1; } }");
        let e = &f.classes[0];
        let fields: Vec<_> = e.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(fields, ["A", "B", "n"]);
        assert_eq!(methods(e), ["E[] values()", "E valueOf(String name)"]);
        let r = &f.classes[1];
        assert_eq!(methods(r), ["String y()", "void <init>(int x, String y)", "int x()"]);
    }

    #[test]
    fn half_written_code_still_gives_results() {
        let f = read("class A { int good; void f() { foo. } String other; }");
        assert_eq!(f.classes[0].name, "A");
        assert!(f.classes[0].fields.iter().any(|f| f.name == "good"));
    }
}

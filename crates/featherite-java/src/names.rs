//! Works out what a name refers to, with the care that changing code needs.
//! Corrects `navigate` where that would guess, and knows about anonymous and
//! local classes, which `SourceFile` does not list.

use std::collections::HashMap;

use tree_sitter::Node;

use crate::{
    classfile::{ENUM, PRIVATE, STATIC, VARARGS},
    infer::{arguments, is_class, Code, Meaning, WRONG_COUNT},
    model::Method,
    navigate::{self, Target},
    source::{children, params, text, with_dimensions},
    types::{simple_name, Type},
    workspace::{erased, Scope, Workspace},
};

/// What a name in the source refers to.
#[derive(Clone, Debug)]
pub(crate) enum Found {
    Target(Target),
    /// A member of an anonymous or local class, or a local class, by the
    /// position of its declaration.
    Hidden(usize),
    /// Something that is never a target, such as a label or type parameter.
    Unrelated,
    Unknown,
}

pub(crate) struct Seen {
    pub found: Found,
    /// False if the name could also mean something else.
    pub sure: bool,
    /// What else it could mean, including `found`. May be empty.
    pub rivals: Vec<Target>,
}

impl Seen {
    fn sure(found: Found) -> Self {
        Self { found, sure: true, rivals: Vec::new() }
    }

    fn unsure(found: Found) -> Self {
        Self { found, sure: false, rivals: Vec::new() }
    }

    fn target(target: Option<Target>) -> Self {
        Self::sure(target.map_or(Found::Unknown, Found::Target))
    }
}

pub(crate) fn takes(method: &Method, count: usize) -> bool {
    method.params.len() == count
        || (method.flags & VARARGS != 0 && count + 1 >= method.params.len())
}

/// Whether the node is the name in the declaration of a variable, parameter
/// or field.
pub(crate) fn declares_variable(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    let named = parent.child_by_field_name("name") == Some(node);
    match parent.kind() {
        "variable_declarator" | "formal_parameter" | "catch_formal_parameter" | "resource"
        | "enhanced_for_statement" | "instanceof_expression" => named,
        "inferred_parameters" => true,
        "lambda_expression" => parent.child_by_field_name("parameters") == Some(node),
        "type_pattern" | "record_pattern_component" => {
            node.kind() == "identifier" && children(parent).last() == Some(&node)
        }
        _ => false,
    }
}

fn is_pattern(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        matches!(p.kind(), "instanceof_expression" | "type_pattern" | "record_pattern_component")
    })
}

/// Whether `Code` knows the members of a class.
pub(crate) fn is_listed(code: &Code, class: Node) -> bool {
    let at = class.child_by_field_name("name").map(|n| n.start_byte());
    at.is_some() && code.file.classes.iter().any(|c| c.at == at)
}

/// Bodies of anonymous classes and declarations of local classes around a
/// node, innermost first.
pub(crate) fn hidden_bodies<'t, 'a: 't>(code: &Code<'a>, node: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut current = code.parent(node);
    while let Some(n) = current {
        let parent = code.parent(n);
        let anonymous = n.kind() == "class_body"
            && parent.is_some_and(|p| {
                matches!(p.kind(), "object_creation_expression" | "enum_constant")
            });
        if anonymous || (is_class(n) && !is_listed(code, n)) {
            out.push(n);
        }
        current = parent;
    }
    out
}

pub(crate) fn members_of(body: Node) -> Vec<Node> {
    let body = body.child_by_field_name("body").filter(|_| is_class(body)).unwrap_or(body);
    let mut out = Vec::new();
    for member in children(body) {
        if member.kind() == "enum_body_declarations" {
            out.extend(children(member));
        } else {
            out.push(member);
        }
    }
    out
}

pub(crate) fn is_field(node: Node) -> bool {
    matches!(node.kind(), "field_declaration" | "constant_declaration")
}

/// Position of a field or record component declared in a hidden class.
fn hidden_field(code: &Code, body: Node, name: &str) -> Option<usize> {
    let header = body.child_by_field_name("parameters").filter(|_| is_class(body));
    let mut declared = header.map_or_else(Vec::new, children);
    for member in members_of(body) {
        if is_field(member) {
            declared.extend(children(member).into_iter().filter(|d| d.kind() == "variable_declarator"));
        } else if member.kind() == "enum_constant" {
            declared.push(member);
        }
    }
    let names = declared.into_iter().filter_map(|d| d.child_by_field_name("name"));
    names.filter(|n| text(*n, code.src) == name).map(|n| n.start_byte()).next()
}

fn hidden_methods<'t, 'a: 't>(code: &Code<'a>, body: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let is_it = |m: &Node| {
        m.kind() == "method_declaration"
            && m.child_by_field_name("name").is_some_and(|n| text(n, code.src) == name)
    };
    members_of(body).into_iter().filter(is_it).collect()
}

pub(crate) fn super_types(code: &Code, body: Node) -> Vec<Type> {
    if body.kind() == "class_body" {
        let Some(parent) = code.parent(body) else { return Vec::new() };
        if parent.kind() == "enum_constant" {
            return code.class_around(parent).map(Type::class).into_iter().collect();
        }
        let ty = parent.child_by_field_name("type").and_then(|t| code.type_of_node(t));
        return ty.into_iter().collect();
    }
    let mut out = Vec::new();
    for part in children(body) {
        match part.kind() {
            "superclass" => out.extend(children(part).into_iter().filter_map(|t| code.type_of_node(t))),
            "super_interfaces" | "extends_interfaces" => {
                let list = children(part).into_iter().next().map_or_else(Vec::new, children);
                out.extend(list.into_iter().filter_map(|t| code.type_of_node(t)));
            }
            _ => {}
        }
    }
    out
}

fn inherited_field(code: &Code, body: Node, name: &str) -> Option<Target> {
    super_types(code, body).iter().find_map(|t| {
        let (owner, field) = code.field_of(t, name)?;
        Some(Target::Field { class: owner.name.clone(), field })
    })
}

fn inherited_methods(code: &Code, body: Node, name: &str) -> Vec<(String, Method)> {
    let mut out: Vec<(String, Method)> = Vec::new();
    for ty in super_types(code, body) {
        for (owner, m) in code.ws.members(&ty).methods.iter().filter(|(_, m)| m.name == name) {
            if !out.iter().any(|(c, o)| *c == owner.name && o == m) {
                out.push((owner.name.clone(), m.clone()));
            }
        }
    }
    out
}

fn parameter_keys(code: &Code, method: Node) -> Option<Vec<String>> {
    let list = children(method.child_by_field_name("parameters")?);
    let mut out = Vec::new();
    for p in list {
        match p.kind() {
            "formal_parameter" => {
                let ty = code.type_of_node(p.child_by_field_name("type")?)?;
                out.push(parameter_key(&with_dimensions(ty, p, code.src)));
            }
            "spread_parameter" => {
                let ty = children(p).into_iter().find_map(|c| code.type_of_node(c))?;
                out.push(parameter_key(&Type::Array(Box::new(ty))));
            }
            _ => {}
        }
    }
    Some(out)
}

pub(crate) fn has_override(src: &str, method: Node) -> bool {
    let modifiers = children(method).into_iter().find(|c| c.kind() == "modifiers");
    modifiers.map_or_else(Vec::new, children).into_iter().any(|a| {
        a.child_by_field_name("name")
            .is_some_and(|n| matches!(text(n, src), "Override" | "java.lang.Override"))
    })
}

/// A method declared in an anonymous or local class: either the method it
/// overrides, or something of its own.
fn hidden_method(code: &Code, body: Node, method: Node) -> Seen {
    let Some(name) = method.child_by_field_name("name") else { return Seen::sure(Found::Unknown) };
    let count = params(method, code.src).0.len();
    let mut similar = inherited_methods(code, body, text(name, code.src));
    similar.retain(|(_, m)| m.params.len() == count && m.flags & (STATIC | PRIVATE) == 0);
    let keys = parameter_keys(code, method);
    let same = similar.iter().find(|(_, m)| Some(signature(m)) == keys);
    if let Some((class, m)) = same {
        return Seen::target(Some(Target::Method { class: class.clone(), method: m.clone() }));
    }
    let overrides = has_override(code.src, method);
    match similar.as_slice() {
        [(class, m)] if overrides => {
            Seen::target(Some(Target::Method { class: class.clone(), method: m.clone() }))
        }
        [] => Seen::sure(Found::Hidden(name.start_byte())),
        _ if overrides => Seen::sure(Found::Unknown),
        _ => Seen::unsure(Found::Hidden(name.start_byte())),
    }
}

/// What an identifier refers to.
pub(crate) fn see(code: &Code, node: Node) -> Seen {
    let name = text(node, code.src);
    let Some(parent) = code.parent(node) else { return Seen::sure(Found::Unknown) };
    let is = |field: &str| parent.child_by_field_name(field) == Some(node);
    let hidden = hidden_bodies(code, node);
    let here = Seen::sure(Found::Hidden(node.start_byte()));
    match parent.kind() {
        "package_declaration" | "type_parameter" | "labeled_statement" | "break_statement"
        | "continue_statement" => Seen::sure(Found::Unrelated),
        "scoped_identifier" => scoped_name(code, node, parent),
        "element_value_pair" if is("key") => annotation_element(code, parent, name),
        _ if is_class(parent) && is("name") => {
            if is_listed(code, parent) {
                Seen::target(code.class_around(parent).map(Target::Class))
            } else {
                here
            }
        }
        "constructor_declaration" | "compact_constructor_declaration" if is("name") => {
            if let Some(class) = hidden.first().and_then(|c| c.child_by_field_name("name")) {
                Seen::sure(Found::Hidden(class.start_byte()))
            } else if parent.kind() == "constructor_declaration" {
                Seen::target(navigate::target_of(code, node))
            } else {
                Seen::target(code.class_around(parent).map(Target::Class))
            }
        }
        "method_declaration" if is("name") && !hidden.is_empty() => {
            hidden_method(code, hidden[0], parent)
        }
        "enum_constant" if is("name") && !hidden.is_empty() => here,
        "method_declaration" | "annotation_type_element_declaration" | "enum_constant"
            if is("name") =>
        {
            Seen::target(navigate::target_of(code, node))
        }
        _ if declares_variable(node) => declared_variable(code, node, parent, &hidden),
        "method_invocation" if is("name") => method_call(code, node, parent, &hidden),
        "method_reference" if parent.named_child(0) != Some(node) => {
            let of = parent.named_child(0);
            let seen = of.and_then(|o| unlisted_receiver(code, o, name));
            seen.unwrap_or_else(|| referenced_method(code, node, parent, &hidden))
        }
        "field_access" if is("field") => member_access(code, node, parent, &hidden),
        kind if kind.ends_with("annotation") => Seen::target(class_named(code, node, name)),
        _ if node.kind() == "type_identifier" => type_name(code, node, name),
        _ => plain_name(code, node, &hidden),
    }
}

/// The class that a name without a qualifier means.
pub(crate) fn class_named(code: &Code, node: Node, name: &str) -> Option<Target> {
    let inherited = hidden_bodies(code, node).into_iter().flat_map(|b| super_types(code, b));
    let class = code.class_around(node);
    let scope = Scope { file: code.file, class: class.as_deref() };
    nested_in(code, inherited, name)
        .or_else(|| code.ws.resolve_class(name, scope))
        .map(Target::Class)
}

fn nested_in(code: &Code, types: impl IntoIterator<Item = Type>, name: &str) -> Option<String> {
    types.into_iter().find_map(|t| match t {
        Type::Class { name: outer, .. } => code.ws.nested(&outer, name),
        _ => None,
    })
}

/// In `outer.new Inner()`, the value before the dot.
pub(crate) fn creation_qualifier(creation: Node) -> Option<Node> {
    let first = creation.child(0).filter(|c| c.kind() != "new");
    first.filter(|_| creation.kind() == "object_creation_expression")
}

/// Part of a name with dots, as in imports and package names.
fn scoped_name(code: &Code, node: Node, parent: Node) -> Seen {
    let mut top = parent;
    while let Some(up) = code.parent(top).filter(|_| top.kind() == "scoped_identifier") {
        top = up;
    }
    if top.kind() == "package_declaration" {
        return Seen::sure(Found::Unrelated);
    }
    let is_first = parent.named_child(0) == Some(node);
    if top.kind() != "import_declaration" {
        return Seen::target(if is_first {
            class_named(code, node, text(node, code.src))
        } else {
            navigate::target_of(code, node)
        });
    }
    let Some(path) = text(parent, code.src).split_whitespace().next() else {
        return Seen::sure(Found::Unknown);
    };
    if is_first {
        // The start of a full name is a package, unless the class has none.
        let class = code.ws.qualified(text(node, code.src)).map(Target::Class);
        return Seen::sure(class.map_or(Found::Unrelated, Found::Target));
    }
    let class = code.ws.qualified(path).map(Target::Class);
    let is_static = top.children(&mut top.walk()).any(|c| c.kind() == "static");
    let whole = code.parent(parent) == Some(top) && top.named_child(1).is_none();
    if !(is_static && whole) {
        return match class {
            Some(class) => Seen::sure(Found::Target(class)),
            None if is_static => Seen::sure(Found::Unknown),
            None => Seen::sure(Found::Unrelated),
        };
    }
    // `import static` brings in everything with that name.
    let owner = path.rsplit_once('.').and_then(|(owner, _)| code.ws.qualified(owner));
    let mut all: Vec<Target> = class.into_iter().collect();
    if let Some(owner) = owner {
        let name = text(node, code.src);
        let members = code.ws.members(&Type::class(owner));
        all.extend(members.fields.iter().filter(|(_, f)| f.name == name && f.flags & STATIC != 0).map(
            |(c, f)| Target::Field { class: c.name.clone(), field: f.clone() },
        ));
        all.extend(members.methods.iter().filter(|(_, m)| m.name == name && m.is_static()).map(
            |(c, m)| Target::Method { class: c.name.clone(), method: m.clone() },
        ));
    }
    match all.as_slice() {
        [] => Seen::sure(Found::Unknown),
        [only] => Seen::sure(Found::Target(only.clone())),
        [first, ..] => Seen { found: Found::Target(first.clone()), sure: false, rivals: all },
    }
}

fn annotation_element(code: &Code, pair: Node, name: &str) -> Seen {
    let annotation = code.parent(pair).and_then(|list| code.parent(list));
    let class = annotation.and_then(|a| a.child_by_field_name("name")).and_then(|n| {
        let class = code.class_around(n);
        let scope = Scope { file: code.file, class: class.as_deref() };
        code.ws.resolve_class(text(n, code.src), scope)
    });
    let method = class.and_then(|class| {
        let info = code.ws.class(&class)?;
        let method = info.methods.iter().find(|m| m.name == name)?.clone();
        Some(Target::Method { class, method })
    });
    Seen::target(method)
}

fn declared_variable(code: &Code, node: Node, parent: Node, hidden: &[Node]) -> Seen {
    let owner = code.parent(parent);
    let record = owner.and_then(|o| code.parent(o)).filter(|r| {
        parent.kind() == "formal_parameter" && r.kind() == "record_declaration"
    });
    let field = owner.is_some_and(|o| parent.kind() == "variable_declarator" && is_field(o));
    let at = node.start_byte();
    if (field || record.is_some()) && !hidden.is_empty() {
        return Seen::sure(Found::Hidden(at));
    }
    let name = text(node, code.src);
    if field || record.is_some() {
        let target = code.class_around(node).and_then(|class| {
            let field = code.ws.class(&class)?.fields.iter().find(|f| f.name == name)?.clone();
            Some(Target::Field { class, field })
        });
        return Seen::target(target);
    }
    let known = match navigate::target_of(code, node) {
        Some(Target::Local { at: found, ty, .. }) if found == at => ty,
        _ => None,
    };
    Seen::target(Some(Target::Local { name: name.to_owned(), at, ty: known }))
}

/// Whether the class of a value is declared inside a method. Its members are
/// unknown, or belong to a different class with the same name.
fn unlisted_receiver(code: &Code, object: Node, name: &str) -> Option<Seen> {
    let (class, known) = match code.meaning(object)? {
        Meaning::Value(Type::Class { name, .. }) | Meaning::Class(name) => {
            let known = code.ws.has_class(&name);
            (name, known)
        }
        Meaning::Package(path) => (path, false),
        Meaning::Value(_) => return None,
    };
    if !is_declared_locally(code, simple_name(&class)) {
        return None;
    }
    let declared = local_classes(code.tree.root_node(), code)
        .into_iter()
        .find(|c| c.child_by_field_name("name").is_some_and(|n| text(n, code.src) == simple_name(&class)))?;
    let own = hidden_field(code, declared, name).is_some()
        || !hidden_methods(code, declared, name).is_empty();
    Some(Seen::sure(if own && !known { Found::Unrelated } else { Found::Unknown }))
}

/// Rules out most names without walking the tree each time.
fn is_declared_locally(code: &Code, class: &str) -> bool {
    let names = code.local_classes.get_or_init(|| {
        let all = local_classes(code.tree.root_node(), code).into_iter();
        let names = all.filter_map(|c| c.child_by_field_name("name"));
        names.map(|n| text(n, code.src).to_owned()).collect()
    });
    names.contains(class)
}

fn local_classes<'t, 'a: 't>(node: Node<'t>, code: &Code<'a>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if is_class(node) && !is_listed(code, node) {
            out.push(node);
        }
        stack.extend(children(node));
    }
    out
}

fn method_target((class, method): (String, Method)) -> Target {
    Target::Method { class, method }
}

fn method_call(code: &Code, node: Node, call: Node, hidden: &[Node]) -> Seen {
    let name = text(node, code.src);
    let count = arguments(call).len();
    let object = call.child_by_field_name("object");
    let on_this = object.is_none_or(|o| o.kind() == "this");
    let on_super = object.is_some_and(|o| o.kind() == "super");
    if on_super && !hidden.is_empty() {
        let mut found = inherited_methods(code, hidden[0], name);
        found.retain(|(_, m)| takes(m, count));
        return if found.len() == 1 {
            Seen::target(found.pop().map(method_target))
        } else {
            Seen::sure(Found::Unknown)
        };
    }
    if on_this {
        // Java looks in the innermost class that has a method of that name.
        for body in hidden {
            let own = hidden_methods(code, *body, name);
            let inherited = inherited_methods(code, *body, name);
            if own.is_empty() && (inherited.is_empty() || body.kind() == "class_body") {
                if !inherited.is_empty() {
                    break;
                }
                if object.is_some() {
                    return Seen::sure(Found::Unknown);
                }
                continue;
            }
            let fitting: Vec<Node> = own
                .into_iter()
                .filter(|m| {
                    let (params, varargs) = params(*m, code.src);
                    params.len() == count || (varargs && count + 1 >= params.len())
                })
                .collect();
            let mut inherited: Vec<Target> =
                inherited.into_iter().filter(|(_, m)| takes(m, count)).map(method_target).collect();
            return match fitting.as_slice() {
                [only] => {
                    let mut seen = hidden_method(code, *body, *only);
                    if let Found::Target(target) = &seen.found {
                        inherited.retain(|t| !t.same_as(target));
                    }
                    seen.sure &= inherited.is_empty();
                    seen
                }
                [] if inherited.len() == 1 => Seen::target(inherited.pop()),
                _ => Seen::sure(Found::Unknown),
            };
        }
    } else if let Some(seen) = object.and_then(|o| unlisted_receiver(code, o, name)) {
        return seen;
    }
    let Some(target) = navigate::target_of(code, node) else { return Seen::sure(Found::Unknown) };
    let all = code.overloads(call);
    let fitting: Vec<_> = all.iter().filter(|(score, ..)| *score >= WRONG_COUNT).collect();
    let best = fitting.iter().map(|(score, ..)| *score).max().unwrap_or(WRONG_COUNT);
    let known = arguments(call).iter().all(|a| {
        matches!(a.kind(), "lambda_expression" | "method_reference")
            || code.value(*a).is_some_and(|t| is_known(code.ws, &t))
    });
    let clear = best >= 0 && known && fitting.iter().filter(|(s, ..)| *s == best).count() == 1;
    let sure = fitting.len() == 1 || (clear && !fitting.is_empty());
    let rivals = if fitting.is_empty() { all.iter().collect() } else { fitting };
    let rivals = rivals
        .into_iter()
        .map(|(_, c, m)| Target::Method { class: c.name.clone(), method: m.clone() })
        .collect();
    Seen { found: Found::Target(target), sure, rivals: if sure { Vec::new() } else { rivals } }
}

/// Whether all super types of a type were found.
pub(crate) fn is_known(ws: &Workspace, ty: &Type) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::Array(inner) => is_known(ws, inner),
        Type::Class { .. } => {
            let all = ws.hierarchy(ty);
            !all.is_empty()
                && all.iter().flat_map(|(c, _)| &c.supers).all(|s| match s {
                    Type::Class { name, .. } => ws.class(name).is_some(),
                    _ => true,
                })
        }
        Type::Var(_) | Type::Wildcard(_) | Type::Null | Type::Unknown | Type::Both(_) => false,
    }
}

fn referenced_method(code: &Code, node: Node, parent: Node, hidden: &[Node]) -> Seen {
    let name = text(node, code.src);
    let Some(object) = parent.named_child(0) else { return Seen::sure(Found::Unknown) };
    if object.kind() == "this" && !hidden.is_empty() {
        let own = hidden_methods(code, hidden[0], name);
        if let [only] = own.as_slice() {
            return hidden_method(code, hidden[0], *only);
        }
        if !own.is_empty() || is_class(hidden[0]) {
            return Seen::sure(Found::Unknown);
        }
    }
    let Some(found) = navigate::target_of(code, node) else { return Seen::sure(Found::Unknown) };
    let ty = match code.meaning(object) {
        Some(Meaning::Value(ty)) => code.with_bounds(&ty, Some(node)),
        Some(Meaning::Class(class)) => Type::class(class),
        _ => return Seen::unsure(Found::Target(found)),
    };
    let members = code.ws.members(&ty);
    let all = members.methods.iter().filter(|(_, m)| m.name == name);
    let rivals: Vec<Target> =
        all.map(|(c, m)| Target::Method { class: c.name.clone(), method: m.clone() }).collect();
    Seen { found: Found::Target(found), sure: rivals.len() == 1, rivals }
}

fn member_access(code: &Code, node: Node, access: Node, hidden: &[Node]) -> Seen {
    let name = text(node, code.src);
    let Some(object) = access.child_by_field_name("object") else { return Seen::sure(Found::Unknown) };
    if let (true, Some(body)) = (matches!(object.kind(), "this" | "super"), hidden.first()) {
        let own = hidden_field(code, *body, name).filter(|_| object.kind() == "this");
        return match own {
            Some(at) => Seen::sure(Found::Hidden(at)),
            None => Seen::target(inherited_field(code, *body, name)),
        };
    }
    if let Some(seen) = unlisted_receiver(code, object, name) {
        return seen;
    }
    match code.meaning(object) {
        Some(Meaning::Value(Type::Array(_))) => Seen::sure(Found::Unrelated),
        _ => Seen::target(navigate::target_of(code, node)),
    }
}

/// The class a type name inside `node`'s surroundings means, if that is a
/// class declared in a method.
pub(crate) fn local_class(code: &Code, node: Node, name: &str) -> Option<usize> {
    if !is_declared_locally(code, name) {
        return None;
    }
    let mut current = code.parent(node);
    while let Some(n) = current {
        let declared = children(n).into_iter().chain([n]).filter(|c| is_class(*c) && !is_listed(code, *c));
        let mut names = declared.filter_map(|c| c.child_by_field_name("name"));
        if let Some(found) = names.find(|c| text(*c, code.src) == name) {
            return Some(found.start_byte());
        }
        current = code.parent(n);
    }
    None
}

pub(crate) fn is_type_parameter(code: &Code, node: Node, name: &str) -> bool {
    let mut current = code.parent(node);
    while let Some(n) = current {
        // Only declarations have them. Bodies can have thousands of children.
        let declared = n.kind().ends_with("_declaration").then(|| children(n)).unwrap_or_default();
        let list = declared.into_iter().find(|c| c.kind() == "type_parameters");
        let mut params = list.map_or_else(Vec::new, children).into_iter().flat_map(children);
        if params.any(|p| p.kind() == "type_identifier" && text(p, code.src) == name) {
            return true;
        }
        current = code.parent(n);
    }
    false
}

fn type_name(code: &Code, node: Node, name: &str) -> Seen {
    let qualified = code.parent(node).is_some_and(|p| {
        p.kind() == "scoped_type_identifier" && p.named_child(0) != Some(node)
    });
    if !qualified {
        if is_type_parameter(code, node, name) {
            return Seen::sure(Found::Unrelated);
        }
        if let Some(at) = local_class(code, node, name) {
            return Seen::sure(Found::Hidden(at));
        }
    }
    // In `new a.Foo<String>(1)` the name sits deeper than in `new Foo(1)`.
    let mut top = node;
    while let Some(up) = code.parent(top) {
        let inner = match up.kind() {
            "generic_type" => up.named_child(0) == Some(top),
            "scoped_type_identifier" => children(up).last() == Some(&top),
            _ => false,
        };
        if !inner {
            break;
        }
        top = up;
    }
    let creation = code.parent(top).filter(|p| {
        p.kind() == "object_creation_expression" && p.child_by_field_name("type") == Some(top)
    });
    if let Some(object) = creation.and_then(creation_qualifier) {
        let class = code.value(object).and_then(|t| nested_in(code, [t], name));
        return Seen::target(class.map(Target::Class));
    }
    let written = creation
        .and_then(|c| code.call(c))
        .filter(|c| c.owner.at.is_some() && c.method.at != c.owner.at);
    match written {
        Some(c) => Seen::target(Some(Target::Method { class: c.owner.name.clone(), method: c.method })),
        None if qualified => Seen::target(navigate::target_of(code, node)),
        None => Seen::target(class_named(code, node, name)),
    }
}

/// A variable, field or class used without a qualifier.
fn plain_name(code: &Code, node: Node, hidden: &[Node]) -> Seen {
    let name = text(node, code.src);
    let parent = code.parent(node).filter(|p| p.kind() == "switch_label");
    if let Some(field) = parent.and_then(|label| case_constant(code, label, name)) {
        return field;
    }
    let makes_new = code.parent(node).is_some_and(|p| {
        p.kind() == "method_reference"
            && p.child(p.child_count() as u32 - 1).is_some_and(|last| last.kind() == "new")
    });
    if makes_new {
        return type_name(code, node, name);
    }
    let local = code.local(node.end_byte(), name);
    for body in hidden {
        if local.as_ref().is_some_and(|l| body.byte_range().contains(&l.at)) {
            break;
        }
        if let Some(at) = hidden_field(code, *body, name) {
            return Seen::sure(Found::Hidden(at));
        }
        if let Some(field) = inherited_field(code, *body, name) {
            return Seen::target(Some(field));
        }
    }
    if let Some(at) = declared_in_earlier_case(code, node, name) {
        if local.as_ref().is_none_or(|l| l.at < at) {
            return Seen::target(Some(Target::Local { name: name.to_owned(), at, ty: None }));
        }
    }
    let field = || {
        let (owner, field) = code.field_around(node, name)?;
        Some(Target::Field { class: owner.name.clone(), field })
    };
    if let Some(l) = local {
        // Where a pattern variable is in reach depends on the flow of the
        // code, so a field with the same name could be meant as well.
        let declared = code.node_at(l.at);
        let sure = !declared.is_some_and(is_pattern) || field().is_none();
        let target = Target::Local { name: l.name, at: l.at, ty: l.ty };
        return Seen { found: Found::Target(target), sure, rivals: Vec::new() };
    }
    if let Some(field) = field() {
        return Seen::target(Some(field));
    }
    if let Some(at) = local_class(code, node, name) {
        return Seen::sure(Found::Hidden(at));
    }
    Seen::target(class_named(code, node, name))
}

/// `case RED` names a constant of the enum that is switched on.
fn case_constant(code: &Code, label: Node, name: &str) -> Option<Seen> {
    let mut up = code.parent(label)?;
    while up.kind() != "switch_expression" {
        up = code.parent(up)?;
    }
    let ty = code.value(up.child_by_field_name("condition")?);
    let class = match &ty {
        Some(Type::Class { name, .. }) => code.ws.class(name),
        Some(_) => return None,
        None => None,
    };
    let Some(class) = class else { return Some(Seen::sure(Found::Unknown)) };
    let field = class.fields.iter().find(|f| f.name == name && f.flags & ENUM != 0)?.clone();
    Some(Seen::target(Some(Target::Field { class: class.name.clone(), field })))
}

/// Variables declared after `case 1:` can also be used after `case 2:`.
pub(crate) fn declared_in_earlier_case(code: &Code, node: Node, name: &str) -> Option<usize> {
    let mut current = node;
    while let Some(parent) = code.parent(current) {
        if parent.kind() == "switch_block" && current.kind() == "switch_block_statement_group" {
            let earlier = children(parent).into_iter().take_while(|g| *g != current);
            let found = earlier
                .flat_map(children)
                .filter(|s| s.kind() == "local_variable_declaration")
                .flat_map(children)
                .filter(|d| d.kind() == "variable_declarator")
                .filter_map(|d| d.child_by_field_name("name"))
                .find(|n| text(*n, code.src) == name);
            if let Some(found) = found {
                return Some(found.start_byte());
            }
        }
        current = parent;
    }
    None
}

/// The parameter types, comparable between methods that override each other.
/// Only the simple names of classes count, as a class that was not found has
/// no full name.
pub(crate) fn signature(m: &Method) -> Vec<String> {
    let own: HashMap<String, Type> = m
        .type_params
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.clone(), Type::Var(format!("#{i}"))))
        .collect();
    m.params.iter().map(|p| parameter_key(&p.ty.substitute(&own))).collect()
}

fn parameter_key(ty: &Type) -> String {
    let full = erased(ty);
    full.rsplit(['/', '$', '.']).next().unwrap_or(&full).to_owned()
}

//! Works out what expressions and names in a source file refer to.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use tree_sitter::{Node, Tree};

use crate::{
    classfile::{ABSTRACT, ENUM, INTERFACE, STATIC, VARARGS},
    model::{ClassInfo, Field, Method},
    source::{self, children, read_type, text, with_dimensions, SourceFile},
    types::{Bound, Type},
    workspace::{Scope, Workspace},
};

/// Nested calls and lambdas deeper than this are given up on.
const MAX_DEPTH: u32 = 40;

/// Every method that gets too many or too few arguments scores below this.
pub const WRONG_COUNT: i32 = -1000;

pub struct Code<'a> {
    pub ws: &'a Workspace,
    pub file: &'a SourceFile,
    pub src: &'a str,
    pub tree: &'a Tree,
    depth: Cell<u32>,
    /// Results by syntax node, as the same call is looked at many times.
    meanings: RefCell<HashMap<usize, Option<Meaning>>>,
    calls: RefCell<HashMap<usize, Option<Call>>>,
    /// Names of classes declared inside methods, for `names`.
    pub(crate) local_classes: OnceCell<HashSet<String>>,
    members: OnceCell<Vec<Member<'a>>>,
    /// Asked from time to time whether the result is still wanted.
    stop: Option<&'a dyn Fn() -> bool>,
    stopped: Cell<bool>,
    steps: Cell<u32>,
}

/// A method, field or class in the body of a class.
struct Member<'a> {
    node: Node<'a>,
    body: Node<'a>,
    /// The member around this one.
    outer: Option<u32>,
}

fn add_members<'a>(body: Node<'a>, outer: Option<u32>, out: &mut Vec<Member<'a>>) {
    for node in body.children(&mut body.walk()) {
        if node.kind() == "enum_body_declarations" {
            // Its members are children of this node, so it counts as a body.
            let own = out.len() as u32;
            out.push(Member { node, body, outer });
            add_members(node, Some(own), out);
            continue;
        }
        let own = out.len() as u32;
        out.push(Member { node, body, outer });
        if let Some(inner) = node.child_by_field_name("body").filter(|_| is_class(node)) {
            add_members(inner, Some(own), out);
        }
    }
}

/// What an expression or name stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Meaning {
    Value(Type),
    /// The class itself, as in `Math.max`. Holds the internal name.
    Class(String),
    /// With slashes.
    Package(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    /// None if the type could not be worked out.
    pub ty: Option<Type>,
    /// Byte offset of the declaration.
    pub at: usize,
}

struct Locals<'n> {
    /// Only look for this name.
    wanted: Option<&'n str>,
    found: Vec<Local>,
}

#[derive(Clone)]
pub struct Call {
    pub owner: Rc<ClassInfo>,
    pub method: Method,
    vars: HashMap<String, Type>,
}

fn string() -> Type {
    Type::class("java/lang/String")
}

pub(crate) fn boxed(ty: &Type) -> Type {
    let Type::Primitive(name) = ty else { return ty.clone() };
    Type::class(match *name {
        "int" => "java/lang/Integer",
        "long" => "java/lang/Long",
        "double" => "java/lang/Double",
        "float" => "java/lang/Float",
        "boolean" => "java/lang/Boolean",
        "char" => "java/lang/Character",
        "byte" => "java/lang/Byte",
        "short" => "java/lang/Short",
        _ => "java/lang/Void",
    })
}

pub(crate) fn unboxed(ty: &Type) -> Type {
    let Type::Class { name, .. } = ty else { return ty.clone() };
    Type::Primitive(match name.as_str() {
        "java/lang/Integer" => "int",
        "java/lang/Long" => "long",
        "java/lang/Double" => "double",
        "java/lang/Float" => "float",
        "java/lang/Boolean" => "boolean",
        "java/lang/Character" => "char",
        "java/lang/Byte" => "byte",
        "java/lang/Short" => "short",
        _ => return ty.clone(),
    })
}

/// The type a lambda parameter gets for `? super T` and `? extends T`.
pub(crate) fn without_wildcard(ty: Type) -> Type {
    match ty {
        Type::Wildcard(Bound::Extends(t) | Bound::Super(t)) => *t,
        Type::Wildcard(Bound::Any) => Type::object(),
        other => other,
    }
}

fn is_function(node: Node) -> bool {
    matches!(node.kind(), "lambda_expression" | "method_reference")
}

impl<'a> Code<'a> {
    pub fn new(ws: &'a Workspace, file: &'a SourceFile, src: &'a str, tree: &'a Tree) -> Self {
        Self { ws, file, src, tree, depth: Cell::new(0), meanings: RefCell::default(), calls: RefCell::default(), local_classes: OnceCell::new(), members: OnceCell::new(), stop: None, stopped: Cell::new(false), steps: Cell::new(0) }
    }

    /// Lets long checks end early. What they found is not complete then.
    pub fn stop_when(mut self, stop: &'a dyn Fn() -> bool) -> Self {
        self.stop = Some(stop);
        self
    }

    pub fn is_stopped(&self) -> bool {
        const EVERY: u32 = 32;
        let steps = self.steps.get();
        self.steps.set(steps.wrapping_add(1));
        if steps % EVERY == 0 && !self.stopped.get() {
            self.stopped.set(self.stop.is_some_and(|stop| stop()));
        }
        self.stopped.get()
    }

    /// The closest member of a class around a position. With thousands of
    /// members, looking from the top every time would take far too long.
    fn member_at(&self, start: usize, end: usize) -> Option<&Member<'a>> {
        let members = self.members.get_or_init(|| {
            let mut out = Vec::new();
            let root = self.tree.root_node();
            for class in root.children(&mut root.walk()) {
                if let Some(body) = class.child_by_field_name("body").filter(|_| is_class(class)) {
                    add_members(body, None, &mut out);
                }
            }
            out
        });
        let last = members.partition_point(|m| m.node.start_byte() <= start).checked_sub(1)?;
        let mut member = &members[last];
        while member.node.end_byte() < end {
            member = &members[member.outer? as usize];
        }
        Some(member)
    }

    /// The same as `node.parent()`, only faster in large files.
    pub fn parent<'n>(&self, node: Node<'n>) -> Option<Node<'n>>
    where
        'a: 'n,
    {
        let (start, end) = (node.start_byte(), node.end_byte());
        // Nodes without any text can belong to either side.
        if start == end {
            return node.parent();
        }
        let Some(member) = self.member_at(start, end) else { return node.parent() };
        if member.node == node {
            return Some(member.body);
        }
        let mut current: Node<'n> = member.node;
        loop {
            match current.child_with_descendant(node) {
                Some(child) if child == node => return Some(current),
                Some(child) => current = child,
                None => return node.parent(),
            }
        }
    }

    fn text(&self, node: Node) -> &'a str {
        text(node, self.src)
    }

    /// The smallest named node that touches `at`.
    pub fn node_at(&self, at: usize) -> Option<Node<'a>> {
        let root = self.tree.root_node();
        // One more on both sides, as names touch what is beside them.
        let near = self.member_at(at.saturating_sub(1), at + 1).map_or(root, |m| m.node);
        let root = if near.start_byte() < at { near } else { root };
        let node = root.named_descendant_for_byte_range(at, at)?;
        if node.kind().ends_with("identifier") || at == 0 {
            return Some(node);
        }
        // Just behind a word still counts as touching it.
        let before = root.named_descendant_for_byte_range(at - 1, at)?;
        Some(if before.kind().ends_with("identifier") { before } else { node })
    }

    /// Internal name of the innermost declared class around a node.
    pub fn class_around(&self, node: Node) -> Option<String> {
        let mut names = Vec::new();
        let mut current = Some(node);
        while let Some(n) = current {
            if is_class(n) {
                names.extend(n.child_by_field_name("name").map(|n| self.text(n)));
            }
            current = self.parent(n);
        }
        names.reverse();
        let prefix = match self.file.package.as_str() {
            "" => String::new(),
            p => format!("{p}/"),
        };
        // Classes declared inside methods are unknown, so use what is around.
        (1..=names.len())
            .rev()
            .map(|n| format!("{prefix}{}", names[..n].join("$")))
            .find(|name| self.file.classes.iter().any(|c| c.name == *name))
    }

    /// The types whose members can be used without a qualifier, innermost
    /// first. Includes anonymous classes.
    pub fn types_around(&self, node: Node) -> Vec<Type> {
        let mut out = Vec::new();
        let mut current = Some(node);
        while let Some(n) = current {
            let parent = self.parent(n);
            if n.kind() == "class_body" {
                if let Some(p) = parent.filter(|p| p.kind() == "object_creation_expression") {
                    out.extend(p.child_by_field_name("type").and_then(|t| self.type_of_node(t)));
                }
            } else if is_class(n) {
                out.extend(self.class_around(n).map(|name| self.own_type(&name)));
            }
            current = parent;
        }
        out
    }

    fn own_type(&self, class: &str) -> Type {
        let params = self.ws.class(class).map_or_else(Vec::new, |c| c.type_params.clone());
        Type::Class {
            name: class.to_owned(),
            args: params.into_iter().map(|p| Type::Var(p.name)).collect(),
        }
    }

    /// Type parameters that are in reach, with their bounds.
    fn vars_around(&self, node: Node) -> HashMap<String, Type> {
        let class = self.class_around(node);
        let scope = Scope { file: self.file, class: class.as_deref() };
        let mut vars: HashMap<String, Type> = self
            .ws
            .type_vars(scope)
            .into_iter()
            .map(|name| (name, Type::object()))
            .collect();
        let mut around = class.as_deref();
        while let Some(name) = around {
            for p in self.ws.class(name).iter().flat_map(|c| &c.type_params) {
                vars.insert(p.name.clone(), p.bound.clone());
            }
            around = name.rsplit_once('$').map(|(outer, _)| outer);
        }
        let mut current = Some(node);
        while let Some(n) = current {
            // Only methods, as the body of a class can have thousands of children.
            let of_method = (n.kind() == "method_declaration").then(|| children(n)).unwrap_or_default();
            if let Some(list) = of_method.into_iter().find(|c| c.kind() == "type_parameters") {
                for p in children(list) {
                    let parts = children(p);
                    let Some(name) = parts.iter().find(|c| c.kind().ends_with("identifier")) else {
                        continue;
                    };
                    let bound = parts
                        .iter()
                        .find(|c| c.kind() == "type_bound")
                        .and_then(|b| read_type(children(*b).into_iter().next()?, self.src))
                        .map_or_else(Type::object, |t| self.ws.resolve_type(&t, scope, &[]));
                    vars.insert(self.text(*name).to_owned(), bound);
                }
            }
            current = self.parent(n);
        }
        vars
    }

    pub(crate) fn type_of_node(&self, node: Node) -> Option<Type> {
        let class = self.class_around(node);
        let scope = Scope { file: self.file, class: class.as_deref() };
        let vars: Vec<String> = self.vars_around(node).into_keys().collect();
        Some(self.ws.resolve_type(&read_type(node, self.src)?, scope, &vars))
    }

    /// Variables that can be used at `at`, innermost first.
    pub fn locals(&self, at: usize) -> Vec<Local> {
        self.find_locals(at, None)
    }

    /// The variable called `name` at `at`. Much cheaper than `locals`, as the
    /// types of all other variables stay unknown.
    pub fn local(&self, at: usize, name: &str) -> Option<Local> {
        self.find_locals(at, Some(name)).into_iter().next()
    }

    fn find_locals(&self, at: usize, wanted: Option<&str>) -> Vec<Local> {
        let Some(mut node) = self.node_at(at) else { return Vec::new() };
        let mut out = Locals { wanted, found: Vec::new() };
        loop {
            if wanted.is_some() && !out.found.is_empty() {
                return out.found;
            }
            match node.kind() {
                "method_declaration" | "constructor_declaration" => self.add_params(node, &mut out),
                "compact_constructor_declaration" => {
                    if let Some(record) = self.parent(node).and_then(|b| self.parent(b)) {
                        self.add_params(record, &mut out);
                    }
                }
                "lambda_expression" => self.add_lambda_params(node, &mut out),
                "enhanced_for_statement" => {
                    if let (Some(name), Some(ty)) =
                        (node.child_by_field_name("name"), node.child_by_field_name("type"))
                    {
                        if at >= name.start_byte() {
                            let ty = || if self.text(ty) == "var" {
                                node.child_by_field_name("value")
                                    .and_then(|v| self.value(v))
                                    .and_then(|t| self.element(&t))
                            } else {
                                self.type_of_node(ty)
                            };
                            self.push(name, ty, &mut out);
                        }
                    }
                }
                "for_statement" => {
                    for init in children(node) {
                        if init.kind() == "local_variable_declaration" {
                            self.add_declaration(init, at, &mut out);
                        }
                    }
                    self.add_patterns(node.child_by_field_name("condition"), at, &mut out);
                }
                "if_statement" | "while_statement" | "ternary_expression" => {
                    self.add_patterns(node.child_by_field_name("condition"), at, &mut out);
                }
                "binary_expression" => {
                    self.add_patterns(node.child_by_field_name("left"), at, &mut out);
                }
                "switch_rule" | "switch_block_statement_group" => {
                    for label in children(node).into_iter().filter(|c| c.kind() == "switch_label") {
                        self.add_patterns(Some(label), at, &mut out);
                    }
                }
                "catch_clause" => {
                    for p in children(node).into_iter().filter(|c| c.kind() == "catch_formal_parameter") {
                        let ty = || {
                            let types = children(p).into_iter().find(|c| c.kind() == "catch_type")?;
                            self.type_of_node(children(types).into_iter().next()?)
                        };
                        if let Some(name) = p.child_by_field_name("name") {
                            self.push(name, ty, &mut out);
                        }
                    }
                }
                "try_with_resources_statement" => {
                    let list = node.child_by_field_name("resources").map_or_else(Vec::new, children);
                    for r in list {
                        if let Some(name) = r.child_by_field_name("name").filter(|n| n.end_byte() <= at) {
                            let ty = || self.declared(r, r.child_by_field_name("value"));
                            self.push(name, ty, &mut out);
                        }
                    }
                }
                _ => {}
            }
            // Classes declare fields here, which are looked up in another way.
            let of_class = matches!(
                node.kind(),
                "class_body" | "interface_body" | "enum_body" | "enum_body_declarations" | "annotation_type_body"
            );
            let inside = if of_class { Vec::new() } else { children(node) };
            for s in inside.into_iter().rev().filter(|s| s.end_byte() <= at) {
                match s.kind() {
                    "local_variable_declaration" => self.add_declaration(s, at, &mut out),
                    // `if (!(o instanceof Player p)) return;` keeps p in reach.
                    "if_statement" => {
                        let condition = s.child_by_field_name("condition");
                        let leaves = s.child_by_field_name("consequence").is_some_and(|c| crate::flow::leaves(c, self.src));
                        let negated = condition.filter(|c| {
                            let text = self.text(*c);
                            text.starts_with("(!") || (leaves && text.contains("!("))
                        });
                        self.add_patterns(negated, at, &mut out);
                    }
                    _ => {}
                }
            }
            match self.parent(node) {
                // Variables of a surrounding method are visible in anonymous
                // classes, but nothing goes past the outermost class.
                Some(p) if p.kind() != "program" => node = p,
                _ => return out.found,
            }
            if node.kind() == "local_variable_declaration" {
                self.add_declaration(node, at, &mut out);
            }
        }
    }

    fn push(&self, name: Node, ty: impl FnOnce() -> Option<Type>, out: &mut Locals) {
        let text = self.text(name);
        let wanted = out.wanted.is_none_or(|w| w == text);
        if wanted && !out.found.iter().any(|l| l.name == text) {
            out.found.push(Local { name: text.to_owned(), ty: ty(), at: name.start_byte() });
        }
    }

    fn add_params(&self, node: Node, out: &mut Locals) {
        let list = node.child_by_field_name("parameters").map_or_else(Vec::new, children);
        for p in list {
            if p.kind() == "formal_parameter" {
                if let Some(name) = p.child_by_field_name("name") {
                    let ty = || {
                        let ty = self.type_of_node(p.child_by_field_name("type")?)?;
                        Some(with_dimensions(ty, p, self.src))
                    };
                    self.push(name, ty, out);
                }
            } else if p.kind() == "spread_parameter" {
                let parts = children(p);
                let ty = || parts.iter().find_map(|c| self.type_of_node(*c));
                let name = parts
                    .iter()
                    .find(|c| c.kind() == "variable_declarator")
                    .and_then(|d| d.child_by_field_name("name"));
                if let Some(name) = name {
                    self.push(name, || ty().map(|t| Type::Array(Box::new(t))), out);
                }
            }
        }
    }

    fn add_declaration(&self, node: Node, at: usize, out: &mut Locals) {
        for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
            if let Some(name) = d.child_by_field_name("name").filter(|n| n.end_byte() < at) {
                let value = d.child_by_field_name("value");
                // In `var x = x.`, x has no type yet.
                let inside = value.is_some_and(|v| v.byte_range().contains(&at));
                let is_var =
                    node.child_by_field_name("type").is_some_and(|t| self.text(t) == "var");
                let ty = || {
                    let ty = if inside && is_var { None } else { self.declared(node, value) };
                    Some(with_dimensions(ty?, d, self.src))
                };
                self.push(name, ty, out);
            }
        }
    }

    fn declared(&self, node: Node, value: Option<Node>) -> Option<Type> {
        let ty = node.child_by_field_name("type")?;
        if self.text(ty) == "var" { self.value(value?) } else { self.type_of_node(ty) }
    }

    fn add_patterns(&self, node: Option<Node>, at: usize, out: &mut Locals) {
        let Some(node) = node.filter(|n| n.start_byte() < at) else { return };
        let (ty, name) = match node.kind() {
            "instanceof_expression" => {
                (node.child_by_field_name("right"), node.child_by_field_name("name"))
            }
            "type_pattern" | "record_pattern_component" => {
                let parts = children(node);
                let name = parts.iter().rev().find(|c| c.kind() == "identifier").copied();
                (parts.iter().find(|c| Some(**c) != name && c.kind() != "modifiers").copied(), name)
            }
            _ => (None, None),
        };
        if let Some(name) = name.filter(|n| n.end_byte() <= at) {
            self.push(name, || self.type_of_node(ty?), out);
        }
        if node.kind() != "lambda_expression" {
            for child in children(node) {
                self.add_patterns(Some(child), at, out);
            }
        }
    }

    fn add_lambda_params(&self, lambda: Node, out: &mut Locals) {
        let Some(params) = lambda.child_by_field_name("parameters") else { return };
        if params.kind() == "formal_parameters" {
            return self.add_params(lambda, out);
        }
        let names = if params.kind() == "identifier" { vec![params] } else { children(params) };
        for (i, name) in names.into_iter().enumerate() {
            self.push(name, || self.lambda_param_types(lambda)?.into_iter().nth(i), out);
        }
    }

    fn lambda_param_types(&self, lambda: Node) -> Option<Vec<Type>> {
        let target = self.target_type(lambda)?;
        let params = self.functional_method(&target)?.params;
        Some(params.into_iter().map(|p| without_wildcard(p.ty)).collect())
    }

    /// The type an argument, a variable or a return value has to have.
    pub(crate) fn target_type(&self, node: Node) -> Option<Type> {
        let parent = self.parent(node)?;
        match parent.kind() {
            "argument_list" => {
                let call_node = self.parent(parent)?;
                let call = self.limited(|| self.call(call_node))?;
                let index = children(parent).iter().position(|a| *a == node)?;
                Some(param_type(&call.method, index)?.substitute(&call.vars))
            }
            "variable_declarator" => self.type_of_node(self.parent(parent)?.child_by_field_name("type")?),
            "parenthesized_expression" => self.target_type(parent),
            "assignment_expression" => self.value(parent.child_by_field_name("left")?),
            "cast_expression" => self.type_of_node(parent.child_by_field_name("type")?),
            "return_statement" => {
                let mut up = self.parent(parent)?;
                while up.kind() != "method_declaration" {
                    if up.kind() == "lambda_expression" {
                        return None;
                    }
                    up = self.parent(up)?;
                }
                self.type_of_node(up.child_by_field_name("type")?)
            }
            _ => None,
        }
    }

    /// The single abstract method of a functional interface.
    pub(crate) fn functional_method(&self, ty: &Type) -> Option<Method> {
        let Type::Class { name, .. } = ty else { return None };
        if self.ws.class(name)?.flags & INTERFACE == 0 {
            return None;
        }
        let object = self.ws.class("java/lang/Object");
        let from_object =
            |m: &Method| object.iter().flat_map(|o| &o.methods).any(|o| o.name == m.name);
        let members = self.ws.members(ty);
        let mut found = members.methods.iter().filter(|(c, m)| {
            // Interface methods in source have no abstract flag of their own.
            let has_body = c.at.is_some()
                && m.at.is_some_and(|at| self.source_method_has_body(&c.name, at));
            let is_abstract = m.flags & ABSTRACT != 0 || (c.at.is_some() && !has_body);
            c.flags & INTERFACE != 0 && is_abstract && !m.is_static() && !from_object(m)
        });
        let first = found.next()?.1.clone();
        found.next().is_none().then_some(first)
    }

    fn source_method_has_body(&self, class: &str, at: usize) -> bool {
        // Only this file's text is at hand. Elsewhere, assume no body.
        self.file.classes.iter().any(|c| c.name == class)
            && self
                .tree
                .root_node()
                .descendant_for_byte_range(at, at)
                .and_then(|n| self.parent(n))
                .is_some_and(|m| m.child_by_field_name("body").is_some())
    }

    fn limited<T>(&self, f: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.depth.get() >= MAX_DEPTH {
            return None;
        }
        self.depth.set(self.depth.get() + 1);
        let result = f();
        self.depth.set(self.depth.get() - 1);
        result
    }

    /// The type of an expression.
    pub fn value(&self, node: Node) -> Option<Type> {
        match self.meaning(node)? {
            Meaning::Value(ty) => Some(ty),
            _ => None,
        }
    }

    pub fn meaning(&self, node: Node) -> Option<Meaning> {
        if let Some(known) = self.meanings.borrow().get(&node.id()) {
            return known.clone();
        }
        let found = self.limited(|| self.meaning_inner(node));
        if found.is_some() || self.depth.get() < MAX_DEPTH / 2 {
            self.meanings.borrow_mut().insert(node.id(), found.clone());
        }
        found
    }

    fn meaning_inner(&self, node: Node) -> Option<Meaning> {
        let field = |name: &str| node.child_by_field_name(name);
        let value = |t: Type| Some(Meaning::Value(t));
        match node.kind() {
            "identifier" | "type_identifier" => self.name(node, self.text(node)),
            "field_access" => self.member(&self.meaning(field("object")?)?, self.text(field("field")?)),
            "scoped_identifier" | "scoped_type_identifier" => {
                let parts = children(node);
                self.member(&self.meaning(*parts.first()?)?, self.text(*parts.last()?))
            }
            "this" => value(self.types_around(node).into_iter().next()?),
            "super" => {
                let Type::Class { name, .. } = self.types_around(node).into_iter().next()? else {
                    return None;
                };
                value(self.ws.class(&name)?.supers.first()?.clone())
            }
            "parenthesized_expression" => self.meaning(children(node).into_iter().next()?),
            "string_literal" => value(string()),
            "character_literal" => value(Type::Primitive("char")),
            "true" | "false" | "instanceof_expression" => value(Type::Primitive("boolean")),
            kind if kind.ends_with("integer_literal") => {
                let long = self.text(node).ends_with(['l', 'L']);
                value(Type::Primitive(if long { "long" } else { "int" }))
            }
            kind if kind.ends_with("floating_point_literal") => {
                let float = self.text(node).ends_with(['f', 'F']);
                value(Type::Primitive(if float { "float" } else { "double" }))
            }
            "class_literal" => {
                let ty = self.type_of_node(children(node).into_iter().next()?)?;
                value(Type::Class { name: "java/lang/Class".into(), args: vec![boxed(&ty)] })
            }
            "cast_expression" => value(self.type_of_node(field("type")?)?),
            "object_creation_expression" => {
                let ty = self.type_of_node(field("type")?)?;
                // `new ArrayList<>()` takes its arguments from the variable.
                let diamond = self.text(field("type")?).ends_with("<>");
                let target = diamond.then(|| self.target_type(node)).flatten();
                value(match (ty, target) {
                    (Type::Class { name, .. }, Some(Type::Class { args, .. })) => Type::Class { name, args },
                    (ty, _) => ty,
                })
            }
            "array_creation_expression" => {
                let element = self.type_of_node(field("type")?)?;
                let count = children(node)
                    .iter()
                    .map(|c| match c.kind() {
                        "dimensions_expr" => 1,
                        "dimensions" => self.text(*c).matches('[').count(),
                        _ => 0,
                    })
                    .sum::<usize>();
                value((0..count).fold(element, |t, _| Type::Array(Box::new(t))))
            }
            "array_access" => match self.value(field("array")?)? {
                Type::Array(inner) => value(*inner),
                _ => None,
            },
            "assignment_expression" => self.meaning(field("left")?),
            "ternary_expression" => {
                let first = field("consequence").and_then(|n| self.value(n));
                value(first.or_else(|| self.value(field("alternative")?))?)
            }
            "update_expression" => self.meaning(children(node).into_iter().next()?),
            "unary_expression" => match self.text(field("operator")?) {
                "!" => value(Type::Primitive("boolean")),
                _ => self.meaning(field("operand")?),
            },
            "binary_expression" => value(self.binary(node)?),
            "method_invocation" => {
                let call = self.call(node)?;
                value(self.return_type(node, call)?)
            }
            _ => None,
        }
    }

    fn binary(&self, node: Node) -> Option<Type> {
        let operator = self.text(node.child_by_field_name("operator")?);
        if matches!(operator, "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||") {
            return Some(Type::Primitive("boolean"));
        }
        let side = |name: &str| self.value(node.child_by_field_name(name)?);
        let (left, right) = (side("left"), side("right"));
        if operator == "+" && [&left, &right].iter().any(|t| **t == Some(string())) {
            return Some(string());
        }
        let (left, right) = (unboxed(&left?), unboxed(&right?));
        if matches!(operator, "<<" | ">>" | ">>>") {
            return Some(left);
        }
        ["double", "float", "long", "boolean"]
            .into_iter()
            .map(Type::Primitive)
            .find(|t| left == *t || right == *t)
            .or(Some(Type::Primitive("int")))
    }

    fn name(&self, node: Node, name: &str) -> Option<Meaning> {
        if let Some(local) = self.local(node.start_byte(), name) {
            return local.ty.map(Meaning::Value);
        }
        let field = self.switch_constant(node, name).or_else(|| self.field_around(node, name));
        if let Some((_, f)) = field {
            return Some(Meaning::Value(f.ty));
        }
        let class = self.class_around(node);
        let scope = Scope { file: self.file, class: class.as_deref() };
        let found = self.ws.resolve_class(name, scope).map(Meaning::Class);
        found.or_else(|| Some(Meaning::Package(name.to_owned())))
    }

    /// `case RED` means a constant of the enum that is switched on.
    pub fn switch_constant(&self, node: Node, name: &str) -> Option<(Rc<ClassInfo>, Field)> {
        let label = self.parent(node).filter(|p| p.kind() == "switch_label")?;
        let mut switch = self.parent(label)?;
        while !matches!(switch.kind(), "switch_expression" | "switch_statement") {
            switch = self.parent(switch)?;
        }
        let ty = self.value(switch.child_by_field_name("condition")?)?;
        self.field_of(&ty, name).filter(|(_, f)| f.flags & ENUM != 0)
    }

    /// A field used without a qualifier: own, inherited or statically imported.
    pub fn field_around(&self, node: Node, name: &str) -> Option<(Rc<ClassInfo>, Field)> {
        let own = self
            .types_around(node)
            .iter()
            .find_map(|t| self.ws.members(t).fields.iter().find(|(_, f)| f.name == name).cloned());
        own.or_else(|| {
            self.static_imports(name).iter().find_map(|class| {
                let members = self.ws.members(&Type::class(class));
                let is_it = |f: &Field| f.name == name && f.flags & STATIC != 0;
                members.fields.iter().find(|(_, f)| is_it(f)).cloned()
            })
        })
    }

    /// Classes from which `name` may have been imported with `import static`.
    fn static_imports(&self, name: &str) -> Vec<String> {
        let imports = self.file.imports.iter().filter(|i| i.is_static);
        imports
            .filter_map(|i| {
                if i.wildcard {
                    return self.ws.qualified(&i.path);
                }
                let (class, member) = i.path.rsplit_once('.')?;
                (member == name).then(|| self.ws.qualified(class))?
            })
            .collect()
    }

    fn member(&self, of: &Meaning, name: &str) -> Option<Meaning> {
        match of {
            Meaning::Package(package) => {
                let full = format!("{package}/{name}");
                Some(if self.ws.has_class(&full) { Meaning::Class(full) } else { Meaning::Package(full) })
            }
            Meaning::Value(Type::Array(_)) => {
                (name == "length").then_some(Meaning::Value(Type::Primitive("int")))
            }
            Meaning::Value(ty) => self.field_of(ty, name).map(|(_, f)| Meaning::Value(f.ty)),
            Meaning::Class(class) => {
                if name == "this" {
                    return Some(Meaning::Value(self.own_type(class)));
                }
                if let Some((_, f)) = self.field_of(&Type::class(class), name) {
                    return Some(Meaning::Value(f.ty));
                }
                let scope = Scope { file: self.file, class: Some(class) };
                let nested = format!("{class}${name}");
                let found = if self.ws.has_class(&nested) {
                    Some(nested)
                } else {
                    self.ws.resolve_class(name, scope).filter(|c| c.contains('$'))
                };
                found.map(Meaning::Class)
            }
        }
    }

    pub fn field_of(&self, ty: &Type, name: &str) -> Option<(Rc<ClassInfo>, Field)> {
        let ty = self.with_bounds(ty, None);
        self.ws.members(&ty).fields.iter().find(|(_, f)| f.name == name).cloned()
    }

    /// Replaces a bare type parameter with its bound, so it has members.
    pub fn with_bounds(&self, ty: &Type, at: Option<Node>) -> Type {
        match ty.clone().readable() {
            Type::Var(name) => {
                let node = at.unwrap_or_else(|| self.tree.root_node());
                self.vars_around(node).remove(&name).unwrap_or_else(Type::object)
            }
            other => other,
        }
    }

    pub(crate) fn element(&self, ty: &Type) -> Option<Type> {
        if let Type::Array(inner) = ty {
            return Some((**inner).clone());
        }
        let iterable = self.ws.hierarchy(ty).into_iter().find(|(c, _)| c.name == "java/lang/Iterable")?;
        iterable.1.get(&iterable.0.type_params.first()?.name).cloned().map(Type::readable)
    }

    /// Finds the method or constructor that a call runs.
    pub fn call(&self, node: Node) -> Option<Call> {
        if let Some(known) = self.calls.borrow().get(&node.id()) {
            return known.clone();
        }
        let found = self.find_call(node);
        if found.is_some() || self.depth.get() < MAX_DEPTH / 2 {
            self.calls.borrow_mut().insert(node.id(), found.clone());
        }
        found
    }

    fn find_call(&self, node: Node) -> Option<Call> {
        let args = arguments(node);
        let types = self.argument_types(&args);
        let candidates = self.candidates(node)?;
        let best = candidates
            .into_iter()
            .enumerate()
            .max_by_key(|(i, (_, m))| (self.fit(m, &args, &types), std::cmp::Reverse(*i)));
        let (owner, method) = best?.1;
        let mut vars = HashMap::new();
        for (i, ty) in types.iter().enumerate() {
            if let (Some(param), Some(arg)) = (param_type(&method, i), ty) {
                let spread = matches!(arg, Type::Array(_)) && !matches!(param, Type::Array(_));
                let whole = method.params.get(i).map(|p| &p.ty).filter(|_| spread);
                self.unify(whole.unwrap_or(&param), arg, &method, &mut vars);
            }
        }
        Some(Call { owner, method, vars })
    }

    pub(crate) fn argument_types(&self, args: &[Node]) -> Vec<Option<Type>> {
        args.iter().map(|a| if is_function(*a) { None } else { self.value(*a) }).collect()
    }

    /// Every method or constructor a call could mean, judged by its name only.
    fn candidates(&self, node: Node) -> Option<Vec<(Rc<ClassInfo>, Method)>> {
        let constructors = |ty: &Type| -> Vec<_> {
            let members = self.ws.members(ty);
            members.methods.iter().filter(|(_, m)| m.name == "<init>").cloned().collect()
        };
        match node.kind() {
            "object_creation_expression" => {
                Some(constructors(&self.type_of_node(node.child_by_field_name("type")?)?))
            }
            "explicit_constructor_invocation" => {
                Some(constructors(&self.value(node.child_by_field_name("constructor")?)?))
            }
            "enum_constant" => Some(constructors(&Type::class(self.class_around(node)?))),
            "method_invocation" => {
                self.methods_named(node, self.text(node.child_by_field_name("name")?))
            }
            _ => None,
        }
    }

    /// The candidates for a call and how well each accepts the arguments.
    /// Below `WRONG_COUNT` the number of arguments doesn't fit.
    pub fn overloads(&self, node: Node) -> Vec<(i32, Rc<ClassInfo>, Method)> {
        let args = arguments(node);
        let types = self.argument_types(&args);
        let found = self.candidates(node).unwrap_or_default();
        found.into_iter().map(|(c, m)| (self.fit(&m, &args, &types), c, m)).collect()
    }

    fn methods_named(&self, node: Node, name: &str) -> Option<Vec<(Rc<ClassInfo>, Method)>> {
        let named = |ty: &Type| -> Vec<_> {
            let members = self.ws.members(ty);
            members.methods.iter().filter(|(_, m)| m.name == name).cloned().collect()
        };
        if let Some(object) = node.child_by_field_name("object") {
            return match self.meaning(object)? {
                Meaning::Value(Type::Array(_)) => Some(named(&Type::object())),
                Meaning::Value(ty) => Some(named(&self.with_bounds(&ty, Some(node)))),
                Meaning::Class(class) => Some(named(&Type::class(class))),
                Meaning::Package(_) => None,
            };
        }
        let around = self.types_around(node);
        let own = around.iter().map(named).find(|found| !found.is_empty());
        own.or_else(|| {
            let imports = self.static_imports(name);
            imports.iter().map(|c| named(&Type::class(c))).find(|found| !found.is_empty())
        })
    }

    /// How well a method accepts these arguments. Higher is better.
    pub(crate) fn fit(&self, m: &Method, args: &[Node], types: &[Option<Type>]) -> i32 {
        let varargs = m.flags & VARARGS != 0;
        let count_fits = m.params.len() == args.len()
            || (varargs && args.len() + 1 >= m.params.len());
        if !count_fits {
            // Arguments may still be missing while the call is being typed.
            return WRONG_COUNT - 1 - (m.params.len().abs_diff(args.len()) as i32);
        }
        let mut score = if varargs { -1 } else { 0 };
        for (i, arg) in args.iter().enumerate() {
            let Some(param) = param_type(m, i) else { continue };
            score += match (&types[i], is_function(*arg)) {
                (Some(ty), _) => self.accepts(&param, ty),
                (None, true) => {
                    let wanted = lambda_arity(*arg);
                    let found = self.functional_method(&param).map(|f| f.params.len());
                    match (wanted, found) {
                        (_, None) => -20,
                        (Some(w), Some(f)) if w != f => -20,
                        _ => 2,
                    }
                }
                (None, false) => 0,
            };
        }
        score
    }

    pub(crate) fn accepts(&self, param: &Type, arg: &Type) -> i32 {
        match (param, arg) {
            _ if param == arg => 5,
            (Type::Var(_), _) => 1,
            (Type::Primitive(p), Type::Primitive(a)) => {
                const ORDER: [&str; 6] = ["byte", "short", "int", "long", "float", "double"];
                let rank = |n: &str| ORDER.iter().position(|o| *o == n);
                match (rank(p), rank(if *a == "char" { "short" } else { a })) {
                    (Some(p), Some(a)) if p >= a => 4 - (p - a) as i32 / 2,
                    _ => -20,
                }
            }
            (Type::Primitive(_), _) => if unboxed(arg) == *param { 1 } else { -20 },
            (_, Type::Primitive(_)) => {
                if self.is_subclass(&boxed(arg), param) { 1 } else { -20 }
            }
            (Type::Array(p), Type::Array(a)) => self.accepts(p, a),
            (Type::Class { .. }, Type::Class { .. }) => {
                if self.is_subclass(arg, param) { 3 } else { -20 }
            }
            (Type::Class { name, .. }, _) if name == "java/lang/Object" => 1,
            _ => 0,
        }
    }

    fn is_subclass(&self, ty: &Type, of: &Type) -> bool {
        let Type::Class { name, .. } = of else { return false };
        name == "java/lang/Object" || self.ws.hierarchy(ty).iter().any(|(c, _)| c.name == *name)
    }

    /// Learns type parameters by comparing a parameter with its argument.
    fn unify(&self, param: &Type, arg: &Type, m: &Method, vars: &mut HashMap<String, Type>) {
        match (param, arg) {
            (Type::Var(name), _) => {
                if m.type_params.iter().any(|p| p.name == *name) && !vars.contains_key(name) {
                    vars.insert(name.clone(), boxed(arg));
                }
            }
            (Type::Wildcard(Bound::Extends(p) | Bound::Super(p)), _) => self.unify(p, arg, m, vars),
            (_, Type::Wildcard(Bound::Extends(a) | Bound::Super(a))) => self.unify(param, a, m, vars),
            (Type::Array(p), Type::Array(a)) => self.unify(p, a, m, vars),
            (Type::Class { name, args }, Type::Class { .. }) if !args.is_empty() => {
                let all = self.ws.hierarchy(arg);
                let Some((class, known)) = all.iter().find(|(c, _)| c.name == *name) else { return };
                for (p, tp) in args.iter().zip(&class.type_params) {
                    if let Some(a) = known.get(&tp.name) {
                        self.unify(p, a, m, vars);
                    }
                }
            }
            _ => {}
        }
    }

    fn return_type(&self, node: Node, mut call: Call) -> Option<Type> {
        let args = node.child_by_field_name("arguments").map_or_else(Vec::new, children);
        for (i, arg) in args.into_iter().enumerate().filter(|(_, a)| is_function(*a)) {
            let Some(param) = param_type(&call.method, i) else { continue };
            let Some(function) = self.functional_method(&param) else { continue };
            if let Some(result) = self.function_result(arg, &function, &call.vars) {
                self.unify(&function.ret, &result, &call.method, &mut call.vars);
            }
        }
        for p in &call.method.type_params {
            if !call.vars.contains_key(&p.name) {
                let bound = match &p.bound {
                    Type::Class { name, .. } => Type::class(name.clone()),
                    _ => Type::object(),
                };
                call.vars.insert(p.name.clone(), bound);
            }
        }
        Some(call.method.ret.substitute(&call.vars).readable())
    }

    /// What a lambda or method reference returns.
    fn function_result(&self, node: Node, function: &Method, vars: &HashMap<String, Type>) -> Option<Type> {
        if node.kind() == "lambda_expression" {
            let body = node.child_by_field_name("body")?;
            return if body.kind() == "block" {
                self.value(find_return(body)?)
            } else {
                self.value(body)
            };
        }
        let parts = children(node);
        let of = self.meaning(*parts.first()?)?;
        if node.child(node.child_count() as u32 - 1)?.kind() == "new" {
            return match of {
                Meaning::Class(name) => Some(Type::class(name)),
                _ => None,
            };
        }
        let name = self.text(*parts.last()?);
        let owner = match of {
            Meaning::Value(ty) => ty,
            Meaning::Class(class) => {
                // `Map.Entry::getKey` keeps the arguments of the stream.
                let first = function.params.first().map(|p| without_wildcard(p.ty.substitute(vars)));
                first
                    .filter(|t| matches!(t, Type::Class { name, .. } if *name == class))
                    .unwrap_or_else(|| Type::class(class))
            }
            Meaning::Package(_) => return None,
        };
        let members = self.ws.members(&owner);
        members.methods.iter().find(|(_, m)| m.name == name).map(|(_, m)| m.ret.clone())
    }
}

pub(crate) fn is_class(node: Node) -> bool {
    matches!(
        node.kind(),
        "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration"
    )
}

/// The arguments of a call, without comments between them.
pub(crate) fn arguments(node: Node) -> Vec<Node> {
    let all = node.child_by_field_name("arguments").map_or_else(Vec::new, children);
    all.into_iter().filter(|a| !a.kind().ends_with("comment")).collect()
}

/// Type of the parameter that argument `index` goes to.
pub(crate) fn param_type(m: &Method, index: usize) -> Option<Type> {
    let last = m.params.len().checked_sub(1)?;
    match &m.params[index.min(last)].ty {
        Type::Array(inner) if m.flags & VARARGS != 0 && index >= last => Some((**inner).clone()),
        ty => (index <= last).then(|| ty.clone()),
    }
}

fn lambda_arity(node: Node) -> Option<usize> {
    let params = node.child_by_field_name("parameters")?;
    Some(if params.kind() == "identifier" { 1 } else { children(params).len() })
}

fn find_return(node: Node) -> Option<Node> {
    if node.kind() == "return_statement" {
        return children(node).into_iter().next();
    }
    if node.kind() == "lambda_expression" || node.kind() == "class_body" {
        return None;
    }
    source::children(node).into_iter().find_map(find_return)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{syntax::JavaParser, workspace::tests::project};

    /// The few library classes the tests need, written from scratch.
    pub(crate) const LIBRARY: &[(&str, &str)] = &[
        ("lang1", "package java.lang; public class Object { public String toString() { } }"),
        ("lang2", "package java.lang; public class String { public int length() {} public String trim() {} public static String valueOf(int i) {} public static String valueOf(char c) {} private void secret() {} }"),
        ("lang3", "package java.lang; public class Integer {}"),
        ("lang4", "package java.lang; public interface Iterable<T> { void forEach(java.util.function.Consumer<? super T> action); }"),
        ("lang5", "package java.lang; public @interface Override {}"),
        ("util1", "package java.util; public interface List<E> extends Iterable<E> { E get(int index); int size(); java.util.stream.Stream<E> stream(); static <T> List<T> of(T... items); }"),
        ("util2", "package java.util; public class ArrayList<E> implements List<E> { public ArrayList() {} }"),
        ("util3", "package java.util; public interface Map<K, V> { V get(K key); java.util.List<Map.Entry<K, V>> entries(); interface Entry<K, V> { K getKey(); V getValue(); } }"),
        ("fn1", "package java.util.function; public interface Consumer<T> { void accept(T t); }"),
        ("fn2", "package java.util.function; public interface Function<T, R> { R apply(T t); }"),
        ("st", "package java.util.stream; public interface Stream<T> { <R> Stream<R> map(java.util.function.Function<? super T, ? extends R> mapper); java.util.List<T> toList(); void forEach(java.util.function.Consumer<? super T> action); }"),
    ];

    /// Type of the variable `it` at the `|` mark, where `it` is `expr`.
    fn type_in(class: &str) -> String {
        let at = class.find('|').unwrap();
        let src = class.replacen('|', "", 1);
        let mut files = LIBRARY.to_vec();
        files.push(("T.java", &src));
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&src));
        let file = ws.file(std::path::Path::new("T.java")).unwrap();
        let code = Code::new(&ws, file, &src, &tree);
        let local = code.locals(at).into_iter().find(|l| l.name == "it").expect("it is in reach");
        local.ty.map_or_else(|| "?".into(), |t| t.to_string())
    }

    fn expr(setup: &str, expr: &str) -> String {
        type_in(&format!(
            "import java.util.*; import static java.lang.String.valueOf; class T<X extends String> {{ List<String> names; Map<String, List<Integer>> map; X x; void f(String... args) {{ {setup} var it = {expr}; |; }} }}"
        ))
    }

    /// The index has to say the same as the parser itself.
    #[test]
    fn parents_are_found_quickly_and_correctly() {
        let src = "package a; import b.C; @X class A<T> { int x = 1, y; void f(int a) { Runnable r = new Runnable() { int q; public void run() { g(x -> { return y; }); } }; } class In { class Deep { int z; } void h() {} } enum E { ONE(1) { int k; }, TWO; int n; E() {} } record R(int a) { R { } } ; } interface I { int m(); } class Broken { void ( }";
        let ws = Workspace::default();
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        let file = SourceFile::read(&tree, src);
        let code = Code::new(&ws, &file, src, &tree);
        let mut stack = vec![tree.root_node()];
        let mut count = 0;
        while let Some(node) = stack.pop() {
            stack.extend(node.children(&mut node.walk()));
            assert_eq!(code.parent(node), node.parent(), "{node:?} at {}", node.start_byte());
            count += 1;
        }
        assert!(count > 150);
        for at in 0..src.len() {
            let root = tree.root_node();
            let node = root.named_descendant_for_byte_range(at, at).unwrap();
            let before = root.named_descendant_for_byte_range(at.saturating_sub(1), at).unwrap();
            let word = |n: &Node| n.kind().ends_with("identifier");
            let wanted = if !word(&node) && at > 0 && word(&before) { before } else { node };
            if word(&wanted) {
                assert_eq!(code.node_at(at), Some(wanted), "at {at}");
            }
        }
    }

    #[test]
    fn simple_expressions() {
        assert_eq!(expr("", "1 + 2L"), "long");
        assert_eq!(expr("", "\"a\" + 1"), "String");
        assert_eq!(expr("", "1 < 2"), "boolean");
        assert_eq!(expr("", "args"), "String[]");
        assert_eq!(expr("", "args[0].length()"), "int");
        assert_eq!(expr("", "args.length"), "int");
        assert_eq!(expr("", "new int[3][]"), "int[][]");
        assert_eq!(expr("", "(String) null"), "String");
        assert_eq!(expr("", "valueOf('c').trim()"), "String");
        assert_eq!(expr("", "this.names"), "List<String>");
        assert_eq!(expr("", "x.length()"), "int");
        assert_eq!(expr("", "missing.foo()"), "?");
    }

    #[test]
    fn generics_flow_through_calls() {
        assert_eq!(expr("", "names.get(0)"), "String");
        assert_eq!(expr("", "map.get(\"a\").get(1)"), "Integer");
        assert_eq!(expr("", "map.entries().get(0).getValue()"), "List<Integer>");
        assert_eq!(expr("", "List.of(1, 2)"), "List<Integer>");
        assert_eq!(expr("List<String> l = new ArrayList<>();", "l.get(0)"), "String");
    }

    #[test]
    fn lambdas_and_method_references() {
        assert_eq!(expr("", "names.stream().map(n -> n.length()).toList()"), "List<Integer>");
        assert_eq!(expr("", "names.stream().map(String::length).toList()"), "List<Integer>");
        assert_eq!(
            expr("", "map.entries().stream().map(Map.Entry::getValue).toList().get(0)"),
            "List<Integer>"
        );
        let src = "import java.util.*; class T { void f(Map<String, Integer> m) { m.entries().forEach(it -> { |; }); } }";
        assert_eq!(type_in(src), "Entry<String, Integer>");
    }

    #[test]
    fn variables_from_loops_patterns_and_catches() {
        let in_method = |body: &str| {
            type_in(&format!("import java.util.*; class T {{ void f(Object o, List<String> l) {{ {body} }} }}"))
        };
        assert_eq!(in_method("for (var it : l) { |; }"), "String");
        assert_eq!(in_method("for (int it = 0; it < 3; it++) { |; }"), "int");
        assert_eq!(in_method("if (o instanceof String it) { |; }"), "String");
        assert_eq!(in_method("if (!(o instanceof String it)) return; |;"), "String");
        assert_eq!(in_method("if (o instanceof String it && |true) {}"), "String");
        assert_eq!(in_method("try { } catch (Error it) { |; }"), "Error");
    }

    #[test]
    fn inner_variable_hides_outer_field() {
        assert_eq!(type_in("class T { int it; void f(String it) { |; } }"), "String");
    }
}

//! Finds what a name means at a place.

use tree_sitter::Node;

use super::{types::Candidate, Attr, Frame, Meaning, Use, Var};
use crate::{
    checks::Rule,
    classfile::{FINAL, PRIVATE, STATIC},
    source::{children, read_type, text, with_dimensions},
    types::{simple_name, Bound, Type},
    workspace::Scope,
};

/// A variable or field that was found by its name.
enum Named {
    Local(usize, Option<&'static str>),
    Field { class: String, ty: Type, flags: u16, blocked: bool },
}

impl<'a> Attr<'_, 'a> {
    fn scope(&self) -> Scope<'_> {
        Scope { file: self.code.file, class: None }
    }

    /// The type that a simple name means.
    pub(super) fn type_named(&self, name: &str) -> Option<Type> {
        for frame in self.frames.iter().rev() {
            let found = match frame {
                Frame::TypeVars(all) => all.iter().any(|p| p.name == name).then(|| Type::Var(name.to_owned())),
                Frame::Block { classes, .. } => classes.iter().rev().find(|(n, _)| n == name).map(|(_, full)| Type::class(full.clone())),
                Frame::Class { name: class } => {
                    if simple_name(class) == name && !is_anonymous(class) {
                        Some(Type::class(class.clone()))
                    } else {
                        self.nested(class, name).map(Type::class)
                    }
                }
                _ => None,
            };
            if found.is_some() {
                return found;
            }
        }
        let own = if self.code.file.package.is_empty() { name.to_owned() } else { format!("{}/{name}", self.code.file.package) };
        if self.code.file.classes.iter().any(|c| c.name == own) {
            return Some(Type::class(own));
        }
        self.code.ws.resolve_class(name, self.scope()).map(Type::class)
    }

    /// The same for names with dots.
    pub(super) fn type_by_path(&self, path: &str) -> Option<Type> {
        let (first, rest) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
        let Some(rest) = rest else { return self.type_named(first) };
        match self.type_named(first) {
            Some(Type::Class { name, .. }) => rest.split('.').try_fold(name, |c, n| self.nested(&c, n)).map(Type::class),
            Some(_) => None,
            None => self.code.ws.qualified(path).map(Type::class),
        }
    }

    /// Turns names as they are written into types.
    pub(super) fn resolved(&self, ty: &Type) -> Type {
        match ty {
            Type::Class { name, args } if !name.contains('/') && !self.local_classes.contains_key(name) => match self.type_by_path(name) {
                Some(Type::Class { name, .. }) => Type::Class { name, args: args.iter().map(|a| self.resolved(a)).collect() },
                Some(other) => other,
                None => Type::Unknown,
            },
            Type::Class { name, args } => Type::Class { name: name.clone(), args: args.iter().map(|a| self.resolved(a)).collect() },
            Type::Array(t) => Type::Array(Box::new(self.resolved(t))),
            Type::Wildcard(Bound::Extends(t)) => Type::Wildcard(Bound::Extends(Box::new(self.resolved(t)))),
            Type::Wildcard(Bound::Super(t)) => Type::Wildcard(Bound::Super(Box::new(self.resolved(t)))),
            other => other.clone(),
        }
    }

    /// The type that is written at a node.
    pub(super) fn ty(&mut self, node: Node<'a>) -> Type {
        let Some(read) = read_type(node, self.code.src) else { return Type::Unknown };
        let found = self.resolved(&read);
        if self.quiet == 0 {
            self.type_arguments_fit(node);
            self.hidden_class(node, &found);
        }
        found
    }

    fn hidden_class(&mut self, node: Node<'a>, ty: &Type) {
        let Type::Class { name, .. } = ty else { return };
        if !name.contains('$') || name.contains('@') {
            return;
        }
        let Some(class) = self.class(name).filter(|c| c.flags & PRIVATE != 0 && !self.accessible(name, PRIVATE)) else { return };
        let simple = simple_name(&class.name).to_owned();
        self.error(node, format!("'{simple}' is private"), format!("Only the class around `{simple}` can use it."));
    }

    /// `Map<String>` and `List<int>`.
    fn type_arguments_fit(&mut self, node: Node<'a>) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if n.kind() != "generic_type" {
                stack.extend(children(n).into_iter().filter(|c| c.kind().ends_with("type") || matches!(c.kind(), "type_arguments" | "wildcard" | "annotated_type")));
                continue;
            }
            let parts = children(n);
            let Some(list) = parts.iter().find(|c| c.kind() == "type_arguments").copied() else { continue };
            let args: Vec<Node> = children(list).into_iter().filter(|c| !c.kind().ends_with("comment")).collect();
            stack.extend(args.iter().copied());
            if let Some(p) = args.iter().find(|a| matches!(a.kind(), "integral_type" | "floating_point_type" | "boolean_type")) {
                let name = text(*p, self.code.src).to_owned();
                let wrapper = crate::infer::boxed(&Type::Primitive(match name.as_str() {
                    "int" => "int",
                    "long" => "long",
                    "double" => "double",
                    "float" => "float",
                    "boolean" => "boolean",
                    "char" => "char",
                    "byte" => "byte",
                    _ => "short",
                }));
                self.error(*p, format!("{name} can't be used in < >"), format!("Only classes can stand here. The class for `{name}` is `{wrapper}`."));
                self.fix(crate::checks::Fix { title: format!("Change to {wrapper}"), range: p.byte_range(), text: wrapper.to_string() });
                continue;
            }
            let Some(Type::Class { name, args: types }) = read_type(n, self.code.src).map(|t| self.resolved(&t)) else { continue };
            let Some(class) = self.class(&name) else { continue };
            if args.is_empty() || types.len() != args.len() {
                continue;
            }
            let simple = simple_name(&name).to_owned();
            if class.type_params.len() != args.len() {
                let wanted = class.type_params.len();
                let params: Vec<&str> = class.type_params.iter().map(|p| p.name.as_str()).collect();
                let (message, details) = match wanted {
                    0 => (format!("'{simple}' takes no types in < >"), format!("`{simple}` is not generic.")),
                    _ => (format!("'{simple}' needs {}, not {}", super::count(wanted, "type"), args.len()), format!("It is declared as `{simple}<{}>`.", params.join(", "))),
                };
                self.error(list, message, details);
                continue;
            }
            let whole = self.capture(&Type::Class { name: name.clone(), args: types.clone() });
            let Type::Class { args: seen, .. } = &whole else { continue };
            let vars = class.type_params.iter().map(|p| p.name.clone()).zip(seen.iter().cloned()).collect();
            for ((a, t), p) in args.iter().zip(&types).zip(&class.type_params) {
                let bounds: Vec<Type> = std::iter::once(&p.bound).chain(&p.also).map(|b| b.substitute(&vars)).collect();
                let fits = |s: &Self, b: &Type| match t {
                    Type::Unknown | Type::Wildcard(Bound::Any) | Type::Wildcard(Bound::Super(_)) => true,
                    Type::Wildcard(Bound::Extends(t)) => s.castable(t, b),
                    other => s.is_sub(other, b),
                };
                if let Some(b) = bounds.iter().find(|b| **b != Type::object() && !fits(self, b)) {
                    let (given, bound) = (self.shown(t), self.shown(b));
                    let details = format!("`{simple}` is declared with `{} extends {}`, so only `{bound}` and what extends it can stand here.", p.name, self.shown(&p.bound));
                    self.error(*a, format!("{given} is not a {bound}"), details);
                    break;
                }
            }
        }
    }

    pub(super) fn parameter_type(&mut self, p: Node<'a>) -> Type {
        let src = self.code.src;
        if p.kind() == "spread_parameter" {
            let ty = children(p).into_iter().find(|c| !matches!(c.kind(), "modifiers" | "variable_declarator") && !c.kind().ends_with("annotation"));
            return ty.map_or(Type::Unknown, |t| Type::Array(Box::new(self.ty(t))));
        }
        let Some(ty) = p.child_by_field_name("type") else { return Type::Unknown };
        if text(ty, src) == "var" {
            return Type::Unknown;
        }
        with_dimensions(self.ty(ty), p, src)
    }

    // ---- Variables ----

    fn add_var(&mut self, var: Var) -> usize {
        self.vars.push(var);
        self.vars.len() - 1
    }

    /// Adds a variable to the block around.
    pub(super) fn declare(&mut self, name: Node<'a>, ty: Type, is_final: bool, has_value: bool, value: Option<Node<'a>>) -> usize {
        let word = text(name, self.code.src).to_owned();
        self.taken(name, &word);
        let simple = matches!(&ty, Type::Primitive(_)) || ty == Type::class("java/lang/String");
        let constant = value.filter(|_| is_final && simple).and_then(|v| self.constant(v));
        let id = self.add_var(Var { name: word, ty, at: name.start_byte(), is_final, has_value, constant });
        self.bring_in(vec![id]);
        id
    }

    pub(super) fn declare_parameter(&mut self, name: Node<'a>, ty: Type) {
        let modifiers = self.code.parent(name).and_then(|p| children(p).into_iter().find(|c| c.kind() == "modifiers"));
        let is_final = modifiers.is_some_and(|m| text(m, self.code.src).split_whitespace().any(|w| w == "final"));
        if text(name, self.code.src) != "_" {
            self.declare(name, ty, is_final, true, None);
        }
    }

    /// A variable of a pattern. It can only be used where the pattern fits.
    pub(super) fn make_binding(&mut self, name: Node<'a>, ty: Type) -> Option<usize> {
        let word = text(name, self.code.src).to_owned();
        if word == "_" {
            return None;
        }
        self.taken(name, &word);
        Some(self.add_var(Var { name: word, ty, at: name.start_byte(), is_final: false, has_value: true, constant: None }))
    }

    /// Two variables of a method can't have the same name.
    fn taken(&mut self, name: Node<'a>, word: &str) {
        let mut found = None;
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Block { vars, .. } => found = vars.iter().rev().find(|v| self.vars[**v].name == word).copied(),
                Frame::Class { .. } => break,
                _ => {}
            }
            if found.is_some() {
                break;
            }
        }
        let Some(old) = found.filter(|_| word != "_") else { return };
        let at = self.vars[old].at;
        let details = format!("This method already has a variable called `{word}` that can still be used here. Give one of them another name, or leave the type out to change the first one.");
        let problem = self.report(Rule::Flow, name.byte_range(), crate::checks::Severity::Error, format!("'{word}' exists already"), details);
        problem.related = Some(crate::checks::Related { range: at..at + word.len(), note: "the first one".into() });
    }

    pub(super) fn reachable_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Block { vars, .. } => out.extend(vars.iter().map(|v| self.vars[*v].name.clone())),
                Frame::Class { name } => {
                    for s in &self.supers(&Type::class(name.clone())).all {
                        out.extend(s.class.fields.iter().map(|f| f.name.clone()));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Finds a name, and whether everything it could be in was looked at.
    fn find(&self, word: &str) -> (Option<Named>, bool) {
        let (mut blocked, mut captured, mut complete) = (false, None, true);
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Block { vars, .. } => {
                    if let Some(v) = vars.iter().rev().find(|v| self.vars[**v].name == word) {
                        return (Some(Named::Local(*v, captured)), true);
                    }
                }
                Frame::Lambda => captured = captured.or(Some("lambda")),
                Frame::Static => blocked = true,
                Frame::Class { name } => {
                    let own = self.own_type(name);
                    if let Some((class, f)) = self.field(&own, word) {
                        let named = Named::Field { class: class.name.clone(), ty: f.ty, flags: f.flags, blocked };
                        return (Some(named), true);
                    }
                    complete &= self.is_complete(&own);
                    captured = Some("class");
                }
                Frame::TypeVars(_) => {}
            }
        }
        for i in self.code.file.imports.iter().filter(|i| i.is_static) {
            let class = if i.wildcard { Some(i.path.as_str()) } else { i.path.rsplit_once('.').filter(|(_, m)| *m == word).map(|(c, _)| c) };
            let Some(path) = class else { continue };
            let Some(class) = self.code.ws.qualified(path) else {
                complete = false;
                continue;
            };
            let ty = Type::class(class);
            if let Some((class, f)) = self.field(&ty, word).filter(|(_, f)| f.flags & STATIC != 0) {
                return (Some(Named::Field { class: class.name.clone(), ty: f.ty, flags: f.flags, blocked: false }), true);
            }
            complete &= self.is_complete(&ty);
        }
        (None, complete)
    }

    pub(super) fn imported_methods(&self, word: &str) -> (Vec<Candidate>, bool) {
        let (mut out, mut complete) = (Vec::new(), true);
        for i in self.code.file.imports.iter().filter(|i| i.is_static) {
            let class = if i.wildcard { Some(i.path.as_str()) } else { i.path.rsplit_once('.').filter(|(_, m)| *m == word).map(|(c, _)| c) };
            let Some(path) = class else { continue };
            let Some(class) = self.code.ws.qualified(path) else {
                complete = false;
                continue;
            };
            let ty = Type::class(class);
            complete &= self.is_complete(&ty);
            out.extend(self.methods(&ty, word).into_iter().filter(|c| c.m.flags & STATIC != 0));
        }
        (out, complete)
    }

    /// The type of a name that is read, which has to be a value.
    pub(super) fn read_name(&mut self, node: Node<'a>) -> Option<Type> {
        self.name_of(node, false, true)
    }

    pub(super) fn name_of(&mut self, node: Node<'a>, written: bool, read: bool) -> Option<Type> {
        let word = text(node, self.code.src);
        match self.find(word) {
            (Some(Named::Local(var, captured)), _) => {
                if self.quiet == 0 {
                    if written {
                        self.uses.push(Use { var, at: node.byte_range(), written: true, captured });
                    }
                    if read || !written {
                        self.uses.push(Use { var, at: node.byte_range(), written: false, captured });
                    }
                }
                if written && self.vars[var].is_final && (self.vars[var].has_value || captured.is_some()) {
                    let at = self.vars[var].at;
                    let problem = self.error(node, format!("'{word}' is final"), format!("`{word}` was declared as `final`, so its value can't change anymore."));
                    problem.related = Some(crate::checks::Related { range: at..at + word.len(), note: "declared here".into() });
                }
                Some(self.vars[var].ty.clone())
            }
            (Some(Named::Field { class, ty, flags, blocked }), _) => {
                if blocked && flags & STATIC == 0 {
                    let owner = simple_name(&class).to_owned();
                    self.needs_object(node, word, &owner, "field");
                }
                if flags & PRIVATE != 0 && !self.accessible(&class, flags) {
                    let owner = simple_name(&class).to_owned();
                    self.error(node, format!("'{word}' is private in {owner}"), format!("Only `{owner}` itself can use `{word}`. Look for a method that gives access to it, such as a getter."));
                }
                if written {
                    self.write_own_field(node, word, false);
                }
                Some(ty)
            }
            (None, complete) => {
                if complete {
                    if self.type_named(word).is_some() {
                        self.error(node, format!("{word} is a class, not a value"), "A variable, a field or a method call is needed here.".into());
                    } else {
                        self.no_such_name(node, word);
                    }
                }
                None
            }
        }
    }

    /// A final field can get its value where the object is made, and nowhere
    /// else. Whether that happens once is a question for the flow.
    pub(super) fn write_own_field(&mut self, at: Node<'a>, word: &str, _this: bool) {
        let mut inside_class = None;
        for frame in self.frames.iter().rev() {
            if let Frame::Class { name } = frame {
                if let Some((class, f)) = self.field(&self.own_type(name), word) {
                    inside_class = Some((name.clone(), class.name.clone(), f.flags, f.at));
                    break;
                }
            }
        }
        let Some((here, owner, flags, declared)) = inside_class else { return };
        if flags & FINAL == 0 {
            return;
        }
        let own = here == owner && self.class_name() == Some(here.as_str());
        let mut place = self.code.parent(at);
        while let Some(p) = place.filter(|p| !matches!(p.kind(), "method_declaration" | "constructor_declaration" | "compact_constructor_declaration" | "static_initializer" | "lambda_expression" | "field_declaration" | "class_body" | "enum_body" | "enum_body_declarations" | "interface_body")) {
            place = self.code.parent(p);
        }
        let in_method = place.is_none_or(|p| matches!(p.kind(), "method_declaration" | "lambda_expression" | "compact_constructor_declaration"));
        let static_place = place.is_some_and(|p| p.kind() == "static_initializer");
        let has_value = declared.and_then(|d| self.code.node_at(d)).and_then(|n| self.code.parent(n)).is_some_and(|d| d.child_by_field_name("value").is_some());
        if !own || in_method || has_value || (flags & STATIC != 0) != static_place {
            let owner = simple_name(&owner).to_owned();
            self.error(at, format!("'{word}' is final"), format!("The field `{word}` of `{owner}` is `final`. {}", if has_value { "It has a value already." } else { "Only its constructor can give it a value." }));
        }
    }

    /// What a name or `a.b.c` stands for.
    pub(super) fn meaning(&mut self, node: Node<'a>) -> Meaning {
        let src = self.code.src;
        match node.kind() {
            "identifier" | "type_identifier" => {
                let word = text(node, src);
                match self.find(word) {
                    (Some(_), _) => Meaning::Value(self.expr(node, None)),
                    (None, complete) => match self.type_named(word) {
                        Some(ty) => Meaning::Class(ty),
                        None if complete => Meaning::Package(word.to_owned()),
                        None => Meaning::Value(Type::Unknown),
                    },
                }
            }
            "scoped_type_identifier" | "scoped_identifier" => {
                let path: String = text(node, src).split_whitespace().collect();
                self.type_by_path(&path).map_or_else(|| Meaning::Package(path.replace('.', "/")), Meaning::Class)
            }
            "generic_type" | "array_type" => Meaning::Class(self.ty(node)),
            "field_access" => self.member_meaning(node),
            _ => Meaning::Value(self.expr(node, None)),
        }
    }

    fn member_meaning(&mut self, node: Node<'a>) -> Meaning {
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("field")) else { return Meaning::Value(Type::Unknown) };
        let word = text(name, self.code.src);
        let on_super = object.kind() == "super" || children(node).iter().any(|c| c.kind() == "super");
        if on_super {
            let of = self.super_type().unwrap_or(Type::Unknown);
            return Meaning::Value(self.field(&of, word).map_or(Type::Unknown, |f| f.1.ty));
        }
        match self.meaning(object) {
            Meaning::Package(path) => {
                let full = format!("{path}/{word}");
                if self.code.ws.has_class(&full) { Meaning::Class(Type::class(full)) } else { Meaning::Package(full) }
            }
            Meaning::Class(ty) => {
                let Type::Class { name: class, .. } = &ty else { return Meaning::Value(Type::Unknown) };
                if name.kind() == "this" {
                    if !self.is_inside(class) {
                        let simple = simple_name(class).to_owned();
                        self.error(node, format!("There is no object of {simple} here"), format!("`{simple}.this` only works inside of `{simple}`."));
                        return Meaning::Value(Type::Unknown);
                    }
                    return Meaning::Value(self.own_type(class));
                }
                if let Some((owner, f)) = self.field(&ty, word) {
                    self.visible_field(name, word, &owner.name, f.flags);
                    if f.flags & STATIC == 0 {
                        let simple = simple_name(class).to_owned();
                        self.needs_object(name, word, &simple, "field");
                    }
                    return Meaning::Value(f.ty);
                }
                if let Some(nested) = self.nested(class, word) {
                    return Meaning::Class(Type::class(nested));
                }
                if self.is_complete(&ty) {
                    self.no_field(node, name, word, &ty);
                }
                Meaning::Value(Type::Unknown)
            }
            Meaning::Value(ty) => {
                let ty = self.capture(&ty);
                if let Type::Primitive(p) = ty {
                    self.error(name, format!("{p} has no fields"), format!("`{p}` is a simple value, so there is nothing inside of it."));
                    return Meaning::Value(Type::Unknown);
                }
                if let Some(Type::Array(_)) = self.bases(&ty).first() {
                    if word == "length" {
                        return Meaning::Value(Type::Primitive("int"));
                    }
                    self.error(name, format!("Arrays have no field '{word}'"), "The only field of an array is `length`, its number of places.".into());
                    self.fix(crate::checks::Fix { title: "Change to length".into(), range: name.byte_range(), text: "length".into() });
                    return Meaning::Value(Type::Unknown);
                }
                if let Some((owner, f)) = self.field(&ty, word) {
                    self.visible_field(name, word, &owner.name, f.flags);
                    return Meaning::Value(f.ty);
                }
                if !matches!(ty, Type::Unknown | Type::Null) && self.is_complete(&ty) {
                    self.no_field(node, name, word, &ty);
                }
                Meaning::Value(Type::Unknown)
            }
        }
    }

    fn visible_field(&mut self, at: Node<'a>, word: &str, owner: &str, flags: u16) {
        if self.accessible(owner, flags) {
            return;
        }
        let owner = simple_name(owner).to_owned();
        if flags & PRIVATE != 0 {
            self.error(at, format!("'{word}' is private in {owner}"), format!("Only `{owner}` itself can use `{word}`. Look for a method that gives access to it, such as a getter."));
        } else {
            self.error(at, format!("'{word}' can't be used from here"), format!("`{word}` of `{owner}` is only for its own package. Look for a method that gives access to it."));
        }
    }

    fn no_field(&mut self, access: Node<'a>, name: Node<'a>, word: &str, of: &Type) {
        if access.has_error() || self.broken_words.contains(word) || word.is_empty() {
            return;
        }
        let supers = self.supers(of);
        let fields: Vec<String> = supers.all.iter().flat_map(|s| s.class.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>()).collect();
        let alike = crate::checks::similar(word, fields.iter().map(String::as_str));
        let method = !self.methods(of, word).is_empty();
        let shown = self.shown(of);
        let mut details = format!("`{shown}` and everything it extends have no field with this name.");
        if method {
            details += &format!(" There is a method called `{word}`, which needs brackets: `{word}()`.");
        } else if !alike.is_empty() {
            details += &format!(" Maybe you meant {}.", super::list(&alike));
        }
        self.error(name, format!("There is no field '{word}' in {shown}"), details);
        if method {
            self.fix(crate::checks::Fix { title: "Call the method".into(), range: name.end_byte()..name.end_byte(), text: "()".into() });
        }
        for n in alike {
            self.fix(crate::checks::Fix { title: format!("Change to {n}"), range: name.byte_range(), text: n });
        }
    }

    pub(super) fn constant_name(&self, node: Node<'a>, word: &str) -> Option<super::Constant> {
        match self.find(word).0? {
            Named::Local(v, _) => self.vars[v].constant.clone(),
            Named::Field { class, flags, .. } => self.constant_of_field(&class, word, flags, node),
        }
    }

    pub(super) fn constant_field(&self, access: Node<'a>) -> Option<super::Constant> {
        let path: String = text(access.child_by_field_name("object")?, self.code.src).split_whitespace().collect();
        let word = text(access.child_by_field_name("field")?, self.code.src);
        let Type::Class { name, .. } = self.type_by_path(&path)? else { return None };
        let (class, f) = self.field(&Type::class(name), word)?;
        self.constant_of_field(&class.name, word, f.flags, access)
    }

    /// Only for fields of this file, as the others are not at hand.
    fn constant_of_field(&self, class: &str, word: &str, flags: u16, from: Node<'a>) -> Option<super::Constant> {
        if flags & FINAL == 0 || self.depth.get() > 20 {
            return None;
        }
        let at = self.class(class)?.fields.iter().find(|f| f.name == word)?.at.filter(|_| self.code.file.classes.iter().any(|c| c.name == class))?;
        let declarator = self.code.parent(self.code.node_at(at)?)?;
        let value = declarator.child_by_field_name("value").filter(|v| !v.byte_range().contains(&from.start_byte()))?;
        self.depth.set(self.depth.get() + 1);
        let found = self.constant(value);
        self.depth.set(self.depth.get() - 1);
        found
    }
}

/// Anonymous classes are called like the class they extend.
pub(super) fn is_anonymous(class: &str) -> bool {
    class.rsplit_once('$').is_some_and(|(rest, _)| rest.ends_with("@new"))
}

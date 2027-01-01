//! Checks that need to know what names and types mean. Nothing is reported
//! unless every part that matters was worked out for certain.

use std::{collections::HashSet, ops::Range};

use tree_sitter::Node;

use crate::{
    checks::{all_supers_known, similar, Fix, Problem, Related, Rule, Severity},
    classfile::{ABSTRACT, ENUM, FINAL, INTERFACE, PRIVATE, STATIC, VARARGS},
    infer::{arguments, boxed, param_type, unboxed, Code, Meaning},
    model::Method,
    names::{has_override, hidden_bodies, is_known, see, super_types, takes, Found},
    navigate::Target,
    source::{children, text},
    types::{simple_name, Type},
};

pub fn check(code: &Code) -> Vec<Problem> {
    if !code.ws.class_path().contains("java/lang/Object") && !code.ws.has_class("java/lang/Object") {
        return Vec::new();
    }
    // Lombok adds members that are not in the source.
    if code.file.imports.iter().any(|i| i.path.starts_with("lombok")) {
        return Vec::new();
    }
    let mut checker = Checker { code, out: Vec::new(), supers: Vec::new() };
    let mut stack = vec![code.tree.root_node()];
    while let Some(node) = stack.pop() {
        if code.is_stopped() {
            break;
        }
        // Their contents follow other rules.
        if matches!(node.kind(), "package_declaration" | "import_declaration" | "module_declaration") || node.kind().ends_with("annotation") {
            continue;
        }
        checker.look(node);
        stack.extend(children(node));
    }
    let mut out = checker.out;
    out.sort_by_key(|p| (p.range.start, p.range.end));
    out.dedup_by(|a, b| a.range == b.range);
    out
}

struct Checker<'c, 'a> {
    code: &'c Code<'a>,
    out: Vec<Problem>,
    supers: Vec<(usize, bool)>,
}

/// The method, constructor, lambda or class body that code belongs to.
fn owner<'t, 'a: 't>(code: &Code<'a>, node: Node<'t>) -> Option<Node<'t>> {
    let mut current = code.parent(node);
    while let Some(n) = current {
        let is_it = matches!(n.kind(), "method_declaration" | "constructor_declaration" | "compact_constructor_declaration" | "lambda_expression" | "static_initializer" | "field_declaration");
        if is_it || n.kind().ends_with("_body") && n.kind() != "constructor_body" {
            return Some(n);
        }
        current = code.parent(n);
    }
    None
}

fn is_number(name: &str) -> bool {
    matches!(name, "byte" | "short" | "char" | "int" | "long" | "float" | "double")
}

fn rank(name: &str) -> Option<usize> {
    ["byte", "short", "int", "long", "float", "double"].iter().position(|n| *n == name)
}

fn mentions_var(ty: &Type) -> bool {
    match ty {
        Type::Var(_) | Type::Wildcard(_) => true,
        Type::Array(inner) => mentions_var(inner),
        _ => false,
    }
}

fn class_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Class { name, .. } => Some(name),
        _ => None,
    }
}

const STRING: &str = "java/lang/String";

impl Checker<'_, '_> {
    fn text(&self, node: Node) -> &str {
        text(node, self.code.src)
    }

    fn add(&mut self, rule: Rule, range: Range<usize>, severity: Severity, message: String, details: String) -> &mut Problem {
        self.out.push(Problem::new(rule, range, severity, message).explained(details));
        self.out.last_mut().expect("just added")
    }

    fn error(&mut self, node: Node, message: String, details: String) -> &mut Problem {
        self.add(Rule::Types, node.byte_range(), Severity::Error, message, details)
    }

    fn warn(&mut self, rule: Rule, node: Node, message: &str, details: String) -> &mut Problem {
        self.add(rule, node.byte_range(), Severity::Warning, message.to_owned(), details)
    }

    /// Whether everything a class has is known, also what it inherits.
    fn is_complete(&self, ty: &Type) -> bool {
        let ws = self.code.ws;
        is_known(ws, ty)
            && ws.hierarchy(ty).iter().all(|(c, _)| {
                let file = ws.source_of(&c.name).and_then(|p| ws.file(p));
                file.is_none_or(|f| !f.imports.iter().any(|i| i.path.starts_with("lombok")))
            })
    }

    /// The type of an expression, if there is no doubt about it.
    fn sure(&self, node: Node) -> Option<Type> {
        let code = self.code;
        let field = |name: &str| node.child_by_field_name(name);
        let ty = match node.kind() {
            "parenthesized_expression" => return self.sure(children(node).into_iter().find(|c| !c.kind().ends_with("comment"))?),
            kind if kind.ends_with("_literal") && kind != "null_literal" => code.value(node)?,
            "true" | "false" | "instanceof_expression" | "cast_expression" | "object_creation_expression" | "array_creation_expression" => code.value(node)?,
            "identifier" => self.sure_name(node)?,
            "field_access" => {
                let object = field("object")?;
                let name = self.text(field("field")?);
                match code.meaning(object)? {
                    Meaning::Value(Type::Array(_)) => code.value(node)?,
                    Meaning::Value(_) if object.kind() == "this" && hidden_bodies(code, node).is_empty() => code.value(node)?,
                    Meaning::Value(_) => {
                        let of = self.sure(object)?;
                        code.field_of(&of, name)?;
                        code.value(node)?
                    }
                    Meaning::Class(_) => code.value(node)?,
                    Meaning::Package(_) => return None,
                }
            }
            "method_invocation" => {
                let call = code.call(node)?;
                match field("object") {
                    Some(object) if matches!(code.meaning(object)?, Meaning::Value(_)) && object.kind() != "this" && object.kind() != "super" => {
                        self.sure(object)?;
                    }
                    Some(_) => {}
                    None if !hidden_bodies(code, node).is_empty() => return None,
                    None => {}
                }
                // Another overload could be the one that really runs.
                let count = arguments(node).len();
                let same = code.overloads(node).iter().filter(|(_, _, m)| takes(m, count)).all(|(_, _, m)| m.ret == call.method.ret);
                if !same || !call.method.type_params.is_empty() || mentions_var(&call.method.ret) {
                    return None;
                }
                call.method.ret
            }
            "binary_expression" => {
                let operator = self.text(field("operator")?);
                if matches!(operator, "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||") {
                    return Some(Type::Primitive("boolean"));
                }
                let (left, right) = (self.sure(field("left")?), self.sure(field("right")?));
                if operator == "+" && [&left, &right].iter().any(|t| t.as_ref().and_then(class_name) == Some(STRING)) {
                    return Some(Type::class(STRING));
                }
                left?;
                right?;
                code.value(node)?
            }
            "unary_expression" => {
                let operand = unboxed(&self.sure(field("operand")?)?);
                match (self.text(field("operator")?), &operand) {
                    ("!", _) => Type::Primitive("boolean"),
                    (_, Type::Primitive("byte" | "short" | "char")) => Type::Primitive("int"),
                    _ => operand,
                }
            }
            "array_access" => match self.sure(field("array")?)? {
                Type::Array(inner) => *inner,
                _ => return None,
            },
            _ => return None,
        };
        // Object is also what is taken if something could not be worked out.
        let fine = !mentions_var(&ty) && ty != Type::object() && (ty == Type::Primitive("void") || is_known(self.code.ws, &ty));
        fine.then_some(ty)
    }

    fn sure_name(&self, node: Node) -> Option<Type> {
        let code = self.code;
        let name = self.text(node);
        if let Some(local) = code.local(node.start_byte(), name) {
            let declared = code.node_at(local.at)?;
            let parent = code.parent(declared)?;
            let ty = match parent.kind() {
                "variable_declarator" => code.parent(parent)?.child_by_field_name("type"),
                "formal_parameter" | "enhanced_for_statement" | "resource" => parent.child_by_field_name("type"),
                _ => None,
            };
            return local.ty.filter(|_| ty.is_some_and(|t| self.text(t) != "var"));
        }
        if !hidden_bodies(code, node).is_empty() || code.parent(node).is_some_and(|p| p.kind() == "switch_label") {
            return None;
        }
        Some(code.field_around(node, name)?.1.ty)
    }

    /// Whether a value of type `from` can never go where `to` is needed.
    fn clash(&self, to: &Type, from: &Type) -> bool {
        let wrapper = |t: &Type| unboxed(t) != *t;
        match (to, from) {
            _ if to == from || mentions_var(to) || mentions_var(from) => false,
            (_, Type::Primitive("void")) => true,
            (Type::Primitive("void"), _) => false,
            (Type::Primitive(t), Type::Primitive(f)) => match (rank(t), rank(f)) {
                (Some(t), Some(f)) => t < f,
                // A char fits into int and larger ones.
                (Some(t), None) if *f == "char" => t < 2,
                (None, Some(_)) => true,
                _ => true,
            },
            (Type::Primitive(_), _) if wrapper(from) => self.clash(to, &unboxed(from)),
            // These may hold a number, and a cast is needed then as well.
            (Type::Primitive(_), _) => true,
            (_, Type::Primitive(_)) => {
                if wrapper(to) {
                    return unboxed(to) != *from;
                }
                self.clash(to, &boxed(from))
            }
            (Type::Array(t), Type::Array(f)) => match (&**t, &**f) {
                (Type::Primitive(a), Type::Primitive(b)) => a != b,
                (Type::Primitive(_), _) | (_, Type::Primitive(_)) => **t != Type::object() || matches!(**f, Type::Primitive(_)),
                (t, f) => self.clash(t, f),
            },
            (Type::Class { name, .. }, Type::Array(_)) => !matches!(name.as_str(), "java/lang/Object" | "java/lang/Cloneable" | "java/io/Serializable"),
            (Type::Array(_), _) => true,
            (Type::Class { name, .. }, Type::Class { .. }) => {
                let ws = self.code.ws;
                name != "java/lang/Object" && is_known(ws, to) && is_known(ws, from) && !ws.hierarchy(from).iter().any(|(c, _)| c.name == *name)
            }
            _ => false,
        }
    }

    /// Small whole numbers can go into small types, if they are constants.
    fn may_shrink(&self, to: &Type, from: &Type) -> bool {
        matches!(unboxed(to), Type::Primitive("byte" | "short" | "char")) && matches!(from, Type::Primitive("byte" | "short" | "char" | "int"))
    }

    /// Ways to turn a value into another type.
    fn conversions(&self, to: &Type, from: &Type, value: Node) -> Vec<Fix> {
        let src = self.text(value);
        let simple = ["identifier", "method_invocation", "field_access", "parenthesized_expression", "array_access"].contains(&value.kind()) || value.kind().ends_with("literal");
        let wrapped = if simple { src.to_owned() } else { format!("({src})") };
        let fix = |title: String, text: String| Fix { title, range: value.byte_range(), text };
        match (to, unboxed(from)) {
            (Type::Primitive(t), Type::Primitive(f)) if is_number(t) && is_number(f) => vec![fix(format!("Cast to {t}"), format!("({t}) {wrapped}"))],
            (to, _) if class_name(to) == Some(STRING) && *from != Type::Primitive("void") => {
                vec![fix("Convert with String.valueOf()".into(), format!("String.valueOf({src})"))]
            }
            (Type::Primitive(t), _) if class_name(from) == Some(STRING) => {
                let parse = match *t {
                    "int" => "Integer.parseInt",
                    "long" => "Long.parseLong",
                    "double" => "Double.parseDouble",
                    "float" => "Float.parseFloat",
                    "boolean" => "Boolean.parseBoolean",
                    _ => return Vec::new(),
                };
                vec![fix(format!("Read it with {parse}()"), format!("{parse}({src})"))]
            }
            (Type::Class { .. }, _) if self.may_cast(to, from) => vec![fix(format!("Cast to {to}"), format!("({to}) {wrapped}"))],
            _ => Vec::new(),
        }
    }

    /// Whether `to` is a more exact type of `from`.
    fn may_cast(&self, to: &Type, from: &Type) -> bool {
        class_name(from).is_some_and(|from| self.code.ws.hierarchy(to).iter().any(|(c, _)| c.name == from))
    }

    fn look(&mut self, node: Node) {
        match node.kind() {
            "identifier" => self.name(node),
            "method_invocation" => {
                self.call(node);
                self.useless(node);
                self.equals(node);
                self.simpler_call(node);
            }
            "field_access" => self.field(node),
            "object_creation_expression" => self.creation(node),
            "explicit_constructor_invocation" => self.arguments(node, "constructor"),
            "local_variable_declaration" | "field_declaration" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                    for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                        if let Some(value) = d.child_by_field_name("value").filter(|_| d.child_by_field_name("dimensions").is_none() && self.text(ty) != "var") {
                            let to = self.code.type_of_node(ty);
                            self.goes_into(to, value, "the variable");
                            self.divided(ty, value);
                            self.diamond(ty, value);
                        }
                    }
                }
            }
            "assignment_expression" => self.assignment(node),
            "return_statement" => self.returned(node),
            "if_statement" | "while_statement" | "do_statement" => {
                self.condition(node.child_by_field_name("condition"));
                self.empty_body(node);
                self.boolean_return(node);
            }
            "for_statement" | "ternary_expression" => self.condition(node.child_by_field_name("condition")),
            "binary_expression" => self.binary(node),
            "cast_expression" => self.cast(node),
            "method_declaration" => {
                self.overrides(node);
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                }
            }
            "formal_parameter" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.raw(ty);
                }
            }
            "throw_statement" => self.thrown(node),
            _ => {}
        }
    }

    /// Whether something in an unknown super type could have the name.
    fn supers_known(&mut self, node: Node) -> bool {
        all_supers_known(self.code, node, &mut self.supers)
            && self.code.types_around(node).iter().all(|t| self.is_complete(t))
            && self.code.file.imports.iter().filter(|i| i.is_static).all(|i| {
                let class = if i.wildcard { Some(i.path.as_str()) } else { i.path.rsplit_once('.').map(|(c, _)| c) };
                class.and_then(|c| self.code.ws.qualified(c)).is_some_and(|c| is_known(self.code.ws, &Type::class(c)))
            })
    }

    /// An identifier that should be a variable or field.
    fn name(&mut self, node: Node) {
        let code = self.code;
        let Some(parent) = code.parent(node) else { return };
        let is = |field: &str| parent.child_by_field_name(field) == Some(node);
        let plain = match parent.kind() {
            "method_invocation" => is("object"),
            "assignment_expression" | "binary_expression" | "unary_expression" | "update_expression" | "parenthesized_expression"
            | "argument_list" | "return_statement" | "ternary_expression" | "array_access" | "cast_expression" | "expression_statement"
            | "throw_statement" | "array_initializer" => true,
            "variable_declarator" => is("value"),
            "enhanced_for_statement" => is("value"),
            "instanceof_expression" => is("left"),
            "lambda_expression" => is("body"),
            _ => false,
        };
        if !plain {
            return;
        }
        let name = self.text(node).to_owned();
        let class_like = is("object") && name.starts_with(char::is_uppercase);
        let seen = see(code, node);
        match &seen.found {
            Found::Unknown if !class_like => {}
            Found::Target(Target::Field { class, field }) => {
                let (class, flags) = (class.clone(), field.flags);
                self.from_static(node, &class, flags, "field");
                return self.written_final(node, parent, &class, flags);
            }
            Found::Target(Target::Local { at, .. }) => {
                let at = *at;
                return self.written_local(node, parent, at);
            }
            _ => return,
        }
        if code.local(node.start_byte(), &name).is_some() || !self.supers_known(node) {
            return;
        }
        let mut known: Vec<String> = code.locals(node.start_byte()).into_iter().map(|l| l.name).collect();
        for ty in code.types_around(node) {
            known.extend(code.ws.members(&ty).fields.iter().map(|(_, f)| f.name.clone()));
        }
        let alike = similar(&name, known.iter().map(String::as_str));
        let details = match alike.is_empty() {
            true => format!("There is no variable, parameter or field called `{name}` that can be used here."),
            false => format!("There is no variable, parameter or field called `{name}` here. Maybe you meant {}.", list(&alike)),
        };
        let fixes = alike.into_iter().map(|n| Fix { title: format!("Change to {n}"), range: node.byte_range(), text: n });
        self.error(node, format!("Cannot find '{name}'"), details).fixes.extend(fixes);
    }

    fn written_local(&mut self, node: Node, parent: Node, at: usize) {
        let written = match parent.kind() {
            "assignment_expression" => parent.child_by_field_name("left") == Some(node),
            "update_expression" => true,
            _ => false,
        };
        let declared = self.code.node_at(at).and_then(|n| self.code.parent(n));
        let Some((declared, whole)) = declared.and_then(|d| Some((d, if d.kind() == "variable_declarator" { self.code.parent(d)? } else { d }))) else { return };
        let is_final = children(whole).first().is_some_and(|m| m.kind() == "modifiers" && self.text(*m).split_whitespace().any(|w| w == "final"));
        let has_value = declared.kind() != "variable_declarator" || declared.child_by_field_name("value").is_some();
        if written && is_final && has_value {
            let name = self.text(node).to_owned();
            let problem = self.error(node, format!("'{name}' is final"), format!("`{name}` was declared as `final`, so its value can't change anymore."));
            problem.related = Some(Related { range: whole.byte_range(), note: "declared here".into() });
        }
    }

    fn written_final(&mut self, node: Node, parent: Node, class: &str, flags: u16) {
        let written = match parent.kind() {
            "assignment_expression" => parent.child_by_field_name("left") == Some(node),
            "update_expression" => true,
            _ => false,
        };
        if !written || flags & FINAL == 0 {
            return;
        }
        // The constructor and initializers give it its value.
        let own = self.code.class_around(node).as_deref() == Some(class);
        let method = owner(self.code, node).is_some_and(|o| o.kind() == "method_declaration");
        if !own || method {
            let name = self.text(node).to_owned();
            self.error(node, format!("'{name}' is final"), format!("The field `{name}` of `{}` is `final`. Only its constructor can give it a value.", simple_name(class)));
        }
    }

    /// Something that needs an object, in code that has none.
    fn from_static(&mut self, node: Node, class: &str, flags: u16, what: &str) {
        let code = self.code;
        let interface_field = what == "field" && code.ws.class(class).is_some_and(|c| c.flags & INTERFACE != 0);
        if flags & (STATIC | ENUM) != 0 || interface_field || !hidden_bodies(code, node).is_empty() {
            return;
        }
        // It has to belong to the innermost class, not to one around it.
        let inner = code.types_around(node).into_iter().next();
        if !inner.is_some_and(|t| code.ws.hierarchy(&t).iter().any(|(c, _)| c.name == class)) {
            return;
        }
        let mut place = owner(code, node);
        while let Some(p) = place.filter(|p| p.kind() == "lambda_expression") {
            place = owner(code, p);
        }
        let Some(place) = place else { return };
        let is_static = place.kind() == "static_initializer"
            || children(place).first().is_some_and(|m| m.kind() == "modifiers" && self.text(*m).split_whitespace().any(|w| w == "static"));
        if !is_static {
            return;
        }
        let name = self.text(node).to_owned();
        let owner = simple_name(class).to_owned();
        let details = format!("This code is `static`, so it belongs to the class and there is no object. But the {what} `{name}` belongs to an object of `{owner}`.\n\nMake an object first and use that, or make `{name}` static as well.");
        self.error(node, format!("'{name}' needs an object of {owner}"), details);
    }

    fn call(&mut self, node: Node) {
        let code = self.code;
        let Some(name) = node.child_by_field_name("name") else { return };
        let word = self.text(name).to_owned();
        let object = node.child_by_field_name("object");
        let all = code.overloads(node);
        if let Some(object) = object.filter(|o| !matches!(o.kind(), "this" | "super")) {
            let of = match code.meaning(object) {
                Some(Meaning::Value(_)) => match self.sure(object) {
                    Some(ty) => ty,
                    None => return,
                },
                Some(Meaning::Class(class)) => Type::class(class),
                _ => return,
            };
            if let Type::Primitive(p) = of {
                let details = match p {
                    "void" => "The method before the dot returns nothing, so there is nothing to call this on.".to_owned(),
                    _ => format!("`{p}` is a simple value without methods. Its helper class has some, such as `{}`.", simple_name(class_name(&boxed(&of)).unwrap_or_default())),
                };
                self.error(name, format!("{p} has no methods"), details);
                return;
            }
            if matches!(of, Type::Array(_)) || !self.is_complete(&of) {
                return;
            }
            if all.is_empty() {
                return self.no_method(name, &word, &of);
            }
            if matches!(code.meaning(object), Some(Meaning::Class(_))) && all.iter().all(|(_, _, m)| !m.is_static()) {
                let class = of.to_string();
                let details = format!("`{word}` belongs to an object of `{class}`, but `{class}` in front of the dot is the class itself.\n\nUse a variable that holds such an object.");
                self.error(name, format!("'{word}' needs an object of {class}"), details);
                return;
            }
            let private = all.iter().all(|(_, c, m)| m.flags & PRIVATE != 0 && !self.same_file(&c.name));
            if private {
                let class = simple_name(&all[0].1.name).to_owned();
                self.error(name, format!("'{word}' is private in {class}"), format!("Only `{class}` itself can use `{word}`. Look for a method that it offers to others."));
                return;
            }
        } else {
            if !hidden_bodies(code, node).is_empty() {
                return;
            }
            if all.is_empty() {
                if self.supers_known(node) {
                    if let Some(own) = code.types_around(node).into_iter().next() {
                        self.no_method(name, &word, &own);
                    }
                }
                return;
            }
            if object.is_none() {
                let count = arguments(node).len();
                let mut fitting = all.iter().filter(|(_, _, m)| takes(m, count));
                if let (Some((_, c, m)), None) = (fitting.next(), fitting.next()) {
                    let (class, flags) = (c.name.clone(), m.flags);
                    self.from_static(name, &class, flags, "method");
                }
            }
        }
        self.arguments(node, &word);
        self.exceptions(node, name);
    }

    fn same_file(&self, class: &str) -> bool {
        let outermost = |c: &str| c.split('$').next().unwrap_or(c).to_owned();
        self.code.file.classes.iter().any(|c| outermost(&c.name) == outermost(class))
    }

    fn no_method(&mut self, name: Node, word: &str, of: &Type) {
        let members = self.code.ws.members(of);
        let others: HashSet<&str> = members.methods.iter().map(|(_, m)| m.name.as_str()).filter(|n| *n != "<init>").collect();
        let alike = similar(word, others.into_iter());
        let field = members.fields.iter().any(|(_, f)| f.name == word);
        let mut details = format!("`{of}` and everything it extends have no method with this name.");
        if field {
            details += &format!(" There is a field called `{word}`, which is used without brackets.");
        } else if !alike.is_empty() {
            details += &format!(" Maybe you meant {}.", list(&alike));
        }
        let fixes: Vec<Fix> = alike.into_iter().map(|n| Fix { title: format!("Change to {n}"), range: name.byte_range(), text: n }).collect();
        self.error(name, format!("There is no method '{word}' in {of}"), details).fixes.extend(fixes);
    }

    fn field(&mut self, node: Node) {
        let code = self.code;
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("field")) else { return };
        // `a.b` in `a.b.c()` can be a package.
        if object.kind() == "super" || name.kind() != "identifier" || !hidden_bodies(code, node).is_empty() {
            return;
        }
        let of = match code.meaning(object) {
            Some(Meaning::Value(Type::Array(_))) => {
                if self.text(name) != "length" && self.sure(object).is_some() {
                    let fix = Fix { title: "Change to length".into(), range: name.byte_range(), text: "length".into() };
                    let word = self.text(name).to_owned();
                    self.error(name, format!("Arrays have no field '{word}'"), "The only field of an array is `length`, its number of places.".into()).fixes.push(fix);
                }
                return;
            }
            Some(Meaning::Value(ty)) if object.kind() == "this" => ty,
            Some(Meaning::Value(_)) => match self.sure(object) {
                Some(ty) => ty,
                None => return,
            },
            Some(Meaning::Class(class)) => Type::class(class),
            _ => return,
        };
        let word = self.text(name).to_owned();
        if code.meaning(node).is_some() || !self.is_complete(&of) || matches!(of, Type::Primitive(_)) {
            let found = code.field_of(&of, &word).filter(|_| matches!(of, Type::Class { .. }));
            if let Some((class, f)) = found {
                if f.flags & PRIVATE != 0 && !self.same_file(&class.name) {
                    let class = simple_name(&class.name).to_owned();
                    self.error(name, format!("'{word}' is private in {class}"), format!("Only `{class}` itself can use `{word}`. Look for a method that gives access to it, such as a getter."));
                } else if let Some(parent) = code.parent(node).filter(|_| object.kind() != "this") {
                    self.written_final_of(node, name, parent, &class.name, f.flags);
                }
            }
            return;
        }
        let members = code.ws.members(&of);
        let alike = similar(&word, members.fields.iter().map(|(_, f)| f.name.as_str()));
        let method = members.methods.iter().any(|(_, m)| m.name == word);
        let mut details = format!("`{of}` and everything it extends have no field with this name.");
        if method {
            details += &format!(" There is a method called `{word}`, which needs brackets: `{word}()`.");
        } else if !alike.is_empty() {
            details += &format!(" Maybe you meant {}.", list(&alike));
        }
        let mut fixes: Vec<Fix> = alike.into_iter().map(|n| Fix { title: format!("Change to {n}"), range: name.byte_range(), text: n }).collect();
        if method {
            fixes.insert(0, Fix { title: "Call the method".into(), range: name.end_byte()..name.end_byte(), text: "()".into() });
        }
        self.error(name, format!("There is no field '{word}' in {of}"), details).fixes.extend(fixes);
    }

    fn written_final_of(&mut self, access: Node, name: Node, parent: Node, class: &str, flags: u16) {
        let written = match parent.kind() {
            "assignment_expression" => parent.child_by_field_name("left") == Some(access),
            "update_expression" => true,
            _ => false,
        };
        if written && flags & FINAL != 0 {
            let word = self.text(name).to_owned();
            self.error(name, format!("'{word}' is final"), format!("The field `{word}` of `{}` is `final`, so its value can't change anymore.", simple_name(class)));
        }
    }

    fn creation(&mut self, node: Node) {
        let code = self.code;
        let Some(ty) = node.child_by_field_name("type") else { return };
        let anonymous = children(node).iter().any(|c| c.kind() == "class_body");
        let Some(Type::Class { name, .. }) = code.type_of_node(ty) else { return };
        let Some(class) = code.ws.class(&name) else { return };
        if class.flags & (ABSTRACT | INTERFACE) != 0 && !anonymous && node.child(0).is_some_and(|c| c.kind() == "new") {
            let kind = if class.flags & INTERFACE != 0 { "an interface" } else { "abstract" };
            let simple = simple_name(&name).to_owned();
            let details = format!("`{simple}` is {kind}, so it is not complete and no object can be made of it directly.\n\nUse a class that {} it.", if class.flags & INTERFACE != 0 { "implements" } else { "extends" });
            let usual = match name.as_str() {
                "java/util/List" | "java/util/Collection" => Some("java.util.ArrayList"),
                "java/util/Map" => Some("java.util.HashMap"),
                "java/util/Set" => Some("java.util.HashSet"),
                "java/util/Queue" | "java/util/Deque" => Some("java.util.ArrayDeque"),
                _ => None,
            };
            let own = if ty.kind() == "generic_type" { children(ty).into_iter().next().unwrap_or(ty) } else { ty };
            let fix = usual.map(|full| Fix { title: format!("Use {}", simple_name(&full.replace('.', "/"))), range: own.byte_range(), text: full.to_owned() });
            self.error(ty, format!("'{simple}' is {kind}"), details).fixes.extend(fix);
            return;
        }
        // Anonymous classes of an interface have no constructor of their own.
        if class.flags & INTERFACE == 0 && class.flags & ENUM == 0 {
            self.arguments(node, simple_name(&name));
            self.exceptions(node, ty);
        }
    }

    /// Compares what a call gives with what the method takes.
    fn arguments(&mut self, node: Node, name: &str) {
        let code = self.code;
        let all = code.overloads(node);
        let args = arguments(node);
        // Without a constructor in the source, there is one without arguments.
        let of_class = all.first().map(|(_, c, _)| Type::class(c.name.clone()));
        if all.is_empty() || !of_class.is_some_and(|t| self.is_complete(&t)) || !hidden_bodies(code, node).is_empty() && node.child_by_field_name("object").is_none() && node.kind() == "method_invocation" {
            return;
        }
        let Some(list_node) = node.child_by_field_name("arguments") else { return };
        let shown = |m: &Method| format!("{}{}", if m.name == "<init>" { name } else { &m.name }, m.params_text());
        let fitting: Vec<&Method> = all.iter().map(|(_, _, m)| m).filter(|m| takes(m, args.len())).collect();
        if fitting.is_empty() {
            let count = |n: usize| if n == 1 { "1 argument".to_owned() } else { format!("{n} arguments") };
            let mut wanted: Vec<usize> = all.iter().map(|(_, _, m)| m.params.len()).collect();
            wanted.sort_unstable();
            wanted.dedup();
            let message = match wanted.as_slice() {
                [one] => format!("'{name}' needs {}, not {}", count(*one), args.len()),
                _ => format!("'{name}' can't be called with {}", count(args.len())),
            };
            let forms: String = all.iter().take(8).map(|(_, _, m)| format!("- `{}`\n", shown(m))).collect();
            let range = if args.is_empty() { list_node.byte_range() } else { args[0].start_byte()..args[args.len() - 1].end_byte() };
            self.add(Rule::Types, range, Severity::Error, message, format!("It can be called like this:\n\n{forms}"));
            return;
        }
        // Each one has to fail for certain.
        let types: Vec<Option<Type>> = args.iter().map(|a| self.sure(*a)).collect();
        let mut first_wrong = None;
        for m in &fitting {
            let wrong = (0..args.len()).find(|i| {
                let Some(param) = param_type(m, *i) else { return false };
                let Some(from) = &types[*i] else { return false };
                // An array can be given instead of several values.
                let whole = m.flags & VARARGS != 0 && *i + 1 == m.params.len() && args.len() == m.params.len() && !self.clash(&m.params[*i].ty, from);
                !whole && !self.may_shrink(&param, from) && self.clash(&param, from)
            });
            match wrong {
                None => return,
                Some(i) => {
                    first_wrong.get_or_insert((i, param_type(m, i)));
                }
            }
        }
        let Some((i, Some(param))) = first_wrong else { return };
        let Some(from) = types[i].clone() else { return };
        if fitting.len() == 1 {
            let fixes = self.conversions(&param, &from, args[i]);
            let details = format!("The method is `{}`, but this argument is {}.", shown(fitting[0]), described(&from));
            self.error(args[i], format!("'{name}' needs {param} here, not {from}"), details).fixes.extend(fixes);
            return;
        }
        let given: Vec<String> = types.iter().map(|t| t.as_ref().map_or("?".into(), ToString::to_string)).collect();
        let forms: String = fitting.iter().take(8).map(|m| format!("- `{}`\n", shown(m))).collect();
        let range = args[0].start_byte()..args[args.len() - 1].end_byte();
        self.add(Rule::Types, range, Severity::Error, format!("'{name}' can't take ({})", given.join(", ")), format!("None of these fits:\n\n{forms}"));
    }

    /// A value that is stored or returned.
    fn goes_into(&mut self, to: Option<Type>, value: Node, what: &str) {
        let Some(to) = to.filter(|t| !mentions_var(t)) else { return };
        if value.kind() == "null_literal" {
            if let Type::Primitive(p) = to {
                let wrapper = boxed(&to).to_string();
                self.error(value, format!("{p} can't be null"), format!("Simple values such as `{p}` always have a value. `{wrapper}` could be null, if that is needed."));
            }
            return;
        }
        let Some(from) = self.sure(value) else { return };
        if self.may_shrink(&to, &from) || !self.clash(&to, &from) {
            return;
        }
        let fixes = self.conversions(&to, &from, value);
        let reason = match (&to, &from) {
            (_, Type::Primitive("void")) => "This method returns nothing, so there is no value to use.".to_owned(),
            (Type::Primitive(a), Type::Primitive(b)) if is_number(a) && is_number(b) => {
                format!("This value is {}, and {what} is `{to}`. That is smaller or less exact, so something could get lost, and Java wants you to say that this is fine.", described(&from))
            }
            _ => format!("This value is {}, but {what} needs `{to}`.", described(&from)),
        };
        self.error(value, format!("Needs {to}, but this is {from}"), reason).fixes.extend(fixes);
    }

    fn assignment(&mut self, node: Node) {
        let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else { return };
        if node.child_by_field_name("operator").is_some_and(|o| self.text(o) != "=") {
            return;
        }
        if self.text(left) == self.text(right) && matches!(left.kind(), "identifier" | "field_access") {
            let name = self.text(left).to_owned();
            let field = self.code.types_around(node).iter().any(|t| self.code.field_of(t, &name).is_some()) && self.code.local(node.start_byte(), &name).is_some();
            let fix = (field && left.kind() == "identifier").then(|| Fix { title: format!("Change to this.{name}"), range: left.byte_range(), text: format!("this.{name}") });
            self.warn(Rule::Suspicious, node, "The variable is assigned to itself", format!("`{name} = {name}` changes nothing. {}", if fix.is_some() { "Probably the field with the same name was meant." } else { "One side is probably wrong." })).fixes.extend(fix);
            return;
        }
        let to = self.sure(left);
        self.goes_into(to, right, "the variable");
    }

    fn returned(&mut self, node: Node) {
        let code = self.code;
        let value = children(node).into_iter().find(|c| !c.kind().ends_with("comment"));
        let Some(place) = owner(code, node) else { return };
        let ty = place.child_by_field_name("type");
        match (place.kind(), value, ty) {
            ("method_declaration", Some(value), Some(ty)) if ty.kind() == "void_type" => {
                let name = place.child_by_field_name("name").map_or("", |n| self.text(n)).to_owned();
                let fix = Fix { title: "Remove the value".into(), range: node.byte_range(), text: "return;".into() };
                let problem = self.error(value, "A void method can't return a value".into(), format!("`{name}` is declared as `void`, which means that it returns nothing. Change its type, or leave out the value."));
                problem.related = Some(Related { range: ty.byte_range(), note: "returns nothing".into() });
                problem.fixes.push(fix);
            }
            ("method_declaration", Some(value), Some(ty)) => {
                let to = code.type_of_node(ty).filter(|_| place.child_by_field_name("dimensions").is_none());
                self.goes_into(to, value, "the method");
            }
            ("method_declaration", None, Some(ty)) if ty.kind() != "void_type" => {
                let wanted = self.text(ty).to_owned();
                self.error(node, format!("Needs a value of type {wanted}"), format!("The method promises a value of type `{wanted}`, so `return` needs one behind it."));
            }
            ("constructor_declaration", Some(value), _) => {
                self.error(value, "A constructor can't return a value".into(), "A constructor only prepares the new object. `new` gives it back by itself.".into());
            }
            _ => {}
        }
    }

    fn condition(&mut self, condition: Option<Node>) {
        let Some(mut inner) = condition else { return };
        while inner.kind() == "parenthesized_expression" {
            let Some(next) = children(inner).into_iter().find(|c| !c.kind().ends_with("comment")) else { return };
            inner = next;
        }
        if inner.kind() == "assignment_expression" && inner.child_by_field_name("operator").is_none_or(|o| self.text(o) == "=") {
            let (Some(left), Some(right)) = (inner.child_by_field_name("left"), inner.child_by_field_name("right")) else { return };
            let range = left.end_byte()..right.start_byte();
            let fix = Fix { title: "Compare with ==".into(), range, text: " == ".into() };
            let details = "`=` stores a value, and `==` compares two values. Here, a comparison is probably meant.".to_owned();
            if self.sure(left).is_some_and(|t| unboxed(&t) != Type::Primitive("boolean")) {
                self.error(inner, "This stores a value instead of comparing".into(), details).fixes.push(fix);
            } else if matches!(right.kind(), "true" | "false") {
                self.warn(Rule::Suspicious, inner, "This stores a value instead of comparing", details).fixes.push(fix);
            }
            return;
        }
        let Some(ty) = self.sure(inner).filter(|t| unboxed(t) != Type::Primitive("boolean")) else { return };
        let fix = match &ty {
            Type::Primitive(p) if is_number(p) => Some(" != 0"),
            Type::Class { .. } | Type::Array(_) if matches!(inner.kind(), "identifier" | "field_access" | "method_invocation") => Some(" != null"),
            _ => None,
        };
        let fix = fix.map(|end| Fix { title: format!("Add{end}"), range: inner.end_byte()..inner.end_byte(), text: end.to_owned() });
        self.error(inner, format!("Needs a condition, but this is {ty}"), format!("Only `true` or `false` can decide here. This is {}, so compare it with something.", described(&ty))).fixes.extend(fix);
    }

    fn empty_body(&mut self, node: Node) {
        let body = node.child_by_field_name("consequence").or(node.child_by_field_name("body"));
        let Some(body) = body.filter(|b| self.text(*b) == ";" && node.kind() == "if_statement") else { return };
        let fix = Fix { title: "Remove the ;".into(), range: body.byte_range(), text: String::new() };
        let details = "The `;` is the whole body of this `if`. What follows always runs, no matter what the condition says.".to_owned();
        self.warn(Rule::Suspicious, body, "This ; ends the if", details).fixes.push(fix);
    }

    /// `if (x) return true; else return false;`
    fn boolean_return(&mut self, node: Node) {
        if node.kind() != "if_statement" {
            return;
        }
        let single = |n: Node| -> Option<bool> {
            let n = if n.kind() == "block" {
                match children(n).as_slice() {
                    [only] => *only,
                    _ => return None,
                }
            } else {
                n
            };
            match (n.kind(), children(n).as_slice()) {
                ("return_statement", [value]) if matches!(value.kind(), "true" | "false") => Some(value.kind() == "true"),
                _ => None,
            }
        };
        let (Some(yes), Some(condition)) = (node.child_by_field_name("consequence"), node.child_by_field_name("condition")) else { return };
        let other = node.child_by_field_name("alternative");
        let after = if other.is_none() { node.next_named_sibling() } else { None };
        let (Some(a), Some(b)) = (single(yes), other.or(after).and_then(single)) else { return };
        // An `else if` is part of a longer chain.
        if a == b || self.code.parent(node).is_some_and(|p| p.kind() == "if_statement") {
            return;
        }
        let Some(inner) = children(condition).into_iter().next().filter(|_| children(condition).len() == 1) else { return };
        let value = self.text(inner).to_owned();
        let simple = matches!(inner.kind(), "identifier" | "method_invocation" | "field_access" | "parenthesized_expression");
        let new = match (a, simple) {
            (true, _) => format!("return {value};"),
            (false, true) => format!("return !{value};"),
            (false, false) => format!("return !({value});"),
        };
        let range = node.start_byte()..other.or(after).map_or(node.end_byte(), |n| n.end_byte());
        let fix = Fix { title: "Return the condition".into(), range, text: new };
        let problem = self.add(Rule::Style, node.start_byte()..node.start_byte() + 2, Severity::Hint, "This can be one return".into(), "The condition is already `true` or `false`, so it can be returned directly.".into());
        problem.fixes.push(fix);
    }

    fn binary(&mut self, node: Node) {
        let (Some(left), Some(right), Some(operator)) = (node.child_by_field_name("left"), node.child_by_field_name("right"), node.child_by_field_name("operator")) else { return };
        let sign = self.text(operator).to_owned();
        let (a, b) = (self.text(left).to_owned(), self.text(right).to_owned());
        let simple = |n: Node| matches!(n.kind(), "identifier" | "field_access" | "this");
        if a == b && simple(left) && matches!(sign.as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "-" | "/") {
            // The usual test for NaN.
            let number = self.sure(left).map(|t| unboxed(&t));
            if sign != "-" && sign != "/" && !matches!(number, Some(Type::Primitive("double" | "float"))) {
                self.warn(Rule::Suspicious, node, "Both sides are the same", format!("`{a}` is compared with itself, so the result never changes. One side is probably wrong."));
            }
            return;
        }
        if matches!(sign.as_str(), "==" | "!=") {
            for (flag, other) in [(left, right), (right, left)] {
                if matches!(flag.kind(), "true" | "false") && self.sure(other) == Some(Type::Primitive("boolean")) {
                    let same = (flag.kind() == "true") == (sign == "==");
                    let text = self.text(other).to_owned();
                    let simple = matches!(other.kind(), "identifier" | "method_invocation" | "field_access" | "parenthesized_expression");
                    let new = match (same, simple) {
                        (true, _) => text,
                        (false, true) => format!("!{text}"),
                        (false, false) => format!("!({text})"),
                    };
                    let fix = Fix { title: format!("Change to {new}"), range: node.byte_range(), text: new };
                    self.add(Rule::Style, node.byte_range(), Severity::Hint, "The comparison is not needed".into(), "The value is already `true` or `false`.".into()).fixes.push(fix);
                    return;
                }
            }
            let types = (self.sure(left), self.sure(right));
            if let (Some(l), Some(r)) = &types {
                let wrapped = |t: &Type| matches!(t, Type::Class { .. }) && unboxed(t) != *t;
                if wrapped(l) && wrapped(r) && l == r && *l != Type::class("java/lang/Boolean") {
                    let not = if sign == "!=" { "!" } else { "" };
                    let fix = simple(left).then(|| Fix { title: "Compare with equals()".into(), range: node.byte_range(), text: format!("{not}{a}.equals({b})") });
                    let details = format!("`{l}` is an object, and `{sign}` only looks whether both are the same object. That works for small numbers such as 100, and then suddenly not anymore for larger ones.");
                    self.warn(Rule::ComparedTexts, node, &format!("{l} objects are compared with '{sign}'"), details).fixes.extend(fix);
                }
            }
            self.size(node, left, right, &sign);
        } else if matches!(sign.as_str(), ">" | "<") {
            self.size(node, left, right, &sign);
        } else if sign == "+" {
            let void = [left, right].into_iter().find(|n| n.kind() == "method_invocation" && self.sure(*n) == Some(Type::Primitive("void")));
            if let Some(void) = void {
                self.error(void, "This method returns nothing".into(), "Its type is `void`, so there is no value that could be added.".into());
            }
        }
        if matches!(sign.as_str(), "-" | "*" | "/" | "%" | "<" | ">" | "<=" | ">=") {
            for side in [left, right] {
                let Some(ty) = self.sure(side) else { continue };
                if !matches!(unboxed(&ty), Type::Primitive(p) if is_number(p)) {
                    self.error(side, format!("'{sign}' needs numbers, but this is {ty}"), format!("This is {}. {}", described(&ty), if matches!(sign.as_str(), "<" | ">" | "<=" | ">=") { "Objects are compared with methods such as `compareTo`." } else { "Only numbers can be calculated with." }));
                    return;
                }
            }
        }
    }

    /// `list.size() == 0`
    fn size(&mut self, node: Node, left: Node, right: Node, sign: &str) {
        if self.text(right) != "0" || left.kind() != "method_invocation" {
            return;
        }
        let empty = match sign {
            "==" => true,
            "!=" | ">" => false,
            _ => return,
        };
        let (Some(object), Some(name)) = (left.child_by_field_name("object"), left.child_by_field_name("name")) else { return };
        let asks = matches!(self.text(name), "size" | "length") && arguments(left).is_empty();
        let Some(ty) = self.sure(object).filter(|_| asks) else { return };
        if !self.code.ws.members(&ty).methods.iter().any(|(_, m)| m.name == "isEmpty" && m.params.is_empty() && m.ret == Type::Primitive("boolean")) {
            return;
        }
        let new = format!("{}{}.isEmpty()", if empty { "" } else { "!" }, self.text(object));
        let fix = Fix { title: format!("Change to {new}"), range: node.byte_range(), text: new };
        self.add(Rule::Style, node.byte_range(), Severity::Hint, "isEmpty() says this better".into(), format!("`{ty}` has `isEmpty()`, which is easier to read, and faster for some collections.")).fixes.push(fix);
    }

    /// `double x = a / b` with two whole numbers.
    fn divided(&mut self, ty: Node, value: Node) {
        if !matches!(self.text(ty), "double" | "float") || value.kind() != "binary_expression" || value.child_by_field_name("operator").is_none_or(|o| self.text(o) != "/") {
            return;
        }
        let (Some(left), Some(right)) = (value.child_by_field_name("left"), value.child_by_field_name("right")) else { return };
        let whole = |n: Node| self.sure(n).is_some_and(|t| matches!(unboxed(&t), Type::Primitive("int" | "long" | "short" | "byte")));
        if whole(left) && whole(right) {
            let to = self.text(ty).to_owned();
            let fix = Fix { title: format!("Divide as {to}"), range: left.start_byte()..left.start_byte(), text: format!("({to}) ") };
            self.warn(Rule::Suspicious, value, "The part behind the point gets lost", format!("Both numbers are whole, so the result is a whole number as well: `7 / 2` is `3`. It only becomes a `{to}` after that.")).fixes.push(fix);
        }
    }

    fn diamond(&mut self, ty: Node, value: Node) {
        if ty.kind() != "generic_type" || value.kind() != "object_creation_expression" || children(value).iter().any(|c| c.kind() == "class_body") {
            return;
        }
        let (Some(declared), Some(made)) = (type_arguments(ty), value.child_by_field_name("type").and_then(type_arguments)) else { return };
        if self.text(made) == "<>" || self.text(declared) != self.text(made) {
            return;
        }
        let fix = Fix { title: "Change to <>".into(), range: made.byte_range(), text: "<>".into() };
        self.add(Rule::Style, made.byte_range(), Severity::Hint, "Java knows these types already".into(), "They are the same as those of the variable, so `<>` is enough.".into()).fixes.push(fix);
    }

    fn raw(&mut self, ty: Node) {
        if ty.kind() != "type_identifier" {
            return;
        }
        let Some(Type::Class { name, .. }) = self.code.type_of_node(ty) else { return };
        let Some(class) = self.code.ws.class(&name).filter(|c| !c.type_params.is_empty()) else { return };
        let simple = simple_name(&name).to_owned();
        let params: Vec<&str> = class.type_params.iter().map(|p| p.name.as_str()).collect();
        let details = format!("`{simple}<{}>` says what is inside. Without that, Java can't check it, and wrong values only show up while the program runs.", params.join(", "));
        let fix = Fix { title: format!("Change to {simple}<{}>", vec!["?"; params.len()].join(", ")), range: ty.end_byte()..ty.end_byte(), text: format!("<{}>", vec!["?"; params.len()].join(", ")) };
        self.warn(Rule::Style, ty, &format!("'{simple}' is used without its types"), details).fixes.push(fix);
    }

    fn cast(&mut self, node: Node) {
        let (Some(ty), Some(value)) = (node.child_by_field_name("type"), node.child_by_field_name("value")) else { return };
        let (Some(to), Some(from)) = (self.code.type_of_node(ty), self.sure(value)) else { return };
        // Generic arguments may be the reason for it.
        let plain = |t: &Type| !matches!(t, Type::Class { args, .. } if !args.is_empty());
        if to == from && plain(&to) && self.text(ty) != "var" {
            let fix = Fix { title: "Remove the cast".into(), range: node.byte_range(), text: self.text(value).to_owned() };
            self.add(Rule::Style, node.start_byte()..value.start_byte(), Severity::Hint, "The cast is not needed".into(), format!("The value is {} already.", described(&from))).fixes.push(fix);
            return;
        }
        let number = |t: &Type| matches!(unboxed(t), Type::Primitive(p) if is_number(p));
        let ws = self.code.ws;
        let is_final = |t: &Type| class_name(t).and_then(|n| ws.class(n)).is_some_and(|c| c.flags & FINAL != 0);
        let impossible = match (&to, &from) {
            (Type::Primitive(_), Type::Primitive(_)) => number(&to) != number(&from),
            (Type::Primitive(_), Type::Class { .. }) => is_final(&from) && unboxed(&from) == from,
            (Type::Class { .. }, Type::Class { .. }) => {
                let interface = |t: &Type| class_name(t).and_then(|n| ws.class(n)).is_some_and(|c| c.flags & INTERFACE != 0);
                let related = !self.clash(&to, &from) || !self.clash(&from, &to);
                !related && ((!interface(&to) && !interface(&from)) || is_final(&to) || is_final(&from))
            }
            _ => false,
        };
        if impossible {
            let fixes = self.conversions(&to, &from, value);
            self.error(node, format!("{from} can never be {to}"), format!("A cast only looks at a value in another way. This is {}, which has nothing in common with `{to}`.", described(&from))).fixes.extend(fixes);
        }
    }

    /// `text.trim();` without using the result.
    fn useless(&mut self, node: Node) {
        const RETURNS_NEW: [&str; 18] = [
            "trim", "strip", "replace", "replaceAll", "substring", "toLowerCase", "toUpperCase", "concat", "repeat", "formatted", "split", "indent",
            "equals", "isEmpty", "length", "contains", "startsWith", "endsWith",
        ];
        if self.code.parent(node).is_none_or(|p| p.kind() != "expression_statement") {
            return;
        }
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        let word = self.text(name).to_owned();
        if !RETURNS_NEW.contains(&word.as_str()) || self.sure(object).as_ref().and_then(class_name) != Some(STRING) {
            return;
        }
        let keeps = object.kind() == "identifier" && self.sure(node).as_ref().and_then(class_name) == Some(STRING);
        let object_text = self.text(object).to_owned();
        let fix = keeps.then(|| Fix { title: format!("Store it in {object_text}"), range: node.start_byte()..node.start_byte(), text: format!("{object_text} = ") });
        self.warn(Rule::Suspicious, name, &format!("The result of '{word}' is not used"), "A String never changes. This method gives back a new value, and nobody takes it, so the line does nothing.".into()).fixes.extend(fix);
    }

    fn equals(&mut self, node: Node) {
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        let args = arguments(node);
        let [arg] = args.as_slice() else { return };
        if self.text(name) != "equals" {
            return;
        }
        let (Some(a), Some(b)) = (self.sure(object), self.sure(*arg)) else { return };
        let b = boxed(&b);
        let ws = self.code.ws;
        let is_final = |t: &Type| class_name(t).and_then(|n| ws.class(n)).is_some_and(|c| c.flags & FINAL != 0);
        // Others may have a subclass that is both.
        let both = (is_final(&a) || is_final(&b)) && matches!((&a, &b), (Type::Class { .. }, Type::Class { .. }));
        if both && self.clash(&a, &b) && self.clash(&b, &a) {
            self.warn(Rule::Suspicious, name, "This is never equal", format!("The left side is {}, and the right side is {}. Objects of different classes are practically never equal, so this is always `false`.", described(&a), described(&b)));
        }
    }

    fn simpler_call(&mut self, node: Node) {
        let (Some(object), Some(name)) = (node.child_by_field_name("object"), node.child_by_field_name("name")) else { return };
        if self.sure(object).as_ref().and_then(class_name) != Some(STRING) {
            return;
        }
        let args = arguments(node);
        let object_text = self.text(object).to_owned();
        match (self.text(name), args.as_slice()) {
            ("toString", []) => {
                let fix = Fix { title: "Remove toString()".into(), range: object.end_byte()..node.end_byte(), text: String::new() };
                self.add(Rule::Style, name.byte_range(), Severity::Hint, "It is a String already".into(), "`toString()` of a String gives back the same String.".into()).fixes.push(fix);
            }
            ("equals", [arg]) if self.text(*arg) == "\"\"" => {
                let fix = Fix { title: "Change to isEmpty()".into(), range: node.byte_range(), text: format!("{object_text}.isEmpty()") };
                self.add(Rule::Style, node.byte_range(), Severity::Hint, "isEmpty() says this better".into(), "`isEmpty()` does the same and is easier to read.".into()).fixes.push(fix);
            }
            _ => {}
        }
    }

    /// `@Override` where it is wrong or missing.
    fn overrides(&mut self, method: Node) {
        let code = self.code;
        let Some(name) = method.child_by_field_name("name") else { return };
        let word = self.text(name).to_owned();
        let first = children(method).into_iter().next().filter(|m| m.kind() == "modifiers");
        let modifiers = first.map_or("", |m| self.text(m)).to_owned();
        let has = has_override(code.src, method);
        let count = method.child_by_field_name("parameters").map_or(0, |p| children(p).into_iter().filter(|c| c.kind().ends_with("_parameter")).count());
        let hidden = hidden_bodies(code, method);
        let supers: Vec<Type> = match hidden.first() {
            Some(body) => super_types(code, *body),
            None => {
                let Some(own) = code.class_around(method).and_then(|c| code.ws.class(&c)) else { return };
                // Records write their own accessors.
                if own.supers.iter().any(|s| *s == Type::class("java/lang/Record")) && count == 0 {
                    return;
                }
                own.supers.clone()
            }
        };
        if supers.iter().any(|t| !self.is_complete(t)) {
            return;
        }
        let object = Type::object();
        let all = supers.iter().chain([&object]).flat_map(|t| code.ws.members(t).methods.iter().filter(|(_, m)| m.name == word).cloned().collect::<Vec<_>>());
        let inherited: Vec<_> = all.filter(|(_, m)| m.flags & (PRIVATE | STATIC) == 0).collect();
        let same = inherited.iter().find(|(_, m)| m.params.len() == count);
        if has && same.is_none() {
            let details = match inherited.first() {
                Some((c, m)) => format!("`@Override` says that this replaces an inherited method. The one in `{}` looks different: `{}{}`.", simple_name(&c.name), m.name, m.params_text()),
                None => "`@Override` says that this replaces an inherited method, but no class or interface above has one with this name.".into(),
            };
            self.error(name, format!("'{word}' overrides nothing"), details);
        } else if let Some((class, m)) = same.filter(|_| !has && hidden.is_empty() && !modifiers.split_whitespace().any(|w| w == "private" || w == "static")) {
            // Only if the parameters are surely the same.
            let own = code.class_around(method).and_then(|c| code.ws.class(&c));
            let own = own.and_then(|c| c.methods.iter().find(|o| o.at == Some(name.start_byte())).cloned());
            let equal = own.is_some_and(|o| o.params.iter().zip(&m.params).all(|(a, b)| a.ty == b.ty));
            if equal {
                let start = method.start_byte();
                let line = code.src[..start].rfind('\n').map_or(0, |i| i + 1);
                let indent = &code.src[line..start];
                let gap = if indent.trim().is_empty() { format!("\n{indent}") } else { " ".into() };
                let fix = Fix { title: "Add @Override".into(), range: start..start, text: format!("@Override{gap}") };
                let details = format!("This replaces `{word}` from `{}`. With `@Override`, Java tells you if that one ever changes its name or parameters.", simple_name(&class.name));
                self.add(Rule::Style, name.byte_range(), Severity::Hint, "@Override is missing".into(), details).fixes.push(fix);
            }
        }
    }

    fn is_checked(&self, ty: &Type) -> bool {
        let all = self.code.ws.hierarchy(ty);
        let has = |name: &str| all.iter().any(|(c, _)| c.name == name);
        is_known(self.code.ws, ty) && has("java/lang/Throwable") && !has("java/lang/RuntimeException") && !has("java/lang/Error")
    }

    fn thrown(&mut self, node: Node) {
        let Some(value) = children(node).into_iter().find(|c| !c.kind().ends_with("comment")) else { return };
        let Some(ty) = self.sure(value).filter(|_| value.kind() == "object_creation_expression") else { return };
        let all = self.code.ws.hierarchy(&ty);
        if !all.iter().any(|(c, _)| c.name == "java/lang/Throwable") {
            self.error(value, format!("{ty} can't be thrown"), "Only exceptions can be thrown, which are classes that extend `Throwable`.".into());
            return;
        }
        self.unhandled(node, value, vec![ty]);
    }

    fn exceptions(&mut self, call: Node, name: Node) {
        let count = arguments(call).len();
        let all = self.code.overloads(call);
        let mut fitting = all.iter().filter(|(_, _, m)| takes(m, count)).map(|(_, _, m)| &m.throws);
        let Some(first) = fitting.next() else { return };
        // Which overload runs must not matter.
        if first.is_empty() || fitting.any(|t| t != first) {
            return;
        }
        let types = first.clone();
        self.unhandled(call, name, types);
    }

    /// Exceptions that need a `catch` or `throws`, and have neither.
    fn unhandled(&mut self, node: Node, mark: Node, types: Vec<Type>) {
        let code = self.code;
        let mut left: Vec<Type> = types.into_iter().filter(|t| self.is_checked(t)).collect();
        if left.is_empty() {
            return;
        }
        let covers = |by: &Type, ty: &Type| code.ws.hierarchy(ty).iter().any(|(c, _)| Some(c.name.as_str()) == class_name(by));
        let (mut current, mut method, mut statement) = (node, None, None);
        while let Some(parent) = code.parent(current) {
            match parent.kind() {
                "try_statement" | "try_with_resources_statement" if current.kind() != "catch_clause" && current.kind() != "finally_clause" => {
                    for clause in children(parent).into_iter().filter(|c| c.kind() == "catch_clause") {
                        let types = children(clause).into_iter().filter(|c| c.kind() == "catch_formal_parameter").flat_map(children);
                        for ty in types.filter(|c| c.kind() == "catch_type").flat_map(children) {
                            let Some(by) = code.type_of_node(ty).filter(|t| is_known(code.ws, t)) else { return };
                            left.retain(|t| !covers(&by, t));
                        }
                    }
                }
                "method_declaration" | "constructor_declaration" => {
                    for list in children(parent).into_iter().filter(|c| c.kind() == "throws") {
                        for ty in children(list) {
                            let Some(by) = code.type_of_node(ty).filter(|t| is_known(code.ws, t)) else { return };
                            left.retain(|t| !covers(&by, t));
                        }
                    }
                    method = Some(parent);
                    break;
                }
                // Here it depends on what the lambda or field is for.
                "lambda_expression" | "static_initializer" | "field_declaration" => return,
                kind if kind.ends_with("_body") && kind != "constructor_body" => return,
                "block" | "constructor_body" if statement.is_none() => statement = Some(current),
                _ => {}
            }
            current = parent;
        }
        let (Some(method), Some(first)) = (method, left.first()) else { return };
        let name = first.to_string();
        let names: Vec<String> = left.iter().map(ToString::to_string).collect();
        let what = if node.kind() == "throw_statement" { "This" } else { "This call" };
        let details = format!("{what} can fail with `{}`, and Java wants you to say what happens then. Either catch it here, or add `throws` so that the caller takes care of it.", names.join("` or `"));
        let mut fixes = Vec::new();
        let body = method.child_by_field_name("body");
        let existing = children(method).into_iter().find(|c| c.kind() == "throws");
        // Overriding methods can't throw more than the one they replace.
        if let (Some(body), false) = (body, has_override(code.src, method)) {
            let (at, text) = match existing {
                Some(list) => (list.end_byte(), format!(", {}", names.join(", "))),
                None => {
                    let end = code.src[..body.start_byte()].trim_end().len();
                    (end, format!(" throws {}", names.join(", ")))
                }
            };
            fixes.push(Fix { title: "Add throws to the method".into(), range: at..at, text });
        }
        if let Some(s) = statement.filter(|s| matches!(s.kind(), "expression_statement" | "throw_statement" | "return_statement") && !text(*s, code.src).contains("\"\"\"")) {
            let line = code.src[..s.start_byte()].rfind('\n').map_or(0, |i| i + 1);
            let whole = &code.src[line..s.start_byte()];
            let outer = &whole[..whole.len() - whole.trim_start_matches([' ', '\t']).len()];
            let step = if outer.contains('\t') { "\t" } else { "    " };
            let inner = text(s, code.src).replace('\n', &format!("\n{step}"));
            let new = format!("try {{\n{outer}{step}{inner}\n{outer}}} catch ({} e) {{\n{outer}{step}throw new RuntimeException(e);\n{outer}}}", names.join(" | "));
            fixes.push(Fix { title: "Surround with try and catch".into(), range: s.byte_range(), text: new });
        }
        self.add(Rule::Exceptions, mark.byte_range(), Severity::Error, format!("{name} is not handled"), details).fixes.extend(fixes);
    }
}

fn type_arguments(node: Node<'_>) -> Option<Node<'_>> {
    children(node).into_iter().find(|c| c.kind() == "type_arguments")
}

fn described(ty: &Type) -> String {
    match ty {
        Type::Primitive("void") => "nothing (`void`)".into(),
        _ => format!("of type `{ty}`"),
    }
}

fn list(names: &[String]) -> String {
    names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" or ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, syntax::JavaParser, workspace::tests::project};
    use std::path::Path;

    const MORE: &[(&str, &str)] = &[
        ("ex1", "package java.lang; public class Throwable { public String getMessage() {} }"),
        ("ex2", "package java.lang; public class Exception extends Throwable { public Exception() {} public Exception(String s) {} }"),
        ("ex3", "package java.lang; public class RuntimeException extends Exception { public RuntimeException(Throwable t) {} }"),
        ("ex4", "package java.io; public class IOException extends Exception { public IOException() {} }"),
        ("cl", "package java.lang; public interface AutoCloseable { }"),
        ("db", "package java.lang; public final class Double { }"),
        ("bo", "package java.lang; public final class Boolean { }"),
        ("s2", "package lib; public final class Text { public static int count; private int secret; public final int size = 1; public boolean isEmpty() {} public int size() {} public static Text of(String s) {} public void add(int n, String s) {} public void add(Text t) {} public void read() throws java.io.IOException {} public int length; private void hidden() {} }"),
        ("s3", "package lib; public abstract class Shape { public abstract double area(); } class Hidden { }"),
    ];

    fn problems(src: &str) -> Vec<Problem> {
        let mut files = LIBRARY.to_vec();
        files.extend(MORE);
        files.push(("T.java", src));
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        assert!(!tree.root_node().has_error(), "{src}");
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        check(&code)
    }

    fn class(body: &str) -> String {
        format!("import java.util.*; import java.io.IOException; import lib.*; class T {{ int count; static int total; final int fixed = 1; void go() {{ }} static void run(int n, String s, Text text, List<String> names, double d) {{ {body} }} }}")
    }

    /// What is marked, and the message.
    fn found(body: &str) -> Vec<(String, String)> {
        let src = class(body);
        problems(&src).into_iter().map(|p| (src[p.range].to_owned(), p.message)).collect()
    }

    fn one(body: &str, mark: &str, message: &str) {
        assert_eq!(found(body), [(mark.to_owned(), message.to_owned())], "{body}");
    }

    /// The code after the first fix.
    fn fixed(body: &str) -> String {
        let mut src = class(body);
        let all = problems(&src);
        let fix = all[0].fixes.first().unwrap_or_else(|| panic!("{all:?}")).clone();
        src.replace_range(fix.range, &fix.text);
        let at = src.find("double d) { ").unwrap() + 12;
        src[at..].strip_suffix(" } }").unwrap().to_owned()
    }

    #[test]
    fn names_that_do_not_exist() {
        one("int a = nme;", "nme", "Cannot find 'nme'");
        one("text.sizes();", "sizes", "There is no method 'sizes' in Text");
        one("nothing();", "nothing", "There is no method 'nothing' in T");
        one("int a = text.lenght;", "lenght", "There is no field 'lenght' in Text");
        assert_eq!(fixed("text.sizes();"), "text.size();");
        assert_eq!(fixed("int a = text.lenght;"), "int a = text.length;");
        assert_eq!(fixed("int a = naems.size();"), "int a = names.size();");
    }

    #[test]
    fn arguments_that_do_not_fit() {
        one("text.size(1);", "1", "'size' needs 0 arguments, not 1");
        one("text.add();", "()", "'add' can't be called with 0 arguments");
        one("text.add(s, s);", "s", "'add' needs int here, not String");
        one("Text.of(n);", "n", "'of' needs String here, not int");
        one("new Exception(n);", "n", "'Exception' needs String here, not int");
        assert_eq!(fixed("Text.of(n);"), "Text.of(String.valueOf(n));");
    }

    #[test]
    fn values_that_do_not_fit() {
        one("int a = s;", "s", "Needs int, but this is String");
        one("String a = n;", "n", "Needs String, but this is int");
        one("int a = d;", "d", "Needs int, but this is double");
        one("n = text;", "text", "Needs int, but this is Text");
        one("int a = null;", "null", "int can't be null");
        one("int a = names.forEach(null);", "names.forEach(null)", "Needs int, but this is void");
        one("if (n) { }", "n", "Needs a condition, but this is int");
        one("if (n = 1) { }", "n = 1", "This stores a value instead of comparing");
        one("return n;", "n", "A void method can't return a value");
        one("int a = (int) text;", "(int) text", "Text can never be int");
        one("int a = n * s;", "s", "'*' needs numbers, but this is String");
        assert_eq!(fixed("int a = s;"), "int a = Integer.parseInt(s);");
        assert_eq!(fixed("int a = d;"), "int a = (int) d;");
        assert_eq!(fixed("if (n = 1) { }"), "if (n == 1) { }");
    }

    #[test]
    fn objects_and_classes_are_different() {
        one("count = 1;", "count", "'count' needs an object of T");
        one("go();", "go", "'go' needs an object of T");
        one("Text.size();", "size", "'size' needs an object of Text");
        one("new Shape();", "Shape", "'Shape' is abstract");
        one("List<String> l = new List<>();", "List<>", "'List' is an interface");
        one("text.hidden();", "hidden", "'hidden' is private in Text");
        one("int a = text.secret;", "secret", "'secret' is private in Text");
        one("text.size = 2;", "size", "'size' is final");
        one("final int a = 1; a = 2;", "a", "'a' is final");
        one("n.trim();", "trim", "int has no methods");
        one("int a = new int[2].size;", "size", "Arrays have no field 'size'");
    }

    #[test]
    fn exceptions_need_a_plan() {
        one("text.read();", "read", "IOException is not handled");
        one("throw new IOException();", "new IOException()", "IOException is not handled");
        for fine in [
            "try { text.read(); } catch (IOException e) { }",
            "try { text.read(); } catch (Exception e) { }",
            "throw new RuntimeException(null);",
        ] {
            assert_eq!(found(fine), [], "{fine}");
        }
        assert!(found("try { } catch (IOException e) { text.read(); }").len() == 1, "the catch itself is not inside");
        let src = class("text.read();");
        let fixes = problems(&src).remove(0).fixes;
        let apply = |i: usize| {
            let mut out = src.clone();
            out.replace_range(fixes[i].range.clone(), &fixes[i].text);
            out
        };
        assert!(apply(0).contains("double d) throws IOException {"), "{}", apply(0));
        assert!(apply(1).contains("try {\n    text.read();\n} catch (IOException e) {"), "{}", apply(1));
        assert!((0..2).all(|i| problems(&apply(i)).is_empty()));
    }

    #[test]
    fn code_that_is_probably_wrong() {
        one("s.trim();", "trim", "The result of 'trim' is not used");
        one("if (n > 1); total = 2;", ";", "This ; ends the if");
        one("boolean b = n == n;", "n == n", "Both sides are the same");
        one("double a = n / 2;", "n / 2", "The part behind the point gets lost");
        one("n = n;", "n = n", "The variable is assigned to itself");
        assert_eq!(fixed("s.trim();"), "s = s.trim();");
        assert_eq!(fixed("double a = n / 2;"), "double a = (double) n / 2;");
    }

    #[test]
    fn simpler_ways_to_write_it() {
        assert_eq!(fixed("boolean b = text.size() == 0;"), "boolean b = text.isEmpty();");
        assert_eq!(fixed("boolean b = text.size() > 0;"), "boolean b = !text.isEmpty();");
        assert_eq!(fixed("String a = s.toString();"), "String a = s;");
        assert_eq!(fixed("int a = (int) n;"), "int a = n;");
        assert_eq!(fixed("if (text.isEmpty() == false) { }"), "if (!text.isEmpty()) { }");
        assert_eq!(fixed("List<String> a = new ArrayList<String>();"), "List<String> a = new ArrayList<>();");
        assert_eq!(fixed("List a = names;"), "List<?> a = names;");
        let src = "class T { boolean f(int a) { if (a > 1) return true; return false; } }";
        let all = problems(src);
        let mut after = src.to_owned();
        after.replace_range(all[0].fixes[0].range.clone(), &all[0].fixes[0].text);
        assert_eq!(after, "class T { boolean f(int a) { return a > 1; } }");
    }

    #[test]
    fn overriding_is_checked() {
        let of = |src: &str| -> Vec<String> { problems(src).into_iter().map(|p| p.message).collect() };
        assert_eq!(of("class T extends lib.Shape { @Override public double aera() { return 1; } public double area() { return 1; } }"), ["'aera' overrides nothing", "@Override is missing"]);
        assert!(of("class T extends lib.Shape { @Override public double area() { return 1; } @Override public String toString() { return null; } } record R(int a) { @Override public int a() { return 1; } }").is_empty());
    }

    #[test]
    fn working_code_is_left_alone() {
        for body in [
            "byte b = 1; char c = 65; long l = n; double e = n; float f = 1;",
            "Integer i = n; int j = i; Object o = n; Object[] p = { 1 }; o = names;",
            "String a = s + n; a += n; n += d; String b = null; if (b == null) { }",
            "var x = names.get(0); x.trim().length(); names.forEach(z -> z.trim().length());",
            "if (s instanceof String t && t.length() > 1) { } if (!(s instanceof String u)) return; u.length();",
            "total = 1; T t = new T(); t.count = 2; t.go(); Text.count = 1;",
            "Shape q = new Shape() { public double area() { return n; } }; q.area();",
            "for (String z : names) { total = z.length(); } List<String> l = new ArrayList<>();",
            "switch (n) { case 1: int k = 2; break; case 2: k = 3; }",
            "Runnable2 r = null; unknown.foo(); r.bar();",
            "int[] a = new int[2]; a[0] = a.length; a.clone();",
            "text.add(text); text.add(1, s); text.add(1, null);",
            "char c = s.length() > 1 ? 'a' : 'b'; int i = 'a'; i = c;",
        ] {
            let all: Vec<_> = found(body).into_iter().filter(|(_, m)| !m.contains("unknown") && !m.contains("used without")).collect();
            assert_eq!(all, [], "{body}");
        }
    }
}

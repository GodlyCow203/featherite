//! Statements: new variables, loops, exceptions and ways out.

use tree_sitter::Node;

use super::{types::is_reference, Attr, Jump, Thrown};
use crate::{
    checks::{Fix, Rule, Severity},
    flow,
    names::has_override,
    source::{children, text, with_dimensions},
    types::{simple_name, Type},
};

fn parts(node: Node<'_>) -> Vec<Node<'_>> {
    children(node).into_iter().filter(|c| !c.kind().ends_with("comment")).collect()
}

fn is_final(node: Node, src: &str) -> bool {
    children(node).into_iter().find(|c| c.kind() == "modifiers").is_some_and(|m| text(m, src).split_whitespace().any(|w| w == "final"))
}

impl<'a> Attr<'_, 'a> {
    pub(super) fn block(&mut self, node: Node<'a>) {
        self.push_block();
        for s in parts(node) {
            self.statement(s);
        }
        self.pop_block();
    }

    /// A statement with a scope of its own.
    fn body(&mut self, node: Option<Node<'a>>) {
        if let Some(n) = node {
            self.push_block();
            self.statement(n);
            self.pop_block();
        }
    }

    pub(super) fn statement(&mut self, node: Node<'a>) {
        if node.is_error() {
            return;
        }
        let before = self.out.len();
        self.statement_inner(node);
        // In a line that is not finished, nobody can say what is wrong. What
        // is inside of a block has been looked at on its own.
        let simple = matches!(node.kind(), "expression_statement" | "local_variable_declaration" | "return_statement" | "throw_statement" | "assert_statement" | "yield_statement" | "explicit_constructor_invocation");
        if simple && node.has_error() {
            self.out.truncate(before);
        }
    }

    fn statement_inner(&mut self, node: Node<'a>) {
        let src = self.code.src;
        let field = |name: &str| node.child_by_field_name(name);
        match node.kind() {
            "block" | "constructor_body" => self.block(node),
            "expression_statement" => self.expression_statement(node),
            "local_variable_declaration" => self.local_variables(node),
            "explicit_constructor_invocation" => self.other_constructor(node),
            "if_statement" => {
                if let Some(c) = field("condition") {
                    self.condition(c);
                }
                let (t, f) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
                let (yes, no) = (field("consequence"), field("alternative"));
                self.push_block();
                self.bring_in(t.clone());
                self.body(yes);
                self.pop_block();
                self.push_block();
                self.bring_in(f.clone());
                self.body(no);
                self.pop_block();
                // `if (!(o instanceof A a)) return;` keeps `a` in reach.
                let yes_ends = yes.is_some_and(|n| flow::leaves(n, src));
                let no_ends = no.is_some_and(|n| flow::leaves(n, src));
                match (yes_ends, no_ends) {
                    (true, false) => self.bring_in(f),
                    (false, true) => self.bring_in(t),
                    _ => {}
                }
            }
            "while_statement" => {
                if let Some(c) = field("condition") {
                    self.condition(c);
                }
                let (t, f) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
                self.push_block();
                self.bring_in(t);
                self.looped(field("body"));
                self.pop_block();
                if !flow::breaks_out(node, src) {
                    self.bring_in(f);
                }
            }
            "do_statement" => {
                self.looped(field("body"));
                if let Some(c) = field("condition") {
                    self.condition(c);
                }
                let f = std::mem::take(&mut self.when_false);
                if !flow::breaks_out(node, src) {
                    self.bring_in(f);
                }
            }
            "for_statement" => {
                self.push_block();
                for n in node.children_by_field_name("init", &mut node.walk()).collect::<Vec<_>>() {
                    if n.kind() == "local_variable_declaration" { self.statement(n) } else if n.is_named() {
                        self.expr(n, None);
                    }
                }
                let (mut t, mut f) = (Vec::new(), Vec::new());
                if let Some(c) = field("condition") {
                    self.condition(c);
                    (t, f) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
                }
                self.push_block();
                self.bring_in(t);
                for n in node.children_by_field_name("update", &mut node.walk()).filter(|n| n.is_named()).collect::<Vec<_>>() {
                    self.expr(n, None);
                }
                self.looped(field("body"));
                self.pop_block();
                self.pop_block();
                if !flow::breaks_out(node, src) {
                    self.bring_in(f);
                }
            }
            "enhanced_for_statement" => self.for_each(node),
            "labeled_statement" => {
                let all = parts(node);
                let Some(label) = all.first().map(|n| text(*n, src).to_owned()) else { return };
                let Some(inner) = all.get(1) else { return };
                let is_loop = matches!(inner.kind(), "while_statement" | "do_statement" | "for_statement" | "enhanced_for_statement" | "labeled_statement");
                self.jumps.push(Jump::Label(label, is_loop));
                self.statement(*inner);
                self.jumps.pop();
            }
            "break_statement" | "continue_statement" => self.jump(node),
            "return_statement" => self.returned(node),
            "yield_statement" => {
                if let Some(value) = parts(node).first() {
                    self.gives(*value);
                }
            }
            "throw_statement" => self.thrown(node),
            "assert_statement" => {
                let all = parts(node);
                if let Some(c) = all.first() {
                    self.condition(*c);
                }
                if let Some(message) = all.get(1) {
                    let ty = self.expr(*message, None);
                    if ty == Type::Primitive("void") {
                        self.mismatch(*message, &ty, &Type::object(), "the message");
                    }
                }
            }
            "synchronized_statement" => {
                if let Some(value) = parts(node).first().filter(|n| n.kind() == "parenthesized_expression") {
                    let ty = self.expr(*value, None);
                    if !is_reference(&ty) && ty != Type::Unknown {
                        let shown = self.shown(&ty);
                        self.error(*value, format!("{shown} is not an object"), "`synchronized` needs an object that it can lock.".into());
                    }
                }
                if let Some(b) = field("body") {
                    self.statement(b);
                }
            }
            "try_statement" | "try_with_resources_statement" => self.tried(node),
            "switch_expression" | "switch_statement" => {
                self.switch(node, None, None);
            }
            _ if crate::infer::is_class(node) => self.class_declaration(node),
            _ => {}
        }
    }

    fn looped(&mut self, body: Option<Node<'a>>) {
        self.jumps.push(Jump::Loop);
        self.body(body);
        self.jumps.pop();
    }

    pub(super) fn local_variables(&mut self, node: Node<'a>) {
        let src = self.code.src;
        let Some(written) = node.child_by_field_name("type") else { return };
        let var = text(written, src) == "var" && self.type_named("var").is_none();
        let is_final = is_final(node, src);
        let ty = if var { Type::Unknown } else { self.ty(written) };
        let all: Vec<Node> = children(node).into_iter().filter(|c| c.kind() == "variable_declarator").collect();
        if ty == Type::Primitive("void") {
            self.error(written, "A variable can't be void".into(), "`void` means that there is no value, so nothing could be stored.".into());
        }
        if var && all.len() > 1 {
            self.error(written, "'var' works for one variable only".into(), "Write one line for each variable.".into());
        }
        for d in all {
            let Some(name) = d.child_by_field_name("name") else { continue };
            let value = d.child_by_field_name("value");
            if !var {
                let ty = with_dimensions(ty.clone(), d, src);
                // It can be used in its own value, though it has none yet.
                let id = self.declare(name, ty.clone(), is_final, value.is_some(), None);
                if let Some(v) = value {
                    self.expr_to(v, &ty, "the variable");
                    let simple = matches!(&ty, Type::Primitive(_)) || ty == Type::class("java/lang/String");
                    if is_final && simple {
                        self.vars[id].constant = self.constant(v);
                    }
                }
                continue;
            }
            let ty = self.inferred(name, value);
            self.declare(name, ty, is_final, value.is_some(), None);
        }
    }

    /// The type of `var x = value`.
    fn inferred(&mut self, name: Node<'a>, value: Option<Node<'a>>) -> Type {
        let word = text(name, self.code.src).to_owned();
        let no = |s: &mut Self, at: Node<'a>, why: &str| {
            s.error(at, "'var' needs a value with a type".into(), format!("{why} Write the type of `{word}` instead of `var`."));
            Type::Unknown
        };
        let Some(value) = value else { return no(self, name, "Java takes the type from the value, and there is none.") };
        match super::expr::inner(value).kind() {
            "lambda_expression" | "method_reference" => return no(self, value, "A lambda can be many types."),
            "array_initializer" => return no(self, value, "`{ }` alone does not say what kind of array this is."),
            _ => {}
        }
        let ty = self.expr(value, None);
        match ty {
            Type::Null => no(self, value, "`null` could be anything."),
            Type::Primitive("void") => no(self, value, "The method returns nothing."),
            other => self.for_var(&other),
        }
    }

    /// Captured types can't be written, so a variable gets what is above.
    fn for_var(&self, ty: &Type) -> Type {
        match ty {
            Type::Class { .. } => self.released(ty),
            Type::Var(v) if v.starts_with('#') => self.upper_bounds(v).into_iter().next().unwrap_or(Type::Unknown),
            other => other.clone(),
        }
    }

    fn for_each(&mut self, node: Node<'a>) {
        let src = self.code.src;
        let field = |name: &str| node.child_by_field_name(name);
        let (Some(written), Some(name), Some(value)) = (field("type"), field("name"), field("value")) else { return };
        let from = self.expr(value, None);
        let from = self.capture(&from);
        let element = self.element(&from);
        if element.is_none() && is_reference(&from) && self.is_complete(&from) && from != Type::Null || matches!(from, Type::Primitive(_)) {
            let shown = self.shown(&from);
            let details = if self.is_kind_of(&from, "java/util/Map") { "A map has `entrySet()`, `keySet()` and `values()` to go through.".to_owned() } else { format!("Only arrays and collections can be gone through like this. This is {}.", self.described(&from)) };
            self.error(value, format!("A loop can't go through {shown}"), details);
        }
        let element = element.unwrap_or(Type::Unknown);
        let var = text(written, src) == "var";
        let ty = if var { self.for_var(&element) } else { with_dimensions(self.ty(written), node, src) };
        if !var && !self.fits(&element, &ty) {
            let (given, wanted) = (self.shown(&element), self.shown(&ty));
            self.error(written, format!("The loop gives {given}, not {wanted}"), format!("What is inside is {}.", self.described(&element)));
            if let Type::Class { .. } | Type::Primitive(_) | Type::Array(_) = self.released(&element) {
                self.fix(Fix { title: format!("Change to {given}"), range: written.byte_range(), text: given });
            }
        }
        self.push_block();
        if text(name, src) != "_" {
            self.declare(name, ty, is_final(node, src), true, None);
        }
        self.looped(field("body"));
        self.pop_block();
    }

    fn jump(&mut self, node: Node<'a>) {
        let word = if node.kind() == "break_statement" { "break" } else { "continue" };
        if let Some(label) = parts(node).first() {
            let name = text(*label, self.code.src).to_owned();
            let found = self.jumps.iter().rev().find_map(|j| match j {
                Jump::Label(n, is_loop) if *n == name => Some(Ok(*is_loop)),
                Jump::Value => Some(Err(())),
                _ => None,
            });
            match found {
                None => {
                    self.error(*label, format!("There is no label '{name}'"), format!("`{word} {name}` needs a loop with `{name}:` in front of it."));
                }
                Some(Ok(false)) if word == "continue" => {
                    self.error(*label, format!("'{name}' is not a loop"), "Only loops have a next round.".into());
                }
                Some(Err(())) => self.stuck(node, word),
                _ => {}
            }
            return;
        }
        for j in self.jumps.iter().rev() {
            match j {
                Jump::Loop => return,
                Jump::Switch if word == "break" => return,
                Jump::Value => {
                    self.stuck(node, word);
                    return;
                }
                _ => {}
            }
        }
        let what = if word == "break" { "a loop or switch" } else { "a loop" };
        self.error(node, format!("'{word}' is not in {what}"), format!("`{word}` only works inside of {what}."));
    }

    fn stuck(&mut self, node: Node<'a>, word: &str) {
        self.error(node, format!("'{word}' can't leave this switch"), "This `switch` has to give a value, so it can't be left without one. `yield` gives a value.".into());
    }

    fn returned(&mut self, node: Node<'a>) {
        let value = parts(node).first().copied();
        if self.jumps.iter().any(|j| matches!(j, Jump::Value)) {
            self.stuck(node, "return");
            return;
        }
        let Some((wanted, what, report)) = self.returns.last().map(|r| (r.wanted.clone(), r.what, r.report)) else {
            if let Some(v) = value {
                self.expr(v, None);
            }
            return;
        };
        let void = Type::Primitive("void");
        let ty = match (&wanted, value) {
            (Some(w), Some(v)) if *w != void => {
                if report {
                    self.expr_to(v, w, what);
                    w.clone()
                } else {
                    self.expr(v, Some(w))
                }
            }
            (Some(_), Some(v)) => {
                self.expr(v, None);
                let of_lambda = what == "the lambda";
                let (message, details) = if of_lambda {
                    ("This lambda can't return a value".to_owned(), "Nobody takes it, as the method that this lambda writes is `void`.".to_owned())
                } else {
                    ("A void method can't return a value".to_owned(), "The method is declared as `void`, which means that it returns nothing. Change its type, or leave out the value.".to_owned())
                };
                self.error(v, message, details);
                self.fix(Fix { title: "Remove the value".into(), range: node.byte_range(), text: "return;".into() });
                Type::Unknown
            }
            (Some(w), None) if *w != void && *w != Type::Unknown => {
                let shown = self.shown(w);
                self.error(node, format!("Needs a value of type {shown}"), format!("{} promises a value of type `{shown}`, so `return` needs one behind it.", if what == "the lambda" { "This lambda" } else { "The method" }));
                Type::Unknown
            }
            (None, v) => {
                if let Some(v) = v {
                    self.expr(v, None);
                    self.error(v, "A constructor can't return a value".into(), "A constructor only prepares the new object. `new` gives it back by itself.".into());
                }
                Type::Unknown
            }
            _ => Type::Unknown,
        };
        if let (Some(r), Some(_)) = (self.returns.last_mut(), value) {
            r.values.push(ty);
        }
    }

    // ---- Exceptions ----

    fn thrown(&mut self, node: Node<'a>) {
        let Some(value) = parts(node).first().copied() else { return };
        let ty = self.expr(value, None);
        if ty == Type::Unknown || ty == Type::Null {
            return;
        }
        if !self.fits(&ty, &Type::class("java/lang/Throwable")) {
            let shown = self.shown(&ty);
            self.error(value, format!("{shown} can't be thrown"), "Only exceptions can be thrown, which are classes that extend `Throwable`.".into());
            return;
        }
        // `throw e` in a catch throws what was caught, not all of its type.
        let inner = super::expr::inner(value);
        let caught = (inner.kind() == "identifier").then(|| self.exact_types(text(inner, self.code.src))).flatten();
        for ty in caught.unwrap_or_else(|| vec![ty]) {
            if let Some(all) = self.caught.last_mut() {
                all.push(Thrown { ty, at: value.byte_range(), node, is_call: false });
            }
        }
    }

    fn exact_types(&self, word: &str) -> Option<Vec<Type>> {
        let var = self.frames.iter().rev().find_map(|f| match f {
            super::Frame::Block { vars, .. } => vars.iter().rev().find(|v| self.vars[**v].name == word).copied(),
            _ => None,
        })?;
        self.rethrown.iter().find(|(v, _)| *v == var).map(|(_, types)| types.clone())
    }

    pub(super) fn is_checked(&self, ty: &Type) -> bool {
        self.is_complete(ty) && self.is_kind_of(ty, "java/lang/Throwable") && !self.is_kind_of(ty, "java/lang/RuntimeException") && !self.is_kind_of(ty, "java/lang/Error")
    }

    fn tried(&mut self, node: Node<'a>) {
        let src = self.code.src;
        self.caught.push(Vec::new());
        self.push_block();
        for r in node.child_by_field_name("resources").map_or_else(Vec::new, children) {
            self.resource(r);
        }
        if let Some(b) = node.child_by_field_name("body") {
            self.statement(b);
        }
        self.pop_block();
        let mut thrown = self.caught.pop().unwrap_or_default();
        let all_known = thrown.iter().all(|t| t.ty != Type::Unknown && self.is_complete(&t.ty));
        let clauses: Vec<Node> = children(node).into_iter().filter(|c| c.kind() == "catch_clause").collect();
        let finally = children(node).into_iter().find(|c| c.kind() == "finally_clause");
        let mut earlier: Vec<Type> = Vec::new();
        let mut left = Vec::new();
        for clause in clauses {
            let Some(param) = children(clause).into_iter().find(|c| c.kind() == "catch_formal_parameter") else { continue };
            let written = children(param).into_iter().find(|c| c.kind() == "catch_type").map_or_else(Vec::new, parts);
            let mut types = Vec::new();
            for t in written {
                let ty = self.ty(t);
                if ty == Type::Unknown || !self.is_complete(&ty) {
                    types.push(Type::Unknown);
                    continue;
                }
                let shown = self.shown(&ty);
                if !self.is_kind_of(&ty, "java/lang/Throwable") {
                    self.error(t, format!("{shown} can't be caught"), "Only exceptions can be caught, which are classes that extend `Throwable`.".into());
                } else if let Some(before) = earlier.iter().find(|e| self.is_sub(&ty, e)).map(|e| self.shown(e)) {
                    self.report(Rule::Exceptions, t.byte_range(), Severity::Error, format!("{shown} is caught above already"), format!("The `catch` for `{before}` also takes `{shown}`, so this one never runs. Put the more exact one first."));
                } else if types.iter().any(|o| self.is_sub(&ty, o) || self.is_sub(o, &ty)) {
                    self.report(Rule::Exceptions, t.byte_range(), Severity::Error, format!("{shown} is there twice"), "One of these classes extends the other, so the more general one is enough.".into());
                } else if all_known && !node.child_by_field_name("body").is_some_and(|b| b.has_error()) && self.is_checked(&ty) && !matches!(&ty, Type::Class { name, .. } if name == "java/lang/Exception" || name == "java/lang/Throwable") {
                    let possible = thrown.iter().any(|t| self.is_sub(&t.ty, &ty) || self.is_sub(&ty, &t.ty));
                    if !possible {
                        self.report(Rule::Exceptions, t.byte_range(), Severity::Error, format!("{shown} is never thrown here"), format!("Nothing inside of this `try` can throw a `{shown}`, so Java refuses to catch it."));
                    }
                }
                types.push(ty);
            }
            let known = !types.contains(&Type::Unknown);
            let (own, rest): (Vec<Thrown>, Vec<Thrown>) = std::mem::take(&mut thrown).into_iter().partition(|t| types.iter().any(|c| self.is_sub(&t.ty, c)));
            thrown = rest;
            let ty = if types.len() == 1 { types[0].clone() } else if known { self.common(&types) } else { Type::Unknown };
            self.caught.push(Vec::new());
            self.push_block();
            if let Some(name) = param.child_by_field_name("name").filter(|n| text(*n, src) != "_") {
                let id = self.declare(name, ty.clone(), is_final(param, src) || types.len() > 1, true, None);
                // Unchecked ones can always come.
                let body = clause.child_by_field_name("body");
                let word = text(name, src);
                if known && all_known && !body.is_some_and(|b| is_assigned(b, word, src)) {
                    let mut exact: Vec<Type> = own.iter().map(|t| t.ty.clone()).collect();
                    exact.dedup();
                    let wide = types.len() > 1 || matches!(&ty, Type::Class { name, .. } if matches!(name.as_str(), "java/lang/Exception" | "java/lang/Throwable")) || exact.iter().all(|t| *t != ty);
                    if wide {
                        self.rethrown.push((id, exact));
                    }
                }
            }
            if let Some(b) = clause.child_by_field_name("body") {
                self.statement(b);
            }
            self.pop_block();
            left.extend(self.caught.pop().unwrap_or_default());
            earlier.extend(types.into_iter().filter(|t| *t != Type::Unknown));
        }
        left.extend(thrown);
        if let Some(f) = finally {
            self.caught.push(Vec::new());
            let block = children(f).into_iter().find(|c| c.kind() == "block");
            if let Some(b) = block {
                self.statement(b);
            }
            let own = self.caught.pop().unwrap_or_default();
            if block.is_some_and(|b| flow::leaves(b, src)) {
                left.clear();
            }
            left.extend(own);
        }
        if let Some(outer) = self.caught.last_mut() {
            outer.extend(left);
        }
    }

    fn resource(&mut self, node: Node<'a>) {
        if node.kind() != "resource" {
            return;
        }
        let src = self.code.src;
        let field = |name: &str| node.child_by_field_name(name);
        let (ty, at) = match (field("name"), field("type"), field("value")) {
            (Some(name), Some(written), Some(value)) => {
                let ty = if text(written, src) == "var" {
                    self.inferred(name, Some(value))
                } else {
                    let ty = self.ty(written);
                    self.expr_to(value, &ty, "the resource");
                    ty
                };
                self.declare(name, ty.clone(), true, true, None);
                (ty, name)
            }
            _ => match parts(node).first() {
                Some(n) => (self.expr(*n, None), *n),
                None => return,
            },
        };
        if !is_reference(&ty) || !self.is_complete(&ty) {
            return;
        }
        if !self.is_kind_of(&ty, "java/lang/AutoCloseable") {
            let shown = self.shown(&ty);
            self.error(field("type").unwrap_or(at), format!("{shown} can't be closed"), "What is opened in `try ( )` is closed at its end, so it has to be an `AutoCloseable`.".into());
            return;
        }
        let close = self.methods(&ty, "close").into_iter().find(|c| c.m.params.is_empty());
        for t in close.map_or_else(Vec::new, |c| c.m.throws) {
            if let Some(all) = self.caught.last_mut() {
                all.push(Thrown { ty: t, at: at.byte_range(), node, is_call: true });
            }
        }
    }

    /// Reports checked exceptions that nobody takes care of.
    pub(super) fn leave_unhandled(&mut self, thrown: Vec<Thrown<'a>>, allowed: &[Type], method: Option<Node<'a>>) {
        if self.quiet > 0 || allowed.contains(&Type::Unknown) {
            return;
        }
        let mut done: Vec<usize> = Vec::new();
        let left: Vec<&Thrown> = thrown.iter().filter(|t| self.is_checked(&t.ty) && !allowed.iter().any(|a| self.is_sub(&t.ty, a))).collect();
        for t in &left {
            if done.contains(&t.node.id()) || t.node.has_error() {
                continue;
            }
            done.push(t.node.id());
            let mut names: Vec<String> = left.iter().filter(|o| o.node.id() == t.node.id()).map(|o| self.shown(&o.ty)).collect();
            names.dedup();
            let close = t.node.kind() == "resource";
            let what = match (close, t.is_call) {
                (true, _) => "Closing this",
                (_, true) => "This call",
                _ => "This",
            };
            let lambda = method.is_none();
            let advice = if lambda { "The lambda can't pass it on, so catch it inside." } else { "Either catch it here, or add `throws` so that the caller takes care of it." };
            let details = format!("{what} can fail with `{}`, and Java wants you to say what happens then. {advice}", names.join("` or `"));
            self.report(Rule::Exceptions, t.at.clone(), Severity::Error, format!("{} is not handled", names[0]), details);
            self.exception_fixes(t.node, method, &names);
        }
    }

    fn exception_fixes(&mut self, node: Node<'a>, method: Option<Node<'a>>, names: &[String]) {
        let src = self.code.src;
        if let Some((m, body)) = method.and_then(|m| Some((m, m.child_by_field_name("body")?))).filter(|(m, _)| !has_override(src, *m) && m.kind() != "compact_constructor_declaration") {
            let existing = children(m).into_iter().find(|c| c.kind() == "throws");
            let (at, text) = match existing {
                Some(list) => (list.end_byte(), format!(", {}", names.join(", "))),
                None => (src[..body.start_byte()].trim_end().len(), format!(" throws {}", names.join(", "))),
            };
            self.fix(Fix { title: "Add throws to the method".into(), range: at..at, text });
        }
        let mut current = node;
        let statement = loop {
            match self.code.parent(current) {
                Some(p) if matches!(p.kind(), "block" | "constructor_body") => break Some(current),
                Some(p) if p.kind() != "lambda_expression" => current = p,
                _ => break None,
            }
        };
        let Some(s) = statement.filter(|s| matches!(s.kind(), "expression_statement" | "throw_statement" | "return_statement") && !text(*s, src).contains("\"\"\"")) else { return };
        let line = src[..s.start_byte()].rfind('\n').map_or(0, |i| i + 1);
        let whole = &src[line..s.start_byte()];
        let outer = &whole[..whole.len() - whole.trim_start_matches([' ', '\t']).len()];
        let step = if outer.contains('\t') { "\t" } else { "    " };
        let inner = text(s, src).replace('\n', &format!("\n{step}"));
        let new = format!("try {{\n{outer}{step}{inner}\n{outer}}} catch ({} e) {{\n{outer}{step}throw new RuntimeException(e);\n{outer}}}", names.join(" | "));
        self.fix(Fix { title: "Surround with try and catch".into(), range: s.byte_range(), text: new });
    }

    /// `this(...)` or `super(...)`.
    fn other_constructor(&mut self, node: Node<'a>) {
        let Some(which) = node.child_by_field_name("constructor") else { return };
        if let Some(o) = node.child_by_field_name("object") {
            self.expr(o, None);
        }
        let of = if which.kind() == "this" { self.class_name().map(|c| self.own_type(c)) } else { self.super_type() };
        let Some(of) = of.filter(|t| self.is_complete(t)) else {
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return;
        };
        let all = self.constructors(&of, false);
        let name = match &of {
            Type::Class { name, .. } => simple_name(name).to_owned(),
            _ => return,
        };
        // The ones of these classes have parameters that can't be seen.
        if all.is_empty() || name == "Enum" {
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return;
        }
        self.invoke(node, &name, &all, &[], None);
    }
}

/// Whether a variable gets another value somewhere inside.
fn is_assigned(node: Node, word: &str, src: &str) -> bool {
    let here = match node.kind() {
        "assignment_expression" => node.child_by_field_name("left").is_some_and(|l| text(l, src) == word),
        "update_expression" => children(node).first().is_some_and(|l| text(*l, src) == word),
        _ => false,
    };
    here || children(node).into_iter().any(|c| is_assigned(c, word, src))
}

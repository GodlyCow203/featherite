//! Classes and their members: what they extend, what they replace, and the
//! code inside of them.

use std::{collections::HashMap, rc::Rc};

use tree_sitter::Node;

use super::{calls::Choice, Attr, Frame, Returns};
use crate::{
    checks::{Fix, Rule, Severity},
    classfile::{ABSTRACT, FINAL, INTERFACE, PRIVATE, PROTECTED, PUBLIC, STATIC, SYNTHETIC},
    infer::is_class,
    model::{ClassInfo, Method},
    names::has_override,
    source::{children, read_class, read_members, text, with_dimensions},
    types::{simple_name, Type},
};

fn words(node: Node, src: &str) -> Vec<String> {
    let list = children(node).into_iter().find(|c| c.kind() == "modifiers");
    list.map_or_else(Vec::new, |m| m.children(&mut m.walk()).filter(|c| !c.is_named()).map(|c| text(c, src).to_owned()).collect())
}

impl<'a> Attr<'_, 'a> {
    pub(super) fn class_declaration(&mut self, node: Node<'a>) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let listed = self.code.file.classes.iter().find(|c| c.at == Some(name.start_byte())).map(|c| c.name.clone());
        let full = match listed {
            Some(full) => full,
            None => {
                let prefix = format!("{}$@{}$", self.class_name().unwrap_or("Unknown"), node.start_byte());
                let mut all = Vec::new();
                read_class(node, self.code.src, &prefix, 0, &mut all);
                crate::source::permit_all(&mut all);
                let Some(first) = all.first().map(|c| c.name.clone()) else { return };
                let simple = text(name, self.code.src).to_owned();
                if let Some(Frame::Block { classes, .. }) = self.frames.iter_mut().rev().find(|f| matches!(f, Frame::Block { .. })) {
                    classes.push((simple, first.clone()));
                }
                self.register(all);
                first
            }
        };
        let Some(class) = self.class(&full) else { return };
        let depth = self.frames.len();
        let around = self.class_name().and_then(|c| self.class(c));
        let local = matches!(self.frames.last(), Some(Frame::Block { .. }));
        self.modifiers(node, around.as_deref(), local);
        if class.flags & STATIC != 0 || class.flags & INTERFACE != 0 || self.frames.is_empty() {
            self.frames.push(Frame::Static);
        }
        self.frames.push(Frame::TypeVars(class.type_params.clone()));
        self.header(node, &class);
        self.frames.push(Frame::Class { name: full.clone() });
        if self.quiet == 0 {
            self.replaced(node, &class);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.members(body, &class);
        }
        self.frames.truncate(depth);
    }

    /// Adds classes that only this method knows, with their names resolved.
    fn register(&mut self, all: Vec<ClassInfo>) {
        for c in &all {
            self.local_classes.insert(c.name.clone(), Rc::new(c.clone()));
        }
        let Some(first) = all.first().map(|c| c.name.clone()) else { return };
        let depth = self.frames.len();
        for mut c in all.clone() {
            // The classes between the first one and this one.
            let rest = c.name[first.len()..].to_owned();
            let mut path = first.clone();
            let mut chain = vec![path.clone()];
            for part in rest.split('$').filter(|p| !p.is_empty()) {
                path = format!("{path}${part}");
                chain.push(path.clone());
            }
            for name in &chain[..chain.len() - 1] {
                let params = all.iter().find(|o| o.name == *name).map_or_else(Vec::new, |o| o.type_params.clone());
                self.frames.push(Frame::TypeVars(params));
                self.frames.push(Frame::Class { name: name.clone() });
            }
            self.frames.push(Frame::TypeVars(c.type_params.clone()));
            for p in &mut c.type_params {
                p.bound = self.resolved(&p.bound);
                p.also = p.also.iter().map(|t| self.resolved(t)).collect();
            }
            c.supers = c.supers.iter().map(|t| self.resolved(t)).collect();
            self.frames.push(Frame::Class { name: c.name.clone() });
            self.resolve_members(&mut c);
            self.frames.truncate(depth);
            self.local_classes.insert(c.name.clone(), Rc::new(c));
        }
        self.known_supers.borrow_mut().clear();
        self.known_methods.borrow_mut().clear();
    }

    fn resolve_members(&mut self, c: &mut ClassInfo) {
        for f in &mut c.fields {
            f.ty = self.resolved(&f.ty);
        }
        for m in &mut c.methods {
            self.frames.push(Frame::TypeVars(m.type_params.clone()));
            for p in &mut m.type_params {
                p.bound = self.resolved(&p.bound);
                p.also = p.also.iter().map(|t| self.resolved(t)).collect();
            }
            m.params.iter_mut().for_each(|p| p.ty = self.resolved(&p.ty));
            m.ret = self.resolved(&m.ret);
            m.throws = m.throws.iter().map(|t| self.resolved(t)).collect();
            self.frames.pop();
        }
    }

    /// `new A() { ... }`, or an enum constant with a body.
    pub(super) fn anonymous(&mut self, node: Node<'a>, body: Node<'a>, base: &Type) -> Type {
        let shown = match base {
            Type::Class { name, .. } => simple_name(name).to_owned(),
            _ => "Unknown".into(),
        };
        let prefix = format!("{}$@{}@new", self.class_name().unwrap_or("Unknown"), node.start_byte());
        let name = format!("{prefix}${shown}");
        let interface = self.is_interface(base);
        let base = self.without_wildcards(&self.released(base));
        let mut class = ClassInfo {
            name: name.clone(),
            flags: FINAL,
            deprecated: false,
            type_params: Vec::new(),
            supers: if interface { vec![Type::object(), base.clone()] } else { vec![base.clone()] },
            fields: Vec::new(),
            methods: Vec::new(),
            permits: None,
            at: Some(body.start_byte()),
        };
        let mut nested = Vec::new();
        let own = Type::class(name.clone());
        read_members(children(body), self.code.src, false, &format!("{name}$"), &own, &mut class, &mut nested);
        let depth = self.frames.len();
        self.local_classes.insert(name.clone(), Rc::new(class.clone()));
        self.frames.push(Frame::Class { name: name.clone() });
        for n in nested {
            let mut of = vec![n];
            // Each with the classes inside of it, which come right after.
            self.register(std::mem::take(&mut of));
        }
        self.resolve_members(&mut class);
        self.local_classes.insert(name.clone(), Rc::new(class.clone()));
        self.known_supers.borrow_mut().clear();
        self.known_methods.borrow_mut().clear();
        let at = node.child_by_field_name("type").or(node.child_by_field_name("name")).unwrap_or(node);
        self.nothing_missing(at, &class, &shown);
        self.members(body, &class);
        self.frames.truncate(depth);
        let used = self.code.parent(node).is_some_and(|p| matches!(p.kind(), "method_invocation" | "field_access" | "variable_declarator") && p.child_by_field_name("arguments") != Some(node));
        if used { own } else { base }
    }

    /// Methods without code that a class still has.
    fn abstract_left(&self, ty: &Type) -> Vec<(Rc<ClassInfo>, Method)> {
        let supers = self.supers(ty);
        let mut names: Vec<&str> = supers.all.iter().flat_map(|s| s.class.methods.iter().filter(|m| m.flags & ABSTRACT != 0).map(|m| m.name.as_str())).collect();
        names.sort_unstable();
        names.dedup();
        let mut out = Vec::new();
        for name in names {
            let all = self.methods(ty, name);
            // Java writes the ones of records itself.
            for c in all.iter().filter(|c| c.m.flags & ABSTRACT != 0 && c.owner.name != "java/lang/Record") {
                let done = all.iter().any(|o| o.m.flags & (ABSTRACT | STATIC) == 0 && (self.overrides(&o.m, &c.m) || self.overrides(&c.m, &o.m)));
                if !done {
                    out.push((c.owner.clone(), c.m.clone()));
                }
            }
        }
        out
    }

    fn nothing_missing(&mut self, at: Node<'a>, class: &ClassInfo, shown: &str) {
        let ty = Type::class(class.name.clone());
        if !self.is_complete(&ty) || at.has_error() {
            return;
        }
        let left = self.abstract_left(&ty);
        let Some((owner, m)) = left.first() else { return };
        let list: String = left.iter().take(12).map(|(o, m)| format!("- `{} {}{}` from `{}`\n", m.ret, m.name, m.params_text(), simple_name(&o.name))).collect();
        let more = if left.len() > 1 { format!(" and {} more", left.len() - 1) } else { String::new() };
        let message = format!("This {shown} has to implement {}{} from {}{more}", m.name, m.params_text(), simple_name(&owner.name));
        self.report(Rule::MissingMethods, at.byte_range(), Severity::Error, message, format!("These methods are promised, but there is no code for them:\n\n{list}"));
    }

    // ---- What a class builds on ----

    fn header(&mut self, node: Node<'a>, class: &ClassInfo) {
        let src = self.code.src;
        if let Some(list) = node.child_by_field_name("type_parameters") {
            for bound in children(list).into_iter().flat_map(children).filter(|c| c.kind() == "type_bound").flat_map(children) {
                self.ty(bound);
            }
        }
        let simple = simple_name(&class.name).to_owned();
        let mut seen: Vec<Type> = Vec::new();
        for part in children(node) {
            let interfaces = matches!(part.kind(), "super_interfaces" | "extends_interfaces");
            if !interfaces && part.kind() != "superclass" {
                continue;
            }
            let types = if interfaces { children(part).into_iter().flat_map(children).collect() } else { children(part) };
            for t in types {
                let ty = self.ty(t);
                let Type::Class { name, .. } = &ty else { continue };
                let Some(over) = self.class(name) else { continue };
                let other = simple_name(name).to_owned();
                if *name == class.name || self.leads_to(name, &class.name, 0) {
                    self.error(t, format!("'{simple}' would extend itself"), format!("`{other}` already builds on `{simple}`, so this goes round in a circle."));
                } else if !interfaces && over.flags & INTERFACE != 0 {
                    self.error(t, format!("'{other}' is an interface"), format!("A class uses `implements` for interfaces, and `extends` for a class."));
                    let word = part.child(0).filter(|c| text(*c, src) == "extends");
                    if let Some(w) = word.filter(|_| !children(node).iter().any(|c| c.kind() == "super_interfaces")) {
                        self.fix(Fix { title: "Change to implements".into(), range: w.byte_range(), text: "implements".into() });
                    }
                } else if interfaces && over.flags & INTERFACE == 0 {
                    self.error(t, format!("'{other}' is a class"), if class.flags & INTERFACE != 0 { "An interface can only extend other interfaces.".into() } else { "`implements` is for interfaces. A class comes after `extends`, and there can only be one.".to_owned() });
                } else if over.permits.as_ref().is_some_and(|p| !p.contains(&class.name)) {
                    self.error(t, format!("'{other}' does not allow this"), format!("`{other}` is sealed, so only the classes that it names after `permits` can extend it."));
                } else if over.flags & FINAL != 0 && !interfaces {
                    self.error(t, format!("'{other}' is final"), format!("Nothing can extend `{other}`. Its authors don't allow that."));
                } else if name == "java/lang/Enum" || name == "java/lang/Record" {
                    self.error(t, format!("Nothing can extend {other} directly"), format!("Write `{}` instead.", if other == "Enum" { format!("enum {simple}") } else { format!("record {simple}(...)") }));
                } else if seen.iter().any(|o| matches!(o, Type::Class { name: n, .. } if n == name)) {
                    self.error(t, format!("'{other}' is there twice"), "Once is enough.".into());
                }
                seen.push(ty.clone());
            }
        }
        let builds_on_sealed = class.supers.iter().any(|t| matches!(t, Type::Class { name, .. } if self.class(name).is_some_and(|c| c.permits.is_some())));
        let words = words(node, src);
        let says = ["final", "sealed", "non-sealed"].iter().any(|w| words.iter().any(|o| o == w));
        if builds_on_sealed && !says && matches!(node.kind(), "class_declaration" | "interface_declaration") {
            if let Some(name) = node.child_by_field_name("name") {
                let interface = node.kind() == "interface_declaration";
                self.error(name, format!("'{simple}' has to say who can extend it"), format!("It extends a sealed class, so it needs {}`sealed` or `non-sealed` in front.", if interface { "" } else { "`final`, " }));
                let at = node.children(&mut node.walk()).find(|c| matches!(c.kind(), "class" | "interface")).map_or(node.start_byte(), |c| c.start_byte());
                let word = if interface { "non-sealed" } else { "final" };
                self.fix(Fix { title: format!("Make it {word}"), range: at..at, text: format!("{word} ") });
            }
        }
        if class.permits.as_ref().is_some_and(Vec::is_empty) && !node.has_error() {
            if let Some(name) = node.child_by_field_name("name") {
                self.error(name, format!("Nothing extends the sealed '{simple}'"), "A sealed class needs at least one class that extends it: in the same file, or named after `permits`.".into());
            }
        }
        if !class.type_params.is_empty() && self.is_kind_of(&Type::class(class.name.clone()), "java/lang/Throwable") && self.is_complete(&Type::class(class.name.clone())) {
            let at = node.child_by_field_name("type_parameters").unwrap_or(node);
            self.error(at, "An exception can't be generic".into(), "Java forgets type arguments while the program runs, so a `catch` could not tell them apart.".into());
        }
    }

    fn leads_to(&self, from: &str, to: &str, depth: u32) -> bool {
        depth < 30 && self.class(from).is_some_and(|c| c.supers.iter().any(|t| matches!(t, Type::Class { name, .. } if name == to || (name != "java/lang/Object" && self.leads_to(name, to, depth + 1)))))
    }

    /// Methods of this class against the inherited ones with the same
    /// parameters, and against each other.
    fn replaced(&mut self, node: Node<'a>, class: &ClassInfo) {
        let src = self.code.src;
        let own = self.own_type(&class.name);
        let supers = self.supers(&own);
        let interface = class.flags & INTERFACE != 0;
        let Some(body) = node.child_by_field_name("body") else { return };
        let mut members = children(body);
        if let Some(rest) = members.iter().find(|m| m.kind() == "enum_body_declarations").copied() {
            members.extend(children(rest));
        }
        let mut seen: Vec<(Method, Node)> = Vec::new();
        for node in members.into_iter().filter(|m| matches!(m.kind(), "method_declaration" | "constructor_declaration")) {
            let Some(name) = node.child_by_field_name("name") else { continue };
            let Some(m) = class.methods.iter().find(|m| m.at == Some(name.start_byte())) else { continue };
            let Some(first) = supers.all.first() else { return };
            let m = self.as_member(first, m);
            let word = text(name, src).to_owned();
            let twin = seen.iter().find(|(o, _)| o.name == m.name && o.params.len() == m.params.len() && o.params.iter().zip(&m.params).all(|(a, b)| {
                let (a, b) = (self.erased_in(&a.ty, &o.type_params), self.erased_in(&b.ty, &m.type_params));
                a == b && a != Type::Unknown
            }));
            if let Some((o, other)) = twin {
                let exact = o.params.iter().zip(&m.params).all(|(a, b)| a.ty == b.ty);
                let related = other.byte_range();
                let details = if exact { "Java could not tell them apart when one of them is called.".to_owned() } else { "Without what is in `< >`, which Java forgets, their parameters are the same.".to_owned() };
                let problem = self.error(name, format!("'{word}' with these parameters exists already"), details);
                problem.related = Some(crate::checks::Related { range: related, note: "the first one".into() });
            }
            seen.push((m.clone(), name));
            if node.kind() != "method_declaration" {
                continue;
            }
            let has = has_override(src, node);
            let mut replaces: Option<(Rc<ClassInfo>, Method)> = None;
            let mut similar: Option<(Rc<ClassInfo>, Method)> = None;
            for s in supers.all.iter().skip(1) {
                for o in s.class.methods.iter().filter(|o| o.name == m.name && o.flags & (PRIVATE | SYNTHETIC) == 0) {
                    let o = self.as_member(s, o);
                    let same_package = class.name.rsplit_once('/').map(|p| p.0) == s.class.name.rsplit_once('/').map(|p| p.0);
                    if o.flags & (PUBLIC | PROTECTED) == 0 && !same_package || interface && s.class.name == "java/lang/Object" && o.flags & PUBLIC == 0 {
                        continue;
                    }
                    if !self.overrides(&m, &o) {
                        similar.get_or_insert((s.class.clone(), o));
                        continue;
                    }
                    if s.class.flags & INTERFACE != 0 && o.flags & STATIC != 0 {
                        continue;
                    }
                    if replaces.is_none() {
                        self.fits_over(node, name, &word, &m, &s.class, &o);
                        replaces = Some((s.class.clone(), o));
                    }
                }
            }
            let record = self.is_kind_of(&own, "java/lang/Record") && m.params.is_empty() && class.fields.iter().any(|f| f.name == word && f.flags & STATIC == 0);
            if has && (replaces.is_none() && !record || m.flags & STATIC != 0) && supers.complete {
                let details = match &similar {
                    _ if m.flags & STATIC != 0 => "Static methods belong to their class, so they never replace another one.".to_owned(),
                    Some((c, o)) => format!("`@Override` says that this replaces an inherited method. The one in `{}` looks different: `{}{}`.", simple_name(&c.name), o.name, o.params_text()),
                    None => "`@Override` says that this replaces an inherited method, but no class or interface above has one with this name.".into(),
                };
                self.error(name, format!("'{word}' overrides nothing"), details);
            } else if let Some((c, _)) = replaces.filter(|_| !has && m.flags & (STATIC | PRIVATE) == 0) {
                let start = node.start_byte();
                let line = src[..start].rfind('\n').map_or(0, |i| i + 1);
                let indent = &src[line..start];
                let gap = if indent.trim().is_empty() { format!("\n{indent}") } else { " ".into() };
                let details = format!("This replaces `{word}` from `{}`. With `@Override`, Java tells you if that one ever changes its name or parameters.", simple_name(&c.name));
                self.report(Rule::Style, name.byte_range(), Severity::Hint, "@Override is missing".into(), details);
                self.fix(Fix { title: "Add @Override".into(), range: start..start, text: format!("@Override{gap}") });
            }
        }
        if class.flags & (ABSTRACT | INTERFACE) == 0 && !self.code.file.classes.iter().any(|c| c.name == class.name) {
            if let Some(name) = node.child_by_field_name("name") {
                let shown = simple_name(&class.name).to_owned();
                self.nothing_missing(name, class, &shown);
            }
        }
    }

    /// What replaces a method has to keep its promises.
    fn fits_over(&mut self, node: Node<'a>, name: Node<'a>, word: &str, m: &Method, class: &ClassInfo, o: &Method) {
        let owner = simple_name(&class.name).to_owned();
        let (mine, theirs) = (m.flags & STATIC != 0, o.flags & STATIC != 0);
        if mine != theirs {
            let details = if mine { format!("`{word}` in `{owner}` belongs to an object, so a static method can't take its place.") } else { format!("`{word}` in `{owner}` is static, so a method of an object can't take its place.") };
            self.error(name, format!("'{word}' is {}static in {owner}", if theirs { "" } else { "not " }), details);
            return;
        }
        if o.flags & FINAL != 0 {
            self.error(name, format!("'{word}' is final in {owner}"), format!("`{owner}` does not allow that `{word}` is replaced."));
            return;
        }
        let rank = |f: u16| match f {
            f if f & PUBLIC != 0 => 3,
            f if f & PROTECTED != 0 => 2,
            f if f & PRIVATE != 0 => 0,
            _ => 1,
        };
        if rank(m.flags) < rank(o.flags) {
            let needed = if rank(o.flags) == 3 { "public" } else { "protected" };
            self.error(name, format!("'{word}' has to be {needed}"), format!("It is `{needed}` in `{owner}`, and a method that replaces it can't be harder to reach."));
            let list = children(node).into_iter().find(|c| c.kind() == "modifiers");
            let old = list.and_then(|l| l.children(&mut l.walk()).find(|c| matches!(text(*c, self.code.src), "private" | "protected")));
            let at = match old {
                Some(w) => w.byte_range(),
                None => {
                    let at = list.and_then(|l| l.children(&mut l.walk()).find(|c| !c.is_named()).map(|c| c.start_byte())).or(node.child_by_field_name("type").map(|t| t.start_byte())).unwrap_or(node.start_byte());
                    at..at
                }
            };
            let text = if old.is_some() { needed.to_owned() } else { format!("{needed} ") };
            self.fix(Fix { title: format!("Make it {needed}"), range: at, text });
            return;
        }
        let rename: HashMap<String, Type> = o.type_params.iter().map(|p| p.name.clone()).zip(m.type_params.iter().map(|p| Type::Var(p.name.clone()))).collect();
        let wanted = o.ret.substitute(&rename);
        let kept = self.free_params.len();
        self.free_params.extend(m.type_params.iter().cloned());
        let fits = match (&m.ret, &wanted) {
            (Type::Primitive(_), _) | (_, Type::Primitive(_)) => m.ret == wanted || m.ret == Type::Unknown || wanted == Type::Unknown,
            (a, b) => self.is_sub(a, b) || self.is_sub(a, &self.erased_in(b, &o.type_params)),
        };
        self.free_params.truncate(kept);
        if !fits {
            let (given, wanted) = (self.shown(&m.ret), self.shown(&wanted));
            let at = node.child_by_field_name("type").unwrap_or(name);
            self.error(at, format!("'{word}' has to return {wanted}"), format!("It replaces `{word}` of `{owner}`, which returns `{wanted}`. This one returns `{given}`, which does not fit."));
            self.fix(Fix { title: format!("Change to {wanted}"), range: at.byte_range(), text: wanted });
            return;
        }
        let new = m.throws.iter().find(|t| self.is_checked(t) && !o.throws.iter().any(|a| self.is_sub(t, a) || *a == Type::Unknown));
        if let Some(t) = new {
            let shown = self.shown(t);
            let at = children(node).into_iter().find(|c| c.kind() == "throws").unwrap_or(name);
            self.report(Rule::Exceptions, at.byte_range(), Severity::Error, format!("'{word}' can't throw {shown}"), format!("It replaces `{word}` of `{owner}`, which does not say that it throws `{shown}`. Whoever calls that one would not expect it."));
        }
    }

    // ---- The code inside ----

    fn members(&mut self, body: Node<'a>, class: &ClassInfo) {
        let kept = (std::mem::take(&mut self.returns), std::mem::take(&mut self.yields), std::mem::take(&mut self.jumps));
        for member in children(body) {
            if self.code.is_stopped() {
                break;
            }
            self.member(member, class);
        }
        (self.returns, self.yields, self.jumps) = kept;
    }

    fn member(&mut self, node: Node<'a>, class: &ClassInfo) {
        let src = self.code.src;
        let depth = self.frames.len();
        let modifiers = words(node, src);
        let is_static = modifiers.iter().any(|m| m == "static");
        match node.kind() {
            "enum_body_declarations" => {
                for m in children(node) {
                    self.member(m, class);
                }
            }
            "field_declaration" | "constant_declaration" => {
                self.modifiers(node, Some(class), false);
                if is_static || class.flags & INTERFACE != 0 {
                    self.frames.push(Frame::Static);
                }
                let Some(written) = node.child_by_field_name("type") else { return };
                let ty = self.ty(written);
                for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                    if let Some(name) = d.child_by_field_name("name") {
                        let word = text(name, src);
                        let twin = class.fields.iter().find(|f| f.name == word && f.at.is_some_and(|a| a < name.start_byte()) && f.at != class.at);
                        if let Some(at) = twin.and_then(|t| t.at) {
                            let problem = self.error(name, format!("The field '{word}' exists already"), "Every field of a class needs a name of its own.".into());
                            problem.related = Some(crate::checks::Related { range: at..at + word.len(), note: "the first one".into() });
                        }
                    }
                    let Some(value) = d.child_by_field_name("value") else { continue };
                    let ty = with_dimensions(ty.clone(), d, src);
                    self.caught.push(Vec::new());
                    let before = self.out.len();
                    self.push_block();
                    self.expr_to(value, &ty, "the field");
                    self.pop_block();
                    if node.has_error() {
                        self.out.truncate(before);
                    }
                    let thrown = self.caught.pop().unwrap_or_default();
                    // Constructors may say that they throw it.
                    let declared = class.methods.iter().any(|m| m.name == "<init>" && !m.throws.is_empty());
                    if !declared && !super::names::is_anonymous(&class.name) {
                        self.leave_unhandled(thrown, &[], Some(node));
                    }
                }
            }
            "enum_constant" => {
                self.frames.push(Frame::Static);
                self.caught.push(Vec::new());
                let ty = self.own_type(&class.name);
                let all = self.constructors(&ty, false);
                let name = simple_name(&class.name).to_owned();
                if node.child_by_field_name("arguments").is_some() {
                    self.invoke(node, &name, &all, &[], None);
                } else if let Choice::Nothing = self.choose(&all, &[], &[]) {
                    if !node.has_error() && !all.is_empty() {
                        let forms: String = all.iter().take(8).map(|c| format!("- `{name}{}`\n", c.m.params_text())).collect();
                        let at = node.child_by_field_name("name").unwrap_or(node);
                        self.error(at, format!("'{}' needs arguments", text(at, src)), format!("The constructor of the enum looks like this:\n\n{forms}"));
                    }
                }
                let thrown = self.caught.pop().unwrap_or_default();
                self.leave_unhandled(thrown, &[], Some(node));
                if let Some(body) = node.child_by_field_name("body") {
                    self.anonymous(node, body, &ty);
                }
            }
            "block" | "static_initializer" => {
                if node.kind() == "static_initializer" {
                    self.frames.push(Frame::Static);
                }
                let block = if node.kind() == "block" { Some(node) } else { children(node).into_iter().find(|c| c.kind() == "block") };
                self.caught.push(Vec::new());
                if let Some(b) = block {
                    self.block(b);
                }
                let thrown = self.caught.pop().unwrap_or_default();
                let declared = class.methods.iter().any(|m| m.name == "<init>" && !m.throws.is_empty()) || super::names::is_anonymous(&class.name);
                if node.kind() == "static_initializer" || !declared {
                    self.leave_unhandled(thrown, &[], Some(node));
                }
            }
            "method_declaration" | "constructor_declaration" | "compact_constructor_declaration" => self.method(node, class, is_static),
            "annotation_type_element_declaration" => {
                if let Some(t) = node.child_by_field_name("type") {
                    self.ty(t);
                }
            }
            _ if is_class(node) => self.class_declaration(node),
            _ => {}
        }
        self.frames.truncate(depth);
    }

    fn method(&mut self, node: Node<'a>, class: &ClassInfo, is_static: bool) {
        let src = self.code.src;
        self.modifiers(node, Some(class), false);
        if is_static {
            self.frames.push(Frame::Static);
        }
        let name = node.child_by_field_name("name");
        let info = class.methods.iter().find(|m| m.at == name.map(|n| n.start_byte()) && name.is_some()).cloned();
        let compact = node.kind() == "compact_constructor_declaration";
        if let Some(m) = &info {
            self.frames.push(Frame::TypeVars(m.type_params.clone()));
        }
        if let Some(list) = node.child_by_field_name("type_parameters") {
            for bound in children(list).into_iter().flat_map(children).filter(|c| c.kind() == "type_bound").flat_map(children) {
                self.ty(bound);
            }
        }
        let returns = node.child_by_field_name("type").map(|t| with_dimensions(self.ty(t), node, src));
        let mut throws = Vec::new();
        for t in children(node).into_iter().filter(|c| c.kind() == "throws").flat_map(children) {
            let ty = self.ty(t);
            if ty != Type::Unknown && !self.fits(&ty, &Type::class("java/lang/Throwable")) {
                let shown = self.shown(&ty);
                self.error(t, format!("{shown} can't be thrown"), "Only exceptions can stand here, which are classes that extend `Throwable`.".into());
            }
            throws.push(ty);
        }
        self.push_block();
        if compact {
            let fields: Vec<(String, Type)> = class.fields.iter().filter(|f| f.flags & STATIC == 0).map(|f| (f.name.clone(), f.ty.clone())).collect();
            for (word, ty) in fields {
                let at = name.map_or(node.start_byte(), |n| n.start_byte());
                self.vars.push(super::Var { name: word, ty, at, is_final: false, has_value: true, constant: None });
                let id = self.vars.len() - 1;
                self.bring_in(vec![id]);
            }
        } else if let Some(list) = node.child_by_field_name("parameters") {
            for p in children(list).into_iter().filter(|p| matches!(p.kind(), "formal_parameter" | "spread_parameter")) {
                let ty = self.parameter_type(p);
                let n = p.child_by_field_name("name").or_else(|| children(p).into_iter().find(|c| c.kind() == "variable_declarator").and_then(|d| d.child_by_field_name("name")));
                if let Some(n) = n {
                    self.declare_parameter(n, ty);
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.returns.push(Returns { wanted: returns, values: Vec::new(), what: "the method", report: true });
            self.caught.push(Vec::new());
            let explicit = children(body).into_iter().any(|c| c.kind() == "explicit_constructor_invocation");
            if node.kind() == "constructor_declaration" && !explicit && !body.has_error() {
                self.silent_super(name.unwrap_or(node), class);
            }
            self.block(body);
            let thrown = self.caught.pop().unwrap_or_default();
            self.leave_unhandled(thrown, &throws, Some(node));
            self.returns.pop();
        }
    }

    /// A constructor without `super(...)` calls the one without arguments.
    fn silent_super(&mut self, at: Node<'a>, class: &ClassInfo) {
        let Some(of) = class.supers.first().filter(|_| class.flags & crate::classfile::ENUM == 0).cloned() else { return };
        let Type::Class { name, .. } = &of else { return };
        if matches!(name.as_str(), "java/lang/Record" | "java/lang/Enum" | "java/lang/Object") || !self.is_complete(&of) {
            return;
        }
        let simple = simple_name(name).to_owned();
        let all = self.constructors(&of, false);
        if all.is_empty() {
            return;
        }
        if let Choice::Nothing = self.choose(&all, &[], &[]) {
            let forms: String = all.iter().take(8).map(|c| format!("- `super{}`\n", c.m.params_text())).collect();
            self.error(at, format!("'{simple}' has no constructor without arguments"), format!("So this constructor has to start with a call that says which one of `{simple}` to use:\n\n{forms}"));
        }
    }
}

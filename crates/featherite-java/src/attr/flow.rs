//! Follows every way through the code: what can be reached, which variables
//! have a value there, and which get a second one. Follows chapters 14.22
//! and 16 of the specification.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::Attr;
use crate::{
    checks::{Fix, Problem, Related, Rule, Severity},
    infer::is_class,
    source::{children, text},
};

/// Variables by number: those that surely have a value, and those that
/// surely have none.
#[derive(Clone, Debug, PartialEq)]
struct State {
    set: Vec<u64>,
    unset: Vec<u64>,
    alive: bool,
}

fn has(bits: &[u64], n: usize) -> bool {
    bits.get(n / 64).is_some_and(|b| b & (1 << (n % 64)) != 0)
}

fn put(bits: &mut Vec<u64>, n: usize, on: bool) {
    if bits.len() <= n / 64 {
        bits.resize(n / 64 + 1, 0);
    }
    if on { bits[n / 64] |= 1 << (n % 64) } else { bits[n / 64] &= !(1 << (n % 64)) }
}

fn meet(a: &[u64], b: &[u64]) -> Vec<u64> {
    let size = a.len().max(b.len());
    (0..size).map(|i| a.get(i).unwrap_or(&0) & b.get(i).unwrap_or(&0)).collect()
}

impl State {
    fn new() -> Self {
        Self { set: Vec::new(), unset: Vec::new(), alive: true }
    }

    /// What holds no matter which of the two ways was taken.
    fn join(&self, other: &Self) -> Self {
        match (self.alive, other.alive) {
            (false, _) => other.clone(),
            (_, false) => self.clone(),
            _ => Self { set: meet(&self.set, &other.set), unset: meet(&self.unset, &other.unset), alive: true },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Exit {
    Break,
    Continue,
    BreakTo(String),
    ContinueTo(String),
    Yield,
    Return,
}

/// A variable or final field that is followed.
struct Followed {
    name: String,
    is_final: bool,
    is_field: bool,
    at: usize,
    /// Got a value when it may have had one.
    changed: bool,
    in_loop: bool,
}

struct Flow<'x, 'c, 'a> {
    attr: &'x Attr<'c, 'a>,
    src: &'a str,
    out: Vec<Problem>,
    quiet: u32,
    now: State,
    exits: Vec<(Exit, State)>,
    followed: Vec<Followed>,
    /// Numbers of local variables by the offset of their declaration.
    numbers: HashMap<usize, usize>,
    /// Numbers of the final fields of the class.
    fields: HashMap<String, usize>,
    /// The variable of each identifier, by its offset.
    locals: HashMap<usize, usize>,
    bools: &'x HashMap<usize, bool>,
    complete: &'x HashSet<usize>,
    /// Local variables that get more than one value.
    changed_locals: HashSet<usize>,
}

fn parts(node: Node<'_>) -> Vec<Node<'_>> {
    children(node).into_iter().filter(|c| !c.kind().ends_with("comment")).collect()
}

fn inner(node: Node<'_>) -> Node<'_> {
    super::expr::inner(node)
}

/// Checks the whole file, and returns what was found.
pub(super) fn run(attr: &Attr) -> Vec<Problem> {
    let mut flow = Flow {
        attr,
        src: attr.code.src,
        out: Vec::new(),
        quiet: 0,
        now: State::new(),
        exits: Vec::new(),
        followed: Vec::new(),
        numbers: HashMap::new(),
        fields: HashMap::new(),
        locals: attr.uses.iter().map(|u| (u.at.start, u.var)).collect(),
        bools: &attr.bools,
        complete: &attr.complete_switches,
        changed_locals: HashSet::new(),
    };
    let mut stack = vec![attr.code.tree.root_node()];
    while let Some(node) = stack.pop() {
        if attr.code.is_stopped() {
            return Vec::new();
        }
        let body = match node.kind() {
            _ if is_class(node) => node.child_by_field_name("body"),
            "object_creation_expression" => children(node).into_iter().find(|c| c.kind() == "class_body"),
            "enum_constant" => node.child_by_field_name("body"),
            _ => None,
        };
        if let Some(body) = body {
            flow.class(node, body);
        }
        stack.extend(children(node));
    }
    flow.captures();
    flow.out
}

impl<'a> Flow<'_, '_, 'a> {
    fn text(&self, node: Node) -> &'a str {
        text(node, self.src)
    }

    fn report(&mut self, rule: Rule, range: std::ops::Range<usize>, message: String, details: String) -> Option<&mut Problem> {
        if self.quiet > 0 {
            return None;
        }
        self.out.push(Problem::new(rule, range, Severity::Error, message).explained(details));
        self.out.last_mut()
    }

    // ---- Classes ----

    fn class(&mut self, node: Node<'a>, body: Node<'a>) {
        self.followed.clear();
        self.numbers.clear();
        self.fields.clear();
        self.exits.clear();
        self.now = State::new();
        let mut members = children(body);
        if let Some(rest) = members.iter().find(|m| m.kind() == "enum_body_declarations").copied() {
            members.extend(children(rest));
        }
        let is_record = node.kind() == "record_declaration";
        let interface = matches!(node.kind(), "interface_declaration" | "annotation_type_declaration");
        let is_static = |m: &Node| m.kind() == "static_initializer" || interface || words(*m, self.src).contains(&"static");
        for of_class in [true, false] {
            let own: Vec<Node> = members.iter().filter(|m| is_static(m) == of_class).copied().collect();
            self.fields.clear();
            let first = self.followed.len();
            for f in own.iter().filter(|m| m.kind() == "field_declaration" && words(**m, self.src).contains(&"final") && !m.has_error()) {
                for d in children(*f).into_iter().filter(|c| c.kind() == "variable_declarator" && c.child_by_field_name("value").is_none()) {
                    if let Some(name) = d.child_by_field_name("name") {
                        let n = self.follow(self.text(name).to_owned(), true, true, name.start_byte());
                        self.fields.insert(self.text(name).to_owned(), n);
                    }
                }
            }
            self.now = State::new();
            (first..self.followed.len()).for_each(|n| put(&mut self.now.unset, n, true));
            for m in &own {
                match m.kind() {
                    "field_declaration" | "constant_declaration" => {
                        for v in children(*m).into_iter().filter_map(|d| d.child_by_field_name("value").filter(|_| d.kind() == "variable_declarator")) {
                            self.expr(v);
                        }
                    }
                    "block" => self.statement(*m),
                    "static_initializer" => children(*m).into_iter().filter(|c| c.kind() == "block").for_each(|b| self.statement(b)),
                    "enum_constant" => {
                        if let Some(a) = m.child_by_field_name("arguments") {
                            self.expr(a);
                        }
                    }
                    _ => {}
                }
                if matches!(m.kind(), "block" | "static_initializer") && !self.now.alive {
                    self.report(Rule::Flow, m.byte_range(), "This block never ends normally".into(), "The object could never be finished, so Java refuses it.".into());
                    self.now.alive = true;
                }
            }
            let start = self.now.clone();
            let last = self.followed.len();
            let constructors: Vec<Node> = own.iter().filter(|m| matches!(m.kind(), "constructor_declaration" | "compact_constructor_declaration")).copied().collect();
            let mut missing: Vec<usize> = Vec::new();
            if !of_class {
                for c in &constructors {
                    let Some(b) = c.child_by_field_name("body") else { continue };
                    self.now = start.clone();
                    self.exits.clear();
                    let other = children(b).into_iter().find(|s| s.kind() == "explicit_constructor_invocation").is_some_and(|s| s.child_by_field_name("constructor").is_some_and(|w| w.kind() == "this"));
                    if other {
                        (first..last).for_each(|n| {
                            put(&mut self.now.set, n, true);
                            put(&mut self.now.unset, n, false);
                        });
                    }
                    self.statement(b);
                    let ends: Vec<State> = self.exits.drain(..).filter(|e| e.0 == Exit::Return).map(|e| e.1).collect();
                    let end = ends.iter().fold(self.now.clone(), |a, b| a.join(b));
                    if end.alive && !b.has_error() && !is_record {
                        missing.extend((first..last).filter(|n| !has(&end.set, *n)));
                    }
                }
            }
            // Lombok writes constructors.
            let hidden = attr_has_lombok(self.attr);
            if of_class || constructors.is_empty() && !hidden {
                missing.extend((first..last).filter(|n| !has(&start.set, *n)));
            }
            missing.sort_unstable();
            missing.dedup();
            missing.retain(|n| self.followed[*n].is_field && !is_record && !body.has_error());
            for n in missing {
                let (name, at) = (self.followed[n].name.clone(), self.followed[n].at);
                let details = if of_class { format!("`{name}` is `static final`, so it needs a value right here or in a `static` block.") } else if constructors.is_empty() { format!("`{name}` is `final`, so it needs a value right here or in a constructor.") } else { format!("`{name}` is `final`, and there is a constructor that can end without giving it a value.") };
                self.report(Rule::Flow, at..at + name.len(), format!("'{name}' never gets a value"), details);
            }
            // Methods can read all fields.
            self.fields.clear();
            for m in own.iter().filter(|m| m.kind() == "method_declaration") {
                let Some(b) = m.child_by_field_name("body") else { continue };
                self.now = State::new();
                self.exits.clear();
                self.statement(b);
                let void = m.child_by_field_name("type").is_none_or(|t| t.kind() == "void_type" && m.child_by_field_name("dimensions").is_none());
                if self.now.alive && !void && !b.has_error() {
                    self.no_return(*m, b);
                }
            }
        }
    }

    fn no_return(&mut self, method: Node<'a>, body: Node<'a>) {
        let src = self.src;
        let name = method.child_by_field_name("name").map_or("", |n| text(n, src));
        let ty = method.child_by_field_name("type").map_or("", |t| text(t, src));
        let details = match parts(body).is_empty() {
            true => format!("`{name}` promises a value of type `{ty}`, but has no code yet."),
            false => format!("`{name}` promises a value of type `{ty}`, but there is a way through it that ends here without `return`. Often that is the case after an `if` or a loop."),
        };
        let value = match ty {
            "boolean" => "false",
            "int" | "long" | "short" | "byte" | "char" | "double" | "float" => "0",
            _ => "null",
        };
        let end = body.end_byte() - 1;
        let line = src[..end].rfind('\n').map_or(0, |i| i + 1);
        let alone = src[line..end].trim().is_empty();
        let outer = &src[line..line + src[line..].len() - src[line..].trim_start_matches([' ', '\t']).len()];
        let step = if outer.contains('\t') { "\t" } else { "    " };
        let fix = match alone {
            true => Fix { title: format!("Add return {value}"), range: line..line, text: format!("{outer}{step}return {value};\n") },
            false => Fix { title: format!("Add return {value}"), range: end..end, text: format!(" return {value}; ") },
        };
        if let Some(p) = self.report(Rule::Flow, end..end + 1, "A return is missing".into(), details) {
            p.fixes.push(fix);
        }
    }

    /// Variables that are changed, in a lambda or class that needs them to
    /// stay as they are.
    fn captures(&mut self) {
        let attr = self.attr;
        let mut changed: HashSet<usize> = attr.uses.iter().filter(|u| u.written && attr.vars[u.var].has_value).map(|u| u.var).collect();
        changed.extend(attr.uses.iter().filter(|u| u.written && u.captured.is_some()).map(|u| u.var));
        changed.extend(self.changed_locals.iter().copied());
        for u in &attr.uses {
            let var = &attr.vars[u.var];
            let Some(place) = u.captured.filter(|_| !var.is_final && changed.contains(&u.var)) else { continue };
            let name = var.name.clone();
            let what = if place == "lambda" { "This lambda" } else { "This class" };
            let (message, details) = if u.written {
                (format!("'{name}' can't be changed in here"), format!("{what} may run later, when the method is done and `{name}` is gone. So it only gets a copy of the value, and changing that would do nothing.\n\nUse a field, an array or a class such as `AtomicInteger` instead."))
            } else {
                (format!("'{name}' changes, so it can't be used in here"), format!("{what} may run later, so it gets a copy of `{name}`. Java only allows that if the value never changes after the first time.\n\nCopy it into a new variable just before, and use that one."))
            };
            let first = attr.uses.iter().find(|o| o.var == u.var && o.written && o.at != u.at).map(|o| o.at.clone());
            self.out.push(Problem::new(Rule::Flow, u.at.clone(), Severity::Error, message).explained(details));
            if let (Some(range), Some(p), false) = (first, self.out.last_mut(), u.written) {
                p.related = Some(Related { range, note: "changed here".into() });
            }
        }
    }

    // ---- Variables ----

    fn follow(&mut self, name: String, is_final: bool, is_field: bool, at: usize) -> usize {
        self.followed.push(Followed { name, is_final, is_field, at, changed: false, in_loop: false });
        self.followed.len() - 1
    }

    /// The number of the variable that an identifier or `this.x` means.
    fn number(&self, node: Node<'a>) -> Option<usize> {
        match node.kind() {
            "identifier" => match self.locals.get(&node.start_byte()) {
                Some(var) => self.numbers.get(&self.attr.vars[*var].at).copied(),
                None => self.fields.get(self.text(node)).copied(),
            },
            "field_access" if node.child_by_field_name("object").is_some_and(|o| o.kind() == "this") => self.fields.get(self.text(node.child_by_field_name("field")?)).copied(),
            _ => None,
        }
    }

    fn read(&mut self, node: Node<'a>) {
        let Some(n) = self.number(node).filter(|n| self.now.alive && !has(&self.now.set, *n)) else { return };
        put(&mut self.now.set, n, true);
        let f = &self.followed[n];
        // `this.x` and reads in other places get what is there.
        if node.kind() == "field_access" {
            return;
        }
        let (name, at, field) = (f.name.clone(), f.at, f.is_field);
        let details = if field { format!("`{name}` is `final` and gets its value later than here.") } else { format!("There is a way to this place on which `{name}` never got a value. Local variables don't start with one, unlike fields.") };
        let range = node.byte_range();
        if let Some(p) = self.report(Rule::Flow, range, format!("'{name}' has no value yet"), details) {
            p.related = Some(Related { range: at..at + name.len(), note: "declared without a value".into() });
        }
    }

    fn write(&mut self, node: Node<'a>) {
        let Some(n) = self.number(node) else { return };
        if self.now.alive && !has(&self.now.unset, n) {
            self.followed[n].changed = true;
            if let Some(var) = self.locals.get(&node.start_byte()) {
                let var = *var;
                if self.quiet == 0 {
                    self.changed_locals.insert(var);
                }
            }
            if self.followed[n].is_final {
                let (name, in_loop) = (self.followed[n].name.clone(), self.followed[n].in_loop);
                let details = if in_loop { format!("`{name}` is `final`, and a loop could come here more than once.") } else { format!("`{name}` is `final`, so it gets its value exactly once. There is a way to this place on which it has one already.") };
                self.report(Rule::Flow, node.byte_range(), format!("'{name}' may have a value already"), details);
            }
        }
        put(&mut self.now.set, n, true);
        put(&mut self.now.unset, n, false);
    }

    // ---- Expressions ----

    /// Returns the state if it is true, and if it is false.
    fn condition(&mut self, node: Node<'a>) -> (State, State) {
        let dead = |s: &State| State { alive: false, ..s.clone() };
        match node.kind() {
            "parenthesized_expression" => match parts(node).first() {
                Some(n) => self.condition(*n),
                None => (self.now.clone(), self.now.clone()),
            },
            "true" => (self.now.clone(), dead(&self.now)),
            "false" => (dead(&self.now), self.now.clone()),
            "unary_expression" if node.child_by_field_name("operator").is_some_and(|o| self.text(o) == "!") => match node.child_by_field_name("operand") {
                Some(n) => {
                    let (t, f) = self.condition(n);
                    (f, t)
                }
                None => (self.now.clone(), self.now.clone()),
            },
            "binary_expression" if node.child_by_field_name("operator").is_some_and(|o| matches!(self.text(o), "&&" | "||")) => {
                let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else { return (self.now.clone(), self.now.clone()) };
                let and = node.child_by_field_name("operator").is_some_and(|o| self.text(o) == "&&");
                let (t, f) = self.condition(left);
                self.now = if and { t.clone() } else { f.clone() };
                let (t2, f2) = self.condition(right);
                if and { (t2, either(&f, &f2)) } else { (either(&t, &t2), f2) }
            }
            "ternary_expression" => {
                let (Some(c), Some(a), Some(b)) = (node.child_by_field_name("condition"), node.child_by_field_name("consequence"), node.child_by_field_name("alternative")) else { return (self.now.clone(), self.now.clone()) };
                let (t, f) = self.condition(c);
                self.now = t;
                let (t1, f1) = self.condition(a);
                self.now = f;
                let (t2, f2) = self.condition(b);
                (either(&t1, &t2), either(&f1, &f2))
            }
            _ => {
                self.expr(node);
                match self.bools.get(&node.id()) {
                    Some(true) => (self.now.clone(), dead(&self.now)),
                    Some(false) => (dead(&self.now), self.now.clone()),
                    None => (self.now.clone(), self.now.clone()),
                }
            }
        }
    }

    fn expr(&mut self, node: Node<'a>) {
        let field = |name: &str| node.child_by_field_name(name);
        match node.kind() {
            "identifier" => self.read(node),
            "assignment_expression" => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else { return };
                let target = inner(left);
                let plain = field("operator").is_none_or(|o| self.text(o) == "=");
                if !matches!(target.kind(), "identifier") {
                    let own = target.kind() == "field_access" && self.number(target).is_some();
                    for c in children(target).into_iter().filter(|c| !own && Some(*c) != target.child_by_field_name("field")) {
                        self.expr(c);
                    }
                }
                if !plain {
                    self.read(target);
                }
                self.expr(right);
                self.write(target);
            }
            "update_expression" => {
                let Some(target) = parts(node).first().map(|n| inner(*n)) else { return };
                self.expr(target);
                self.write(target);
            }
            "field_access" => {
                if let Some(o) = field("object") {
                    if o.kind() != "this" {
                        self.expr(o);
                    }
                }
            }
            "method_invocation" => {
                if let Some(o) = field("object") {
                    self.expr(o);
                }
                if let Some(a) = field("arguments") {
                    self.expr(a);
                }
            }
            "object_creation_expression" => children(node).into_iter().filter(|c| c.kind() != "class_body" && Some(*c) != field("type")).for_each(|c| self.expr(c)),
            "method_reference" => {
                if let Some(first) = node.child(0).filter(|c| c.kind() != "type_identifier") {
                    self.expr(first);
                }
            }
            "lambda_expression" => {
                let Some(body) = field("body") else { return };
                let (before, exits) = (self.now.clone(), std::mem::take(&mut self.exits));
                self.now.alive = true;
                if body.kind() == "block" { self.statement(body) } else { self.expr(body) }
                self.now = before;
                self.exits = exits;
            }
            "ternary_expression" => {
                let (Some(c), Some(a), Some(b)) = (field("condition"), field("consequence"), field("alternative")) else { return };
                let (t, f) = self.condition(c);
                self.now = State { alive: true, ..t };
                self.expr(a);
                let first = std::mem::replace(&mut self.now, State { alive: true, ..f });
                self.expr(b);
                self.now = first.join(&self.now);
            }
            "binary_expression" if field("operator").is_some_and(|o| matches!(self.text(o), "&&" | "||")) => {
                let (t, f) = self.condition(node);
                self.now = either(&t, &f);
                self.now.alive = true;
            }
            "unary_expression" if field("operator").is_some_and(|o| self.text(o) == "!") => {
                let (t, f) = self.condition(node);
                self.now = either(&t, &f);
                self.now.alive = true;
            }
            "switch_expression" => self.switch(node, true),
            "type_identifier" | "scoped_type_identifier" | "generic_type" | "class_literal" | "class_body" | "array_type" => {}
            "instanceof_expression" => {
                if let Some(l) = field("left") {
                    self.expr(l);
                }
            }
            "cast_expression" => {
                if let Some(v) = field("value") {
                    self.expr(v);
                }
            }
            _ => children(node).into_iter().for_each(|c| self.expr(c)),
        }
    }

    // ---- Statements ----

    fn block(&mut self, node: Node<'a>) {
        self.list(parts(node));
    }

    fn list(&mut self, all: Vec<Node<'a>>) {
        for (i, s) in all.iter().enumerate() {
            if !self.now.alive && !is_class(*s) && s.kind() != "switch_label" && !s.is_error() {
                let before = i.checked_sub(1).map(|i| all[i]);
                self.dead(*s, all[all.len() - 1], before);
                self.now.alive = true;
            }
            self.statement(*s);
        }
    }

    fn dead(&mut self, node: Node<'a>, last: Node<'a>, before: Option<Node<'a>>) {
        if node.has_error() || before.is_some_and(|b| b.has_error()) {
            return;
        }
        let why = before.map_or("the code before it never ends", |b| match b.kind() {
            "return_statement" => "`return` leaves the method",
            "throw_statement" => "`throw` leaves the method",
            "break_statement" => "`break` leaves the loop or switch",
            "continue_statement" => "`continue` goes on with the next round",
            "yield_statement" => "`yield` leaves the switch",
            "while_statement" | "for_statement" | "do_statement" => "the loop never ends",
            _ => "every way through the statement leaves this place",
        });
        let range = node.start_byte()..last.end_byte();
        let src = self.src;
        let details = format!("This code can never run, because {why} right before it. Java refuses to compile that.");
        if let Some(p) = self.report(Rule::Flow, range.clone(), "This code is never reached".into(), details) {
            if let Some(b) = before {
                let first_line = src[b.byte_range()].lines().next().map_or(0, str::len);
                p.related = Some(Related { range: b.start_byte()..b.start_byte() + first_line, note: "nothing gets past this".into() });
                p.fixes.push(Fix { title: "Remove it".into(), range: b.end_byte()..range.end, text: String::new() });
            }
        }
    }

    /// Takes the ways out that lead to this place, and joins them.
    fn arrive(&mut self, wanted: impl Fn(&Exit) -> bool) {
        let all = std::mem::take(&mut self.exits);
        for (exit, state) in all {
            if wanted(&exit) { self.now = self.now.join(&state) } else { self.exits.push((exit, state)) }
        }
    }

    fn leave(&mut self, exit: Exit) {
        if self.now.alive {
            self.exits.push((exit, self.now.clone()));
        }
        self.now.alive = false;
    }

    /// The labels right in front of a loop.
    fn labels(&self, node: Node<'a>) -> Vec<String> {
        let mut out = Vec::new();
        let mut up = self.attr.code.parent(node);
        while let Some(p) = up.filter(|p| p.kind() == "labeled_statement") {
            out.extend(parts(p).first().map(|n| self.text(*n).to_owned()));
            up = self.attr.code.parent(p);
        }
        out
    }

    /// A loop may come back to its start with other variables set.
    fn repeat(&mut self, node: Node<'a>, once: impl Fn(&mut Self)) {
        let start = self.now.clone();
        let assigned = self.assigned(node);
        if !assigned.is_empty() {
            let exits = self.exits.clone();
            self.quiet += 1;
            once(self);
            self.quiet -= 1;
            self.exits = exits;
            let mut new = start.clone();
            // `now` is the state in which the next round begins.
            if self.now.alive {
                new.unset = meet(&start.unset, &self.now.unset);
            }
            for n in assigned.iter().filter(|n| has(&start.unset, **n) && !has(&new.unset, **n)) {
                self.followed[*n].in_loop = true;
            }
            self.now = new;
        }
        once(self);
        for n in assigned {
            self.followed[n].in_loop = false;
        }
    }

    fn assigned(&self, node: Node<'a>) -> Vec<usize> {
        let (mut out, mut stack) = (Vec::new(), vec![node]);
        while let Some(n) = stack.pop() {
            let target = match n.kind() {
                "assignment_expression" => n.child_by_field_name("left"),
                "update_expression" => parts(n).first().copied(),
                _ => None,
            };
            out.extend(target.and_then(|t| self.number(inner(t))));
            stack.extend(children(n));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn statement(&mut self, node: Node<'a>) {
        if !matches!(node.kind(), "while_statement" | "do_statement" | "for_statement" | "enhanced_for_statement") {
            return self.one_statement(node);
        }
        // A `continue` from before belongs to a loop further out.
        let outer = std::mem::take(&mut self.exits);
        self.one_statement(node);
        self.exits.splice(0..0, outer);
    }

    fn one_statement(&mut self, node: Node<'a>) {
        let field = |name: &str| node.child_by_field_name(name);
        match node.kind() {
            "block" | "constructor_body" => self.block(node),
            "expression_statement" => match parts(node).first() {
                Some(e) if e.kind() == "switch_expression" => self.switch(*e, false),
                Some(e) => self.expr(*e),
                None => {}
            },
            "switch_expression" | "switch_statement" => self.switch(node, false),
            "local_variable_declaration" => {
                for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                    let Some(name) = d.child_by_field_name("name") else { continue };
                    let n = self.follow(self.text(name).to_owned(), words(node, self.src).contains(&"final"), false, name.start_byte());
                    self.numbers.insert(name.start_byte(), n);
                    put(&mut self.now.set, n, false);
                    put(&mut self.now.unset, n, true);
                    if let Some(v) = d.child_by_field_name("value") {
                        self.expr(v);
                        put(&mut self.now.set, n, true);
                        put(&mut self.now.unset, n, false);
                    }
                }
            }
            "if_statement" => {
                let Some(c) = field("condition") else { return };
                let (t, f) = self.condition(c);
                // A constant counts here as if it could be anything, so that
                // code can be switched off.
                let alive = t.alive || f.alive;
                self.now = State { alive, ..t };
                if let Some(s) = field("consequence") {
                    self.statement(s);
                }
                let first = std::mem::replace(&mut self.now, State { alive, ..f });
                if let Some(s) = field("alternative") {
                    self.statement(s);
                }
                self.now = first.join(&self.now);
            }
            "while_statement" => {
                let after = std::cell::RefCell::new(State::new());
                let labels = self.labels(node);
                self.repeat(node, |s| {
                    let Some(c) = node.child_by_field_name("condition") else { return };
                    let was = s.now.alive;
                    let (t, f) = s.condition(c);
                    *after.borrow_mut() = f;
                    if was && !t.alive {
                        s.never(c);
                    }
                    s.now = State { alive: was, ..t };
                    if let Some(b) = node.child_by_field_name("body") {
                        s.statement(b);
                    }
                    s.arrive(|e| *e == Exit::Continue || matches!(e, Exit::ContinueTo(l) if labels.contains(l)));
                });
                self.now = after.into_inner();
                self.arrive(|e| *e == Exit::Break);
            }
            "do_statement" => {
                let after = std::cell::RefCell::new(State::new());
                let labels = self.labels(node);
                self.repeat(node, |s| {
                    if let Some(b) = node.child_by_field_name("body") {
                        s.statement(b);
                    }
                    s.arrive(|e| *e == Exit::Continue || matches!(e, Exit::ContinueTo(l) if labels.contains(l)));
                    let Some(c) = node.child_by_field_name("condition") else { return };
                    let alive = s.now.alive;
                    let (t, f) = s.condition(c);
                    *after.borrow_mut() = State { alive: f.alive && alive, ..f };
                    s.now = State { alive: t.alive && alive, ..t };
                });
                self.now = after.into_inner();
                self.arrive(|e| *e == Exit::Break);
            }
            "for_statement" => {
                for n in node.children_by_field_name("init", &mut node.walk()).filter(|n| n.is_named()).collect::<Vec<_>>() {
                    if n.kind() == "local_variable_declaration" { self.statement(n) } else { self.expr(n) }
                }
                let after = std::cell::RefCell::new(State::new());
                let labels = self.labels(node);
                let updates: Vec<Node> = node.children_by_field_name("update", &mut node.walk()).filter(|n| n.is_named()).collect();
                self.repeat(node, |s| {
                    let was = s.now.alive;
                    let (t, f) = match node.child_by_field_name("condition") {
                        Some(c) => {
                            let (t, f) = s.condition(c);
                            if was && !t.alive {
                                s.never(c);
                            }
                            (t, f)
                        }
                        None => (s.now.clone(), State { alive: false, ..s.now.clone() }),
                    };
                    *after.borrow_mut() = f;
                    s.now = State { alive: was, ..t };
                    if let Some(b) = node.child_by_field_name("body") {
                        s.statement(b);
                    }
                    s.arrive(|e| *e == Exit::Continue || matches!(e, Exit::ContinueTo(l) if labels.contains(l)));
                    updates.iter().for_each(|u| s.expr(*u));
                });
                self.now = after.into_inner();
                self.arrive(|e| *e == Exit::Break);
            }
            "enhanced_for_statement" => {
                if let Some(v) = field("value") {
                    self.expr(v);
                }
                let start = self.now.clone();
                let labels = self.labels(node);
                self.repeat(node, |s| {
                    if let Some(b) = node.child_by_field_name("body") {
                        s.statement(b);
                    }
                    s.arrive(|e| *e == Exit::Continue || matches!(e, Exit::ContinueTo(l) if labels.contains(l)));
                });
                let end = std::mem::replace(&mut self.now, start);
                self.now.unset = if end.alive { meet(&self.now.unset, &end.unset) } else { self.now.unset.clone() };
                self.arrive(|e| *e == Exit::Break);
            }
            "labeled_statement" => {
                let all = parts(node);
                let (Some(label), Some(s)) = (all.first().map(|n| self.text(*n).to_owned()), all.get(1)) else { return };
                self.statement(*s);
                self.arrive(|e| *e == Exit::BreakTo(label.clone()));
            }
            "break_statement" => {
                let exit = parts(node).first().map_or(Exit::Break, |n| Exit::BreakTo(self.text(*n).to_owned()));
                self.leave(exit);
            }
            "continue_statement" => {
                let exit = parts(node).first().map_or(Exit::Continue, |n| Exit::ContinueTo(self.text(*n).to_owned()));
                self.leave(exit);
            }
            "return_statement" => {
                parts(node).into_iter().for_each(|c| self.expr(c));
                self.leave(Exit::Return);
            }
            "yield_statement" => {
                parts(node).into_iter().for_each(|c| self.expr(c));
                self.leave(Exit::Yield);
            }
            "throw_statement" => {
                parts(node).into_iter().for_each(|c| self.expr(c));
                self.now.alive = false;
            }
            "assert_statement" => {
                let all = parts(node);
                let Some(c) = all.first() else { return };
                let before = self.now.clone();
                let (_, f) = self.condition(*c);
                self.now = State { alive: true, ..f };
                if let Some(m) = all.get(1) {
                    self.expr(*m);
                }
                let unset = meet(&before.unset, &self.now.unset);
                self.now = State { unset, ..before };
            }
            "synchronized_statement" => {
                parts(node).into_iter().filter(|c| c.kind() == "parenthesized_expression").for_each(|c| self.expr(c));
                if let Some(b) = field("body") {
                    self.statement(b);
                }
            }
            "try_statement" | "try_with_resources_statement" => self.tried(node),
            "explicit_constructor_invocation" => {
                if let Some(a) = field("arguments") {
                    self.expr(a);
                }
            }
            _ => {}
        }
    }

    fn never(&mut self, condition: Node<'a>) {
        self.report(Rule::Flow, condition.byte_range(), "This loop never runs".into(), "The condition is always `false`, so Java says that the code inside can't be reached.".into());
    }

    fn tried(&mut self, node: Node<'a>) {
        let before = self.exits.len();
        for r in node.child_by_field_name("resources").map_or_else(Vec::new, children) {
            if let Some(v) = r.child_by_field_name("value") { self.expr(v) } else if r.child_by_field_name("name").is_none() {
                children(r).into_iter().for_each(|c| self.expr(c));
            }
        }
        let start = self.now.clone();
        let assigned = self.assigned(node);
        let Some(body) = node.child_by_field_name("body") else { return };
        self.statement(body);
        let mut end = self.now.clone();
        // It can fail anywhere, so nobody knows what has a value then.
        let mut failed = start.clone();
        let inside = self.assigned(body);
        inside.iter().for_each(|n| put(&mut failed.unset, *n, false));
        for c in children(node).into_iter().filter(|c| c.kind() == "catch_clause") {
            self.now = State { alive: start.alive, ..failed.clone() };
            if let Some(b) = c.child_by_field_name("body") {
                self.statement(b);
            }
            end = end.join(&self.now);
        }
        self.now = end;
        let finally = children(node).into_iter().find(|c| c.kind() == "finally_clause").and_then(|f| children(f).into_iter().find(|c| c.kind() == "block"));
        if let Some(f) = finally {
            let normal = self.now.clone();
            let mut any = start.clone();
            assigned.iter().filter(|n| !self.assigned(f).contains(n) || self.assigned(node).contains(n)).for_each(|n| {
                if self.assigned_outside(node, f, *n) {
                    put(&mut any.unset, *n, false);
                }
            });
            self.now = State { alive: start.alive, ..any };
            self.statement(f);
            let after = self.now.clone();
            if after.alive {
                let gained: Vec<usize> = (0..self.followed.len()).filter(|n| has(&after.set, *n) && !has(&start.set, *n)).collect();
                self.now = State { unset: meet(&normal.unset, &after.unset), ..normal };
                for n in &gained {
                    put(&mut self.now.set, *n, true);
                }
                for (_, s) in self.exits.iter_mut().skip(before) {
                    gained.iter().for_each(|n| put(&mut s.set, *n, true));
                }
            } else {
                // Nothing gets past it, also no `return` from inside.
                self.exits.truncate(before);
                self.now.alive = false;
            }
        }
    }

    fn assigned_outside(&self, all: Node<'a>, finally: Node<'a>, n: usize) -> bool {
        children(all).into_iter().filter(|c| c.kind() != "finally_clause" && *c != finally).any(|c| self.assigned(c).contains(&n))
    }

    fn switch(&mut self, node: Node<'a>, value: bool) {
        if let Some(c) = node.child_by_field_name("condition") {
            self.expr(c);
        }
        let Some(body) = node.child_by_field_name("body") else { return };
        let start = self.now.clone();
        let outer = std::mem::take(&mut self.exits);
        let all: Vec<Node> = parts(body);
        let rules = all.iter().any(|g| g.kind() == "switch_rule");
        let default = all.iter().any(|g| children(*g).iter().any(|l| l.kind() == "switch_label" && l.children(&mut l.walk()).any(|c| c.kind() == "default")));
        let mut end = State { alive: false, ..start.clone() };
        self.now = State { alive: false, ..start.clone() };
        for g in &all {
            // From the case above, or right from the start.
            self.now = if rules { start.clone() } else { State { alive: start.alive, ..self.now.join(&start) } };
            let rest: Vec<Node> = parts(*g).into_iter().filter(|c| c.kind() != "switch_label").collect();
            for l in children(*g).into_iter().filter(|c| c.kind() == "switch_label") {
                children(l).into_iter().filter(|c| c.kind() == "guard").flat_map(children).for_each(|c| {
                    let (t, _) = self.condition(c);
                    self.now = State { alive: self.now.alive, ..t };
                });
            }
            if rules {
                match rest.first() {
                    Some(s) if s.kind() == "expression_statement" && value => {
                        parts(*s).into_iter().for_each(|e| self.expr(e));
                        self.leave(Exit::Yield);
                    }
                    Some(s) => {
                        self.statement(*s);
                        if value && self.now.alive && s.kind() == "block" && !s.has_error() {
                            let at = s.end_byte() - 1;
                            self.report(Rule::Flow, at..at + 1, "A yield is missing".into(), "This `switch` has to give a value, so the block needs a `yield` with one at its end.".into());
                        }
                        end = end.join(&self.now);
                    }
                    None => {}
                }
            } else {
                self.list(rest);
            }
        }
        let complete = value || default || self.complete.contains(&node.id());
        if rules {
            self.now = end;
        }
        if !complete || all.is_empty() {
            self.now = State { alive: start.alive, ..self.now.join(&start) };
        }
        self.arrive(|e| *e == if value { Exit::Yield } else { Exit::Break });
        self.now.alive |= value && start.alive;
        self.exits.splice(0..0, outer);
    }
}

/// Both ways count, also one that is never taken: with `a && b`, the
/// variables have to be set in both.
fn either(a: &State, b: &State) -> State {
    a.join(b)
}

fn attr_has_lombok(attr: &Attr) -> bool {
    attr.code.file.imports.iter().any(|i| i.path.starts_with("lombok"))
}

fn words<'a>(node: Node, src: &'a str) -> Vec<&'a str> {
    children(node).into_iter().find(|c| c.kind() == "modifiers").map_or_else(Vec::new, |m| text(m, src).split_whitespace().collect())
}

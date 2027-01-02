//! Works out the type of everything in a file, the way a compiler does, and
//! reports what can't be right. Walks through the file once, with all names
//! that can be seen at each place, so every check uses the same answers.
//!
//! Two rules keep it honest. What can't be worked out is `Unknown`, which
//! fits everywhere. And an expression with an error is `Unknown` as well, so
//! one mistake is reported once.

mod calls;
mod cases;
mod constant;
mod declarations;
mod expr;
mod flow;
mod modifiers;
mod names;
mod statements;
mod types;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    rc::Rc,
};

use tree_sitter::Node;

use crate::{
    checks::{Fix, Problem, Rule, Severity},
    infer::Code,
    model::{ClassInfo, Method},
    source::{children, text},
    types::{Type, TypeParam},
};
use constant::Constant;
use types::{Candidate, Captured, Supers, Unsolved};

/// A local variable or parameter.
#[derive(Clone, Debug)]
pub(crate) struct Var {
    pub name: String,
    pub ty: Type,
    /// Byte offset of the name.
    pub at: usize,
    pub is_final: bool,
    /// Has a value from the start, like parameters.
    pub has_value: bool,
    constant: Option<Constant>,
}

/// What surrounds the place that is looked at, outermost first.
enum Frame {
    Block { vars: Vec<usize>, classes: Vec<(String, String)> },
    Class { name: String },
    TypeVars(Vec<TypeParam>),
    /// From here on, there is no object of the class outside.
    Static,
    Lambda,
}

enum Meaning {
    Value(Type),
    Class(Type),
    /// With slashes. Also for names that mean nothing.
    Package(String),
}

struct Returns {
    /// None if nothing may be returned.
    wanted: Option<Type>,
    values: Vec<Type>,
    what: &'static str,
    /// Values have to fit. Otherwise they are only collected.
    report: bool,
}

struct Yields<'a> {
    wanted: Option<Type>,
    what: Option<&'static str>,
    values: Vec<Type>,
    nodes: Vec<Node<'a>>,
}

struct Thrown<'a> {
    ty: Type,
    /// What is underlined.
    at: Range<usize>,
    node: Node<'a>,
    is_call: bool,
}

/// Where `break` and `continue` can go.
enum Jump {
    Loop,
    Switch,
    /// A switch that gives a value can't be left.
    Value,
    Label(String, bool),
}

/// A place where a variable is used.
pub(crate) struct Use {
    pub var: usize,
    pub at: Range<usize>,
    pub written: bool,
    /// Inside of a lambda or class that the variable is not from.
    pub captured: Option<&'static str>,
}

pub(crate) struct Attr<'c, 'a> {
    code: &'c Code<'a>,
    out: Vec<Problem>,
    /// Above 0, nothing is reported or kept.
    quiet: u32,
    frames: Vec<Frame>,
    vars: Vec<Var>,
    uses: Vec<Use>,
    unsolved: RefCell<Vec<Unsolved>>,
    captured: RefCell<Vec<Captured>>,
    known_supers: RefCell<HashMap<Type, Rc<Supers>>>,
    known_methods: RefCell<HashMap<(Type, String), Rc<[Candidate]>>>,
    depth: Cell<u32>,
    /// Classes inside of methods, and anonymous ones.
    local_classes: HashMap<String, Rc<ClassInfo>>,
    free_params: Vec<TypeParam>,
    known_args: HashMap<(usize, u64), (Type, bool)>,
    known_lambdas: HashMap<(usize, u64, String), Vec<Type>>,
    /// Changes with the types of the lambda parameters around.
    lambda_key: u64,
    /// Whether the last expression could have another type somewhere else.
    depends: bool,
    when_true: Vec<usize>,
    when_false: Vec<usize>,
    returns: Vec<Returns>,
    yields: Vec<Yields<'a>>,
    jumps: Vec<Jump>,
    caught: Vec<Vec<Thrown<'a>>>,
    /// What `throw e` throws for the parameter of a `catch`.
    rethrown: Vec<(usize, Vec<Type>)>,
    /// Words in parts of the file that can't be read, which may declare them.
    broken_words: HashSet<String>,
    /// The type of each expression, by syntax node.
    types: HashMap<usize, Type>,
    /// The method that each call runs.
    targets: HashMap<usize, (Rc<ClassInfo>, Method)>,
    /// Conditions that are always the same, by syntax node.
    bools: HashMap<usize, bool>,
    /// Switches without `default` that have a case for everything.
    complete_switches: HashSet<usize>,
}

/// What was found out about a file.
pub(crate) struct Result {
    pub problems: Vec<Problem>,
    pub types: HashMap<usize, Type>,
    #[allow(dead_code)]
    pub targets: HashMap<usize, (Rc<ClassInfo>, Method)>,
}

pub(crate) fn mix(key: u64, more: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    more.hash(&mut hasher);
    hasher.finish()
}

fn count(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

fn list(names: &[String]) -> String {
    names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" or ")
}

pub(crate) fn check(code: &Code) -> Result {
    let mut attr = Attr {
        code,
        out: Vec::new(),
        quiet: 0,
        frames: Vec::new(),
        vars: Vec::new(),
        uses: Vec::new(),
        unsolved: RefCell::default(),
        captured: RefCell::default(),
        known_supers: RefCell::default(),
        known_methods: RefCell::default(),
        depth: Cell::new(0),
        local_classes: HashMap::new(),
        free_params: Vec::new(),
        known_args: HashMap::new(),
        known_lambdas: HashMap::new(),
        lambda_key: 0,
        depends: false,
        when_true: Vec::new(),
        when_false: Vec::new(),
        returns: Vec::new(),
        yields: Vec::new(),
        jumps: Vec::new(),
        caught: Vec::new(),
        rethrown: Vec::new(),
        broken_words: HashSet::new(),
        types: HashMap::new(),
        targets: HashMap::new(),
        bools: HashMap::new(),
        complete_switches: HashSet::new(),
    };
    let root = code.tree.root_node();
    if root.has_error() {
        attr.find_broken(root);
    }
    for node in children(root) {
        if code.is_stopped() {
            break;
        }
        if crate::infer::is_class(node) {
            attr.class_declaration(node);
        }
    }
    let ways = flow::run(&attr);
    let Attr { mut out, types, targets, .. } = attr;
    out.extend(ways);
    out.sort_by_key(|p| (p.range.start, p.range.end));
    out.dedup_by(|a, b| a.range == b.range);
    Result { problems: out, types, targets }
}

impl<'a> Attr<'_, 'a> {
    /// Names in code that can't be read could be declarations.
    fn find_broken(&mut self, node: Node<'a>) {
        if node.is_error() || node.is_missing() {
            let src = text(node, self.code.src);
            let words = src.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
            self.broken_words.extend(words.map(str::to_owned));
            return;
        }
        if node.has_error() {
            let mut cursor = node.walk();
            let all: Vec<Node> = node.children(&mut cursor).collect();
            all.into_iter().for_each(|c| self.find_broken(c));
        }
    }

    /// Looks at something without reporting or keeping anything of it.
    fn quietly<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let (out, vars, uses) = (self.out.len(), self.vars.len(), self.uses.len());
        self.quiet += 1;
        self.caught.push(Vec::new());
        let result = f(self);
        self.caught.pop();
        self.quiet -= 1;
        self.out.truncate(out);
        self.vars.truncate(vars);
        self.uses.truncate(uses);
        result
    }

    fn report(&mut self, rule: Rule, range: Range<usize>, severity: Severity, message: String, details: String) -> &mut Problem {
        self.out.push(Problem::new(rule, range, severity, message).explained(details));
        self.out.last_mut().expect("just added")
    }

    fn error(&mut self, node: Node, message: String, details: String) -> &mut Problem {
        self.report(Rule::Types, node.byte_range(), Severity::Error, message, details)
    }

    /// Adds a fix to the problem that was just reported.
    fn fix(&mut self, fix: Fix) {
        if let Some(p) = self.out.last_mut() {
            p.fixes.push(fix);
        }
    }

    fn push_block(&mut self) {
        self.frames.push(Frame::Block { vars: Vec::new(), classes: Vec::new() });
    }

    fn pop_block(&mut self) {
        self.frames.pop();
    }

    /// Ends a block, but keeps its variables in the one around.
    fn join_block(&mut self) {
        if let (Some(Frame::Block { vars, classes }), Some(Frame::Block { vars: outer, classes: others })) = (self.frames.pop(), self.frames.last_mut()) {
            outer.extend(vars);
            others.extend(classes);
        }
    }

    fn bring_in(&mut self, new: Vec<usize>) {
        if let Some(Frame::Block { vars, .. }) = self.frames.last_mut() {
            vars.extend(new);
        }
    }

    fn class_name(&self) -> Option<&str> {
        self.class_names().next()
    }

    /// The classes around, innermost first.
    fn class_names(&self) -> impl Iterator<Item = &str> {
        self.frames.iter().rev().filter_map(|f| if let Frame::Class { name } = f { Some(name.as_str()) } else { None })
    }

    fn is_inside(&self, class: &str) -> bool {
        self.class_names().any(|c| c == class)
    }

    fn type_var(&self, name: &str) -> Option<TypeParam> {
        if name.starts_with('~') {
            return self.free_params.iter().rev().find(|p| p.name == name).cloned();
        }
        self.frames.iter().rev().find_map(|f| if let Frame::TypeVars(all) = f { all.iter().find(|p| p.name == name).cloned() } else { None })
    }

    /// A class as its own code sees it, such as `List<E>`.
    fn own_type(&self, class: &str) -> Type {
        let args = self.class(class).map_or_else(Vec::new, |c| c.type_params.iter().map(|p| Type::Var(p.name.clone())).collect());
        Type::Class { name: class.to_owned(), args }
    }
}

#[cfg(test)]
mod tests;

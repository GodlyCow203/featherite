//! Which method a call runs, and what its type arguments are. Follows
//! sections 15.12, 15.13, 15.27 and chapter 18 of the specification.

use std::collections::HashMap;

use tree_sitter::Node;

use super::{
    types::{is_open, is_reference, mentions, Candidate, NoFunction},
    Attr, Frame, Meaning, Returns,
};
use crate::{
    checks::{Fix, Rule, Severity},
    classfile::{ABSTRACT, STATIC, VARARGS},
    infer::{arguments, param_type},
    model::{Method, Param},
    source::{children, text},
    types::{Bound, Type},
};

/// An argument before it is known which method gets it.
#[derive(Clone, Debug)]
pub(super) enum Arg {
    Plain(Type),
    /// Its type depends on where it goes. This is the one without a place.
    Open(Type),
    Lambda { count: usize, typed: Option<Vec<Type>>, void: bool, value: bool },
    /// With the number of parameters and whether it gives nothing, if there
    /// is only one method that it can be.
    Reference(Option<(usize, bool, bool)>),
}

impl Arg {
    fn is_function(&self) -> bool {
        matches!(self, Self::Lambda { .. } | Self::Reference(_))
    }

    fn is_unknown(&self) -> bool {
        matches!(self, Self::Plain(t) | Self::Open(t) if super::types::has_unknown(t))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Strict,
    Loose,
    Varargs,
}

pub(super) enum Choice {
    One(Candidate, bool),
    /// Nobody can say which one, or it would be a guess.
    Unsure(Vec<Candidate>),
    Ambiguous(Candidate, Candidate),
    Nothing,
}

/// What a method reference leads to.
pub(super) enum Reference {
    Found { ret: Type, throws: Vec<Type>, method: Option<Candidate> },
    Missing(String),
    Unsure,
}

fn without_brackets(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        let Some(inner) = children(node).into_iter().find(|c| !c.kind().ends_with("comment")) else { return node };
        node = inner;
    }
    node
}

impl<'a> Attr<'_, 'a> {
    pub(super) fn arguments(&mut self, call: Node<'a>) -> (Vec<Node<'a>>, Vec<Arg>) {
        let nodes = arguments(call);
        let args = nodes.iter().map(|n| self.argument(*n)).collect();
        (nodes, args)
    }

    fn argument(&mut self, node: Node<'a>) -> Arg {
        let inner = without_brackets(node);
        match inner.kind() {
            "lambda_expression" => self.lambda_shape(inner),
            "method_reference" => Arg::Reference(self.quietly(|s| s.only_method(inner))),
            _ => {
                let (ty, open) = self.standalone(node);
                if open { Arg::Open(ty) } else { Arg::Plain(ty) }
            }
        }
    }

    /// The type without a target, and whether a target could change it.
    fn standalone(&mut self, node: Node<'a>) -> (Type, bool) {
        let key = (node.id(), self.lambda_key);
        if let Some(known) = self.known_args.get(&key) {
            return known.clone();
        }
        let inner = without_brackets(node);
        let found = self.quietly(|s| match inner.kind() {
            "ternary_expression" | "switch_expression" => {
                s.depends = false;
                let ty = s.expr(inner, None);
                let open = s.depends || is_reference(&ty) || ty == Type::Unknown;
                (ty, open)
            }
            _ => {
                s.depends = false;
                let ty = s.expr(inner, None);
                let open = matches!(inner.kind(), "method_invocation" | "object_creation_expression") && s.depends;
                (ty, open)
            }
        });
        self.known_args.insert(key, found.clone());
        found
    }

    fn lambda_shape(&mut self, node: Node<'a>) -> Arg {
        let params = node.child_by_field_name("parameters");
        let (count, typed) = match params {
            Some(p) if p.kind() == "identifier" => (1, None),
            Some(p) if p.kind() == "inferred_parameters" => (children(p).len(), None),
            Some(p) => {
                let all: Vec<Node> = children(p).into_iter().filter(|c| c.kind().ends_with("_parameter")).collect();
                let types: Vec<Type> = all.iter().map(|p| self.quietly(|s| s.parameter_type(*p))).collect();
                let inferred = all.iter().any(|p| p.child_by_field_name("type").is_some_and(|t| text(t, self.code.src) == "var"));
                (all.len(), (!inferred).then_some(types))
            }
            None => (0, Some(Vec::new())),
        };
        let Some(body) = node.child_by_field_name("body") else { return Arg::Lambda { count, typed, void: true, value: true } };
        let (void, value) = if body.kind() == "block" {
            let mut returns = (false, false);
            find_returns(body, &mut returns);
            let ends = !crate::flow::leaves(body, self.code.src);
            (!returns.1, !returns.0 && (!ends || returns.1))
        } else {
            (is_statement(without_brackets(body)) && body.kind() != "parenthesized_expression", true)
        };
        Arg::Lambda { count, typed, void, value }
    }

    /// The type of the parameter that argument `i` goes to.
    fn formal(m: &Method, i: usize, phase: Phase) -> Option<Type> {
        if phase == Phase::Varargs { param_type(m, i) } else { m.params.get(i).map(|p| p.ty.clone()) }
    }

    fn arity_fits(m: &Method, count: usize, phase: Phase) -> bool {
        match phase {
            Phase::Varargs => m.flags & VARARGS != 0 && count + 1 >= m.params.len(),
            _ => m.params.len() == count,
        }
    }

    /// Whether a method can take the arguments. Learns nothing for later.
    fn applicable(&mut self, m: &Method, args: &[Arg], phase: Phase, given: &[Type]) -> bool {
        if !Self::arity_fits(m, args.len(), phase) {
            return false;
        }
        let before = self.unsolved.borrow().clone();
        let vars = self.start(m, given);
        let fine = args.iter().enumerate().all(|(i, a)| {
            let Some(p) = Self::formal(m, i, phase).map(|p| p.substitute(&vars)) else { return false };
            match a {
                Arg::Plain(t) => if phase == Phase::Strict { self.fits_strictly(t, &p) } else { self.fits(t, &p) },
                Arg::Open(t) => self.may_become(t, &p, phase),
                Arg::Lambda { count, typed, void, value } => {
                    if matches!(&p, Type::Var(v) if v.starts_with('?')) {
                        return true;
                    }
                    match self.function(&p) {
                        Ok(f) => {
                            let returns = f.ret != Type::Primitive("void");
                            f.params.len() == *count
                                && (if returns { *value } else { *void })
                                && typed.as_ref().is_none_or(|t| t.iter().zip(&f.params).all(|(t, p)| is_open(&p.ty) || self.same(t, &p.ty)))
                        }
                        Err(NoFunction::Unsure) => true,
                        Err(_) => false,
                    }
                }
                Arg::Reference(only) => matches!(&p, Type::Var(v) if v.starts_with('?')) || match self.function(&p) {
                    Ok(f) => only.is_none_or(|(count, varargs, void)| {
                        (varargs || f.params.len() == count) && (!void || f.ret == Type::Primitive("void"))
                    }),
                    Err(why) => why == NoFunction::Unsure,
                },
            }
        });
        *self.unsolved.borrow_mut() = before;
        fine
    }

    fn start(&mut self, m: &Method, given: &[Type]) -> HashMap<String, Type> {
        if !given.is_empty() && given.len() == m.type_params.len() {
            return m.type_params.iter().map(|p| p.name.clone()).zip(given.iter().cloned()).collect();
        }
        self.open_params(&m.type_params)
    }

    /// Whether a generic call could give what is needed, with a target.
    fn may_become(&self, ty: &Type, to: &Type, phase: Phase) -> bool {
        match (ty, to) {
            (Type::Unknown | Type::Null, _) | (_, Type::Unknown) => true,
            (_, Type::Var(v)) if v.starts_with('?') => true,
            (Type::Primitive(_), _) | (_, Type::Primitive(_)) => {
                // `int x = list.get(0)`, where T may still become Integer.
                if phase == Phase::Strict { self.fits_strictly(ty, to) } else { self.fits(ty, to) || *ty == Type::object() }
            }
            (_, Type::Class { name, .. }) => *ty == Type::object() || !self.is_complete(ty) || self.is_kind_of(ty, name) || matches!(ty, Type::Both(_)) || self.class(name).is_none(),
            (_, Type::Wildcard(Bound::Super(t) | Bound::Extends(t))) => self.may_become(ty, t, phase),
            _ => true,
        }
    }

    /// The best of several methods for some arguments.
    pub(super) fn choose(&mut self, all: &[Candidate], args: &[Arg], given: &[Type]) -> Choice {
        for phase in [Phase::Strict, Phase::Loose, Phase::Varargs] {
            let fitting: Vec<&Candidate> = all.iter().filter(|c| self.applicable(&c.m, args, phase, given)).collect();
            match fitting.as_slice() {
                [] => continue,
                [one] => return Choice::One((*one).clone(), phase == Phase::Varargs),
                _ => {}
            }
            let best: Vec<&Candidate> = fitting
                .iter()
                .filter(|a| fitting.iter().all(|b| std::ptr::eq(**a, *b) || self.more_specific(&a.m, &b.m, args, phase)))
                .copied()
                .collect();
            let varargs = phase == Phase::Varargs;
            let guess = args.iter().any(Arg::is_unknown);
            return match best.as_slice() {
                [one] if !guess => Choice::One((*one).clone(), varargs),
                [] | [_] if guess => Choice::Unsure(fitting.into_iter().cloned().collect()),
                [] => {
                    // Lambdas without types need more than is done here.
                    let loose = args.iter().any(|a| matches!(a, Arg::Lambda { typed: None, count: 1.., .. } | Arg::Reference(_) | Arg::Open(_)));
                    if loose || fitting.iter().any(|c| c.raw) {
                        return Choice::Unsure(fitting.into_iter().cloned().collect());
                    }
                    let top: Vec<&&Candidate> = fitting.iter().filter(|a| !fitting.iter().any(|b| !std::ptr::eq(**a, *b) && self.more_specific(&b.m, &a.m, args, phase) && !self.more_specific(&a.m, &b.m, args, phase))).collect();
                    match top.as_slice() {
                        [a, b, ..] => Choice::Ambiguous((**a).clone(), (**b).clone()),
                        _ => Choice::Unsure(fitting.into_iter().cloned().collect()),
                    }
                }
                // All the same, for example from two interfaces.
                [first, rest @ ..] => {
                    let concrete = best.iter().find(|c| c.m.flags & ABSTRACT == 0);
                    let exact = rest.iter().fold(*first, |a, b| if self.is_sub(&b.m.ret, &a.m.ret) && !self.is_sub(&a.m.ret, &b.m.ret) { b } else { a });
                    Choice::One((*concrete.unwrap_or(&exact)).clone(), varargs)
                }
            };
        }
        Choice::Nothing
    }

    fn more_specific(&mut self, a: &Method, b: &Method, args: &[Arg], phase: Phase) -> bool {
        let before = self.unsolved.borrow().clone();
        let kept = self.free_params.len();
        self.free_params.extend(a.type_params.iter().cloned());
        let vars = self.open_params(&b.type_params);
        let count = if phase == Phase::Varargs { args.len().max(a.params.len()).max(b.params.len()) } else { args.len() };
        let fine = (0..count).all(|i| {
            let (Some(x), Some(y)) = (Self::formal(a, i, phase), Self::formal(b, i, phase)) else { return true };
            let y = y.substitute(&vars);
            let strict = match (&x, &y) {
                (Type::Primitive(_), Type::Primitive(_)) => self.fits_strictly(&x, &y),
                (Type::Primitive(_), _) | (_, Type::Primitive(_)) => match args.get(i) {
                    // `f(int)` is closer than `f(Integer)` for an int.
                    Some(Arg::Plain(t) | Arg::Open(t)) => matches!(x, Type::Primitive(_)) == matches!(t, Type::Primitive(_)),
                    _ => false,
                },
                _ => self.is_sub(&x, &y),
            };
            strict || args.get(i).is_some_and(|arg| arg.is_function() && self.closer_function(&x, &y, arg))
        });
        self.free_params.truncate(kept);
        *self.unsolved.borrow_mut() = before;
        fine
    }

    /// For a lambda, `Supplier<T>` is closer than `Runnable`, and
    /// `ToIntFunction` closer than `Function` if it gives an int.
    fn closer_function(&mut self, a: &Type, b: &Type, arg: &Arg) -> bool {
        let (Ok(f), Ok(g)) = (self.function(a), self.function(b)) else { return false };
        if f.params.len() != g.params.len() || matches!(arg, Arg::Lambda { typed: None, count: 1.., .. }) {
            return false;
        }
        match (&f.ret, &g.ret) {
            (_, Type::Primitive("void")) => true,
            (Type::Primitive("void"), _) => false,
            (Type::Primitive(_), Type::Primitive(_)) => self.fits_strictly(&f.ret, &g.ret),
            (Type::Primitive(_), _) | (_, Type::Primitive(_)) => false,
            (x, y) => self.is_sub(x, y),
        }
    }

    /// Works out the type arguments, looks at all arguments once more with
    /// what they are for, and gives back what the call gives.
    pub(super) fn complete(&mut self, call: Node<'a>, chosen: &Candidate, varargs: bool, nodes: &[Node<'a>], args: &[Arg], given: &[Type], want: Option<&Type>) -> (Type, Vec<Type>) {
        let m = &chosen.m;
        let phase = if varargs { Phase::Varargs } else { Phase::Loose };
        let first = self.unsolved.borrow().len();
        let vars = self.start(m, given);
        let params: Vec<Type> = (0..args.len()).map(|i| Self::formal(m, i, phase).map_or(Type::Unknown, |p| p.substitute(&vars))).collect();
        let mut unchecked = false;
        for (a, p) in args.iter().zip(&params) {
            if let Arg::Plain(t) = a {
                unchecked |= self.is_raw(t) && matches!(p, Type::Class { args, .. } if !args.is_empty());
                let t = self.capture(t);
                self.fits(&t, p);
            }
            if let (Arg::Lambda { typed: Some(types), .. }, Ok(f)) = (a, self.function(p)) {
                types.iter().zip(&f.params).for_each(|(t, p)| {
                    self.same(&p.ty, t);
                });
            }
        }
        let generic = !vars.is_empty() && given.is_empty();
        let ret = m.ret.substitute(&vars);
        // What it is for decides before the calls inside of it do.
        if let Some(want) = want.filter(|w| generic && is_reference(w) && is_open(&ret)) {
            let before = self.unsolved.borrow().clone();
            let plain = matches!(&ret, Type::Var(_));
            if !self.fits(&ret, want) || plain && self.solution(ret_var(&ret)).is_none() {
                *self.unsolved.borrow_mut() = before;
            }
        }
        for ((n, a), p) in nodes.iter().zip(args).zip(&params) {
            if let Arg::Open(t) = a {
                let hole = self.so_far(p);
                // Once is enough if nothing depends on it.
                let ty = if self.quiet == 0 || generic { self.expr(*n, Some(&hole)) } else { t.clone() };
                self.fits(&self.released(&ty), p);
                let ty = self.capture(&ty);
                self.check_argument(*n, &ty, p);
            }
        }
        if generic {
            self.functions(nodes, args, &params);
        }
        let closed: Vec<Type> = params.iter().map(|p| self.closed(p)).collect();
        if self.quiet == 0 {
            for ((n, a), p) in nodes.iter().zip(args).zip(&closed) {
                match a {
                    Arg::Lambda { .. } | Arg::Reference(_) => {
                        self.expr_to(*n, p, "the method");
                    }
                    Arg::Plain(_) => {
                        self.expr(*n, None);
                    }
                    Arg::Open(_) => {}
                }
            }
        }
        // Whether it would be another type somewhere else.
        let depends = generic && is_open(&ret);
        let throws = m
            .throws
            .iter()
            .map(|t| t.substitute(&vars))
            .map(|t| match &t {
                // Nothing said that it throws something.
                Type::Var(v) if v.starts_with('?') => self.solution(v).filter(|t| *t != Type::object()).unwrap_or_else(|| Type::class("java/lang/RuntimeException")),
                _ => self.closed(&t),
            })
            .collect();
        let ret = if unchecked && generic { self.erased(&self.closed(&ret)) } else { self.closed(&ret) };
        if generic && self.quiet == 0 {
            self.check_bounds(call, m, &vars);
        }
        self.unsolved.borrow_mut().truncate(first);
        self.depends = depends;
        (ret, throws)
    }

    /// Lambdas and method references say what they give once it is known
    /// what they get.
    fn functions(&mut self, nodes: &[Node<'a>], args: &[Arg], params: &[Type]) {
        let mut left: Vec<usize> = (0..args.len()).filter(|i| args[*i].is_function()).collect();
        while !left.is_empty() {
            let ready = |s: &Self, i: usize| -> bool {
                let Ok(f) = s.function(&params[i]) else { return true };
                let typed = matches!(&args[i], Arg::Lambda { typed: Some(_), .. });
                typed || f.params.iter().all(|p| !is_open(&p.ty) || !super::types::has_unknown(&s.so_far(&p.ty)))
            };
            let next = left.iter().position(|i| ready(self, *i)).or_else(|| left.iter().position(|i| matches!(args[*i], Arg::Reference(_)))).unwrap_or(0);
            let i = left.remove(next);
            let Ok(f) = self.function(&params[i]) else { continue };
            let gets: Vec<Type> = f.params.iter().map(|p| if left.is_empty() || ready(self, i) { self.closed_or_hole(&p.ty) } else { self.so_far(&p.ty) }).collect();
            let node = without_brackets(nodes[i]);
            match &args[i] {
                Arg::Lambda { typed, .. } => {
                    if !is_open(&f.ret) {
                        continue;
                    }
                    let gets = typed.clone().unwrap_or(gets);
                    let hole = self.so_far(&f.ret);
                    for ty in self.lambda_gives(node, &gets, &hole) {
                        self.fits(&self.released(&ty), &f.ret);
                    }
                }
                _ => {
                    self.exact_reference(node, &f);
                    let gets: Vec<Type> = f.params.iter().map(|p| self.so_far(&p.ty)).collect();
                    if let Reference::Found { ret, throws, .. } = self.reference(node, &gets, Some(&self.so_far(&f.ret))) {
                        if f.ret != Type::Primitive("void") {
                            self.fits(&self.released(&ret), &f.ret);
                        }
                        for t in throws {
                            f.throws.iter().filter(|o| is_open(o)).for_each(|o| {
                                self.is_sub(&t, o);
                            });
                        }
                    }
                }
            }
        }
    }

    fn closed_or_hole(&self, ty: &Type) -> Type {
        super::types::map(ty, &mut |t| match t {
            Type::Var(v) if v.starts_with('?') => Some(self.solution(v).unwrap_or_else(|| {
                let declared = self.upper_bounds(v);
                declared.first().filter(|d| !is_open(d)).cloned().unwrap_or(Type::Unknown)
            })),
            _ => None,
        })
    }

    /// What the body of a lambda gives, without reporting anything.
    fn lambda_gives(&mut self, node: Node<'a>, gets: &[Type], hole: &Type) -> Vec<Type> {
        let key = (node.id(), self.lambda_key, format!("{gets:?}{hole:?}"));
        if let Some(known) = self.known_lambdas.get(&key) {
            return known.clone();
        }
        let found = self.quietly(|s| s.lambda_body(node, gets, Some(hole), false));
        self.known_lambdas.insert(key, found.clone());
        found
    }

    /// Looks at a lambda as the value for `to`.
    pub(super) fn lambda(&mut self, node: Node<'a>, to: &Type) {
        let f = match self.function(to) {
            Ok(f) => f,
            Err(why) => {
                if why != NoFunction::Unsure {
                    self.no_function(node, to, why);
                }
                let count = match self.lambda_shape(node) {
                    Arg::Lambda { count, .. } => count,
                    _ => 0,
                };
                self.lambda_body(node, &vec![Type::Unknown; count], Some(&Type::Unknown), true);
                return;
            }
        };
        let Arg::Lambda { count, typed, .. } = self.lambda_shape(node) else { return };
        if count != f.params.len() {
            let at = node.child_by_field_name("parameters").unwrap_or(node);
            let wanted: Vec<String> = f.params.iter().map(|p| self.shown(&p.ty)).collect();
            let message = format!("This lambda needs {}, not {count}", super::count(f.params.len(), "parameter"));
            self.error(at, message, format!("`{}` calls it with `({})`.", self.shown(to), wanted.join(", ")));
            self.lambda_body(node, &vec![Type::Unknown; count], Some(&Type::Unknown), true);
            return;
        }
        if let Some(types) = &typed {
            let wrong = types.iter().zip(&f.params).position(|(t, p)| !self.same(t, &p.ty));
            if let Some(i) = wrong {
                let at = node.child_by_field_name("parameters").unwrap_or(node);
                let at = children(at).into_iter().filter(|c| c.kind().ends_with("_parameter")).nth(i).unwrap_or(at);
                let (given, wanted) = (self.shown(&types[i]), self.shown(&f.params[i].ty));
                self.error(at, format!("Needs {wanted}, but this is {given}"), format!("`{}` calls the lambda with a value of type `{wanted}`.", self.shown(to)));
            }
        }
        let gets = typed.unwrap_or_else(|| f.params.iter().map(|p| p.ty.clone()).collect());
        let frame = self.caught.len();
        self.caught.push(Vec::new());
        self.lambda_body(node, &gets, Some(&f.ret), true);
        let thrown = self.caught.pop().unwrap_or_default();
        debug_assert_eq!(frame, self.caught.len());
        self.leave_unhandled(thrown, &f.throws, None);
    }

    /// Returns what the body gives. With `report`, it has to fit `ret`.
    fn lambda_body(&mut self, node: Node<'a>, gets: &[Type], ret: Option<&Type>, report: bool) -> Vec<Type> {
        let key = self.lambda_key;
        self.lambda_key = super::mix(key, &(node.id(), format!("{gets:?}")));
        self.frames.push(Frame::Lambda);
        self.push_block();
        if let Some(params) = node.child_by_field_name("parameters") {
            let names: Vec<Node> = match params.kind() {
                "identifier" => vec![params],
                "inferred_parameters" => children(params),
                _ => children(params).into_iter().filter_map(|p| {
                    p.child_by_field_name("name").or_else(|| children(p).into_iter().find(|c| c.kind() == "variable_declarator").and_then(|d| d.child_by_field_name("name")))
                }).collect(),
            };
            for (i, n) in names.into_iter().enumerate() {
                let ty = gets.get(i).cloned().unwrap_or(Type::Unknown);
                self.declare_parameter(n, ty);
            }
        }
        let mut out = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            let void = ret == Some(&Type::Primitive("void"));
            if body.kind() == "block" {
                let yields = std::mem::take(&mut self.yields);
                self.returns.push(Returns { wanted: ret.cloned(), values: Vec::new(), what: "the lambda", report });
                self.block(body);
                out = self.returns.pop().map(|r| r.values).unwrap_or_default();
                self.yields = yields;
                if report && !void && ret.is_some_and(|r| *r != Type::Unknown) && !body.has_error() && crate::flow::surely_ends(body, self.code.src) {
                    let end = body.end_byte() - 1;
                    let wanted = self.shown(ret.unwrap_or(&Type::Unknown));
                    self.report(Rule::Flow, end..end + 1, Severity::Error, "A return is missing".into(), format!("This lambda has to give a value of type `{wanted}`, but there is a way through it without `return`."));
                }
            } else if void {
                let ty = self.expr(body, None);
                if report && !is_statement(body) && !body.has_error() {
                    self.error(body, "This lambda should do something".into(), format!("Nobody takes the value of type `{}` that it gives, so there has to be a call or an assignment.", self.shown(&ty)));
                }
                out.push(ty);
            } else if report {
                match ret {
                    Some(ret) => self.expr_to(body, ret, "the lambda"),
                    None => {
                        self.expr(body, None);
                    }
                }
            } else {
                out.push(self.expr(body, ret));
            }
        }
        self.pop_block();
        self.frames.pop();
        self.lambda_key = key;
        out
    }

    fn no_function(&mut self, node: Node<'a>, to: &Type, why: NoFunction) {
        let shown = self.shown(to);
        let what = if node.kind() == "lambda_expression" { "A lambda" } else { "A method reference" };
        let details = match why {
            NoFunction::Several(n) => format!("`{shown}` has {n} methods without code, so it is not clear which one this should be."),
            NoFunction::None => format!("`{shown}` has no method without code that this could be."),
            _ => format!("{what} can only be used for an interface with exactly one method without code. `{shown}` is not one."),
        };
        self.error(node, format!("{what} can't be {shown}"), details);
    }

    /// The qualifier, the type arguments and the name of `A::<T>b`.
    fn reference_parts(&self, node: Node<'a>) -> Option<(Node<'a>, String)> {
        let first = node.child(0)?;
        let last = node.child(node.child_count() as u32 - 1)?;
        Some((first, text(last, self.code.src).to_owned()))
    }

    fn only_method(&mut self, node: Node<'a>) -> Option<(usize, bool, bool)> {
        let (first, name) = self.reference_parts(node)?;
        let (of, is_type) = self.qualifier(first)?;
        if name == "new" || !self.is_complete(&of) {
            return None;
        }
        let all = self.methods(&of, &name);
        let [one] = all.as_slice() else { return None };
        let on_value = is_type && one.m.flags & STATIC == 0;
        Some((one.m.params.len() + usize::from(on_value), one.m.flags & VARARGS != 0, one.m.ret == Type::Primitive("void")))
    }

    /// With only one method of that name, it says something about what it
    /// gets before that is known.
    fn exact_reference(&mut self, node: Node<'a>, f: &Method) {
        let Some((first, name)) = self.reference_parts(node) else { return };
        let Some((of, is_type)) = self.quietly(|s| s.qualifier(first)) else { return };
        let all = self.methods(&of, if name == "new" { "<init>" } else { &name });
        let [one] = all.as_slice() else {
            // At least the first one is known for `Person::getName`.
            let count = f.params.len();
            let bound = is_type && count > 0 && name != "new" && !all.is_empty() && all.iter().all(|c| c.m.flags & STATIC == 0);
            if bound && !self.is_raw(&of) {
                self.is_sub(&f.params[0].ty, &of);
            }
            return;
        };
        let m = &one.m;
        if m.flags & VARARGS != 0 || !m.type_params.is_empty() {
            return;
        }
        let receiver = is_type && m.flags & STATIC == 0 && name != "new";
        if receiver {
            if let Some(p) = f.params.first().filter(|_| !self.is_raw(&of)) {
                self.is_sub(&p.ty, &of);
            }
        }
        for (p, q) in f.params.iter().skip(usize::from(receiver)).zip(&m.params) {
            self.fits(&p.ty, &q.ty);
        }
    }

    /// What is in front of `::`, and whether that is a type.
    fn qualifier(&mut self, node: Node<'a>) -> Option<(Type, bool)> {
        match node.kind() {
            "super" => Some((self.super_type()?, false)),
            "identifier" | "field_access" | "scoped_type_identifier" | "type_identifier" => match self.meaning(node) {
                Meaning::Value(t) => Some((t, false)),
                Meaning::Class(t) => Some((t, true)),
                Meaning::Package(_) => None,
            },
            "generic_type" | "array_type" | "integral_type" | "floating_point_type" | "boolean_type" | "annotated_type" => Some((self.ty(node), true)),
            _ => Some((self.expr(node, None), false)),
        }
    }

    /// What a method reference runs when it gets these values.
    pub(super) fn reference(&mut self, node: Node<'a>, gets: &[Type], want: Option<&Type>) -> Reference {
        let Some((first, name)) = self.reference_parts(node) else { return Reference::Unsure };
        let Some((of, is_type)) = self.qualifier(first) else { return Reference::Unsure };
        if of == Type::Unknown || name.is_empty() {
            return Reference::Unsure;
        }
        let args: Vec<Arg> = gets.iter().map(|t| Arg::Plain(t.clone())).collect();
        if name == "new" {
            return self.constructor_reference(&of, &args, want);
        }
        if let (Type::Array(_), "clone") = (&of, name.as_str()) {
            return Reference::Found { ret: of, throws: Vec::new(), method: None };
        }
        if !self.is_complete(&of) {
            return Reference::Unsure;
        }
        let all = self.methods(&of, &name);
        if all.is_empty() {
            return Reference::Missing(format!("`{}` has no method called `{name}`.", self.shown(&of)));
        }
        let mut found = Vec::new();
        let mut unsure = false;
        match self.choose(&all, &args, &[]) {
            Choice::One(c, varargs) => found.push((c, varargs, args.clone())),
            Choice::Unsure(_) | Choice::Ambiguous(..) => unsure = true,
            Choice::Nothing => {}
        }
        if let (true, Some(receiver)) = (is_type, gets.first()) {
            if *receiver == Type::Unknown || is_reference(receiver) && self.fits(receiver, &self.erased(&of)) {
                let Type::Class { name: class, .. } = &of else { return Reference::Unsure };
                // `List::size` takes the arguments of the value.
                let seen = if self.is_raw(&of) { self.as_super(receiver, class).unwrap_or_else(|| of.clone()) } else { of.clone() };
                let seen = self.capture(&seen);
                let members = self.methods(&seen, &name);
                match self.choose(&members, &args[1..], &[]) {
                    Choice::One(c, varargs) => found.push((c, varargs, args[1..].to_vec())),
                    Choice::Unsure(_) | Choice::Ambiguous(..) => unsure = true,
                    Choice::Nothing => {}
                }
                if found.len() == 2 {
                    // One takes the value itself, the other is called on it.
                    let first_static = found[0].0.m.flags & STATIC != 0;
                    let second_static = found[1].0.m.flags & STATIC != 0;
                    match (first_static, second_static) {
                        (true, true) => drop(found.pop()),
                        (false, false) => drop(found.remove(0)),
                        (false, true) => return Reference::Unsure,
                        (true, false) => {
                            return Reference::Missing(format!("Both `{name}` with the value as its argument and `{name}` of the value itself fit."));
                        }
                    }
                }
            }
        }
        let Some((c, varargs, args)) = found.pop() else {
            if unsure || args.iter().any(Arg::is_unknown) {
                return Reference::Unsure;
            }
            let shown: Vec<String> = gets.iter().map(|t| self.shown(t)).collect();
            return Reference::Missing(format!("No method `{name}` of `{}` can be called with `({})`.", self.shown(&of), shown.join(", ")));
        };
        if is_type && c.m.flags & STATIC == 0 && args.len() == gets.len() {
            return Reference::Missing(format!("`{name}` belongs to an object, but `{}` is a class.", self.shown(&of)));
        }
        let (ret, throws) = self.run(&c, varargs, &args, want);
        let ret = self.special_result(&c.m, &of, ret);
        Reference::Found { ret, throws, method: Some(c) }
    }

    fn constructor_reference(&mut self, of: &Type, args: &[Arg], want: Option<&Type>) -> Reference {
        if matches!(of, Type::Array(_)) {
            return Reference::Found { ret: of.clone(), throws: Vec::new(), method: None };
        }
        if !self.is_complete(of) {
            return Reference::Unsure;
        }
        let diamond = self.is_raw(of);
        let all = self.constructors(of, diamond);
        match self.choose(&all, args, &[]) {
            Choice::One(c, varargs) => {
                let (ret, throws) = self.run(&c, varargs, args, want);
                Reference::Found { ret: if diamond { ret } else { of.clone() }, throws, method: Some(c) }
            }
            Choice::Nothing if !args.iter().any(Arg::is_unknown) => Reference::Missing(format!("No constructor of `{}` takes these values.", self.shown(of))),
            _ => Reference::Unsure,
        }
    }

    /// The result of a call with values that are not in the code.
    fn run(&mut self, c: &Candidate, varargs: bool, args: &[Arg], want: Option<&Type>) -> (Type, Vec<Type>) {
        let phase = if varargs { Phase::Varargs } else { Phase::Loose };
        let first = self.unsolved.borrow().len();
        let vars = self.start(&c.m, &[]);
        for (i, a) in args.iter().enumerate() {
            if let (Arg::Plain(t), Some(p)) = (a, Self::formal(&c.m, i, phase)) {
                let t = self.capture(t);
                self.fits(&t, &p.substitute(&vars));
            }
        }
        let ret = c.m.ret.substitute(&vars);
        if let Some(want) = want.filter(|w| is_reference(w) && is_open(&ret)) {
            let before = self.unsolved.borrow().clone();
            if !self.fits(&ret, want) {
                *self.unsolved.borrow_mut() = before;
            }
        }
        let ret = self.closed(&ret);
        let throws = c.m.throws.iter().map(|t| self.closed(&t.substitute(&vars))).collect();
        self.unsolved.borrow_mut().truncate(first);
        (ret, throws)
    }

    /// Looks at a method reference as the value for `to`.
    pub(super) fn reference_to(&mut self, node: Node<'a>, to: &Type) {
        let f = match self.function(to) {
            Ok(f) => f,
            Err(NoFunction::Unsure) => {
                self.qualifier_of(node);
                return;
            }
            Err(why) => return self.no_function(node, to, why),
        };
        let gets: Vec<Type> = f.params.iter().map(|p| p.ty.clone()).collect();
        match self.reference(node, &gets, Some(&f.ret)) {
            Reference::Missing(why) => {
                let at = node.child(node.child_count() as u32 - 1).unwrap_or(node);
                let shown: Vec<String> = gets.iter().map(|t| self.shown(t)).collect();
                let name = text(at, self.code.src).to_owned();
                self.error(at, format!("'{name}' does not fit here"), format!("{why}\n\n`{}` calls it with `({})`.", self.shown(to), shown.join(", ")));
            }
            Reference::Found { ret, throws, method } => {
                let wanted = f.ret.clone();
                let ret = self.capture(&ret);
                if wanted != Type::Primitive("void") && !self.fits(&ret, &wanted) {
                    let (given, wanted) = (self.shown(&ret), self.shown(&wanted));
                    self.error(node, format!("Needs {wanted}, but this gives {given}"), format!("`{}` needs a method that gives `{wanted}`. This one gives `{given}`.", self.shown(to)));
                }
                if let Some(c) = method {
                    self.targets.insert(node.id(), (c.owner.clone(), c.m.clone()));
                }
                let thrown = throws.into_iter().map(|t| super::Thrown { ty: t, at: node.byte_range(), node, is_call: true }).collect();
                self.leave_unhandled(thrown, &f.throws, None);
            }
            Reference::Unsure => {}
        }
    }

    fn qualifier_of(&mut self, node: Node<'a>) {
        if let Some((first, _)) = self.reference_parts(node) {
            self.qualifier(first);
        }
    }

    /// The constructors of a class. With `<>`, its type parameters are open
    /// like those of a method.
    pub(super) fn constructors(&mut self, ty: &Type, diamond: bool) -> Vec<Candidate> {
        if !diamond {
            return self.methods(ty, "<init>");
        }
        let Type::Class { name, .. } = ty else { return Vec::new() };
        let Some(class) = self.class(name) else { return Vec::new() };
        let vars: HashMap<String, Type> = class.type_params.iter().map(|p| (p.name.clone(), Type::Var(format!("~{}~", p.name)))).collect();
        let own = Type::Class { name: name.clone(), args: class.type_params.iter().map(|p| vars[&p.name].clone()).collect() };
        let mut all = self.methods(&own, "<init>");
        for c in &mut all {
            let mut params = class.type_params.clone();
            for p in &mut params {
                p.name = format!("~{}~", p.name);
                p.bound = p.bound.substitute(&vars);
                p.also = p.also.iter().map(|t| t.substitute(&vars)).collect();
            }
            params.append(&mut c.m.type_params);
            c.m.type_params = params;
            c.m.ret = own.clone();
        }
        all
    }

    /// Some methods give something that can't be written in Java.
    pub(super) fn special_result(&self, m: &Method, of: &Type, ret: Type) -> Type {
        if m.name == "getClass" && m.params.is_empty() {
            return Type::Class { name: "java/lang/Class".into(), args: vec![Type::Wildcard(Bound::Extends(Box::new(self.erased(of))))] };
        }
        ret
    }

    fn check_argument(&mut self, node: Node<'a>, ty: &Type, param: &Type) {
        if self.quiet > 0 || is_open(param) || self.fits(ty, param) {
            return;
        }
        self.mismatch(node, ty, param, "the method");
    }

    /// `<T extends Number> f(T t)` with a String.
    fn check_bounds(&mut self, call: Node<'a>, m: &Method, vars: &HashMap<String, Type>) {
        for p in &m.type_params {
            let Some(Type::Var(v)) = vars.get(&p.name) else { continue };
            let Some(found) = self.solution(v) else { continue };
            for b in std::iter::once(&p.bound).chain(&p.also) {
                let b = self.closed(&b.substitute(vars));
                if b == Type::object() || super::types::has_unknown(&found) || super::types::has_unknown(&b) || mentions(&b, &|t| matches!(t, Type::Var(v) if v.starts_with('#'))) || self.is_sub(&found, &b) {
                    continue;
                }
                let at = call.child_by_field_name("name").or(call.child_by_field_name("type")).unwrap_or(call);
                let (found, bound, name) = (self.shown(&found), self.shown(&b), p.name.trim_matches('~').to_owned());
                self.error(at, format!("{found} is not a {bound}"), format!("Here, `{name}` would be `{found}`, but it has to extend `{bound}`."));
                return;
            }
        }
    }

    /// Explains why no method takes the arguments.
    pub(super) fn no_fit(&mut self, call: Node<'a>, name: &str, all: &[Candidate], nodes: &[Node<'a>], args: &[Arg]) {
        // The arguments have a problem of their own, which matters more.
        let before = self.out.len();
        for (n, a) in nodes.iter().zip(args) {
            match a {
                Arg::Lambda { .. } if self.quiet == 0 => {
                    let Arg::Lambda { count, .. } = a else { continue };
                    self.lambda_body(without_brackets(*n), &vec![Type::Unknown; *count], Some(&Type::Unknown), true);
                }
                Arg::Reference(_) => {}
                _ => {
                    self.expr(*n, None);
                }
            }
        }
        if self.out.len() > before || call.has_error() {
            return;
        }
        let Some(list) = call.child_by_field_name("arguments") else { return };
        let shown = |s: &Self, m: &Method| {
            let params = Method { params: m.params.iter().map(|p| Param { name: p.name.clone(), ty: s.released(&p.ty) }).collect(), ..m.clone() };
            format!("{name}{}", params.params_text())
        };
        let count = |m: &Method| Self::arity_fits(m, args.len(), Phase::Loose) || Self::arity_fits(m, args.len(), Phase::Varargs);
        let fitting: Vec<&Candidate> = all.iter().filter(|c| count(&c.m)).collect();
        let range = match nodes {
            [] => list.byte_range(),
            [first, .., last] => first.start_byte()..last.end_byte(),
            [one] => one.byte_range(),
        };
        if fitting.is_empty() {
            let mut wanted: Vec<usize> = all.iter().map(|c| c.m.params.len()).collect();
            wanted.sort_unstable();
            wanted.dedup();
            let message = match wanted.as_slice() {
                [one] => format!("'{name}' needs {}, not {}", super::count(*one, "argument"), args.len()),
                _ => format!("'{name}' can't be called with {}", super::count(args.len(), "argument")),
            };
            let forms: String = all.iter().take(8).map(|c| format!("- `{}`\n", shown(self, &c.m))).collect();
            self.report(Rule::Types, range, Severity::Error, message, format!("It can be called like this:\n\n{forms}"));
            return;
        }
        if let [one] = fitting.as_slice() {
            let m = one.m.clone();
            let phase = if Self::arity_fits(&m, args.len(), Phase::Loose) { Phase::Loose } else { Phase::Varargs };
            let first = self.unsolved.borrow().len();
            let vars = self.start(&m, &[]);
            for (i, a) in args.iter().enumerate() {
                let Some(p) = Self::formal(&m, i, phase).map(|p| p.substitute(&vars)) else { continue };
                let known = self.unsolved.borrow().clone();
                match a {
                    Arg::Plain(t) | Arg::Open(t) => {
                        if self.fits(t, &p) || matches!(a, Arg::Open(_)) && self.may_become(t, &p, phase) {
                            continue;
                        }
                        *self.unsolved.borrow_mut() = known;
                        let p = self.so_far(&p);
                        let (given, wanted) = (self.shown(t), self.shown(&p));
                        let fixes = self.conversions(&p, t, nodes[i]);
                        let details = format!("The method is `{}`, but this argument is {}.", shown(self, &m), self.described(t));
                        self.error(nodes[i], format!("'{name}' needs {wanted} here, not {given}"), details).fixes.extend(fixes);
                        self.unsolved.borrow_mut().truncate(first);
                        return;
                    }
                    Arg::Lambda { .. } | Arg::Reference(_) => {
                        let p = self.so_far(&p);
                        let count = self.out.len();
                        let node = without_brackets(nodes[i]);
                        if node.kind() == "lambda_expression" { self.lambda(node, &p) } else { self.reference_to(node, &p) }
                        if self.out.len() > count {
                            self.unsolved.borrow_mut().truncate(first);
                            return;
                        }
                    }
                }
            }
            self.unsolved.borrow_mut().truncate(first);
        }
        let given: Vec<String> = args.iter().map(|a| match a {
            Arg::Plain(t) | Arg::Open(t) => self.shown(t),
            Arg::Lambda { .. } => "lambda".into(),
            Arg::Reference(_) => "method reference".into(),
        }).collect();
        let forms: String = fitting.iter().take(8).map(|c| format!("- `{}`\n", shown(self, &c.m))).collect();
        self.report(Rule::Types, range, Severity::Error, format!("'{name}' can't take ({})", given.join(", ")), format!("None of these fits:\n\n{forms}"));
    }

    /// Looks at the arguments without knowing what gets them.
    pub(super) fn only_arguments(&mut self, nodes: &[Node<'a>], args: &[Arg]) {
        for (n, a) in nodes.iter().zip(args) {
            match a {
                Arg::Lambda { count, .. } => {
                    self.lambda_body(without_brackets(*n), &vec![Type::Unknown; *count], Some(&Type::Unknown), true);
                }
                Arg::Reference(_) => self.qualifier_of(without_brackets(*n)),
                _ => {
                    self.expr(*n, None);
                }
            }
        }
    }

    /// Chooses a method and completes the call. None if there was no fit or
    /// nobody can say.
    pub(super) fn invoke(&mut self, call: Node<'a>, name: &str, all: &[Candidate], given: &[Type], want: Option<&Type>) -> (Type, Option<Candidate>) {
        let (nodes, args) = self.arguments(call);
        let usable: Vec<Candidate> = all.iter().filter(|c| self.accessible(&c.owner.name, c.m.flags)).cloned().collect();
        let list = if usable.is_empty() { all } else { &usable };
        match self.choose(list, &args, given) {
            Choice::One(c, varargs) => {
                let (ret, throws) = self.complete(call, &c, varargs, &nodes, &args, given, want);
                if self.quiet == 0 {
                    self.targets.insert(call.id(), (c.owner.clone(), c.m.clone()));
                }
                let depends = self.depends;
                self.throws(call, throws);
                self.depends = depends;
                (ret, Some(c))
            }
            Choice::Unsure(some) => {
                self.only_arguments(&nodes, &args);
                self.depends = false;
                let first = &some[0].m.ret;
                let same = some.iter().all(|c| c.m.ret == *first) && !mentions(first, &|t| matches!(t, Type::Var(v) if v.starts_with('~')));
                (if same { first.clone() } else { Type::Unknown }, None)
            }
            Choice::Ambiguous(a, b) => {
                self.only_arguments(&nodes, &args);
                let at = call.child_by_field_name("name").or(call.child_by_field_name("type")).unwrap_or(call);
                let form = |c: &Candidate| format!("- `{name}{}` in `{}`\n", c.m.params_text(), simple(&c.owner.name));
                self.error(at, format!("It is not clear which '{name}' is meant"), format!("Both fit equally well:\n\n{}{}\nA cast of an argument makes it clear.", form(&a), form(&b)));
                self.depends = false;
                (if a.m.ret == b.m.ret { a.m.ret } else { Type::Unknown }, None)
            }
            Choice::Nothing => {
                self.no_fit(call, name, list, &nodes, &args);
                self.depends = false;
                (Type::Unknown, None)
            }
        }
    }

    /// Ways to turn a value into another type.
    pub(super) fn conversions(&self, to: &Type, from: &Type, value: Node) -> Vec<Fix> {
        let src = text(value, self.code.src);
        let simple = ["identifier", "method_invocation", "field_access", "parenthesized_expression", "array_access"].contains(&value.kind()) || value.kind().ends_with("literal");
        let wrapped = if simple { src.to_owned() } else { format!("({src})") };
        let fix = |title: String, text: String| Fix { title, range: value.byte_range(), text };
        let is = |ty: &Type, name: &str| matches!(ty, Type::Class { name: n, .. } if n == name);
        match (to, self.unboxed(from)) {
            (Type::Primitive(t), from) if super::types::is_numeric(to) && super::types::is_numeric(&from) => vec![fix(format!("Cast to {t}"), format!("({t}) {wrapped}"))],
            (to, _) if is(to, "java/lang/String") && *from != Type::Primitive("void") => vec![fix("Convert with String.valueOf()".into(), format!("String.valueOf({src})"))],
            (Type::Primitive(t), _) if is(from, "java/lang/String") => {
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
            (Type::Class { .. }, _) if is_reference(from) && self.is_sub(to, from) && self.class(match to { Type::Class { name, .. } => name, _ => "" }).is_some() => {
                let to = self.shown(to);
                vec![fix(format!("Cast to {to}"), format!("({to}) {wrapped}"))]
            }
            _ => Vec::new(),
        }
    }
}

fn simple(name: &str) -> &str {
    crate::types::simple_name(name)
}

fn ret_var(ty: &Type) -> &str {
    if let Type::Var(v) = ty { v } else { "" }
}

/// Whether there are returns without (0) and with (1) a value.
fn find_returns(node: Node, found: &mut (bool, bool)) {
    match node.kind() {
        "return_statement" => {
            if children(node).iter().any(|c| !c.kind().ends_with("comment")) { found.1 = true } else { found.0 = true }
        }
        "lambda_expression" | "class_body" | "class_declaration" => {}
        _ => children(node).into_iter().for_each(|c| find_returns(c, found)),
    }
}

/// Whether an expression can be a statement.
pub(super) fn is_statement(node: Node) -> bool {
    matches!(node.kind(), "method_invocation" | "object_creation_expression" | "assignment_expression" | "update_expression" | "switch_expression")
}

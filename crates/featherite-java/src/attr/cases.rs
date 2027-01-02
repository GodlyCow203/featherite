//! The cases of a switch: whether they fit, and whether they are all there.

use tree_sitter::Node;

use super::{constant::Constant, types::is_integral, Attr};
use crate::{
    checks::{Fix, Rule, Severity},
    classfile::{ABSTRACT, ENUM, INTERFACE},
    source::{children, text},
    types::{simple_name, Type},
};

/// What a pattern takes.
#[derive(Clone, Debug)]
enum Pattern {
    Any(Type),
    Record(Type, Vec<Pattern>),
}

#[derive(Default)]
pub(super) struct Cases {
    default: bool,
    null: bool,
    patterns: bool,
    /// Every value fits one of them.
    everything: bool,
    constants: Vec<Constant>,
    names: Vec<String>,
    /// Types that are taken without a condition.
    types: Vec<Type>,
    /// Everything that is taken without a condition.
    rows: Vec<Pattern>,
    /// Something could not be worked out.
    pub unsure: bool,
}

impl<'a> Attr<'_, 'a> {
    /// Looks at one `case`. Returns the variables of its patterns.
    pub(super) fn label(&mut self, node: Node<'a>, of: &Type, cases: &mut Cases) -> Vec<usize> {
        let src = self.code.src;
        let mut found = Vec::new();
        let plain = self.unboxed(of);
        let enumeration = match of {
            Type::Class { name, .. } => self.class(name).filter(|c| c.flags & ENUM != 0),
            _ => None,
        };
        if node.children(&mut node.walk()).any(|c| c.kind() == "default") {
            self.only_once(node, cases);
        }
        let all: Vec<Node> = children(node).into_iter().filter(|c| !c.kind().ends_with("comment")).collect();
        let guard = all.iter().find(|c| c.kind() == "guard").copied();
        for c in all {
            match c.kind() {
                "guard" => {}
                "pattern" | "type_pattern" | "record_pattern" => {
                    cases.patterns = true;
                    self.pattern(c, of, &mut found);
                    let fixed = guard.and_then(|g| children(g).into_iter().find(|e| !e.kind().ends_with("comment"))).map(|e| self.constant(e));
                    let always = guard.is_none() || fixed == Some(Some(Constant::Bool(true)));
                    let Some(pattern) = self.takes(c, of) else {
                        cases.unsure = true;
                        continue;
                    };
                    if cases.rows.iter().any(|r| self.within(&pattern, r)) {
                        self.dominated(c);
                    } else if always && self.within(&Pattern::Any(of.clone()), &pattern) && *of != Type::Unknown {
                        if cases.default || cases.everything {
                            self.error(c, "This fits everything, and so does 'default'".into(), "There can only be one of them.".into());
                        }
                        cases.everything = true;
                    }
                    if always {
                        if let Pattern::Any(t) = &pattern {
                            cases.types.push(t.clone());
                        }
                        cases.rows.push(pattern);
                    }
                }
                "null_literal" => {
                    if cases.null {
                        self.twice(c, "null");
                    }
                    if matches!(of, Type::Primitive(_)) {
                        let shown = self.shown(of);
                        self.error(c, format!("{shown} is never null"), "Simple values always have a value.".into());
                    }
                    cases.null = true;
                }
                "identifier" if enumeration.is_some() => {
                    let word = text(c, src).to_owned();
                    let Some(class) = &enumeration else { continue };
                    if !class.fields.iter().any(|f| f.name == word && f.flags & ENUM != 0) {
                        let simple = simple_name(&class.name).to_owned();
                        let alike = crate::checks::similar(&word, class.fields.iter().filter(|f| f.flags & ENUM != 0).map(|f| f.name.as_str()));
                        self.error(c, format!("There is no '{word}' in {simple}"), format!("A `case` has to name one of the constants of `{simple}`."));
                        for n in alike {
                            self.fix(Fix { title: format!("Change to {n}"), range: c.byte_range(), text: n });
                        }
                    } else if cases.names.contains(&word) {
                        self.twice(c, &word);
                    }
                    cases.names.push(word);
                }
                _ => {
                    let ty = self.expr(c, None);
                    if ty == Type::Unknown || *of == Type::Unknown {
                        cases.unsure = true;
                        continue;
                    }
                    let constant = self.constant(c);
                    let as_enum = matches!(&ty, Type::Class { name, .. } if self.class(name).is_some_and(|k| k.flags & ENUM != 0));
                    if as_enum {
                        let word = text(c, src).rsplit('.').next().unwrap_or_default().to_owned();
                        if !self.castable(&ty, of) {
                            self.mismatch(c, &ty, of, "the switch");
                        }
                        cases.names.push(word);
                        continue;
                    }
                    let small = matches!((&constant, &plain), (Some(Constant::Int(..)), Type::Primitive("byte" | "short" | "char" | "int")));
                    let fits = self.fits(&ty, of) || self.fits(&ty, &plain) || small;
                    if !fits {
                        self.mismatch(c, &ty, of, "the switch");
                    } else if let Some(value) = constant {
                        if cases.constants.contains(&value) {
                            self.twice(c, text(c, src));
                        } else if cases.types.iter().any(|t| self.is_sub(&crate::infer::boxed(&ty), t)) {
                            self.dominated(c);
                        }
                        cases.constants.push(value);
                    } else if self.surely_no_constant(c) {
                        self.error(c, "A case needs a fixed value".into(), "Java compares it when it compiles, so it has to be known then: a number, a text, or a `static final` field with such a value.".into());
                    }
                }
            }
        }
        if let Some(g) = guard.and_then(|g| children(g).into_iter().find(|c| !c.kind().ends_with("comment"))) {
            self.push_block();
            self.bring_in(found.clone());
            self.condition(g);
            self.pop_block();
            found.extend(std::mem::take(&mut self.when_true));
        }
        found
    }

    fn only_once(&mut self, node: Node<'a>, cases: &mut Cases) {
        if cases.default {
            self.twice(node, "default");
        } else if cases.everything {
            self.error(node, "A case above fits everything already".into(), "So `default` could never run.".into());
        }
        cases.default = true;
    }

    fn twice(&mut self, node: Node<'a>, word: &str) {
        let word = word.to_owned();
        self.error(node, format!("'{word}' is there twice"), "Only the first of them could ever run.".into());
    }

    fn dominated(&mut self, node: Node<'a>) {
        self.error(node, "A case above takes this already".into(), "The cases are tried from top to bottom, and one above fits everything that this one fits. Put the more exact one first.".into());
    }

    /// Variables and calls can't be constants. Fields of other files might.
    fn surely_no_constant(&self, node: Node<'a>) -> bool {
        match node.kind() {
            "method_invocation" | "object_creation_expression" | "assignment_expression" | "update_expression" => true,
            "identifier" => {
                let word = text(node, self.code.src);
                self.frames.iter().rev().any(|f| matches!(f, super::Frame::Block { vars, .. } if vars.iter().any(|v| self.vars[*v].name == word && (!self.vars[*v].is_final || !self.vars[*v].has_value))))
            }
            "parenthesized_expression" | "binary_expression" | "unary_expression" => children(node).into_iter().any(|c| self.surely_no_constant(c)),
            _ => false,
        }
    }

    /// What a pattern takes, where the value is an `of`. None if that could
    /// not be worked out.
    fn takes(&mut self, node: Node<'a>, of: &Type) -> Option<Pattern> {
        let plain = |n: Node<'a>| -> Vec<Node<'a>> { children(n).into_iter().filter(|c| c.kind() != "modifiers" && !c.kind().ends_with("annotation") && !c.kind().ends_with("comment")).collect() };
        match node.kind() {
            "pattern" => self.takes(*plain(node).first()?, of),
            "type_pattern" | "record_pattern_component" => {
                let ty = *plain(node).first()?;
                if ty.kind() == "underscore_pattern" || text(ty, self.code.src) == "var" {
                    return Some(Pattern::Any(of.clone()));
                }
                let ty = self.quietly(|s| s.ty(ty));
                (ty != Type::Unknown).then_some(Pattern::Any(ty))
            }
            "record_pattern" => {
                let parts = plain(node);
                let ty = self.quietly(|s| s.ty(parts[0]));
                let fields = self.parts_of(&ty)?;
                let given: Vec<Node> = parts.iter().filter(|p| p.kind() == "record_pattern_body").flat_map(|b| plain(*b)).collect();
                if given.len() != fields.len() {
                    return None;
                }
                let inside: Option<Vec<Pattern>> = given.into_iter().zip(&fields).map(|(p, t)| self.takes(p, t)).collect();
                Some(Pattern::Record(ty, inside?))
            }
            _ => None,
        }
    }

    /// The types inside of a record.
    fn parts_of(&self, ty: &Type) -> Option<Vec<Type>> {
        let Type::Class { name, .. } = ty else { return None };
        let class = self.class(name)?;
        if !self.is_kind_of(ty, "java/lang/Record") {
            return None;
        }
        let fields = class.fields.iter().filter(|f| f.flags & crate::classfile::STATIC == 0);
        Some(fields.map(|f| self.field(ty, &f.name).map_or(Type::Unknown, |f| f.1.ty)).collect())
    }

    /// Whether `by` takes everything that `p` takes.
    fn within(&self, p: &Pattern, by: &Pattern) -> bool {
        match (p, by) {
            (Pattern::Any(a) | Pattern::Record(a, _), Pattern::Any(b)) => *a != Type::Unknown && *b != Type::Unknown && self.is_sub(a, &self.erased(b)) && matches!(a, Type::Primitive(_)) == matches!(b, Type::Primitive(_)),
            (Pattern::Record(a, x), Pattern::Record(b, y)) => self.erased(a) == self.erased(b) && x.len() == y.len() && x.iter().zip(y).all(|(x, y)| self.within(x, y)),
            (Pattern::Any(_), Pattern::Record(..)) => false,
        }
    }

    /// Whether the rows together take every combination of values. Each row
    /// has one pattern for each type. None if nobody can say.
    fn all_taken(&self, types: &[Type], rows: &[Vec<Pattern>], depth: u32) -> Option<bool> {
        let Some(first) = types.first() else { return Some(!rows.is_empty()) };
        if rows.is_empty() {
            return Some(false);
        }
        if depth > 12 || *first == Type::Unknown {
            return None;
        }
        let whole: Vec<Vec<Pattern>> = rows.iter().filter(|r| self.within(&Pattern::Any(first.clone()), &r[0]) || matches!((&r[0], first), (Pattern::Any(Type::Primitive(a)), Type::Primitive(b)) if a == b)).map(|r| r[1..].to_vec()).collect();
        if self.all_taken(&types[1..], &whole, depth + 1)? {
            return Some(true);
        }
        let bases = self.bases(first);
        let Some(Type::Class { name, .. }) = bases.iter().find(|b| matches!(b, Type::Class { name, .. } if self.class(name).is_some_and(|c| c.permits.is_some()))).or(bases.first()) else { return Some(false) };
        let class = self.class(name)?;
        if let Some(permits) = class.permits.as_ref().filter(|_| class.flags & (ABSTRACT | INTERFACE) != 0) {
            for p in permits {
                let count = self.class(p)?.type_params.len();
                let ty = Type::Class { name: p.clone(), args: vec![Type::Wildcard(crate::types::Bound::Any); count] };
                if self.castable(&ty, first) && !self.all_taken(&[std::slice::from_ref(&ty), &types[1..]].concat(), rows, depth + 1)? {
                    return Some(false);
                }
            }
            return Some(true);
        }
        if let Some(parts) = self.parts_of(&Type::class(name.clone())).filter(|_| rows.iter().any(|r| matches!(&r[0], Pattern::Record(..)))) {
            let parts: Vec<Type> = match first {
                Type::Class { args, .. } if !args.is_empty() => self.parts_of(first).unwrap_or(parts),
                _ => parts,
            };
            let parts: Vec<Type> = parts.iter().map(|p| self.released(p)).collect();
            let open: Vec<Vec<Pattern>> = rows
                .iter()
                .filter_map(|r| match &r[0] {
                    Pattern::Record(Type::Class { name: n, .. }, inside) if n == name => Some([inside.as_slice(), &r[1..]].concat()),
                    any if self.within(&Pattern::Any(first.clone()), any) => Some([parts.iter().map(|p| Pattern::Any(p.clone())).collect::<Vec<_>>().as_slice(), &r[1..]].concat()),
                    _ => None,
                })
                .collect();
            return self.all_taken(&[parts.as_slice(), &types[1..]].concat(), &open, depth + 1);
        }
        Some(false)
    }

    /// Whether every value has a case, where Java wants that.
    pub(super) fn covers_all(&mut self, node: Node<'a>, selector: Node<'a>, of: &Type, cases: &Cases, is_statement: bool) {
        let old = match self.unboxed(of) {
            Type::Primitive(p) => is_integral(&Type::Primitive(p)) && p != "long",
            Type::Class { name, .. } => name == "java/lang/String" || self.class(&name).is_some_and(|c| c.flags & ENUM != 0),
            _ => false,
        };
        let needed = !is_statement || cases.patterns || cases.null || !old;
        if needed && self.quiet == 0 {
            self.complete_switches.insert(node.id());
        }
        if !needed || cases.default || cases.everything || cases.unsure || *of == Type::Unknown || node.has_error() || !self.is_complete(of) {
            return;
        }
        let missing = match of {
            Type::Class { name, .. } => match self.class(name) {
                Some(c) if c.flags & ENUM != 0 => {
                    let left: Vec<String> = c.fields.iter().filter(|f| f.flags & ENUM != 0 && !cases.names.contains(&f.name)).map(|f| f.name.clone()).collect();
                    if left.is_empty() {
                        return;
                    }
                    left
                }
                Some(c) => {
                    let mut rows: Vec<Vec<Pattern>> = cases.rows.iter().map(|r| vec![r.clone()]).collect();
                    // Constants of enums that are permitted count as well.
                    if c.permits.is_some() && !cases.names.is_empty() {
                        for p in c.permits.iter().flatten().filter_map(|p| self.class(p)).filter(|p| p.flags & ENUM != 0) {
                            if p.fields.iter().filter(|f| f.flags & ENUM != 0).all(|f| cases.names.contains(&f.name)) {
                                rows.push(vec![Pattern::Any(Type::class(p.name.clone()))]);
                            }
                        }
                    }
                    if self.all_taken(std::slice::from_ref(of), &rows, 0) != Some(false) {
                        return;
                    }
                    let left = c.permits.iter().flatten().filter(|p| {
                        let ty = Type::class((*p).clone());
                        self.castable(&ty, of) && self.all_taken(&[ty], &rows, 0) == Some(false)
                    });
                    left.map(|p| simple_name(p).to_owned()).collect()
                }
                None => return,
            },
            Type::Primitive("boolean") if cases.constants.len() == 2 => return,
            Type::Var(_) | Type::Both(_) | Type::Wildcard(_) => {
                let rows: Vec<Vec<Pattern>> = cases.rows.iter().map(|r| vec![r.clone()]).collect();
                if self.all_taken(std::slice::from_ref(of), &rows, 0) != Some(false) {
                    return;
                }
                Vec::new()
            }
            _ => Vec::new(),
        };
        let details = if missing.is_empty() {
            "Some values have no `case`. Add a `default` for them.".to_owned()
        } else {
            format!("These have no `case`:\n\n{}\nAdd them, or a `default` for the rest.", missing.iter().take(12).map(|m| format!("- `{m}`\n")).collect::<String>())
        };
        let at = node.start_byte()..selector.end_byte();
        self.report(Rule::Flow, at, Severity::Error, "The switch does not cover everything".into(), details);
    }
}

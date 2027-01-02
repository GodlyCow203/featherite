//! The cases of a switch: whether they fit, and whether they are all there.

use tree_sitter::Node;

use super::{constant::Constant, types::is_integral, Attr};
use crate::{
    checks::{Fix, Rule, Severity},
    classfile::{ABSTRACT, ENUM, FINAL, INTERFACE},
    source::{children, text},
    types::{simple_name, Type},
};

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
    /// Something could not be worked out.
    unsure: bool,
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
                    let always = guard.is_none_or(|g| children(g).first().is_some_and(|e| self.constant(*e) == Some(Constant::Bool(true))));
                    if let (true, Some(ty)) = (always, self.pattern_type(c)) {
                        if cases.types.iter().any(|t| self.is_sub(&ty, &self.erased(t))) && ty != Type::Unknown {
                            self.dominated(c);
                        }
                        cases.everything |= self.is_sub(of, &ty) && *of != Type::Unknown;
                        cases.types.push(ty);
                    } else if let Some(ty) = self.pattern_type(c).filter(|t| *t != Type::Unknown) {
                        if cases.types.iter().any(|t| self.is_sub(&ty, &self.erased(t))) {
                            self.dominated(c);
                        }
                    } else {
                        cases.unsure |= c.kind() != "record_pattern" && !text(c, src).contains('(');
                    }
                }
                "null_literal" => cases.null = true,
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
                        } else if cases.types.iter().any(|t| self.is_sub(of, t)) {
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

    /// The type that a pattern takes as a whole. None if parts of a record
    /// decide as well.
    fn pattern_type(&mut self, node: Node<'a>) -> Option<Type> {
        match node.kind() {
            "pattern" => self.pattern_type(children(node).into_iter().next()?),
            "type_pattern" => {
                let ty = children(node).into_iter().find(|c| c.kind() != "modifiers" && !c.kind().ends_with("annotation"))?;
                Some(self.quietly(|s| s.ty(ty)))
            }
            _ => None,
        }
    }

    /// Whether every value has a case, where Java wants that.
    pub(super) fn covers_all(&mut self, node: Node<'a>, selector: Node<'a>, of: &Type, cases: &Cases, is_statement: bool) {
        let old = match self.unboxed(of) {
            Type::Primitive(p) => is_integral(&Type::Primitive(p)) && p != "long",
            Type::Class { name, .. } => name == "java/lang/String" || self.class(&name).is_some_and(|c| c.flags & ENUM != 0),
            _ => false,
        };
        let needed = !is_statement || cases.patterns || cases.null || !old;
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
                // The permitted classes of a sealed one are not known here.
                Some(c) if c.flags & (ABSTRACT | INTERFACE) != 0 || c.flags & FINAL != 0 && cases.patterns => return,
                _ if cases.patterns && !cases.types.is_empty() && matches!(of, Type::Class { .. }) && self.is_kind_of(of, "java/lang/Record") => return,
                _ => Vec::new(),
            },
            Type::Primitive("boolean") if cases.constants.len() == 2 => return,
            Type::Var(_) | Type::Both(_) | Type::Wildcard(_) => return,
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

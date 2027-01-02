//! The type of every expression, and what is wrong in it.

use tree_sitter::Node;

use super::{
    calls::is_statement,
    constant::Constant,
    types::{is_integral, is_numeric, is_reference, widens, Candidate},
    Attr, Frame, Meaning, Thrown, Yields,
};
use crate::{
    checks::{Fix, Rule, Severity},
    classfile::{ABSTRACT, ENUM, FINAL, INTERFACE, PRIVATE, STATIC},
    infer::boxed,
    source::{children, text},
    types::{simple_name, Bound, Type},
};

const STRING: &str = "java/lang/String";
const BOOLEAN: Type = Type::Primitive("boolean");

fn string() -> Type {
    Type::class(STRING)
}

fn is_string(ty: &Type) -> bool {
    matches!(ty, Type::Class { name, .. } if name == STRING)
}

fn first(node: Node<'_>) -> Option<Node<'_>> {
    children(node).into_iter().find(|c| !c.kind().ends_with("comment"))
}

pub(super) fn inner(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "parenthesized_expression" {
        let Some(next) = first(node) else { return node };
        node = next;
    }
    node
}

impl<'a> Attr<'_, 'a> {
    /// The type of an expression. `want` is what it is for, which decides
    /// about open type arguments. It is not checked whether it fits.
    pub(super) fn expr(&mut self, node: Node<'a>, want: Option<&Type>) -> Type {
        self.when_true.clear();
        self.when_false.clear();
        self.depends = false;
        if node.is_error() || node.is_missing() {
            return Type::Unknown;
        }
        let ty = self.expr_inner(node, want);
        if self.quiet == 0 {
            self.types.insert(node.id(), ty.clone());
        }
        ty
    }

    fn text(&self, node: Node) -> &'a str {
        text(node, self.code.src)
    }

    fn expr_inner(&mut self, node: Node<'a>, want: Option<&Type>) -> Type {
        let field = |name: &str| node.child_by_field_name(name);
        match node.kind() {
            "parenthesized_expression" => first(node).map_or(Type::Unknown, |n| self.expr(n, want)),
            "string_literal" => {
                for part in children(node).into_iter().filter(|c| c.kind() == "string_interpolation") {
                    children(part).into_iter().for_each(|e| {
                        self.expr(e, None);
                    });
                }
                string()
            }
            "character_literal" => Type::Primitive("char"),
            "true" | "false" => BOOLEAN,
            "null_literal" => Type::Null,
            kind if kind.ends_with("integer_literal") => {
                self.number(node);
                Type::Primitive(if self.text(node).ends_with(['l', 'L']) { "long" } else { "int" })
            }
            kind if kind.ends_with("floating_point_literal") => Type::Primitive(if self.text(node).ends_with(['f', 'F']) && !self.text(node).starts_with("0x") { "float" } else { "double" }),
            "class_literal" => {
                let ty = first(node).map_or(Type::Unknown, |t| self.ty(t));
                match ty {
                    Type::Var(v) => {
                        self.error(node, format!("'{v}' has no class"), format!("`{v}` stands for a type that is only known when this is used. Let the caller give you a `Class<{v}>`."));
                        Type::class("java/lang/Class")
                    }
                    Type::Unknown => Type::class("java/lang/Class"),
                    ty => Type::Class { name: "java/lang/Class".into(), args: vec![boxed(&ty)] },
                }
            }
            "this" => self.this(node),
            "identifier" => match self.read_name(node) {
                Some(ty) => self.capture(&ty),
                None => Type::Unknown,
            },
            "field_access" => match self.meaning(node) {
                Meaning::Value(ty) => self.capture(&ty),
                Meaning::Class(ty) => {
                    let shown = self.shown(&ty);
                    self.error(node, format!("{shown} is a class, not a value"), "A variable, a field or a method call is needed here.".into());
                    Type::Unknown
                }
                Meaning::Package(path) => self.no_such_path(node, &path),
            },
            "method_invocation" => self.method_call(node, want),
            "object_creation_expression" => self.creation(node, want),
            "array_creation_expression" => {
                let element = field("type").map_or(Type::Unknown, |t| self.ty(t));
                let generic = match &element {
                    Type::Var(_) => true,
                    Type::Class { args, .. } => args.iter().any(|a| *a != Type::Wildcard(Bound::Any)),
                    _ => false,
                };
                if let Some(t) = field("type").filter(|_| generic) {
                    let shown = self.shown(&element);
                    self.error(t, format!("There can't be an array of {shown}"), "An array checks what is put into it while the program runs, but what is in `< >` is forgotten by then. A `List` works.".into());
                }
                let mut depth = 0;
                for c in children(node) {
                    match c.kind() {
                        "dimensions_expr" => {
                            depth += 1;
                            if let Some(size) = children(c).into_iter().find(|c| !c.kind().ends_with("annotation")) {
                                let ty = self.expr(size, None);
                                if !self.fits(&ty, &Type::Primitive("int")) {
                                    self.mismatch(size, &ty, &Type::Primitive("int"), "the size of an array");
                                }
                            }
                        }
                        "dimensions" => depth += self.text(c).matches('[').count(),
                        _ => {}
                    }
                }
                let ty = (0..depth).fold(element, |t, _| Type::Array(Box::new(t)));
                if let Some(value) = field("value") {
                    self.expr_to(value, &ty, "the array");
                }
                ty
            }
            "array_initializer" => {
                children(node).into_iter().for_each(|c| {
                    self.expr(c, None);
                });
                Type::Unknown
            }
            "array_access" => {
                let array = field("array").map_or(Type::Unknown, |a| self.expr(a, None));
                if let Some(index) = field("index") {
                    let ty = self.expr(index, None);
                    if !self.fits(&ty, &Type::Primitive("int")) {
                        self.mismatch(index, &ty, &Type::Primitive("int"), "an index");
                    }
                }
                match self.bases(&array).into_iter().next() {
                    Some(Type::Array(t)) => self.capture(&t),
                    Some(Type::Unknown) | None => Type::Unknown,
                    Some(_) => {
                        let shown = self.shown(&array);
                        let at = field("array").unwrap_or(node);
                        let list = self.is_kind_of(&array, "java/util/List");
                        let problem = self.error(at, format!("{shown} is not an array"), if list { "A list has `get(index)` instead of `[index]`.".into() } else { "Only arrays have `[index]`.".into() });
                        if let (true, Some(index)) = (list, field("index")) {
                            let text = format!("{}.get({})", text(at, self.code.src), text(index, self.code.src));
                            self.fix(Fix { title: "Change to get()".into(), range: node.byte_range(), text });
                        } else {
                            let _ = problem;
                        }
                        Type::Unknown
                    }
                }
            }
            "assignment_expression" => self.assignment(node),
            "update_expression" => {
                let Some(operand) = first(node) else { return Type::Unknown };
                let ty = self.written(operand, true);
                if ty != Type::Unknown && !is_numeric(&self.unboxed(&ty)) && self.unboxed(&ty) != Type::Unknown {
                    let shown = self.shown(&ty);
                    self.error(operand, format!("{shown} can't be counted up or down"), "`++` and `--` only work with numbers.".into());
                }
                ty
            }
            "unary_expression" => self.unary(node),
            "binary_expression" => self.binary(node),
            "instanceof_expression" => self.instance_of(node),
            "ternary_expression" => self.conditional(node, want, None),
            "switch_expression" => self.switch(node, want, None),
            "cast_expression" => self.cast(node),
            "lambda_expression" | "method_reference" => {
                if let Some(want) = want.filter(|w| !matches!(w, Type::Unknown)) {
                    self.expr_to(node, want, "the value");
                    return want.clone();
                }
                if node.kind() == "lambda_expression" && self.quiet == 0 && want.is_none() {
                    self.error(node, "A lambda needs a place that says what it is".into(), "Java only knows what a lambda is for if it is stored in a variable with a type, or given to a method.".into());
                }
                Type::Unknown
            }
            "template_expression" => Type::Unknown,
            "super" => self.super_type().unwrap_or(Type::Unknown),
            _ => Type::Unknown,
        }
    }

    /// An expression whose value goes to a place of type `to`.
    pub(super) fn expr_to(&mut self, node: Node<'a>, to: &Type, what: &'static str) {
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(n) = first(node) {
                    self.expr_to(n, to, what);
                }
            }
            "lambda_expression" => self.lambda(node, to),
            "method_reference" => self.reference_to(node, to),
            "array_initializer" => match to {
                Type::Array(element) => children(node).into_iter().filter(|c| !c.kind().ends_with("comment")).for_each(|c| self.expr_to(c, element, "the array")),
                _ => {
                    if *to != Type::Unknown {
                        let shown = self.shown(to);
                        self.error(node, format!("Needs {shown}, but this is an array"), "Only an array can get its values in `{ }`.".into());
                    }
                    self.expr(node, None);
                }
            },
            "ternary_expression" if is_reference(to) => {
                self.conditional(node, Some(to), Some(what));
            }
            "switch_expression" => {
                self.switch(node, Some(to), Some(what));
            }
            _ => {
                let ty = self.expr(node, Some(to));
                if !self.fits(&ty, to) && !self.shrinks(node, to) {
                    self.mismatch(node, &ty, to, what);
                }
            }
        }
        if self.quiet == 0 {
            self.types.entry(node.id()).or_insert_with(|| to.clone());
        }
    }

    /// `byte b = 1` is fine, as 1 is known to be small enough.
    fn shrinks(&mut self, node: Node<'a>, to: &Type) -> bool {
        let Type::Primitive(to) = self.unboxed(to) else { return false };
        let range = match to {
            "byte" => -128..=127,
            "short" => -32768..=32767,
            "char" => 0..=65535,
            _ => return false,
        };
        match self.constant(node) {
            Some(Constant::Int(n, _)) => range.contains(&n),
            _ => false,
        }
    }

    pub(super) fn mismatch(&mut self, node: Node<'a>, from: &Type, to: &Type, what: &str) {
        if *from == Type::Unknown || *to == Type::Unknown {
            return;
        }
        let (given, wanted) = (self.shown(from), self.shown(to));
        if let (Type::Null, Type::Primitive(p)) = (from, to) {
            let wrapper = boxed(to).to_string();
            self.error(node, format!("{p} can't be null"), format!("Simple values such as `{p}` always have a value. `{wrapper}` could be null, if that is needed."));
            return;
        }
        let details = match (to, from) {
            (_, Type::Primitive("void")) => "This method returns nothing, so there is no value to use.".to_owned(),
            (Type::Primitive(_), Type::Primitive(_)) if is_numeric(to) && is_numeric(from) => {
                format!("This value is {}, and {what} is `{wanted}`. That is smaller or less exact, so something could get lost, and Java wants you to say that this is fine.", self.described(from))
            }
            (Type::Class { name: a, args: x }, Type::Class { .. }) if !x.is_empty() && self.is_kind_of(from, a) => {
                format!("This value is {}, but {what} needs `{wanted}`. The types in `< >` have to be the same: a list of one type is not a list of another, even if one of them extends the other.", self.described(from))
            }
            _ => format!("This value is {}, but {what} needs `{wanted}`.", self.described(from)),
        };
        let fixes = self.conversions(to, from, node);
        self.error(node, format!("Needs {wanted}, but this is {given}"), details).fixes.extend(fixes);
    }

    pub(super) fn described(&self, ty: &Type) -> String {
        match ty {
            Type::Primitive("void") => "nothing (`void`)".into(),
            _ => format!("of type `{}`", self.shown(ty)),
        }
    }

    /// Numbers that are too large for their type.
    fn number(&mut self, node: Node<'a>) {
        let src = self.text(node).replace('_', "");
        let long = src.ends_with(['l', 'L']);
        let digits = src.trim_end_matches(['l', 'L']).to_lowercase();
        let (digits, base) = match digits.as_str() {
            d if d.starts_with("0x") => (&digits[2..], 16),
            d if d.starts_with("0b") => (&digits[2..], 2),
            d if d.len() > 1 && d.starts_with('0') => (&digits[1..], 8),
            _ => (&digits[..], 10),
        };
        let negative = self.code.parent(node).is_some_and(|p| p.kind() == "unary_expression" && self.text(p).starts_with('-'));
        let most: u128 = match (long, base == 10) {
            (false, true) => i32::MAX as u128 + u128::from(negative),
            (true, true) => i64::MAX as u128 + u128::from(negative),
            (false, false) => u32::MAX.into(),
            (true, false) => u64::MAX.into(),
        };
        match u128::from_str_radix(digits, base) {
            Ok(n) if n <= most => {}
            Ok(n) if !long && n <= i64::MAX as u128 => {
                let end = node.end_byte();
                self.error(node, "The number is too large for int".into(), "An `int` ends at 2147483647. With `L` behind it, the number is a `long`, which goes much further.".into());
                self.fix(Fix { title: "Add L".into(), range: end..end, text: "L".into() });
            }
            Ok(_) => {
                self.error(node, "The number is too large".into(), "Not even a `long` can hold it. `BigInteger` can.".into());
            }
            Err(_) => {}
        }
    }

    fn this(&mut self, node: Node<'a>) -> Type {
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Static => {
                    self.error(node, "There is no 'this' here".into(), "This code is `static`, so it belongs to the class and not to an object.".into());
                    return Type::Unknown;
                }
                Frame::Class { name } => return self.own_type(&name.clone()),
                _ => {}
            }
        }
        Type::Unknown
    }

    pub(super) fn super_type(&self) -> Option<Type> {
        let own = self.own_type(self.class_name()?);
        let Type::Class { name, args } = &own else { return None };
        let class = self.class(name)?;
        let vars = class.type_params.iter().map(|p| p.name.clone()).zip(args.iter().cloned()).collect();
        class.supers.first().map(|t| t.substitute(&vars))
    }

    fn unary(&mut self, node: Node<'a>) -> Type {
        let Some(operand) = node.child_by_field_name("operand") else { return Type::Unknown };
        let sign = node.child_by_field_name("operator").map_or("", |o| text(o, self.code.src)).to_owned();
        let ty = self.expr(operand, None);
        let plain = self.unboxed(&ty);
        if plain == Type::Unknown {
            self.when_true.clear();
            self.when_false.clear();
            return if sign == "!" { BOOLEAN } else { Type::Unknown };
        }
        let fine = match sign.as_str() {
            "!" => plain == BOOLEAN,
            "~" => is_integral(&plain),
            _ => is_numeric(&plain),
        };
        if sign == "!" {
            std::mem::swap(&mut self.when_true, &mut self.when_false);
        }
        if !fine {
            let shown = self.shown(&ty);
            let needs = if sign == "!" { "a boolean" } else { "a number" };
            self.error(operand, format!("'{sign}' needs {needs}, but this is {shown}"), format!("This is {}.", self.described(&ty)));
            return if sign == "!" { BOOLEAN } else { Type::Unknown };
        }
        match plain {
            Type::Primitive("byte" | "short" | "char") => Type::Primitive("int"),
            other => other,
        }
    }

    fn with_bindings<T>(&mut self, vars: Vec<usize>, f: impl FnOnce(&mut Self) -> T) -> T {
        self.push_block();
        self.bring_in(vars);
        let out = f(self);
        self.pop_block();
        out
    }

    fn binary(&mut self, node: Node<'a>) -> Type {
        let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else { return Type::Unknown };
        let sign = node.child_by_field_name("operator").map_or("", |o| text(o, self.code.src)).to_owned();
        if sign == "&&" || sign == "||" {
            let mut sides = [Type::Unknown, Type::Unknown];
            sides[0] = self.expr(left, None);
            let (t, f) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
            sides[1] = self.with_bindings(if sign == "&&" { t.clone() } else { f.clone() }, |s| s.expr(right, None));
            let (t2, f2) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
            for (n, ty) in [left, right].into_iter().zip(&sides) {
                let plain = self.unboxed(ty);
                if plain != BOOLEAN && plain != Type::Unknown {
                    let shown = self.shown(ty);
                    self.error(n, format!("'{sign}' needs a boolean, but this is {shown}"), format!("Both sides have to be `true` or `false`. This is {}.", self.described(ty)));
                }
            }
            if sign == "&&" {
                self.when_true = [t, t2].concat();
            } else {
                self.when_false = [f, f2].concat();
            }
            return BOOLEAN;
        }
        // Long chains of `+` are as deep as they are long.
        let (a, b) = (self.expr(left, None), self.expr(right, None));
        self.when_true.clear();
        self.when_false.clear();
        let result = self.operation(node, &sign, &a, &b);
        self.depends = false;
        result.unwrap_or_else(|| {
            let (x, y) = (self.shown(&a), self.shown(&b));
            let logic = matches!(sign.as_str(), "==" | "!=");
            let details = if logic {
                format!("A `{x}` can never be the same as a `{y}`.")
            } else if matches!(sign.as_str(), "<" | ">" | "<=" | ">=") {
                "Only numbers can be compared like this. Objects have methods such as `compareTo`.".into()
            } else {
                "This only works with numbers.".into()
            };
            let wrong = |t: &Type| !is_numeric(&self.unboxed(t));
            let (at, message) = match (wrong(&a), wrong(&b)) {
                _ if logic => (node, format!("{x} and {y} can't be compared")),
                (true, false) => (left, format!("'{sign}' needs numbers, but this is {x}")),
                (false, true) => (right, format!("'{sign}' needs numbers, but this is {y}")),
                _ => (node, format!("'{sign}' does not work with {x} and {y}")),
            };
            self.error(at, message, details);
            if logic || matches!(sign.as_str(), "<" | ">" | "<=" | ">=") { BOOLEAN } else { Type::Unknown }
        })
    }

    /// The type of `a sign b`, or None if that does not work.
    fn operation(&mut self, node: Node<'a>, sign: &str, a: &Type, b: &Type) -> Option<Type> {
        let void = Type::Primitive("void");
        let compares = matches!(sign, "==" | "!=" | "<" | ">" | "<=" | ">=" | "instanceof");
        if *a == void || *b == void {
            return None;
        }
        if sign == "+" && (is_string(a) || is_string(b)) {
            return Some(string());
        }
        if *a == Type::Unknown || *b == Type::Unknown {
            return Some(if compares { BOOLEAN } else { Type::Unknown });
        }
        let (x, y) = (self.unboxed(a), self.unboxed(b));
        if x == Type::Unknown || y == Type::Unknown {
            return Some(if compares { BOOLEAN } else { Type::Unknown });
        }
        let numbers = is_numeric(&x) && is_numeric(&y);
        let promoted = || {
            let at_least = |t: &Type| ["double", "float", "long"].into_iter().find(|n| matches!(t, Type::Primitive(p) if p == n));
            let all: Vec<&str> = [at_least(&x), at_least(&y)].into_iter().flatten().collect();
            Type::Primitive(["double", "float", "long"].into_iter().find(|n| all.contains(n)).unwrap_or("int"))
        };
        match sign {
            "==" | "!=" => {
                let primitive = |t: &Type| matches!(t, Type::Primitive(_));
                let fine = match (primitive(a), primitive(b)) {
                    (true, true) => numbers || x == BOOLEAN && y == BOOLEAN,
                    (false, false) => self.castable(a, b),
                    // A number with an object that could hold one.
                    (true, false) => numbers || x == y || self.castable(b, a),
                    (false, true) => numbers || x == y || self.castable(a, b),
                };
                let _ = node;
                fine.then_some(BOOLEAN)
            }
            "<" | ">" | "<=" | ">=" => numbers.then_some(BOOLEAN),
            "+" | "-" | "*" | "/" | "%" => numbers.then(promoted),
            "<<" | ">>" | ">>>" => (is_integral(&x) && is_integral(&y)).then(|| if x == Type::Primitive("long") { x.clone() } else { Type::Primitive("int") }),
            "&" | "|" | "^" => {
                if x == BOOLEAN && y == BOOLEAN {
                    Some(BOOLEAN)
                } else {
                    (is_integral(&x) && is_integral(&y)).then(promoted)
                }
            }
            _ => Some(Type::Unknown),
        }
    }

    fn assignment(&mut self, node: Node<'a>) -> Type {
        let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else { return Type::Unknown };
        let sign = node.child_by_field_name("operator").map_or("=", |o| text(o, self.code.src)).to_owned();
        let to = self.written(left, sign != "=");
        if sign == "=" {
            self.expr_to(right, &to, "the variable");
            self.depends = false;
            return to;
        }
        let from = self.expr(right, None);
        let sign = sign.trim_end_matches('=').to_owned();
        let result = self.operation(node, &sign, &to, &from);
        // The result is cast, so only the kind has to fit.
        let fine = result.as_ref().is_some_and(|r| self.castable(r, &to));
        if !fine && to != Type::Unknown && from != Type::Unknown {
            let (x, y) = (self.shown(&to), self.shown(&from));
            self.error(right, format!("'{sign}=' does not work with {x} and {y}"), format!("The variable is `{x}`, and this is {}.", self.described(&from)));
        }
        self.when_true.clear();
        self.when_false.clear();
        to
    }

    /// The type of something that gets a value.
    fn written(&mut self, node: Node<'a>, also_read: bool) -> Type {
        let target = inner(node);
        match target.kind() {
            "identifier" => {
                let ty = self.name_of(target, true, also_read);
                if self.quiet == 0 {
                    if let Some(t) = &ty {
                        self.types.insert(target.id(), t.clone());
                    }
                }
                ty.unwrap_or(Type::Unknown)
            }
            "field_access" => {
                let ty = self.expr(target, None);
                self.write_field(target);
                ty
            }
            "array_access" => self.expr(target, None),
            _ => {
                let ty = self.expr(target, None);
                if !target.has_error() && ty != Type::Unknown {
                    self.error(node, "This can't get a value".into(), "Only a variable, a field or a place in an array can stand here.".into());
                }
                Type::Unknown
            }
        }
    }

    fn write_field(&mut self, access: Node<'a>) {
        let (Some(object), Some(name)) = (access.child_by_field_name("object"), access.child_by_field_name("field")) else { return };
        let of = match object.kind() {
            "this" => return self.write_own_field(name, self.text(name), true),
            _ => match self.quietly(|s| s.meaning(object)) {
                Meaning::Value(t) | Meaning::Class(t) => t,
                Meaning::Package(_) => return,
            },
        };
        let word = self.text(name);
        if let (Some(Type::Array(_)), "length") = (self.bases(&of).first(), word) {
            self.error(name, "The length of an array can't change".into(), "Make a new array instead, or use a `List`, which can grow.".into());
            return;
        }
        if let Some((class, f)) = self.field(&of, word) {
            if f.flags & FINAL != 0 {
                self.error(name, format!("'{word}' is final"), format!("The field `{word}` of `{}` is `final`, so its value can't change anymore.", simple_name(&class.name)));
            }
        }
    }

    fn instance_of(&mut self, node: Node<'a>) -> Type {
        let Some(left) = node.child_by_field_name("left") else { return BOOLEAN };
        let from = self.expr(left, None);
        self.when_true.clear();
        self.when_false.clear();
        let (right, pattern) = (node.child_by_field_name("right"), node.child_by_field_name("pattern"));
        let mut found = Vec::new();
        if let Some(pattern) = pattern {
            self.pattern(pattern, &from, &mut found);
        } else if let Some(right) = right {
            let to = self.ty(right);
            self.can_be(node, left, &from, &to);
            if let Some(name) = node.child_by_field_name("name") {
                found.extend(self.make_binding(name, to));
            }
        }
        self.when_true = found;
        BOOLEAN
    }

    fn can_be(&mut self, at: Node<'a>, value: Node<'a>, from: &Type, to: &Type) {
        if matches!(from, Type::Primitive(_)) && !matches!(to, Type::Primitive(_)) {
            let shown = self.shown(from);
            self.error(value, format!("{shown} is not an object"), "`instanceof` asks what class an object has. Simple values have none.".into());
        } else if !self.castable(from, to) {
            let (x, y) = (self.shown(from), self.shown(to));
            self.error(at, format!("{x} can never be {y}"), format!("The value is {}, which has nothing in common with `{y}`.", self.described(from)));
        }
    }

    /// `String s`, or `Point(int x, var y)`. Collects the new variables.
    pub(super) fn pattern(&mut self, node: Node<'a>, from: &Type, found: &mut Vec<usize>) {
        match node.kind() {
            "pattern" => {
                if let Some(p) = first(node) {
                    self.pattern(p, from, found);
                }
            }
            "type_pattern" | "record_pattern_component" => {
                let parts: Vec<Node> = children(node).into_iter().filter(|c| c.kind() != "modifiers" && !c.kind().ends_with("annotation")).collect();
                let (ty, name) = match parts.as_slice() {
                    [ty, name, ..] => (Some(*ty), Some(*name)),
                    [one] if one.kind() == "underscore_pattern" => (None, None),
                    [one] => (Some(*one), None),
                    [] => (None, None),
                };
                let to = match ty {
                    Some(t) if self.text(t) == "var" => from.clone(),
                    Some(t) => {
                        let to = self.ty(t);
                        if !self.castable(from, &to) || matches!(from, Type::Primitive(_)) != matches!(to, Type::Primitive(_)) && !self.fits(from, &to) {
                            let (x, y) = (self.shown(from), self.shown(&to));
                            self.error(t, format!("{x} can never be {y}"), format!("The value is {}, which has nothing in common with `{y}`.", self.described(from)));
                        }
                        to
                    }
                    None => from.clone(),
                };
                if let Some(name) = name.filter(|n| n.kind() == "identifier") {
                    found.extend(self.make_binding(name, to));
                }
            }
            "record_pattern" => {
                let parts = children(node);
                let Some(ty) = parts.first().map(|t| self.ty(*t)) else { return };
                let ty = if self.is_raw(&ty) { self.narrowed(&ty, from) } else { ty };
                let ty = self.capture(&ty);
                if let Some(at) = parts.first().filter(|_| !self.castable(from, &ty)) {
                    let (x, y) = (self.shown(from), self.shown(&ty));
                    self.error(*at, format!("{x} can never be {y}"), format!("The value is {}, which has nothing in common with `{y}`.", self.described(from)));
                }
                let record = match &ty {
                    Type::Class { name, .. } => self.class(name),
                    _ => None,
                };
                let is_record = self.is_kind_of(&ty, "java/lang/Record");
                if let (Some(at), Some(_), false) = (parts.first(), &record, is_record) {
                    let shown = self.shown(&ty);
                    self.error(*at, format!("{shown} is not a record"), "Only records can be taken apart like this.".into());
                }
                let given: Vec<Node> = parts.iter().filter(|p| p.kind() == "record_pattern_body").flat_map(|b| children(*b)).filter(|c| !c.kind().ends_with("comment")).collect();
                let wanted: Option<Vec<Type>> = record.filter(|_| is_record).map(|r| {
                    let fields = r.fields.iter().filter(|f| f.flags & STATIC == 0);
                    fields.map(|f| self.field(&ty, &f.name).map_or(Type::Unknown, |f| self.capture(&f.1.ty))).collect()
                });
                if let Some(wanted) = wanted.as_ref().filter(|w| w.len() != given.len()) {
                    let shown = self.shown(&ty);
                    self.error(node, format!("{shown} has {}, not {}", super::count(wanted.len(), "part"), given.len()), "Every part of a record needs a pattern. `var` or `_` takes whatever is there.".into());
                }
                for (i, p) in given.into_iter().enumerate() {
                    let ty = wanted.as_ref().and_then(|w| w.get(i).cloned()).unwrap_or(Type::Unknown);
                    self.pattern(p, &ty, found);
                }
            }
            _ => {}
        }
    }

    /// The type arguments that a class must have if the value is `from`.
    fn narrowed(&mut self, raw: &Type, from: &Type) -> Type {
        let Type::Class { name, .. } = raw else { return raw.clone() };
        let Some(class) = self.class(name) else { return raw.clone() };
        let first = self.unsolved.borrow().len();
        let vars = self.open_params(&class.type_params);
        let open = Type::Class { name: name.clone(), args: class.type_params.iter().map(|p| vars[&p.name].clone()).collect() };
        let from = self.capture(from);
        self.is_sub(&open, &from);
        let args = class.type_params.iter().map(|p| match &vars[&p.name] {
            Type::Var(v) => self.solution(v).unwrap_or(Type::Wildcard(Bound::Any)),
            other => other.clone(),
        });
        let found = Type::Class { name: name.clone(), args: args.collect() };
        self.unsolved.borrow_mut().truncate(first);
        found
    }

    fn conditional(&mut self, node: Node<'a>, want: Option<&Type>, what: Option<&'static str>) -> Type {
        let (Some(yes), Some(no)) = (node.child_by_field_name("consequence"), node.child_by_field_name("alternative")) else { return Type::Unknown };
        if let Some(c) = node.child_by_field_name("condition") {
            self.condition(c);
        }
        let (t, f) = (std::mem::take(&mut self.when_true), std::mem::take(&mut self.when_false));
        if let (Some(to), Some(what)) = (want, what) {
            self.with_bindings(t, |s| s.expr_to(yes, to, what));
            self.with_bindings(f, |s| s.expr_to(no, to, what));
            self.when_true.clear();
            self.when_false.clear();
            return to.clone();
        }
        let a = self.with_bindings(t, |s| s.expr(yes, want));
        let depends = self.depends;
        let b = self.with_bindings(f, |s| s.expr(no, want));
        self.depends |= depends;
        self.when_true.clear();
        self.when_false.clear();
        self.both(&[a, b], &[yes, no])
    }

    /// The type of a value that comes from one of several places.
    fn both(&mut self, all: &[Type], nodes: &[Node<'a>]) -> Type {
        if all.contains(&Type::Unknown) {
            return Type::Unknown;
        }
        if all.iter().all(|t| *t == all[0]) {
            return all[0].clone();
        }
        let plain: Vec<Type> = all.iter().map(|t| self.unboxed(t)).collect();
        if plain.iter().all(|t| *t == BOOLEAN) {
            return BOOLEAN;
        }
        if plain.iter().all(is_numeric) {
            // `c ? 1 : 'a'` stays a char, as 1 fits into one.
            let small = plain.iter().find(|t| {
                matches!(t, Type::Primitive("byte" | "short" | "char"))
                    && plain.iter().zip(nodes).all(|(o, n)| o == *t || *o == Type::Primitive("int") && self.shrinks(*n, t))
            });
            if let Some(t) = small {
                return t.clone();
            }
            let widest = plain.iter().fold(None::<&str>, |best, t| match (best, t) {
                (None, Type::Primitive(p)) => Some(p),
                (Some(b), Type::Primitive(p)) if widens(b, p) => Some(p),
                (Some(b), Type::Primitive(p)) if widens(p, b) => Some(b),
                _ => Some("int"),
            });
            return Type::Primitive(match widest {
                Some("double") => "double",
                Some("float") => "float",
                Some("long") => "long",
                Some("short") if plain.iter().all(|t| matches!(t, Type::Primitive("byte" | "short"))) => "short",
                _ => "int",
            });
        }
        if all.contains(&Type::Primitive("void")) {
            return Type::Unknown;
        }
        let wrapped: Vec<Type> = all.iter().map(boxed).collect();
        self.common(&wrapped)
    }

    /// Something that has to be true or false. Its variables stay in
    /// `when_true` and `when_false`.
    pub(super) fn condition(&mut self, node: Node<'a>) {
        let ty = self.expr(node, None);
        let plain = self.unboxed(&ty);
        if let Some(Constant::Bool(b)) = self.constant(node).filter(|_| self.quiet == 0) {
            self.bools.insert(inner(node).id(), b);
        }
        if plain == BOOLEAN || plain == Type::Unknown {
            return;
        }
        let inner = inner(node);
        if inner.kind() == "assignment_expression" && inner.child_by_field_name("operator").is_none_or(|o| self.text(o) == "=") {
            if let (Some(left), Some(right)) = (inner.child_by_field_name("left"), inner.child_by_field_name("right")) {
                let range = left.end_byte()..right.start_byte();
                self.error(inner, "This stores a value instead of comparing".into(), "`=` stores a value, and `==` compares two values. Here, a comparison is probably meant.".into());
                self.fix(Fix { title: "Compare with ==".into(), range, text: " == ".into() });
                return;
            }
        }
        let fix = match &ty {
            t if is_numeric(t) => Some(" != 0"),
            Type::Class { .. } | Type::Array(_) if matches!(inner.kind(), "identifier" | "field_access" | "method_invocation") => Some(" != null"),
            _ => None,
        };
        let shown = self.shown(&ty);
        self.error(inner, format!("Needs a condition, but this is {shown}"), format!("Only `true` or `false` can decide here. This is {}, so compare it with something.", self.described(&ty)));
        if let Some(end) = fix {
            self.fix(Fix { title: format!("Add{end}"), range: inner.end_byte()..inner.end_byte(), text: end.to_owned() });
        }
    }

    fn cast(&mut self, node: Node<'a>) -> Type {
        let Some(value) = node.child_by_field_name("value") else { return Type::Unknown };
        let types: Vec<Node> = node.children_by_field_name("type", &mut node.walk()).collect();
        let mut all: Vec<Type> = types.iter().filter(|t| t.is_named()).map(|t| self.ty(*t)).collect();
        let to = if all.len() == 1 { all.remove(0) } else { Type::Both(all) };
        if matches!(inner(value).kind(), "lambda_expression" | "method_reference") {
            self.expr_to(value, &to, "the cast");
            return to;
        }
        // The target of a cast does not decide about type arguments.
        let from = self.expr(value, Some(&to));
        self.when_true.clear();
        self.when_false.clear();
        self.depends = false;
        let from = self.capture(&from);
        if !self.castable(&from, &to) {
            let (x, y) = (self.shown(&from), self.shown(&to));
            let fixes = self.conversions(&to, &from, value);
            self.error(node, format!("{x} can never be {y}"), format!("A cast only looks at a value in another way. This is {}, which has nothing in common with `{y}`.", self.described(&from))).fixes.extend(fixes);
        }
        to
    }

    // ---- Calls ----

    fn type_arguments(&mut self, node: Node<'a>) -> Vec<Type> {
        let list = node.child_by_field_name("type_arguments");
        list.map_or_else(Vec::new, children).into_iter().map(|t| self.ty(t)).collect()
    }

    fn method_call(&mut self, node: Node<'a>, want: Option<&Type>) -> Type {
        let Some(name) = node.child_by_field_name("name") else { return Type::Unknown };
        let word = self.text(name).to_owned();
        let given = self.type_arguments(node);
        let object = node.child_by_field_name("object");
        let on_super = children(node).iter().any(|c| c.kind() == "super") || object.is_some_and(|o| o.kind() == "super");
        if let (Some(object), false) = (object, on_super) {
            return self.call_on(node, object, name, &word, &given, want);
        }
        if on_super {
            let of = match object.filter(|o| o.kind() != "super") {
                // `Outer.super.f()` or `Interface.super.f()`.
                Some(o) => match self.meaning(o) {
                    Meaning::Class(t) if self.is_interface(&t) => {
                        let name = if let Type::Class { name, .. } = &t { name.clone() } else { String::new() };
                        self.class_name().and_then(|c| self.as_super(&self.own_type(c), &name)).unwrap_or(t)
                    }
                    _ => Type::Unknown,
                },
                None => self.super_type().unwrap_or(Type::Unknown),
            };
            if of == Type::Unknown || !self.is_complete(&of) {
                let (nodes, args) = self.arguments(node);
                self.only_arguments(&nodes, &args);
                return Type::Unknown;
            }
            let mut all = self.methods(&of, &word);
            // Default methods of the other interfaces count as well.
            if all.is_empty() && object.is_none() {
                all = self.class_name().map_or_else(Vec::new, |c| self.methods(&self.own_type(c), &word));
            }
            if all.is_empty() {
                return self.no_method(node, name, &word, &of);
            }
            let (ret, chosen) = self.invoke(node, &word, &all, &given, want);
            if let Some(c) = chosen.filter(|c| c.m.flags & ABSTRACT != 0) {
                let class = simple_name(&c.owner.name).to_owned();
                self.error(name, format!("'{word}' has no code in {class}"), format!("`{class}` only says that there is a method `{word}`. Classes that extend it write it, so there is nothing to call here."));
            }
            return ret;
        }
        // Java looks in the innermost class that has the name.
        let mut blocked = false;
        let mut found: Option<(String, Vec<Candidate>, bool)> = None;
        let mut complete = true;
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Static => blocked = true,
                Frame::Class { name: class } => {
                    let own = self.own_type(class);
                    let all = self.methods(&own, &word);
                    complete &= self.is_complete(&own);
                    if !all.is_empty() {
                        found = Some((class.clone(), all, blocked));
                        break;
                    }
                }
                _ => {}
            }
        }
        let (class, all, blocked) = match found {
            Some(f) => f,
            None => {
                let imported = self.imported_methods(&word);
                if imported.0.is_empty() {
                    if complete && imported.1 {
                        let own = self.class_name().map_or(Type::Unknown, |c| self.own_type(c));
                        return self.no_method(node, name, &word, &own);
                    }
                    let (nodes, args) = self.arguments(node);
                    self.only_arguments(&nodes, &args);
                    return Type::Unknown;
                }
                (String::new(), imported.0, false)
            }
        };
        let (ret, chosen) = self.invoke(node, &word, &all, &given, want);
        let Some(c) = chosen else { return ret };
        if blocked && c.m.flags & STATIC == 0 {
            let owner = simple_name(&class).to_owned();
            self.needs_object(name, &word, &owner, "method");
        }
        let of = self.own_type(&class);
        self.special_result(&c.m, &of, ret)
    }

    pub(super) fn needs_object(&mut self, at: Node<'a>, word: &str, owner: &str, what: &str) {
        let details = format!("This code is `static`, so it belongs to the class and there is no object. But the {what} `{word}` belongs to an object of `{owner}`.\n\nMake an object first and use that, or make `{word}` static as well.");
        self.error(at, format!("'{word}' needs an object of {owner}"), details);
    }

    fn call_on(&mut self, node: Node<'a>, object: Node<'a>, name: Node<'a>, word: &str, given: &[Type], want: Option<&Type>) -> Type {
        let (of, is_class) = match self.meaning(object) {
            Meaning::Value(t) => (self.capture(&t), false),
            Meaning::Class(t) => (t, true),
            Meaning::Package(path) => {
                self.no_such_path(object, &path);
                (Type::Unknown, false)
            }
        };
        let depends = self.depends;
        self.depends = false;
        let _ = depends;
        if let Type::Primitive(p) = of {
            let details = match p {
                "void" => "The method before the dot returns nothing, so there is nothing to call this on.".to_owned(),
                _ => format!("`{p}` is a simple value without methods. Its helper class has some, such as `{}`.", boxed(&of)),
            };
            self.error(name, format!("{p} has no methods"), details);
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return Type::Unknown;
        }
        if matches!(of, Type::Unknown | Type::Null) || self.bases(&of).contains(&Type::Unknown) {
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return Type::Unknown;
        }
        if let ("clone", true, Some(Type::Array(_))) = (word, arguments_empty(node), self.bases(&of).first()) {
            return of;
        }
        let all = self.methods(&of, word);
        if all.is_empty() {
            if self.is_complete(&of) {
                return self.no_method(node, name, word, &of);
            }
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return Type::Unknown;
        }
        let complete = self.is_complete(&of);
        let before = self.out.len();
        let (ret, chosen) = self.invoke(node, word, &all, given, want);
        if !complete {
            // Something that fits better may be in the part that is missing.
            self.out.truncate(before);
        }
        let Some(c) = chosen else { return ret };
        if is_class && c.m.flags & STATIC == 0 {
            let class = self.shown(&self.erased(&of));
            let inside = matches!(&of, Type::Class { name, .. } if self.is_inside(name));
            let details = format!("`{word}` belongs to an object of `{class}`, but `{class}` in front of the dot is the class itself.\n\n{}", if inside { "Inside of the class, the name alone is enough." } else { "Use a variable that holds such an object." });
            self.error(name, format!("'{word}' needs an object of {class}"), details);
        }
        if !self.accessible(&c.owner.name, c.m.flags) {
            let class = simple_name(&c.owner.name).to_owned();
            if c.m.flags & PRIVATE != 0 {
                self.error(name, format!("'{word}' is private in {class}"), format!("Only `{class}` itself can use `{word}`. Look for a method that it offers to others."));
            } else {
                self.error(name, format!("'{word}' can't be used from here"), format!("`{word}` of `{class}` is only for its own package{}.", if c.m.flags & crate::classfile::PROTECTED != 0 { " and for classes that extend it" } else { "" }));
            }
        }
        self.special_result(&c.m, &of, ret)
    }

    fn no_method(&mut self, call: Node<'a>, name: Node<'a>, word: &str, of: &Type) -> Type {
        let (nodes, args) = self.arguments(call);
        self.only_arguments(&nodes, &args);
        if call.has_error() || self.broken_words.contains(word) {
            return Type::Unknown;
        }
        let supers = self.supers(of);
        let methods: Vec<String> = supers.all.iter().flat_map(|s| s.class.methods.iter().map(|m| m.name.clone()).collect::<Vec<_>>()).filter(|n| !n.starts_with('<')).collect();
        let alike = crate::checks::similar(word, methods.iter().map(String::as_str));
        let field = self.field(of, word).is_some();
        let shown = self.shown(of);
        let mut details = format!("`{shown}` and everything it extends have no method with this name.");
        if field {
            details += &format!(" There is a field called `{word}`, which is used without brackets.");
        } else if !alike.is_empty() {
            details += &format!(" Maybe you meant {}.", super::list(&alike));
        }
        self.error(name, format!("There is no method '{word}' in {shown}"), details);
        for n in alike {
            self.fix(Fix { title: format!("Change to {n}"), range: name.byte_range(), text: n });
        }
        self.depends = false;
        Type::Unknown
    }

    pub(super) fn throws(&mut self, node: Node<'a>, types: Vec<Type>) {
        let at = node.child_by_field_name("name").or(node.child_by_field_name("type")).unwrap_or(node).byte_range();
        for ty in types {
            if let Some(all) = self.caught.last_mut() {
                all.push(Thrown { ty, at: at.clone(), node, is_call: true });
            }
        }
    }

    fn creation(&mut self, node: Node<'a>, want: Option<&Type>) -> Type {
        let Some(written) = node.child_by_field_name("type") else { return Type::Unknown };
        let body = children(node).into_iter().find(|c| c.kind() == "class_body");
        let outer = node.child(0).filter(|c| c.is_named() && c.kind() != "type_arguments" && !c.kind().ends_with("annotation"));
        let mut ty = match outer {
            // `outer.new Inner()`
            Some(o) => {
                let of = self.expr(o, None);
                let name = self.text(written).split('<').next().unwrap_or_default().trim().to_owned();
                let found = match &of {
                    Type::Class { name: class, .. } => self.nested(class, &name),
                    _ => None,
                };
                found.map_or(Type::Unknown, Type::class)
            }
            None => self.ty(written),
        };
        let diamond = self.text(written).ends_with("<>") || self.text(written).ends_with("< >");
        let given = self.type_arguments(node);
        if let Type::Var(v) = &ty {
            let v = v.clone();
            self.error(written, format!("'{v}' is not a class"), format!("`{v}` stands for a type that is only known when this is used, so no object can be made of it."));
            ty = Type::Unknown;
        }
        let Type::Class { name, .. } = &ty else {
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            if let Some(body) = body {
                self.anonymous(node, body, &Type::Unknown);
            }
            return Type::Unknown;
        };
        let (name, simple) = (name.clone(), simple_name(name).to_owned());
        let Some(class) = self.class(&name) else { return Type::Unknown };
        let complete = self.is_complete(&ty);
        if class.flags & ENUM != 0 {
            self.error(written, format!("'{simple}' is an enum"), "All objects of an enum are listed in it. No other one can be made.".into());
            return ty;
        }
        if class.flags & (ABSTRACT | INTERFACE) != 0 && body.is_none() {
            self.incomplete(written, &name, class.flags & INTERFACE != 0);
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            return ty;
        }
        if outer.is_none() {
            self.needs_outer(written, &name);
        }
        let result = if class.flags & INTERFACE != 0 {
            let (nodes, args) = self.arguments(node);
            self.only_arguments(&nodes, &args);
            if let (Some(_), Some(list)) = (nodes.first(), node.child_by_field_name("arguments")) {
                self.error(list, "An interface takes no arguments".into(), format!("`{simple}` is an interface and has no constructor."));
            }
            match want.filter(|_| diamond) {
                Some(Type::Class { name: n, args }) if *n == name => Type::Class { name: name.clone(), args: args.clone() },
                _ => ty.clone(),
            }
        } else {
            let all = self.constructors(&ty, diamond);
            if all.is_empty() {
                let (nodes, args) = self.arguments(node);
                self.only_arguments(&nodes, &args);
                ty.clone()
            } else {
                let before = self.out.len();
                let (ret, chosen) = self.invoke(node, &simple, &all, &given, want);
                if !complete {
                    self.out.truncate(before);
                }
                if let Some(c) = chosen.as_ref().filter(|c| !self.accessible(&c.owner.name, c.m.flags) && body.is_none()) {
                    let private = c.m.flags & PRIVATE != 0;
                    self.error(written, format!("The constructor of {simple} is {}", if private { "private" } else { "not public" }), format!("Only {} can use it. Maybe there is a static method that makes one.", if private { format!("`{simple}` itself") } else { "its own package".into() }));
                }
                match chosen {
                    Some(_) if diamond => ret,
                    _ if diamond => Type::Class { name: name.clone(), args: vec![Type::Unknown; class.type_params.len()] },
                    _ => ty.clone(),
                }
            }
        };
        let depends = self.depends && diamond;
        let result = match body {
            Some(body) if self.quiet == 0 => self.anonymous(node, body, &result),
            _ => result,
        };
        self.depends = depends;
        result
    }

    fn incomplete(&mut self, at: Node<'a>, name: &str, interface: bool) {
        let simple = simple_name(name).to_owned();
        let kind = if interface { "an interface" } else { "abstract" };
        let details = format!("`{simple}` is {kind}, so it is not complete and no object can be made of it directly.\n\nUse a class that {} it.", if interface { "implements" } else { "extends" });
        self.error(at, format!("'{simple}' is {kind}"), details);
        let usual = match name {
            "java/util/List" | "java/util/Collection" => "java.util.ArrayList",
            "java/util/Map" => "java.util.HashMap",
            "java/util/Set" => "java.util.HashSet",
            "java/util/Queue" | "java/util/Deque" => "java.util.ArrayDeque",
            _ => return,
        };
        let own = if at.kind() == "generic_type" { children(at).into_iter().next().unwrap_or(at) } else { at };
        self.fix(Fix { title: format!("Use {}", usual.rsplit('.').next().unwrap_or(usual)), range: own.byte_range(), text: usual.to_owned() });
    }

    /// Objects of an inner class belong to one of the class around it.
    fn needs_outer(&mut self, at: Node<'a>, name: &str) {
        let Some(class) = self.class(name) else { return };
        let Some((outer, _)) = name.rsplit_once('$').filter(|_| class.flags & (STATIC | INTERFACE | ENUM) == 0) else { return };
        if outer.contains('@') && self.class(outer).is_none() {
            return;
        }
        let mut blocked = false;
        for frame in self.frames.iter().rev() {
            match frame {
                Frame::Static => blocked = true,
                Frame::Class { name: c } if self.is_kind_of(&Type::class(c.clone()), outer) => {
                    if !blocked {
                        return;
                    }
                    break;
                }
                _ => {}
            }
        }
        if self.class(outer).is_some() && self.is_complete(&Type::class(outer)) {
            let (simple, outer) = (simple_name(name).to_owned(), simple_name(outer).to_owned());
            self.error(at, format!("'{simple}' needs an object of {outer}"), format!("`{simple}` is not `static`, so each of its objects belongs to an object of `{outer}`. There is none here.\n\nMake `{simple}` static, or write `outer.new {simple}()` with an object of `{outer}`."));
        }
    }

    // ---- Switch ----

    pub(super) fn switch(&mut self, node: Node<'a>, want: Option<&Type>, what: Option<&'static str>) -> Type {
        let (Some(selector), Some(body)) = (node.child_by_field_name("condition"), node.child_by_field_name("body")) else { return Type::Unknown };
        let is_statement = self.code.parent(node).is_none_or(|p| !is_value_place(p, node));
        let before = self.out.len();
        let of = self.expr(selector, None);
        let parts: Vec<Node> = children(body).into_iter().filter(|c| matches!(c.kind(), "switch_rule" | "switch_block_statement_group")).collect();
        self.jumps.push(if is_statement { super::Jump::Switch } else { super::Jump::Value });
        self.yields.push(Yields { wanted: want.cloned(), what, values: Vec::new(), nodes: Vec::new() });
        self.push_block();
        let mut cases = super::cases::Cases::default();
        // Errors in the code of the cases, which don't matter for them.
        let mut inside = 0;
        for part in &parts {
            let labels: Vec<Node> = children(*part).into_iter().filter(|c| c.kind() == "switch_label").collect();
            let mut found = Vec::new();
            for label in &labels {
                found.extend(self.label(*label, &of, &mut cases));
            }
            // With a wrong case, nobody knows what it should have covered.
            cases.unsure |= self.out.len() > before + inside;
            let start = self.out.len();
            let rule = part.kind() == "switch_rule";
            self.push_block();
            self.bring_in(found);
            for s in children(*part).into_iter().filter(|c| c.kind() != "switch_label" && !c.kind().ends_with("comment")) {
                if rule && s.kind() == "expression_statement" && !is_statement {
                    let Some(value) = first(s) else { continue };
                    self.gives(value);
                } else {
                    self.statement(s);
                }
            }
            inside += self.out.len() - start;
            if rule {
                self.pop_block();
            } else {
                // Variables of one group can be used in the next.
                self.join_block();
            }
        }
        self.pop_block();
        self.jumps.pop();
        let yields = self.yields.pop();
        self.when_true.clear();
        self.when_false.clear();
        self.covers_all(node, selector, &of, &cases, is_statement);
        if is_statement {
            return Type::Primitive("void");
        }
        let Some(y) = yields else { return Type::Unknown };
        match (want, what) {
            (Some(to), Some(_)) => to.clone(),
            _ if y.values.is_empty() => Type::Unknown,
            _ => self.both(&y.values, &y.nodes),
        }
    }

    /// A value of the switch around this.
    pub(super) fn gives(&mut self, value: Node<'a>) {
        let Some((want, what)) = self.yields.last().map(|y| (y.wanted.clone(), y.what)) else {
            self.expr(value, None);
            return;
        };
        let ty = match (&want, what) {
            (Some(to), Some(what)) => {
                self.expr_to(value, to, what);
                to.clone()
            }
            _ => self.expr(value, want.as_ref()),
        };
        if let Some(y) = self.yields.last_mut() {
            y.values.push(ty);
            y.nodes.push(value);
        }
    }

    pub(super) fn no_such_path(&mut self, node: Node<'a>, path: &str) -> Type {
        // The first part that means nothing.
        let mut root = node;
        while let Some(object) = root.child_by_field_name("object").filter(|_| root.kind() == "field_access") {
            root = object;
        }
        let first_part = path.split('/').next().unwrap_or(path).to_owned();
        if node.has_error() || self.broken_words.contains(&first_part) || root.kind() != "identifier" {
            return Type::Unknown;
        }
        let known = !self.code.ws.packages_in(&first_part).is_empty() || self.code.ws.class_path().below(&format!("{first_part}/")).next().is_some();
        if known {
            let last = node.child_by_field_name("field").unwrap_or(node);
            let word = self.text(last).to_owned();
            self.error(last, format!("There is no class '{word}' in this package"), format!("No library of the project has `{}`.", path.replace('/', ".")));
            return Type::Unknown;
        }
        self.no_such_name(root, &first_part)
    }

    pub(super) fn no_such_name(&mut self, node: Node<'a>, word: &str) -> Type {
        if self.broken_words.contains(word) || word.is_empty() || node.has_error() {
            return Type::Unknown;
        }
        // The check of class names has better ideas for these.
        if word.starts_with(char::is_uppercase) && self.code.parent(node).is_some_and(|p| matches!(p.kind(), "method_invocation" | "field_access" | "method_reference")) {
            return Type::Unknown;
        }
        let alike = crate::checks::similar(word, self.reachable_names().iter().map(String::as_str));
        let details = match alike.is_empty() {
            true => format!("There is no variable, parameter or field called `{word}` that can be used here."),
            false => format!("There is no variable, parameter or field called `{word}` here. Maybe you meant {}.", super::list(&alike)),
        };
        self.error(node, format!("Cannot find '{word}'"), details);
        for n in alike {
            self.fix(Fix { title: format!("Change to {n}"), range: node.byte_range(), text: n });
        }
        Type::Unknown
    }

    /// A statement that is only an expression.
    pub(super) fn expression_statement(&mut self, node: Node<'a>) {
        let Some(e) = first(node) else { return };
        if e.kind() == "switch_expression" {
            self.switch(e, None, None);
            return;
        }
        self.expr(e, None);
        let strange = e.kind() == "parenthesized_expression" && self.code.src[e.end_byte()..].trim_start().starts_with('=');
        if !strange && !is_statement(e) && !node.has_error() && !matches!(e.kind(), "template_expression") {
            self.report(Rule::Syntax, e.byte_range(), Severity::Error, "This does nothing".into(), "It is only a value, and nothing happens with it. Maybe a call, an assignment or a `return` is missing.".into());
        }
    }
}

fn arguments_empty(call: Node) -> bool {
    crate::infer::arguments(call).is_empty()
}

/// Whether a switch in this place has to give a value.
fn is_value_place(parent: Node, switch: Node) -> bool {
    match parent.kind() {
        "block" | "constructor_body" | "switch_block_statement_group" | "labeled_statement" | "switch_rule" => false,
        "expression_statement" => parent.parent().is_some_and(|p| {
            // `case A -> switch (b) { ... };` gives a value if the one around does.
            p.kind() == "switch_rule" && p.parent().and_then(|b| b.parent()).is_some_and(|s| s.parent().is_some_and(|q| is_value_place(q, s)))
        }),
        "if_statement" | "while_statement" | "for_statement" | "do_statement" | "enhanced_for_statement" => parent.child_by_field_name("condition") == Some(switch),
        _ => true,
    }
}


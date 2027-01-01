//! Finds the values that paths name, and checks conditions.

use std::cmp::Ordering;

use crate::{
    condition::{Comparison, Operand, Operator, Part, Path},
    jvm::{Jvm, Local},
    show,
    wire::{Fault, Location, Value},
};

/// Classes inside classes inside classes.
const MAX_OUTER: usize = 20;

#[derive(Clone, Copy, Debug)]
pub struct Scope {
    pub thread: u64,
    pub frame: u64,
    pub at: Location,
}

/// The variables that have a value at this point, in the order of their
/// declaration.
pub fn locals(jvm: &mut Jvm, at: Location) -> Result<Vec<Local>, Fault> {
    match jvm.locals(at.class, at.method) {
        Ok(all) => {
            let is_visible = |v: &&Local| v.is_visible(at.index) && v.name != "this";
            let mut visible: Vec<Local> = all.iter().filter(is_visible).cloned().collect();
            visible.sort_by_key(|v| v.slot);
            Ok(visible)
        }
        Err(Fault::Vm(101 | 99)) => parameters(jvm, at),
        // A native method has no variables.
        Err(Fault::Vm(511)) => Ok(Vec::new()),
        Err(fault) => Err(fault),
    }
}

/// Libraries are often compiled without the names of variables, but the
/// parameters can be found through the method's signature.
fn parameters(jvm: &mut Jvm, at: Location) -> Result<Vec<Local>, Fault> {
    let methods = jvm.methods(at.class)?;
    let Some(method) = methods.iter().find(|m| m.id == at.method) else { return Ok(Vec::new()) };
    let mut slot = i32::from(!method.is_static);
    let mut parameters = Vec::new();
    for signature in parameter_types(&method.signature) {
        let size = if matches!(signature, "J" | "D") { 2 } else { 1 };
        parameters.push(Local {
            name: format!("arg{}", parameters.len()),
            signature: signature.into(),
            start: 0,
            length: u64::MAX,
            slot,
        });
        slot += size;
    }
    Ok(parameters)
}

/// The types in the brackets of `(I[Ljava/lang/String;)V`.
fn parameter_types(method: &str) -> Vec<&str> {
    let mut rest = method.strip_prefix('(').and_then(|m| m.split_once(')')).map_or("", |(types, _)| types);
    let mut types = Vec::new();
    while !rest.is_empty() {
        let element = rest.len() - rest.trim_start_matches('[').len();
        let end = match rest[element..].chars().next() {
            Some('L') => rest.find(';').map_or(rest.len(), |i| i + 1),
            Some(c) => element + c.len_utf8(),
            None => rest.len(),
        };
        let (first, others) = rest.split_at(end);
        types.push(first);
        rest = others;
    }
    types
}

/// The value and the signature of its declared type.
type Found = (Value, String);

pub fn find(jvm: &mut Jvm, scope: Scope, path: &Path) -> Result<Found, String> {
    let mut found = root(jvm, scope, &path.root)?;
    let mut name = path.root.clone();
    for part in &path.parts {
        let Value::Object { tag, id } = found.0 else {
            return Err(format!("`{name}` is not an object"));
        };
        if id == 0 {
            return Err(format!("`{name}` is null"));
        }
        match part {
            Part::Field(field) => {
                found = if tag == b'[' {
                    if field != "length" {
                        return Err(format!("An array has no field `{field}`"));
                    }
                    (Value::Int(jvm.array_length(id)? as i32), "I".into())
                } else {
                    show::field(jvm, id, field)?.ok_or_else(|| format!("`{name}` has no field `{field}`"))?
                };
                name = format!("{name}.{field}");
            }
            Part::Index(index) => {
                let (array, length, signature) = if tag == b'[' {
                    let class = jvm.class_of(id)?;
                    (id, jvm.array_length(id)?, jvm.signature(class)?.get(1..).unwrap_or_default().to_string())
                } else {
                    let items = show::items(jvm, id)?;
                    let (array, length) = items.ok_or_else(|| format!("`{name}` is not an array or array list"))?;
                    (array, length, "Ljava/lang/Object;".into())
                };
                if *index >= length {
                    return Err(format!("`{name}` has no index {index}, as its size is {length}"));
                }
                found = (jvm.array_values(array, *index, 1)?[0], signature);
                name = format!("{name}[{index}]");
            }
        }
    }
    Ok(found)
}

fn root(jvm: &mut Jvm, scope: Scope, name: &str) -> Result<Found, String> {
    // The newest one, in case the table lists an outer variable too.
    let local = locals(jvm, scope.at)?.into_iter().filter(|v| v.name == name).max_by_key(|v| v.start);
    if let Some(local) = local {
        let tag = local.signature.bytes().next().unwrap_or(b'L');
        return Ok((jvm.frame_values(scope.thread, scope.frame, &[(local.slot, tag)])?[0], local.signature));
    }
    let this = jvm.this(scope.thread, scope.frame)?;
    if name == "this" {
        return match this {
            Value::Object { id, .. } if id != 0 => {
                let class = jvm.class_of(id)?;
                Ok((this, jvm.signature(class)?.to_string()))
            }
            _ => Err("There is no `this` in a static method".into()),
        };
    }
    if let Some(found) = in_object(jvm, this, name)? {
        return Ok(found);
    }
    match in_static_fields(jvm, scope.at.class, name)? {
        Some(found) => Ok(found),
        None => Err(format!("There is no `{name}` here")),
    }
}

/// Looks in an object, and in the variables and outer objects that it has
/// captured if its class is a nested one.
fn in_object(jvm: &mut Jvm, this: Value, name: &str) -> Result<Option<Found>, Fault> {
    let mut object = this;
    for _ in 0..MAX_OUTER {
        let Value::Object { id, .. } = object else { break };
        if id == 0 {
            break;
        }
        for name in [name, &format!("val${name}")] {
            if let Some(found) = show::field(jvm, id, name)? {
                return Ok(Some(found));
            }
        }
        let class = jvm.class_of(id)?;
        let fields = jvm.fields(class)?;
        let Some(outer) = fields.iter().find(|f| f.name.starts_with("this$")) else { break };
        object = jvm.field_values(id, &[outer.id])?[0];
    }
    Ok(None)
}

fn in_static_fields(jvm: &mut Jvm, class: u64, name: &str) -> Result<Option<Found>, Fault> {
    let signature = jvm.signature(class)?;
    let mut outer = show::internal_name(&signature);
    let mut classes = vec![class];
    while let Some((next, _)) = outer.rsplit_once('$') {
        outer = next;
        classes.extend(jvm.classes_named(&format!("L{outer};"))?.first().map(|c| c.id));
    }
    for class in classes {
        for class in jvm.superclasses(class)? {
            if let Some(field) = jvm.fields(class)?.iter().find(|f| f.is_static && f.name == name) {
                return Ok(Some((jvm.static_value(class, field.id)?, field.signature.clone())));
            }
        }
    }
    Ok(None)
}

/// A value in the form in which it can be compared.
#[derive(Debug)]
enum Side {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    Null,
    Enum { id: u64, name: String },
    Object(u64),
}

pub fn holds(jvm: &mut Jvm, scope: Scope, condition: &[Comparison]) -> Result<bool, String> {
    for comparison in condition {
        let left = side(jvm, scope, &comparison.left);
        let right = side(jvm, scope, &comparison.right);
        let (left, right) = match (left, right) {
            (Ok(constant @ Side::Enum { .. }), Err(error)) => (named_constant(jvm, &constant, &comparison.right, error)?, constant),
            (Err(error), Ok(constant @ Side::Enum { .. })) => (named_constant(jvm, &constant, &comparison.left, error)?, constant),
            (left, right) => (left?, right?),
        };
        if !compare(&left, comparison.operator, &right)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Reads `Color.RED` or `RED` as a constant when it is compared with a `Color`.
fn named_constant(jvm: &mut Jvm, other: &Side, operand: &Operand, error: String) -> Result<Side, String> {
    let (Side::Enum { id, .. }, Operand::Path(path)) = (other, operand) else { return Err(error) };
    let name = match path.parts.last() {
        Some(Part::Field(name)) => name,
        Some(Part::Index(_)) => return Err(error),
        None => &path.root,
    };
    match show::field(jvm, *id, name)? {
        Some((Value::Object { id, .. }, _)) if id != 0 => Ok(Side::Enum { id, name: name.clone() }),
        _ => Err(error),
    }
}

fn side(jvm: &mut Jvm, scope: Scope, operand: &Operand) -> Result<Side, String> {
    Ok(match operand {
        Operand::Path(path) => {
            let (value, _) = find(jvm, scope, path)?;
            simplify(jvm, value)?
        }
        Operand::Int(n) => Side::Int(*n),
        Operand::Float(n) => Side::Float(*n),
        Operand::Text(text) => Side::Text(text.clone()),
        Operand::Bool(b) => Side::Bool(*b),
        Operand::Null => Side::Null,
    })
}

fn simplify(jvm: &mut Jvm, value: Value) -> Result<Side, Fault> {
    Ok(match value {
        Value::Void | Value::Object { id: 0, .. } => Side::Null,
        Value::Bool(b) => Side::Bool(b),
        Value::Char(n) => Side::Int(n.into()),
        Value::Byte(n) => Side::Int(n.into()),
        Value::Short(n) => Side::Int(n.into()),
        Value::Int(n) => Side::Int(n.into()),
        Value::Long(n) => Side::Int(n),
        Value::Float(n) => Side::Float(n.into()),
        Value::Double(n) => Side::Float(n),
        Value::Object { tag: b's', id } => Side::Text(jvm.string(id)?),
        Value::Object { tag: b'L', id } => match show::unbox(jvm, id)? {
            Some(Value::Object { .. }) | None => match show::enum_name(jvm, id)? {
                Some(name) => Side::Enum { id, name },
                None => Side::Object(id),
            },
            Some(primitive) => simplify(jvm, primitive)?,
        },
        Value::Object { id, .. } => Side::Object(id),
    })
}

/// Strings are equal if their text is, as nobody who writes `name == "x"` in
/// a breakpoint wants to know whether it is the same object.
fn compare(left: &Side, operator: Operator, right: &Side) -> Result<bool, String> {
    use Side::*;
    let order = match (left, right) {
        (Int(a), Int(b)) => Some(a.cmp(b)),
        (Int(a), Float(b)) => (*a as f64).partial_cmp(b),
        (Float(a), Int(b)) => a.partial_cmp(&(*b as f64)),
        (Float(a), Float(b)) => a.partial_cmp(b),
        _ if !matches!(operator, Operator::Equal | Operator::NotEqual) => {
            return Err("Only numbers can be compared with `<` and `>`".into());
        }
        _ => {
            let equal = match (left, right) {
                (Bool(a), Bool(b)) => a == b,
                (Text(a), Text(b)) => a == b,
                (Null, Null) => true,
                (Enum { id: a, .. } | Object(a), Enum { id: b, .. } | Object(b)) => a == b,
                (Enum { name, .. }, Text(text)) | (Text(text), Enum { name, .. }) => name == text,
                (Null, Text(_) | Enum { .. } | Object(_)) | (Text(_) | Enum { .. } | Object(_), Null) => false,
                // A boxed number that is not null loses its box above.
                (Null, Int(_) | Float(_) | Bool(_)) | (Int(_) | Float(_) | Bool(_), Null) => false,
                (Text(_), Object(_)) | (Object(_), Text(_)) => false,
                _ => return Err("Values of these two types can't be compared".into()),
            };
            equal.then_some(Ordering::Equal)
        }
    };
    Ok(match operator {
        Operator::Equal => order == Some(Ordering::Equal),
        Operator::NotEqual => order != Some(Ordering::Equal),
        Operator::Less => order == Some(Ordering::Less),
        Operator::Greater => order == Some(Ordering::Greater),
        Operator::LessOrEqual => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        Operator::GreaterOrEqual => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_types_are_split() {
        assert_eq!(parameter_types("(I[Ljava/lang/String;[[JZLa/B;)V"), ["I", "[Ljava/lang/String;", "[[J", "Z", "La/B;"]);
        assert!(parameter_types("()I").is_empty());
        assert_eq!(parameter_types("(La/B").len(), 0);
        assert_eq!(parameter_types("([)V"), ["["]);
    }

    #[test]
    fn numbers_compare_across_types() {
        use Operator::*;
        let check = |a, op, b| compare(&a, op, &b).unwrap();
        assert!(check(Side::Int(2), Less, Side::Float(2.5)));
        assert!(check(Side::Int(i64::MAX), Greater, Side::Int(i64::MAX - 1)));
        assert!(check(Side::Float(3.0), GreaterOrEqual, Side::Int(3)));
        assert!(!check(Side::Float(f64::NAN), Equal, Side::Float(f64::NAN)));
        assert!(check(Side::Float(f64::NAN), NotEqual, Side::Float(f64::NAN)));
        assert!(!check(Side::Float(f64::NAN), LessOrEqual, Side::Int(1)));
    }

    #[test]
    fn only_matching_types_compare() {
        use Operator::*;
        let text = |s: &str| Side::Text(s.into());
        assert!(compare(&text("a"), Equal, &text("a")).unwrap());
        assert!(compare(&text("a"), NotEqual, &Side::Null).unwrap());
        assert!(compare(&Side::Null, Equal, &Side::Null).unwrap());
        assert!(compare(&text("a"), Less, &text("b")).is_err());
        assert!(compare(&text("1"), Equal, &Side::Int(1)).is_err());
        assert!(compare(&Side::Bool(true), Equal, &Side::Int(1)).is_err());
    }
}

//! Values that are known without running anything, such as `A * 2 + 1`.

use tree_sitter::Node;

use super::Attr;
use crate::source::{children, text};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Constant {
    /// With true if it is a `long`.
    Int(i64, bool),
    Float(f64),
    Bool(bool),
    Text(String),
}

fn integer(src: &str) -> Option<Constant> {
    let long = src.ends_with(['l', 'L']);
    let src = src.replace('_', "").to_lowercase();
    let src = src.trim_end_matches('l');
    let (digits, base) = match src {
        s if s.starts_with("0x") => (&s[2..], 16),
        s if s.starts_with("0b") => (&s[2..], 2),
        s if s.len() > 1 && s.starts_with('0') => (&s[1..], 8),
        s => (s, 10),
    };
    let n = u64::from_str_radix(digits, base).ok()?;
    Some(if long { Constant::Int(n as i64, true) } else { Constant::Int(i64::from(u32::try_from(n).ok()? as i32), false) })
}

fn character(src: &str) -> Option<i64> {
    let inside = src.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inside.chars();
    match (chars.next()?, chars.next()) {
        (c, None) => Some(i64::from(u32::from(c))),
        ('\\', Some(c)) => Some(match c {
            'n' => 10,
            't' => 9,
            'r' => 13,
            'b' => 8,
            'f' => 12,
            's' => 32,
            '0'..='7' => i64::from_str_radix(&inside[1..], 8).ok()?,
            'u' => i64::from_str_radix(inside.trim_start_matches(['\\', 'u']), 16).ok()?,
            other => i64::from(u32::from(other)),
        }),
        _ => None,
    }
}

impl<'a> Attr<'_, 'a> {
    pub(super) fn constant(&self, node: Node<'a>) -> Option<Constant> {
        self.constant_of(node, 0)
    }

    fn constant_of(&self, node: Node<'a>, depth: u32) -> Option<Constant> {
        use Constant::{Bool, Float, Int, Text};
        if depth > 60 {
            return None;
        }
        let src = text(node, self.code.src);
        let of = |name: &str| self.constant_of(node.child_by_field_name(name)?, depth + 1);
        Some(match node.kind() {
            "parenthesized_expression" => self.constant_of(children(node).into_iter().find(|c| !c.kind().ends_with("comment"))?, depth + 1)?,
            "true" => Bool(true),
            "false" => Bool(false),
            "string_literal" if !src.starts_with("\"\"\"") => Text(src.trim_matches('"').to_owned()),
            "character_literal" => Int(character(src)?, false),
            kind if kind.ends_with("integer_literal") => integer(src)?,
            kind if kind.ends_with("floating_point_literal") => Float(src.replace('_', "").trim_end_matches(['f', 'F', 'd', 'D']).parse().ok()?),
            "identifier" => self.constant_name(node, src)?,
            "field_access" => self.constant_field(node)?,
            "cast_expression" => {
                let to = text(node.child_by_field_name("type")?, self.code.src);
                match (of("value")?, to) {
                    (Int(n, _), "long") => Int(n, true),
                    (Int(n, _), "int") => Int(i64::from(n as i32), false),
                    (Int(n, _), "short") => Int(i64::from(n as i16), false),
                    (Int(n, _), "byte") => Int(i64::from(n as i8), false),
                    (Int(n, _), "char") => Int(i64::from(n as u16), false),
                    (Int(n, _), "double" | "float") => Float(n as f64),
                    (Float(f), "double" | "float") => Float(f),
                    (Float(f), "int") => Int(i64::from(f as i32), false),
                    (Float(f), "long") => Int(f as i64, true),
                    (t @ Text(_), "String") => t,
                    _ => return None,
                }
            }
            "unary_expression" => match (text(node.child_by_field_name("operator")?, self.code.src), of("operand")?) {
                ("-", Int(n, true)) => Int(n.wrapping_neg(), true),
                ("-", Int(n, false)) => Int(i64::from((n as i32).wrapping_neg()), false),
                ("-", Float(f)) => Float(-f),
                ("+", other @ (Int(..) | Float(_))) => other,
                ("~", Int(n, long)) => Int(!n, long),
                ("!", Bool(b)) => Bool(!b),
                _ => return None,
            },
            "ternary_expression" => match of("condition")? {
                Bool(true) => of("consequence")?,
                Bool(false) => of("alternative")?,
                _ => return None,
            },
            "binary_expression" => {
                let sign = text(node.child_by_field_name("operator")?, self.code.src);
                combine(sign, of("left")?, of("right")?)?
            }
            _ => return None,
        })
    }
}

fn combine(sign: &str, a: Constant, b: Constant) -> Option<Constant> {
    use Constant::{Bool, Float, Int, Text};
    let shown = |c: &Constant| match c {
        Int(n, _) => n.to_string(),
        Float(f) => f.to_string(),
        Bool(b) => b.to_string(),
        Text(t) => t.clone(),
    };
    Some(match (a, b) {
        (a @ Text(_), b) | (a, b @ Text(_)) if sign == "+" => Text(shown(&a) + &shown(&b)),
        (Text(a), Text(b)) => match sign {
            "==" => Bool(a == b),
            "!=" => Bool(a != b),
            _ => return None,
        },
        (Bool(a), Bool(b)) => Bool(match sign {
            "&&" | "&" => a && b,
            "||" | "|" => a || b,
            "^" | "!=" => a != b,
            "==" => a == b,
            _ => return None,
        }),
        (Int(a, x), Int(b, y)) => {
            let long = if matches!(sign, "<<" | ">>" | ">>>") { x } else { x || y };
            let n = match sign {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" => a.checked_div(b)?,
                "%" => a.checked_rem(b)?,
                "&" => a & b,
                "|" => a | b,
                "^" => a ^ b,
                "<<" if long => a.wrapping_shl(b as u32),
                "<<" => i64::from((a as i32).wrapping_shl(b as u32)),
                ">>" if long => a.wrapping_shr(b as u32),
                ">>" => i64::from((a as i32).wrapping_shr(b as u32)),
                ">>>" if long => (a as u64).wrapping_shr(b as u32) as i64,
                ">>>" => i64::from((a as i32 as u32).wrapping_shr(b as u32) as i32),
                "<" => return Some(Bool(a < b)),
                ">" => return Some(Bool(a > b)),
                "<=" => return Some(Bool(a <= b)),
                ">=" => return Some(Bool(a >= b)),
                "==" => return Some(Bool(a == b)),
                "!=" => return Some(Bool(a != b)),
                _ => return None,
            };
            Int(if long { n } else { i64::from(n as i32) }, long)
        }
        (a, b) => {
            let number = |c: &Constant| match c {
                Int(n, _) => Some(*n as f64),
                Float(f) => Some(*f),
                _ => None,
            };
            let (a, b) = (number(&a)?, number(&b)?);
            match sign {
                "+" => Float(a + b),
                "-" => Float(a - b),
                "*" => Float(a * b),
                "/" => Float(a / b),
                "%" => Float(a % b),
                "<" => Bool(a < b),
                ">" => Bool(a > b),
                "<=" => Bool(a <= b),
                ">=" => Bool(a >= b),
                "==" => Bool(a == b),
                "!=" => Bool(a != b),
                _ => return None,
            }
        }
    })
}

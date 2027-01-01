//! Reads paths such as `player.items[2].name` and breakpoint conditions.

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Field(String),
    Index(usize),
}

/// The first part is the name of a variable or `this`.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub root: String,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operand {
    Path(Path),
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operator {
    Equal,
    NotEqual,
    Less,
    Greater,
    LessOrEqual,
    GreaterOrEqual,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub left: Operand,
    pub operator: Operator,
    pub right: Operand,
}

/// Comparisons that must all be true.
pub type Condition = Vec<Comparison>;

pub fn parse_path(text: &str) -> Result<Path, String> {
    let mut reader = Reader { rest: text };
    let path = reader.path()?;
    reader.end()?;
    Ok(path)
}

pub fn parse_condition(text: &str) -> Result<Condition, String> {
    let mut reader = Reader { rest: text };
    let mut condition = vec![reader.comparison()?];
    while reader.eat("&&") {
        condition.push(reader.comparison()?);
    }
    reader.end()?;
    Ok(condition)
}

struct Reader<'a> {
    rest: &'a str,
}

impl<'a> Reader<'a> {
    fn eat(&mut self, token: &str) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !accept(c)).unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }

    fn end(&mut self) -> Result<(), String> {
        match self.rest.trim_start() {
            "" => Ok(()),
            rest if rest.starts_with('(') => Err("Methods can't be called here".into()),
            rest => Err(format!("`{rest}` was not understood")),
        }
    }

    fn name(&mut self) -> Result<String, String> {
        self.rest = self.rest.trim_start();
        let name = self.take_while(|c| c.is_alphanumeric() || c == '_' || c == '$');
        match name.chars().next() {
            Some(c) if !c.is_numeric() => Ok(name.into()),
            _ if name.is_empty() && self.rest.is_empty() => Err("A name is missing at the end".into()),
            _ => Err(format!("A name is missing before `{name}{}`", self.rest)),
        }
    }

    fn path(&mut self) -> Result<Path, String> {
        let root = self.name()?;
        let mut parts = Vec::new();
        loop {
            if self.eat(".") {
                parts.push(Part::Field(self.name()?));
            } else if self.eat("[") {
                self.rest = self.rest.trim_start();
                let digits = self.take_while(|c| c.is_ascii_digit());
                let index = digits.parse().map_err(|_| "An index must be a whole number".to_string())?;
                if !self.eat("]") {
                    return Err("`]` is missing after an index".into());
                }
                parts.push(Part::Index(index));
            } else {
                return Ok(Path { root, parts });
            }
        }
    }

    fn comparison(&mut self) -> Result<Comparison, String> {
        self.rest = self.rest.trim_start();
        if !self.rest.starts_with("!=") && self.eat("!") {
            let left = Operand::Path(self.path()?);
            return Ok(Comparison { left, operator: Operator::Equal, right: Operand::Bool(false) });
        }
        let left = self.operand()?;
        let operators = [
            ("==", Operator::Equal),
            ("!=", Operator::NotEqual),
            ("<=", Operator::LessOrEqual),
            (">=", Operator::GreaterOrEqual),
            ("<", Operator::Less),
            (">", Operator::Greater),
        ];
        match operators.into_iter().find(|(token, _)| self.eat(token)) {
            Some((_, operator)) => Ok(Comparison { left, operator, right: self.operand()? }),
            // A boolean variable on its own.
            None if matches!(left, Operand::Path(_)) => {
                Ok(Comparison { left, operator: Operator::Equal, right: Operand::Bool(true) })
            }
            None => Err("A comparison such as `==` is missing".into()),
        }
    }

    fn operand(&mut self) -> Result<Operand, String> {
        self.rest = self.rest.trim_start();
        match self.rest.chars().next() {
            Some('"') => self.quoted('"').map(Operand::Text),
            Some('\'') => {
                let text = self.quoted('\'')?;
                let mut units = text.encode_utf16();
                match (units.next(), units.next()) {
                    (Some(unit), None) => Ok(Operand::Int(unit.into())),
                    _ => Err("`'` must contain one character".into()),
                }
            }
            Some(c) if c.is_ascii_digit() || c == '-' || c == '.' => self.number(),
            _ => {
                let path = self.path()?;
                Ok(match path.root.as_str() {
                    _ if !path.parts.is_empty() => Operand::Path(path),
                    "true" => Operand::Bool(true),
                    "false" => Operand::Bool(false),
                    "null" => Operand::Null,
                    _ => Operand::Path(path),
                })
            }
        }
    }

    fn number(&mut self) -> Result<Operand, String> {
        let negative = self.eat("-");
        self.rest = self.rest.trim_start();
        let start = self.rest;
        let mut before = ' ';
        let end = start
            .find(|c: char| {
                let exponent = (c == '-' || c == '+') && matches!(before, 'e' | 'E') && !start.starts_with("0x");
                before = c;
                !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || exponent)
            })
            .unwrap_or(start.len());
        let (token, rest) = start.split_at(end);
        self.rest = rest;
        let digits = token.replace('_', "").to_ascii_lowercase();
        let error = || format!("`{token}` is not a number");
        let sign = if negative { "-" } else { "" };
        if let Some(hex) = digits.strip_prefix("0x") {
            let hex = hex.strip_suffix('l').unwrap_or(hex);
            return i64::from_str_radix(&format!("{sign}{hex}"), 16).map(Operand::Int).map_err(|_| error());
        }
        if let Ok(int) = format!("{sign}{}", digits.strip_suffix('l').unwrap_or(&digits)).parse() {
            return Ok(Operand::Int(int));
        }
        // Rust would also read words such as `inf`.
        if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return Err(error());
        }
        if let Some(single) = digits.strip_suffix('f') {
            let single: f32 = format!("{sign}{single}").parse().map_err(|_| error())?;
            return Ok(Operand::Float(single.into()));
        }
        let double = digits.strip_suffix('d').unwrap_or(&digits);
        format!("{sign}{double}").parse().map(Operand::Float).map_err(|_| error())
    }

    fn quoted(&mut self, quote: char) -> Result<String, String> {
        let mut chars = self.rest.char_indices().skip(1);
        let mut text = String::new();
        while let Some((at, c)) = chars.next() {
            if c == quote {
                self.rest = &self.rest[at + c.len_utf8()..];
                return Ok(text);
            }
            if c != '\\' {
                text.push(c);
                continue;
            }
            text.push(match chars.next() {
                Some((_, 'n')) => '\n',
                Some((_, 't')) => '\t',
                Some((_, 'r')) => '\r',
                Some((_, '0')) => '\0',
                Some((_, c @ ('"' | '\'' | '\\'))) => c,
                Some((_, c)) => return Err(format!("`\\{c}` is not supported")),
                None => break,
            });
        }
        Err(format!("The closing `{quote}` is missing"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> Operand {
        Operand::Path(parse_path(text).unwrap())
    }

    #[test]
    fn paths_have_fields_and_indexes() {
        let path = parse_path(" player . items[2][10].größe_$1 ").unwrap();
        assert_eq!(path.root, "player");
        let field = |s: &str| Part::Field(s.into());
        assert_eq!(path.parts, [field("items"), Part::Index(2), Part::Index(10), field("größe_$1")]);
        assert_eq!(parse_path("this").unwrap().parts, []);
    }

    #[test]
    fn bad_paths_say_what_is_wrong() {
        for (text, problem) in [
            ("", "missing at the end"),
            ("a.", "missing at the end"),
            ("a[x]", "whole number"),
            ("a[-1]", "whole number"),
            ("a[99999999999999999999999]", "whole number"),
            ("a[1", "`]` is missing"),
            ("a.size()", "Methods"),
            ("a b", "`b`"),
            ("1a", "`1a`"),
        ] {
            let error = parse_path(text).unwrap_err();
            assert!(error.contains(problem), "{text}: {error}");
        }
    }

    #[test]
    fn conditions_compare_paths_and_literals() {
        let one = |text: &str| {
            let mut all = parse_condition(text).unwrap();
            assert_eq!(all.len(), 1, "{text}");
            all.remove(0)
        };
        for (token, operator) in [
            ("==", Operator::Equal),
            ("!=", Operator::NotEqual),
            ("<", Operator::Less),
            (">", Operator::Greater),
            ("<=", Operator::LessOrEqual),
            (">=", Operator::GreaterOrEqual),
        ] {
            let expected = Comparison { left: path("a.b"), operator, right: Operand::Int(-3) };
            assert_eq!(one(&format!("a.b{token}-3")), expected);
            assert_eq!(one(&format!(" a.b {token} - 3 ")), expected);
        }
        for (text, right) in [
            ("1_000L", Operand::Int(1000)),
            ("0xFF", Operand::Int(255)),
            ("-0x10", Operand::Int(-16)),
            ("1.5", Operand::Float(1.5)),
            (".5f", Operand::Float(0.5)),
            ("0.1f", Operand::Float(f64::from(0.1f32))),
            ("2d", Operand::Float(2.0)),
            ("1e-3", Operand::Float(0.001)),
            ("-9223372036854775808", Operand::Int(i64::MIN)),
            (r#""a \"b\" && c""#, Operand::Text("a \"b\" && c".into())),
            ("'x'", Operand::Int(120)),
            (r"'\n'", Operand::Int(10)),
            ("null", Operand::Null),
            ("true", Operand::Bool(true)),
            ("other.x", path("other.x")),
        ] {
            assert_eq!(one(&format!("v == {text}")).right, right);
        }
    }

    #[test]
    fn conditions_are_joined_and_can_be_single_booleans() {
        let all = parse_condition("i > 3&&name == \"x\" && ready && !done").unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!((&all[2].left, &all[2].right), (&path("ready"), &Operand::Bool(true)));
        assert_eq!((&all[3].left, &all[3].right), (&path("done"), &Operand::Bool(false)));
    }

    #[test]
    fn unknown_conditions_are_errors() {
        for text in ["", "a ==", "a == 1 ||  b == 2", "a = 1", "a.f() == 1", "a == 1 &&", "3", "a == \"x", "a == 'xy'", "a == 12abc", "a == -inf", "a + 1 == 2"] {
            assert!(parse_condition(text).is_err(), "{text}");
        }
    }
}

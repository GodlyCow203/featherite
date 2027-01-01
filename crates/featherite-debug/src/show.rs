//! Turns values into short text. Everything is read from fields, as calling a
//! method such as `toString` could change the program or block it.

use std::ops::Range;

use crate::{
    jvm::Jvm,
    wire::{Fault, Value},
    Variable,
};

const MAX_TEXT: usize = 200;
/// Children shown at once; larger arrays are divided into ranges.
const PAGE: usize = 100;
const MAX_FIELDS: usize = 500;
/// A collection can wrap another one, which can wrap another.
const MAX_WRAPPERS: usize = 4;
const MAX_COUNTER_CELLS: usize = 1024;

const BOXES: [&str; 8] = [
    "Ljava/lang/Integer;",
    "Ljava/lang/Long;",
    "Ljava/lang/Double;",
    "Ljava/lang/Float;",
    "Ljava/lang/Boolean;",
    "Ljava/lang/Character;",
    "Ljava/lang/Short;",
    "Ljava/lang/Byte;",
];

/// Something that can be expanded.
#[derive(Clone, Debug, PartialEq)]
pub enum Handle {
    Object(u64),
    Elements { array: u64, signature: String, range: Range<usize> },
}

/// Gives the UI numbers for handles.
pub trait Handles {
    fn add(&mut self, handle: Handle) -> u64;
}

/// Problems with a single value should not hide the values around it.
fn or_none<T>(result: Result<Option<T>, Fault>) -> Result<Option<T>, Fault> {
    match result {
        Err(fault @ (Fault::Lost | Fault::Silent)) => Err(fault),
        Err(_) => Ok(None),
        known => known,
    }
}

/// `La/b/C$D;` as `a.b.C.D`, and `[I` as `int[]`.
pub fn type_name(signature: &str) -> String {
    let element = signature.trim_start_matches('[');
    let name = match element {
        "I" => "int".into(),
        "J" => "long".into(),
        "Z" => "boolean".into(),
        "B" => "byte".into(),
        "C" => "char".into(),
        "S" => "short".into(),
        "F" => "float".into(),
        "D" => "double".into(),
        "V" => "void".into(),
        _ => with_dots(internal_name(element)),
    };
    name + &"[]".repeat(signature.len() - element.len())
}

/// `La/b/C;` as `a/b/C`.
pub fn internal_name(signature: &str) -> &str {
    signature.strip_prefix('L').and_then(|s| s.strip_suffix(';')).unwrap_or(signature)
}

/// Anonymous classes keep their `$1`, as `.1` would look like a number.
fn with_dots(name: &str) -> String {
    let mut text = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let separates = c == '/' || c == '$' && !text.is_empty() && chars.peek().is_some_and(|n| n.is_alphabetic());
        text.push(if separates { '.' } else { c });
    }
    text
}

fn short_name(signature: &str) -> String {
    let name = internal_name(signature);
    if name.contains("$$Lambda") {
        return "lambda".into();
    }
    with_dots(name.rsplit('/').next().unwrap_or(name))
}

fn shorten(text: &str) -> (&str, bool) {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => (&text[..end], true),
        None => (text, false),
    }
}

pub fn shorten_message(text: &str) -> String {
    let (start, cut) = shorten(text);
    format!("{start}{}", if cut { "…" } else { "" })
}

fn quote(text: &str) -> String {
    let (start, cut) = shorten(text);
    let mut quoted = String::from("\"");
    for c in start.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            _ if c.is_control() => quoted.extend(c.escape_default()),
            _ => quoted.push(c),
        }
    }
    if cut {
        quoted.push('…');
    }
    quoted + "\""
}

fn show_char(unit: u16) -> String {
    match char::from_u32(unit.into()) {
        Some('\'') => r"'\''".into(),
        Some('\\') => r"'\\'".into(),
        Some(c) if c.is_control() => format!("'{}'", c.escape_default()),
        Some(c) => format!("'{c}'"),
        // Half of a character that needs two.
        None => format!("'\\u{unit:04x}'"),
    }
}

/// Java writes `1.0` where Rust writes `1`, and large numbers with an exponent.
fn show_float(number: f64, shortest: String, exponent: String) -> String {
    if number.is_nan() {
        "NaN".into()
    } else if number.is_infinite() {
        if number > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if number != 0.0 && !(1e-3..1e7).contains(&number.abs()) {
        let (digits, power) = exponent.split_once('e').unwrap_or((&exponent, "0"));
        format!("{digits}{}E{power}", if digits.contains('.') { "" } else { ".0" })
    } else {
        shortest
    }
}

/// The text and what can be expanded.
pub fn show(jvm: &mut Jvm, value: Value) -> Result<(String, Option<Handle>), Fault> {
    let text = match value {
        Value::Void => "void".into(),
        Value::Bool(b) => b.to_string(),
        Value::Byte(n) => n.to_string(),
        Value::Short(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Long(n) => n.to_string(),
        Value::Char(unit) => show_char(unit),
        Value::Float(n) => show_float(n.into(), format!("{n:?}"), format!("{n:e}")),
        Value::Double(n) => show_float(n, format!("{n:?}"), format!("{n:e}")),
        Value::Object { id: 0, .. } => "null".into(),
        Value::Object { tag, id } => return show_object(jvm, tag, id),
    };
    Ok((text, None))
}

fn show_object(jvm: &mut Jvm, tag: u8, id: u64) -> Result<(String, Option<Handle>), Fault> {
    let object = Some(Handle::Object(id));
    match tag {
        b's' => {
            return match jvm.string(id) {
                Ok(text) => Ok((quote(&text), None)),
                Err(Fault::TooLarge) => Ok(("a String that is too long to show".into(), None)),
                Err(fault) => Err(fault),
            }
        }
        b'[' => {
            let class = jvm.class_of(id)?;
            let signature = jvm.signature(class)?;
            let element = signature.strip_prefix('[').ok_or(Fault::Garbled)?;
            let length = jvm.array_length(id)?;
            let name = short_name(element.trim_start_matches('['));
            let name = if name.len() == 1 { type_name(element.trim_start_matches('[')) } else { name };
            let more = "[]".repeat(element.len() - element.trim_start_matches('[').len());
            let elements = Handle::Elements { array: id, signature: element.into(), range: 0..length };
            return Ok((format!("{name}[{length}]{more}"), (length > 0).then_some(elements)));
        }
        b'c' => {
            let class = jvm.class_behind(id)?;
            return Ok((format!("class {}", type_name(&jvm.signature(class)?)), object));
        }
        b't' => {
            let name = jvm.thread_name(id)?;
            return Ok((format!("Thread {}", quote(&name)), object));
        }
        _ => {}
    }
    if let Some(value) = unbox(jvm, id)? {
        return show(jvm, value);
    }
    if let Some(name) = enum_name(jvm, id)? {
        return Ok((name, object));
    }
    let class = jvm.class_of(id)?;
    let name = short_name(&jvm.signature(class)?);
    if let Some((array, length)) = or_none(items(jvm, id))? {
        let elements = Handle::Elements { array, signature: "Ljava/lang/Object;".into(), range: 0..length };
        return Ok((format!("{name} (size {length})"), (length > 0).then_some(elements)));
    }
    if is_collection(jvm, class)? {
        if let Some(size) = or_none(size(jvm, id, MAX_WRAPPERS))? {
            return Ok((format!("{name} (size {size})"), object));
        }
    }
    let mut has_fields = false;
    for class in jvm.superclasses(class)? {
        has_fields |= jvm.fields(class)?.iter().any(|f| !f.is_static);
    }
    Ok((name, object.filter(|_| has_fields)))
}

/// The value inside an `Integer`, `Boolean` and so on.
pub fn unbox(jvm: &mut Jvm, object: u64) -> Result<Option<Value>, Fault> {
    let class = jvm.class_of(object)?;
    if !BOXES.contains(&&*jvm.signature(class)?) {
        return Ok(None);
    }
    Ok(field(jvm, object, "value")?.map(|(value, _)| value))
}

pub fn enum_name(jvm: &mut Jvm, object: u64) -> Result<Option<String>, Fault> {
    let class = jvm.class_of(object)?;
    if !inherits(jvm, class, "Ljava/lang/Enum;")? {
        return Ok(None);
    }
    match field(jvm, object, "name")? {
        Some((Value::Object { tag: b's', id }, _)) if id != 0 => Ok(Some(jvm.string(id)?)),
        _ => Ok(None),
    }
}

pub fn inherits(jvm: &mut Jvm, class: u64, signature: &str) -> Result<bool, Fault> {
    for class in jvm.superclasses(class)? {
        if &*jvm.signature(class)? == signature {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The value and type of a field, also of a static or inherited one.
pub fn field(jvm: &mut Jvm, object: u64, name: &str) -> Result<Option<(Value, String)>, Fault> {
    let class = jvm.class_of(object)?;
    for class in jvm.superclasses(class)? {
        if let Some(field) = jvm.fields(class)?.iter().find(|f| f.name == name) {
            let value = if field.is_static {
                jvm.static_value(class, field.id)?
            } else {
                jvm.field_values(object, &[field.id])?[0]
            };
            return Ok(Some((value, field.signature.clone())));
        }
    }
    Ok(None)
}

fn object_field(jvm: &mut Jvm, object: u64, name: &str) -> Result<Option<u64>, Fault> {
    Ok(match field(jvm, object, name)? {
        Some((Value::Object { id, .. }, _)) if id != 0 => Some(id),
        _ => None,
    })
}

fn number_field(jvm: &mut Jvm, object: u64, name: &str) -> Result<Option<i64>, Fault> {
    Ok(match field(jvm, object, name)? {
        Some((Value::Int(n), _)) => Some(n.into()),
        Some((Value::Long(n), _)) => Some(n),
        _ => None,
    })
}

/// The array behind a list that keeps its elements in one from the start,
/// and how many there are.
pub fn items(jvm: &mut Jvm, object: u64) -> Result<Option<(u64, usize)>, Fault> {
    let class = jvm.class_of(object)?;
    for class in jvm.superclasses(class)? {
        let (array, count) = match &*jvm.signature(class)? {
            "Ljava/util/ArrayList;" => ("elementData", Some("size")),
            "Ljava/util/Vector;" => ("elementData", Some("elementCount")),
            "Ljava/util/Arrays$ArrayList;" => ("a", None),
            "Ljava/util/ImmutableCollections$ListN;" => ("elements", None),
            "Ljava/util/concurrent/CopyOnWriteArrayList;" => ("array", None),
            _ => continue,
        };
        let Some(array) = object_field(jvm, object, array)? else { return Ok(None) };
        let length = jvm.array_length(array)?;
        let count = match count {
            Some(count) => number_field(jvm, object, count)?.and_then(|n| usize::try_from(n).ok()),
            None => Some(length),
        };
        // Another thread can be changing the list right now.
        return Ok(count.map(|count| (array, count.min(length))));
    }
    Ok(None)
}

fn is_collection(jvm: &mut Jvm, class: u64) -> Result<bool, Fault> {
    let mut left = jvm.superclasses(class)?;
    let mut seen = Vec::new();
    while let Some(class) = left.pop() {
        if seen.contains(&class) {
            continue;
        }
        seen.push(class);
        if matches!(&*jvm.signature(class)?, "Ljava/util/Collection;" | "Ljava/util/Map;") {
            return Ok(true);
        }
        left.extend(jvm.interfaces(class)?.iter());
    }
    Ok(false)
}

fn size(jvm: &mut Jvm, object: u64, wrappers: usize) -> Result<Option<i64>, Fault> {
    if let Some((_, length)) = items(jvm, object)? {
        return Ok(Some(length as i64));
    }
    let class = jvm.class_of(object)?;
    match &*jvm.signature(class)? {
        "Ljava/util/concurrent/ConcurrentHashMap;" => return concurrent_size(jvm, object),
        "Ljava/util/ArrayDeque;" => {
            let (head, tail) = (number_field(jvm, object, "head")?, number_field(jvm, object, "tail")?);
            let (Some(head), Some(tail), Some(array)) = (head, tail, object_field(jvm, object, "elements")?) else {
                return Ok(None);
            };
            let length = jvm.array_length(array)? as i64;
            return Ok((tail - head).checked_rem_euclid(length));
        }
        "Ljava/util/ImmutableCollections$Map1;" => return Ok(Some(1)),
        "Ljava/util/ImmutableCollections$List12;" | "Ljava/util/ImmutableCollections$Set12;" => {
            // With one element, the second is a plain `Object` as a marker.
            let Some(second) = object_field(jvm, object, "e1")? else { return Ok(Some(1)) };
            let class = jvm.class_of(second)?;
            return Ok(Some(if &*jvm.signature(class)? == "Ljava/lang/Object;" { 1 } else { 2 }));
        }
        _ => {}
    }
    if let Some(size) = number_field(jvm, object, "size")? {
        return Ok(Some(size));
    }
    if wrappers == 0 {
        return Ok(None);
    }
    // `HashSet` has a `map`, `TreeSet` an `m`, and the unmodifiable and
    // synchronized collections a `c` or `m`.
    for name in ["map", "m", "c", "al"] {
        if let Some(inner) = object_field(jvm, object, name)? {
            let class = jvm.class_of(inner)?;
            if is_collection(jvm, class)? {
                return size(jvm, inner, wrappers - 1);
            }
        }
    }
    Ok(None)
}

/// This map counts in several places, so that threads don't wait for each other.
fn concurrent_size(jvm: &mut Jvm, map: u64) -> Result<Option<i64>, Fault> {
    let Some(mut count) = number_field(jvm, map, "baseCount")? else { return Ok(None) };
    if let Some(cells) = object_field(jvm, map, "counterCells")? {
        let length = jvm.array_length(cells)?;
        if length > MAX_COUNTER_CELLS {
            return Ok(None);
        }
        for cell in jvm.array_values(cells, 0, length)? {
            if let Value::Object { id, .. } = cell {
                if id != 0 {
                    count += number_field(jvm, id, "value")?.unwrap_or(0);
                }
            }
        }
    }
    Ok(Some(count.max(0)))
}

/// Only fails if the connection does; a value that can't be read says why.
pub fn variable(
    jvm: &mut Jvm,
    handles: &mut dyn Handles,
    name: String,
    signature: &str,
    value: Result<Value, Fault>,
) -> Result<Variable, Fault> {
    let (value, handle) = match value.and_then(|v| show(jvm, v)) {
        Ok(shown) => shown,
        Err(fault @ (Fault::Lost | Fault::Silent)) => return Err(fault),
        Err(fault) => (format!("({fault})"), None),
    };
    Ok(Variable { name, ty: type_name(signature), value, children: handle.map(|h| handles.add(h)) })
}

pub fn children(jvm: &mut Jvm, handles: &mut dyn Handles, handle: Handle) -> Result<Vec<Variable>, Fault> {
    match handle {
        Handle::Object(object) => fields(jvm, handles, object),
        Handle::Elements { array, signature, range } if range.len() <= PAGE => {
            let values = jvm.array_values(array, range.start, range.len())?;
            let named = range.zip(values);
            named.map(|(i, v)| variable(jvm, handles, format!("[{i}]"), &signature, Ok(v))).collect()
        }
        Handle::Elements { array, signature, range } => {
            let part = part_size(range.len());
            let starts = range.clone().step_by(part);
            let part = |start: usize| {
                let range = start..(start + part).min(range.end);
                Variable {
                    name: format!("[{}..{}]", range.start, range.end - 1),
                    ty: type_name(&signature) + "[]",
                    value: String::new(),
                    children: Some(handles.add(Handle::Elements { array, signature: signature.clone(), range })),
                }
            };
            Ok(starts.map(part).collect())
        }
    }
}

/// The smallest parts that keep their number within a page.
fn part_size(length: usize) -> usize {
    let mut part = PAGE;
    while length.div_ceil(part) > PAGE {
        part *= PAGE;
    }
    part
}

fn fields(jvm: &mut Jvm, handles: &mut dyn Handles, object: u64) -> Result<Vec<Variable>, Fault> {
    let class = jvm.class_of(object)?;
    let mut fields = Vec::new();
    for class in jvm.superclasses(class)? {
        let own = jvm.fields(class)?;
        fields.extend(own.iter().filter(|f| !f.is_static).map(|f| (f.id, f.name.clone(), f.signature.clone())));
    }
    fields.truncate(MAX_FIELDS);
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<u64> = fields.iter().map(|(id, ..)| *id).collect();
    let values = jvm.field_values(object, &ids)?;
    let all = fields.into_iter().zip(values);
    all.map(|((_, name, signature), value)| variable(jvm, handles, name, &signature, Ok(value))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_written_like_in_java() {
        for (signature, name) in [
            ("I", "int"),
            ("[[J", "long[][]"),
            ("Ljava/lang/String;", "java.lang.String"),
            ("[La/Map$Entry;", "a.Map.Entry[]"),
            ("La/Main$1;", "a.Main$1"),
            ("L$Odd;", "$Odd"),
        ] {
            assert_eq!(type_name(signature), name);
        }
        assert_eq!(short_name("La/Map$Entry;"), "Map.Entry");
        assert_eq!(short_name("La/Main$$Lambda.0x0000;"), "lambda");
    }

    #[test]
    fn strings_are_quoted_and_shortened() {
        assert_eq!(quote("a \"b\"\n\\ é"), r#""a \"b\"\n\\ é""#);
        assert_eq!(quote(&"é".repeat(MAX_TEXT)).chars().count(), MAX_TEXT + 2);
        let long = quote(&"é".repeat(MAX_TEXT + 1));
        assert!(long.ends_with("é…\"") && long.chars().count() == MAX_TEXT + 3);
    }

    #[test]
    fn characters_and_fractions_look_like_java() {
        assert_eq!([97, 39, 10, 0xd800].map(show_char), ["'a'", r"'\''", r"'\n'", r"'\ud800'"]);
        let double = |n: f64| show_float(n, format!("{n:?}"), format!("{n:e}"));
        let shown = [1.0, -0.0, 0.1, 1e7, 1.5e-5, f64::NAN, f64::NEG_INFINITY].map(double);
        assert_eq!(shown, ["1.0", "-0.0", "0.1", "1.0E7", "1.5E-5", "NaN", "-Infinity"]);
    }

    #[test]
    fn arrays_are_divided_into_at_most_one_page() {
        for length in [101, 10_000, 10_001, 1_000_000, i32::MAX as usize] {
            let part = part_size(length);
            assert!(length.div_ceil(part) <= PAGE && length.div_ceil(part) > 1, "{length}");
        }
        assert_eq!(part_size(101), 100);
        assert_eq!(part_size(10_001), 10_000);
    }
}

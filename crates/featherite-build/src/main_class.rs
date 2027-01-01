//! Finds classes that can be started, by reading their source only.

use std::{iter::Peekable, str::CharIndices};

/// Full names of the classes in one source file that have a main method.
/// `stem` is the file name without `.java`.
pub fn find(source: &str, stem: &str) -> Vec<String> {
    let words = words(source);
    let mut package = String::new();
    let mut class = stem;
    let mut depth = 0;
    let mut is_static = false;
    let mut found: Vec<String> = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let next = |n: usize| words.get(i + n).copied().unwrap_or_default();
        match *word {
            "{" => depth += 1,
            "}" => depth -= 1,
            "package" if depth == 0 => {
                package = words[i + 1..].iter().take_while(|w| **w != ";").copied().collect();
                package.push('.');
            }
            "class" | "interface" | "enum" | "record" if depth == 0 && is_name(next(1)) => class = next(1),
            "static" => is_static = true,
            "void" if next(1) == "main" && next(2) == "(" => {
                let parameter = if next(3) == "final" { next(4) } else { next(3) };
                // Since Java 25, a file can have a main method without a class.
                let name = match depth {
                    0 => Some(stem),
                    1 if is_static && matches!(parameter, "String" | "java") => Some(class),
                    _ => None,
                };
                if let Some(name) = name.map(|n| format!("{package}{n}")).filter(|n| !found.contains(n)) {
                    found.push(name);
                }
            }
            _ => {}
        }
        if matches!(*word, "{" | "}" | ";") {
            is_static = false;
        }
    }
    found
}

fn is_name(word: &str) -> bool {
    word.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'))
}

/// Names and single characters, without comments and strings.
fn words(source: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut chars = source.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let rest = &source[at..];
        if rest.starts_with("//") {
            skip_to(&mut chars, at + rest.find('\n').unwrap_or(rest.len()));
        } else if rest.starts_with("/*") {
            skip_to(&mut chars, at + rest[2..].find("*/").map_or(rest.len(), |i| i + 4));
        } else if rest.starts_with("\"\"\"") {
            skip_to(&mut chars, at + 3);
            skip_string(&mut chars, source, "\"\"\"");
        } else if c == '"' {
            skip_string(&mut chars, source, "\"");
        } else if c == '\'' {
            skip_string(&mut chars, source, "'");
        } else if c.is_alphanumeric() || matches!(c, '_' | '$') {
            let is_end = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$'));
            let end = at + rest.find(is_end).unwrap_or(rest.len());
            words.push(&source[at..end]);
            skip_to(&mut chars, end);
        } else if !c.is_whitespace() {
            words.push(&source[at..at + c.len_utf8()]);
        }
    }
    words
}

fn skip_to(chars: &mut Peekable<CharIndices>, end: usize) {
    while chars.next_if(|(at, _)| *at < end).is_some() {}
}

fn skip_string(chars: &mut Peekable<CharIndices>, source: &str, quote: &str) {
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if source[at..].starts_with(quote) {
            return skip_to(chars, at + quote.len());
        } else if c == '\n' && quote.len() == 1 {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_methods_give_the_full_class_name() {
        let source = "package dev . sample;\n@A(x = {1}) public final class Main<T> {\n\
                      @Deprecated public static void main(final String... args) throws Exception {} }";
        assert_eq!(find(source, "Main"), ["dev.sample.Main"]);
        assert_eq!(find("class B{} class C { static public void main(String[] a){} }", "B"), ["C"]);
        assert_eq!(find("interface I { static void main(java.lang.String[] a){} }", "I"), ["I"]);
    }

    #[test]
    fn a_file_without_a_class_can_have_one() {
        assert_eq!(find("import java.util.*;\nvoid main() { IO.println(1); }", "Hello"), ["Hello"]);
    }

    #[test]
    fn look_alikes_are_ignored() {
        for source in [
            "class A { void main(String[] a) {} }",
            "class A { static void main(int a) {} }",
            "class A { static int x; void main(String[] a) {} }",
            "class A { /* static void main(String[] a) {} */ }",
            "class A { // static void main(String[] a) {}\n }",
            "class A { String s = \"}\\\" static void main(String[] a)\"; }",
            "class A { String s = \"\"\"\n } static \"void main(String[] a) {\n\"\"\"; }",
            "class A { char c = '\"'; } // \"",
            "class A { void f() { A.main(null); } static void mainly(String[] a) {} }",
            "/* never closed",
            "class A { String é = \"never closed",
        ] {
            assert!(find(source, "A").is_empty(), "{source}");
        }
    }
}

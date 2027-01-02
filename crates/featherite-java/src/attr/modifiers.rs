//! Which words can stand in front of what.

use tree_sitter::Node;

use super::Attr;
use crate::{
    checks::{Fix, Related},
    classfile::INTERFACE,
    infer::is_class,
    model::ClassInfo,
    source::{children, text},
};

const ACCESS: [&str; 3] = ["public", "protected", "private"];

/// Words that say the opposite of each other.
const CONFLICTS: &[(&str, &str)] = &[
    ("public", "protected"),
    ("public", "private"),
    ("protected", "private"),
    ("abstract", "final"),
    ("abstract", "private"),
    ("abstract", "static"),
    ("abstract", "native"),
    ("abstract", "synchronized"),
    ("abstract", "default"),
    ("default", "static"),
    ("default", "private"),
    ("final", "volatile"),
    ("sealed", "non-sealed"),
    ("sealed", "final"),
    ("final", "non-sealed"),
];

impl<'a> Attr<'_, 'a> {
    /// `class` is the one around, or None for a class that is in no other.
    pub(super) fn modifiers(&mut self, node: Node<'a>, class: Option<&ClassInfo>, local: bool) {
        let src = self.code.src;
        let list = children(node).into_iter().find(|c| c.kind() == "modifiers");
        let words: Vec<Node> = list.map_or(Vec::new(), |l| l.children(&mut l.walk()).filter(|c| !c.is_named()).collect());
        let interface = class.is_some_and(|c| c.flags & INTERFACE != 0);
        let has = |w: &str| words.iter().any(|n| text(*n, src) == w);
        let (what, allowed): (&str, &[&str]) = match node.kind() {
            "field_declaration" | "constant_declaration" if interface => ("a constant of an interface", &["public", "static", "final"]),
            "field_declaration" => ("a field", &["public", "protected", "private", "static", "final", "transient", "volatile"]),
            "method_declaration" if interface => ("a method of an interface", &["public", "private", "static", "abstract", "default", "strictfp"]),
            "method_declaration" => ("a method", &["public", "protected", "private", "static", "final", "abstract", "native", "synchronized", "strictfp"]),
            "constructor_declaration" | "compact_constructor_declaration" => ("a constructor", &ACCESS),
            "local_variable_declaration" | "formal_parameter" | "spread_parameter" | "catch_formal_parameter" | "resource" | "enhanced_for_statement" => ("a variable", &["final"]),
            kind => {
                let plain = kind == "class_declaration";
                match (kind, class.is_some(), local) {
                    ("class_declaration", _, true) => ("a class inside of a method", &["final", "abstract", "strictfp", "static", "sealed", "non-sealed"][..3]),
                    (_, _, true) => ("a type inside of a method", &["static", "final", "strictfp", "abstract"]),
                    _ if plain && class.is_none() => ("a class", &["public", "abstract", "final", "strictfp", "sealed", "non-sealed"]),
                    _ if plain => ("a class", &["public", "protected", "private", "static", "abstract", "final", "strictfp", "sealed", "non-sealed"]),
                    ("interface_declaration" | "annotation_type_declaration", false, _) => ("an interface", &["public", "abstract", "strictfp", "sealed", "non-sealed"]),
                    ("interface_declaration" | "annotation_type_declaration", true, _) => ("an interface", &["public", "protected", "private", "static", "abstract", "strictfp", "sealed", "non-sealed"]),
                    ("enum_declaration", false, _) => ("an enum", &["public", "strictfp"]),
                    ("enum_declaration", true, _) => ("an enum", &["public", "protected", "private", "static", "strictfp"]),
                    (_, false, _) => ("a record", &["public", "final", "strictfp"]),
                    _ => ("a record", &["public", "protected", "private", "static", "final", "strictfp"]),
                }
            }
        };
        let mut seen: Vec<Node> = Vec::new();
        for w in words.iter().copied() {
            let word = text(w, src).to_owned();
            let remove = Fix { title: format!("Remove {word}"), range: w.start_byte()..w.end_byte() + src[w.end_byte()..].len() - src[w.end_byte()..].trim_start_matches(' ').len(), text: String::new() };
            let conflict = seen.iter().copied().find(|o| {
                let other = text(*o, src);
                CONFLICTS.iter().any(|(a, b)| (*a == word && *b == other) || (*b == word && *a == other)) && !(is_class(node) && word.contains("static"))
            });
            if seen.iter().any(|o| text(*o, src) == word) {
                self.error(w, format!("'{word}' is there twice"), "Once is enough.".into());
                self.fix(remove);
            } else if !allowed.contains(&word.as_str()) || interface && is_class(node) && matches!(word.as_str(), "private" | "protected") {
                self.error(w, format!("'{word}' can't stand here"), format!("{}{} can be {}.", what[..1].to_uppercase(), &what[1..], allowed.iter().map(|a| format!("`{a}`")).collect::<Vec<_>>().join(", ")));
                self.fix(remove);
            } else if let Some(other) = conflict {
                let second = text(other, src).to_owned();
                // Abstract static classes are fine.
                if is_class(node) && (word == "static" || second == "static" || word == "private" || second == "private") && !(ACCESS.contains(&word.as_str()) && ACCESS.contains(&second.as_str())) {
                    seen.push(w);
                    continue;
                }
                let problem = self.error(w, format!("'{word}' and '{second}' don't go together"), "They say the opposite of each other, so only one of them can be right.".into());
                problem.related = Some(Related { range: other.byte_range(), note: "the other one".into() });
                self.fix(remove);
            }
            seen.push(w);
        }
        if node.kind() == "method_declaration" && !node.has_error() {
            self.method_body(node, class, interface, &has);
        }
    }

    /// Whether there has to be code.
    fn method_body(&mut self, node: Node<'a>, class: Option<&ClassInfo>, interface: bool, has: &dyn Fn(&str) -> bool) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let word = text(name, self.code.src).to_owned();
        let end = node.end_byte();
        match node.child_by_field_name("body") {
            Some(body) if has("abstract") => {
                self.error(name, format!("'{word}' is abstract, but has code"), "An abstract method only says what there is. Classes that extend this one write the code.".into());
                let _ = body;
            }
            Some(_) if has("native") => {
                self.error(name, format!("'{word}' is native, but has code"), "The code of a native method is in another language.".into());
            }
            Some(body) if interface && !has("default") && !has("static") && !has("private") => {
                self.error(name, format!("'{word}' needs 'default' to have code"), "Methods of an interface have no code, unless they are `default`, `static` or `private`.".into());
                let at = node.child_by_field_name("type").map_or(node.start_byte(), |t| t.start_byte());
                self.fix(Fix { title: "Make it default".into(), range: at..at, text: "default ".into() });
                let _ = body;
            }
            None if interface && (has("default") || has("static") || has("private")) => {
                self.error(name, format!("'{word}' has no code"), "Methods that are `default`, `static` or `private` need some.".into());
                self.fix(Fix { title: "Add a body".into(), range: end - 1..end, text: " {\n    }".into() });
            }
            None if !interface && !has("abstract") && !has("native") && self.code.src[..end].ends_with(';') => {
                self.error(name, format!("'{word}' has no code"), "Only abstract methods end like this. Write the code in `{ }`, or make the method abstract.".into());
                self.fix(Fix { title: "Add a body".into(), range: end - 1..end, text: " {\n    }".into() });
            }
            None if has("abstract") && class.is_some_and(|c| c.flags & (crate::classfile::ABSTRACT | INTERFACE | crate::classfile::ENUM) == 0) => {
                self.error(name, format!("'{word}' is abstract in a class that is not"), "Objects of this class could be made, and then the method would have no code. Make the class abstract, or write the code here.".into());
            }
            _ => {}
        }
    }
}

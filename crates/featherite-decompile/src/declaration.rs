//! Finds where a member is declared, so the editor can jump to it.

use featherite_java::{
    model::{ClassInfo, Method},
    source::SourceFile,
    syntax::JavaParser,
    types::simple_name,
};
use ropey::Rope;

/// Classes go by their internal name, such as `java/util/Map$Entry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Member {
    Class(String),
    Field { class: String, name: String },
    /// Constructors are called `<init>`. `params` are simple type names, such
    /// as `String` or `int[]`.
    Method { class: String, name: String, params: Vec<String> },
}

/// The byte offset of the member's name in `text`. An overload that doesn't
/// match exactly gives the closest one. Generated members, such as a default
/// constructor, give the class.
pub fn declaration(text: &str, member: &Member) -> Option<usize> {
    let tree = JavaParser::default().parse(&Rope::from_str(text));
    let file = SourceFile::read(&tree, text);
    let class = |name: &str| file.classes.iter().find(|c| c.name == name);
    match member {
        Member::Class(name) => class(name)?.at,
        Member::Field { class: c, name } => class(c)?.fields.iter().find(|f| f.name == *name)?.at,
        Member::Method { class: c, name, params } => method(class(c)?, name, params)?.at,
    }
}

fn method<'a>(class: &'a ClassInfo, name: &str, params: &[String]) -> Option<&'a Method> {
    let wanted: Vec<String> = params.iter().map(|p| simple(p)).collect();
    let score = |m: &Method| {
        let same = m.params.iter().zip(&wanted).filter(|(p, w)| simple(&p.ty.to_string()) == **w);
        (m.params.len() == wanted.len(), same.count())
    };
    // `max_by_key` prefers the last of equals, and the first reads better.
    class.methods.iter().rev().filter(|m| m.name == name).max_by_key(|m| score(m))
}

/// `java.util.Map.Entry<K, V>...` becomes `Entry[]`.
fn simple(ty: &str) -> String {
    let (mut out, mut depth) = (String::new(), 0_usize);
    for c in ty.replace("...", "[]").chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            c if depth == 0 && !c.is_whitespace() => out.push(c),
            _ => {}
        }
    }
    let name = simple_name(&out);
    name.rsplit('.').next().unwrap_or(name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn shop() -> String {
        std::fs::read_to_string(testing::fixtures().join("Shop.java")).unwrap()
    }

    /// The line from the found place on.
    fn line(text: &str, member: &Member) -> Option<String> {
        let at = declaration(text, member)?;
        Some(text[at..].lines().next().unwrap().to_owned())
    }

    fn method(class: &str, name: &str, params: &[&str]) -> Member {
        let params = params.iter().map(|p| (*p).to_owned()).collect();
        Member::Method { class: class.into(), name: name.into(), params }
    }

    #[test]
    fn finds_classes_and_fields() {
        let class = |n: &str| line(&shop(), &Member::Class(n.into()));
        assert!(class("fixture/Shop").unwrap().starts_with("Shop<T extends"));
        assert_eq!(class("fixture/Shop$Shelf$Slot").unwrap(), "Slot {}");
        assert_eq!(class("fixture/Other"), None);
        let field = |c: &str, n: &str| line(&shop(), &Member::Field { class: c.into(), name: n.into() });
        assert_eq!(field("fixture/Shop", "last").unwrap(), "last;");
        assert_eq!(field("fixture/Shop$Color", "RED").unwrap(), "RED,");
        assert_eq!(field("fixture/Shop", "weight"), None);
    }

    #[test]
    fn finds_the_right_overload() {
        let sell = |params: &[&str]| line(&shop(), &method("fixture/Shop", "sell", params)).unwrap();
        assert_eq!(sell(&["int"]), "sell(int count) {");
        assert_eq!(sell(&["String", "int[]"]), "sell(String name, int[] counts) {");
        assert_eq!(sell(&["java.util.List<T>"]), "sell(List<T> all) {");
        assert_eq!(sell(&["Object"]), "sell(int count) {");
        assert_eq!(sell(&["a", "b", "c"]), "sell(int count) {");
        let group = method("fixture/Shop", "group", &["Function", "String[]"]);
        assert!(line(&shop(), &group).unwrap().starts_with("group("));
    }

    #[test]
    fn constructors_lead_to_the_constructor_or_the_class() {
        assert_eq!(line(&shop(), &method("fixture/Shop", "<init>", &["int"])).unwrap(), "Shop(int size) {");
        let generated = method("fixture/Shop$Shelf$Slot", "<init>", &[]);
        assert_eq!(line(&shop(), &generated).unwrap(), "Slot {}");
    }

    #[test]
    fn works_in_an_outline() {
        let text = std::fs::read_to_string(testing::fixtures().join("Shop.outline")).unwrap();
        let found = line(&text, &method("fixture/Shop", "sell", &["List"])).unwrap();
        assert!(found.starts_with("sell(List<T> all)"));
        let found = line(&text, &method("fixture/Shop$Till", "<init>", &["double"])).unwrap();
        assert!(found.starts_with("Till(double d)"));
    }

    #[test]
    fn type_names_are_simplified() {
        assert_eq!(simple("java.util.Map.Entry<K, java.util.List<V>>..."), "Entry[]");
        assert_eq!(simple("java/util/Map$Entry[][]"), "Entry[][]");
    }
}

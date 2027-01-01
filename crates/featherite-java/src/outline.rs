//! The classes, methods and fields of a file, for a structure view.

use tree_sitter::{Node, Tree};

use crate::{
    infer::is_class,
    source::{children, params, read_type, text, with_dimensions},
    types::Type,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineKind {
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
    Constructor,
    Method,
    Field,
    EnumConstant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineItem {
    /// Such as `find(String name): Npc`.
    pub text: String,
    pub kind: OutlineKind,
    /// Byte offset of the name.
    pub at: usize,
    pub children: Vec<OutlineItem>,
}

/// Everything declared in the file, in source order. Also works for files
/// with syntax errors, as far as they can be read.
pub fn outline(tree: &Tree, src: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for node in children(tree.root_node()) {
        add(node, src, &mut out);
    }
    out
}

fn add(node: Node, src: &str, out: &mut Vec<OutlineItem>) {
    let item = |name: Node, text: String, kind| {
        OutlineItem { text, kind, at: name.start_byte(), children: Vec::new() }
    };
    let typed = |of: Node, ty: Node| read_type(ty, src).map(|t| shown(&with_dimensions(t, of, src)));
    let name = node.child_by_field_name("name");
    match node.kind() {
        _ if is_class(node) => {
            let Some(name) = name else { return };
            let kind = match node.kind() {
                "interface_declaration" => OutlineKind::Interface,
                "enum_declaration" => OutlineKind::Enum,
                "record_declaration" => OutlineKind::Record,
                "annotation_type_declaration" => OutlineKind::Annotation,
                _ => OutlineKind::Class,
            };
            let mut label = text(name, src).to_owned();
            if kind == OutlineKind::Record {
                label.push_str(&parameters(node, src));
            }
            let mut class = item(name, label, kind);
            for member in node.child_by_field_name("body").map_or_else(Vec::new, children) {
                add(member, src, &mut class.children);
            }
            out.push(class);
        }
        "method_declaration" | "annotation_type_element_declaration" => {
            let (Some(name), Some(ty)) = (name, node.child_by_field_name("type")) else { return };
            let ty = typed(node, ty).unwrap_or_default();
            let label = format!("{}{}: {ty}", text(name, src), parameters(node, src));
            out.push(item(name, label, OutlineKind::Method));
        }
        "constructor_declaration" | "compact_constructor_declaration" => {
            let Some(name) = name else { return };
            let list = if node.kind() == "constructor_declaration" {
                parameters(node, src)
            } else {
                String::new()
            };
            out.push(item(name, format!("{}{list}", text(name, src)), OutlineKind::Constructor));
        }
        "field_declaration" | "constant_declaration" => {
            let Some(ty) = node.child_by_field_name("type") else { return };
            for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                let Some(name) = d.child_by_field_name("name") else { continue };
                let ty = typed(d, ty).unwrap_or_default();
                out.push(item(name, format!("{}: {ty}", text(name, src)), OutlineKind::Field));
            }
        }
        "enum_constant" => {
            let Some(name) = name else { return };
            let mut constant = item(name, text(name, src).to_owned(), OutlineKind::EnumConstant);
            for member in node.child_by_field_name("body").map_or_else(Vec::new, children) {
                add(member, src, &mut constant.children);
            }
            out.push(constant);
        }
        // Broken code around a declaration should not make it disappear.
        "enum_body_declarations" | "ERROR" => {
            for member in children(node) {
                add(member, src, out);
            }
        }
        _ => {}
    }
}

/// The type as written, but without the packages in front of class names.
fn shown(ty: &Type) -> String {
    ty.map_classes(&mut |name| {
        let class = name.char_indices().find(|(i, c)| {
            c.is_uppercase() && (*i == 0 || name[..*i].ends_with('.'))
        });
        Type::class(class.map_or(name, |(i, _)| &name[i..]))
    })
    .to_string()
}

fn parameters(node: Node, src: &str) -> String {
    let (params, varargs) = params(node, src);
    let last = params.len().wrapping_sub(1);
    let all: Vec<String> = params
        .iter()
        .enumerate()
        .map(|(i, p)| match &p.ty {
            Type::Array(inner) if varargs && i == last => format!("{}... {}", shown(inner), p.name),
            ty => format!("{} {}", shown(ty), p.name),
        })
        .collect();
    format!("({})", all.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::JavaParser;

    /// One line per item, indented by nesting.
    fn shown_outline(src: &str) -> Vec<String> {
        fn lines(items: &[OutlineItem], depth: usize, src: &str, out: &mut Vec<String>) {
            for i in items {
                let name: String =
                    src[i.at..].chars().take_while(|c| c.is_alphanumeric()).collect();
                assert!(i.text.starts_with(&name) && !name.is_empty(), "{i:?}");
                out.push(format!("{}{:?} {}", "  ".repeat(depth), i.kind, i.text));
                lines(&i.children, depth + 1, src, out);
            }
        }
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        let mut out = Vec::new();
        lines(&outline(&tree, src), 0, src, &mut out);
        out
    }

    #[test]
    fn classes_with_members_in_order() {
        let src = "package p; import java.util.*; public class A<T> {
            private int n, m[] = {};
            A(int n) {}
            java.util.Map.Entry<String, List<T>> find(String name, int... counts) { int local; return null; }
            static class In { void go() {} }
            Object last;
        }
        interface I { int MAX = 1; boolean is(T[] a); }";
        assert_eq!(
            shown_outline(src),
            [
                "Class A",
                "  Field n: int",
                "  Field m: int[]",
                "  Constructor A(int n)",
                "  Method find(String name, int... counts): Map.Entry<String, List<T>>",
                "  Class In",
                "    Method go(): void",
                "  Field last: Object",
                "Interface I",
                "  Field MAX: int",
                "  Method is(T[] a): boolean",
            ]
        );
    }

    #[test]
    fn enums_records_and_annotations() {
        let src = "enum E { A, B { void x() {} }; int n; E() {} } record R(int a, String b) { R { } } @interface M { int value() default 1; }";
        assert_eq!(
            shown_outline(src),
            [
                "Enum E",
                "  EnumConstant A",
                "  EnumConstant B",
                "    Method x(): void",
                "  Field n: int",
                "  Constructor E()",
                "Record R(int a, String b)",
                "  Constructor R",
                "Annotation M",
                "  Method value(): int",
            ]
        );
    }

    #[test]
    fn unfinished_code_keeps_what_can_be_read() {
        let lines = shown_outline("class A { int a; void f() { foo. } void g() {} int b; }");
        for name in ["Class A", "  Field a: int"] {
            assert!(lines.iter().any(|l| l == name), "{lines:?}");
        }
        assert!(shown_outline("").is_empty());
    }
}

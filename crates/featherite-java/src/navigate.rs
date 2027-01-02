//! Finds out what the name at a position refers to, and where that is
//! declared. Go to definition, find usages and rename are built on this.

use std::path::{Path, PathBuf};

use tree_sitter::Node;

use crate::{
    classfile::{ABSTRACT, ANNOTATION, ENUM, FINAL, INTERFACE, PRIVATE, PROTECTED, PUBLIC, STATIC},
    infer::{is_class, Code, Meaning},
    model::{ClassInfo, Field, Method},
    source::text,
    types::{simple_name, Type},
    workspace::{Scope, Workspace},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A variable or parameter, identified by where it is declared.
    Local { name: String, at: usize, ty: Option<Type> },
    Class(String),
    Field { class: String, field: Field },
    Method { class: String, method: Method },
}

impl Target {
    pub fn name(&self) -> &str {
        match self {
            Self::Local { name, .. } => name,
            Self::Class(class) => simple_name(class),
            Self::Method { class, method } if method.name == "<init>" => simple_name(class),
            Self::Method { method, .. } => &method.name,
            Self::Field { field, .. } => &field.name,
        }
    }

    /// Whether both mean the same declaration. Types may differ, because
    /// type arguments are filled in where a generic member is used.
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local { at: a, .. }, Self::Local { at: b, .. }) => a == b,
            (Self::Class(a), Self::Class(b)) => a == b,
            (Self::Field { class: a, field: f }, Self::Field { class: b, field: g }) => {
                a == b && f.name == g.name
            }
            (Self::Method { class: a, method: m }, Self::Method { class: b, method: n }) => {
                let same_place = m.at.is_some() && m.at == n.at;
                let same_shape = m.at.is_none() && n.at.is_none() && m.params.len() == n.params.len();
                a == b && m.name == n.name && (same_place || same_shape)
            }
            _ => false,
        }
    }

    /// The declaration as one line of Java.
    pub fn describe(&self, ws: &Workspace) -> String {
        match self {
            Self::Local { name, ty, .. } => {
                ty.as_ref().map_or_else(|| name.clone(), |t| format!("{t} {name}"))
            }
            Self::Class(name) => ws.class(name).map_or_else(|| name.replace('/', "."), |c| class_line(&c)),
            Self::Field { class, field } => {
                let owner = simple_name(class);
                format!("{}{} {owner}.{}", words(field.flags), field.ty, field.name)
            }
            Self::Method { class, method } => {
                let owner = simple_name(class);
                if method.name == "<init>" {
                    return format!("{}{owner}{}", words(method.flags), method.params_text());
                }
                let (flags, ret) = (words(method.flags), &method.ret);
                format!("{flags}{ret} {owner}.{}{}", method.name, method.params_text())
            }
        }
    }
}

impl Target {
    /// Like `describe`, but a class also shows what it builds on.
    pub fn describe_fully(&self, ws: &Workspace) -> String {
        let Self::Class(name) = self else { return self.describe(ws) };
        let Some(class) = ws.class(name) else { return self.describe(ws) };
        let mut out = class_line(&class);
        if !class.type_params.is_empty() {
            let names: Vec<&str> = class.type_params.iter().map(|p| p.name.as_str()).collect();
            out += &format!("<{}>", names.join(", "));
        }
        let is_interface = |t: &Type| {
            matches!(t, Type::Class { name, .. } if ws.class(name).is_some_and(|c| c.flags & INTERFACE != 0))
        };
        // These are true for everything of that kind.
        let known = ["java.lang.Object", "Object", "Enum", "Record", "Annotation"];
        let shown = |t: &&Type| {
            let text = t.to_string();
            !known.contains(&text.split('<').next().unwrap_or(&text))
        };
        let (interfaces, classes): (Vec<&Type>, Vec<&Type>) = class.supers.iter().filter(shown).partition(|t| is_interface(t));
        let list = |types: &[&Type]| types.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        if !classes.is_empty() {
            out += &format!("\n    extends {}", list(&classes));
        }
        if !interfaces.is_empty() {
            let word = if class.flags & INTERFACE != 0 { "extends" } else { "implements" };
            out += &format!("\n    {word} {}", list(&interfaces));
        }
        out
    }

    /// The same member in the classes that this one builds on, the closest
    /// first. Their description counts if this one has none.
    pub fn inherited(&self, ws: &Workspace) -> Vec<Self> {
        let Self::Method { class, method } = self else { return Vec::new() };
        if method.name == "<init>" {
            return Vec::new();
        }
        let ty = Type::Class { name: class.clone(), args: Vec::new() };
        let others = ws.hierarchy(&ty).into_iter().map(|(c, _)| c).filter(|c| c.name != *class);
        let same = others.filter_map(|c| {
            let fits = |m: &&Method| m.name == method.name && m.params.len() == method.params.len();
            let method = c.methods.iter().find(fits)?.clone();
            Some(Self::Method { class: c.name.clone(), method })
        });
        same.collect()
    }
}

fn words(flags: u16) -> String {
    [
        (PUBLIC, "public "),
        (PROTECTED, "protected "),
        (PRIVATE, "private "),
        (STATIC, "static "),
        (FINAL, "final "),
    ]
    .iter()
    .filter(|(bit, _)| flags & bit != 0)
    .map(|(_, word)| *word)
    .collect()
}

fn class_line(c: &ClassInfo) -> String {
    let kind = match c.flags {
        f if f & ANNOTATION != 0 => "@interface",
        f if f & INTERFACE != 0 => "interface",
        f if f & ENUM != 0 => "enum",
        f if f & ABSTRACT != 0 => "abstract class",
        _ => "class",
    };
    let access = words(c.flags & (PUBLIC | PROTECTED | PRIVATE));
    format!("{access}{kind} {}", c.name.replace(['/', '$'], "."))
}

/// What the name at byte offset `at` refers to.
pub fn target_at(code: &Code, at: usize) -> Option<Target> {
    let node = code.node_at(at).filter(|n| n.kind().ends_with("identifier"))?;
    target_of(code, node)
}

/// The package that is named at `at`, up to there: `org/bukkit` in the middle
/// of `org.bukkit.event.Event`.
pub fn package_at(code: &Code, at: usize) -> Option<String> {
    let node = code.node_at(at).filter(|n| n.kind().ends_with("identifier"))?;
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let start = code.src[..node.start_byte()].rfind(|c| !is_name(c)).map_or(0, |i| i + 1);
    let path = code.src.get(start..node.end_byte())?.trim_matches('.').replace('.', "/");
    let below = format!("{path}/");
    let known = code.ws.class_path().below(&below).next().is_some() || code.ws.files().any(|(_, f)| f.package == path || f.package.starts_with(&below));
    known.then_some(path)
}

pub fn target_of(code: &Code, node: Node) -> Option<Target> {
    let name = text(node, code.src);
    let parent = node.parent()?;
    let is = |field: &str| parent.child_by_field_name(field) == Some(node);
    match parent.kind() {
        _ if is_class(parent) && is("name") => code.class_around(parent).map(Target::Class),
        "method_declaration" | "constructor_declaration" | "annotation_type_element_declaration"
            if is("name") =>
        {
            let class = code.class_around(parent)?;
            let info = code.ws.class(&class)?;
            let method = info.methods.iter().find(|m| m.at == Some(node.start_byte()))?.clone();
            Some(Target::Method { class, method })
        }
        "enum_constant" if is("name") => declared_field(code, parent, name),
        "variable_declarator" if is("name") => {
            let owner = parent.parent()?;
            if matches!(owner.kind(), "field_declaration" | "constant_declaration") {
                declared_field(code, owner, name)
            } else {
                // A variable is in reach right after its own declaration.
                local(code, owner.end_byte(), name)
            }
        }
        "method_invocation" if is("name") => {
            let call = code.call(parent)?;
            Some(Target::Method { class: call.owner.name.clone(), method: call.method })
        }
        "method_reference" if parent.named_child(0) != Some(node) => {
            let ty = match code.meaning(parent.named_child(0)?)? {
                Meaning::Value(ty) => ty,
                Meaning::Class(class) => Type::class(class),
                Meaning::Package(_) => return None,
            };
            let (owner, method) =
                code.ws.members(&ty).methods.iter().find(|(_, m)| m.name == name)?.clone();
            Some(Target::Method { class: owner.name.clone(), method })
        }
        "field_access" if is("field") => {
            let ty = match code.meaning(parent.child_by_field_name("object")?)? {
                Meaning::Value(ty) => Some(ty),
                Meaning::Class(class) => Some(Type::class(class)),
                Meaning::Package(_) => None,
            };
            if let Some((owner, field)) = ty.and_then(|t| code.field_of(&t, name)) {
                return Some(Target::Field { class: owner.name.clone(), field });
            }
            class_meaning(code, parent)
        }
        "scoped_identifier" | "scoped_type_identifier" if parent.named_child(0) != Some(node) => {
            class_meaning(code, parent).or_else(|| static_import(code, parent, name))
        }
        "object_creation_expression" if is("type") => {
            // `new Foo(1)` leads to the constructor when it is written out.
            let call = code.call(parent);
            let written = call.filter(|c| c.owner.at.is_some() && c.method.at != c.owner.at);
            written
                .map(|c| Target::Method { class: c.owner.name.clone(), method: c.method })
                .or_else(|| class_meaning(code, node))
        }
        _ => {
            if node.kind() == "type_identifier" {
                return class_meaning(code, node);
            }
            local(code, node.end_byte(), name)
                .or_else(|| {
                    let constant = code.switch_constant(node, name);
                    let (owner, field) = constant.or_else(|| code.field_around(node, name))?;
                    Some(Target::Field { class: owner.name.clone(), field })
                })
                .or_else(|| class_meaning(code, node))
        }
    }
}

fn declared_field(code: &Code, node: Node, name: &str) -> Option<Target> {
    let class = code.class_around(node)?;
    let field = code.ws.class(&class)?.fields.iter().find(|f| f.name == name)?.clone();
    Some(Target::Field { class, field })
}

fn local(code: &Code, at: usize, name: &str) -> Option<Target> {
    let found = code.local(at, name)?;
    Some(Target::Local { name: found.name, at: found.at, ty: found.ty })
}

fn class_meaning(code: &Code, node: Node) -> Option<Target> {
    match code.meaning(node)? {
        Meaning::Class(name) => Some(Target::Class(name)),
        _ => {
            let class = code.class_around(node);
            let scope = Scope { file: code.file, class: class.as_deref() };
            let name = text(node, code.src);
            code.ws.resolve_class(name, scope).map(Target::Class)
        }
    }
}

fn static_import(code: &Code, node: Node, name: &str) -> Option<Target> {
    let class = code.ws.qualified(text(node, code.src).rsplit_once('.')?.0)?;
    let members = code.ws.members(&Type::class(&class));
    if let Some((c, method)) = members.methods.iter().find(|(_, m)| m.name == name).cloned() {
        return Some(Target::Method { class: c.name.clone(), method });
    }
    let (c, field) = members.fields.iter().find(|(_, f)| f.name == name)?.clone();
    Some(Target::Field { class: c.name.clone(), field })
}

/// File and byte offset of a declaration. None for library classes, which
/// have no source in the project.
pub fn place(ws: &Workspace, current: &Path, target: &Target) -> Option<(PathBuf, usize)> {
    let (class, at) = match target {
        Target::Local { at, .. } => return Some((current.to_owned(), *at)),
        Target::Class(class) => (class, ws.class(class)?.at),
        Target::Field { class, field } => (class, field.at),
        Target::Method { class, method } => (class, method.at),
    };
    Some((ws.source_of(class)?.to_owned(), at?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, syntax::JavaParser, workspace::tests::project};

    const HELPER: &str = "package other; public class Helper { public int size; public Helper(int a) {} public Helper() {} public static Helper make(String s) { return null; } public static Helper make(int i) { return null; } }";

    /// Follows the name at `|`. Returns the file, the text there, and the
    /// description.
    fn follow(src: &str) -> (Option<(String, String)>, String) {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        let mut files = LIBRARY.to_vec();
        files.extend([("Helper.java", HELPER), ("T.java", &src)]);
        let ws = project(&files);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&src));
        let path = Path::new("T.java");
        let code = Code::new(&ws, ws.file(path).unwrap(), &src, &tree);
        let target = target_at(&code, at).expect("something is found");
        let place = place(&ws, path, &target).map(|(path, at)| {
            let path = path.to_string_lossy().into_owned();
            let text = files.iter().find(|f| f.0 == path).unwrap().1;
            (path, text[at..].chars().take(14).collect())
        });
        (place, target.describe(&ws))
    }

    fn goes_to(src: &str, file: &str, text: &str) {
        let (place, _) = follow(src);
        assert_eq!(place, Some((file.to_owned(), text.to_owned())), "in {src}");
    }

    #[test]
    fn locals_and_parameters() {
        goes_to("class T { void f(int abc) { int y = a|bc; } }", "T.java", "abc) { int y =");
        goes_to("class T { void f() { int abc = 1; { abc|++; } } }", "T.java", "abc = 1; { abc");
        goes_to("class T { void f() { int a|bc = 1; } }", "T.java", "abc = 1; } }");
        goes_to("class T { void f() { for (int a|b = 0;;) {} } }", "T.java", "ab = 0;;) {} }");
        goes_to("class T { void f(int a|b) { } }", "T.java", "ab) { } }");
    }

    #[test]
    fn members_of_other_files() {
        let t = |body: &str| format!("import other.Helper; class T {{ void f(Helper h) {{ {body} }} }}");
        goes_to(&t("h.si|ze = 1;"), "Helper.java", "size; public H");
        goes_to(&t("Helper.ma|ke(5);"), "Helper.java", "make(int i) { ");
        goes_to(&t("Helper.ma|ke(\"a\");"), "Helper.java", "make(String s)");
        goes_to(&t("new Hel|per(1);"), "Helper.java", "Helper(int a) ");
        goes_to(&t("Hel|per x;"), "Helper.java", "Helper { publi");
        goes_to("import other.Hel|per; class T {}", "Helper.java", "Helper { publi");
    }

    #[test]
    fn own_members_and_declarations() {
        goes_to("class T { int n; void f() { n| = 2; } }", "T.java", "n; void f() { ");
        goes_to("class T { void go() { go|(); } }", "T.java", "go() { go(); }");
        goes_to("class T|x { }", "T.java", "Tx { }");
        goes_to("enum T { A, B; T f() { return B|; } }", "T.java", "B; T f() { ret");
    }

    #[test]
    fn enum_constants_in_switch_cases() {
        let src = "enum Color { RED, BLUE } class T { int RED; void f(Color c) { switch (c) { case R|ED -> {} default -> {} } } }";
        goes_to(src, "T.java", "RED, BLUE } cl");
        let old_style = "enum Color { RED, BLUE } class T { void f(Color c) { switch (c) { case BL|UE: break; } } }";
        goes_to(old_style, "T.java", "BLUE } class T");
    }

    #[test]
    fn descriptions_read_like_java() {
        let (_, text) = follow("import java.util.*; class T { void f(List<String> l) { l.ge|t(0); } }");
        assert_eq!(text, "public String List.get(int index)");
        let (_, text) = follow("import java.util.*; class T { Lis|t<String> l; }");
        assert_eq!(text, "public interface java.util.List");
    }

    #[test]
    fn same_target_from_use_and_declaration() {
        let src = "class T { void go() { this.go(); } void go(int a) {} }";
        let ws = project(&[("T.java", src)]);
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
        let code = Code::new(&ws, ws.file(Path::new("T.java")).unwrap(), src, &tree);
        let declared = target_at(&code, 16).unwrap();
        let used = target_at(&code, src.find("this.go").unwrap() + 6).unwrap();
        let other = target_at(&code, src.rfind("go(int").unwrap()).unwrap();
        assert!(declared.same_as(&used));
        assert!(!declared.same_as(&other));
    }
}

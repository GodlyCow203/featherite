//! Writes the declarations of a class as Java, for when its code can't be
//! shown.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
};

use featherite_java::{
    classfile::{
        ABSTRACT, ANNOTATION, ENUM, FINAL, INTERFACE, PRIVATE, PROTECTED, PUBLIC, STATIC, VARARGS,
    },
    model::{ClassInfo, Field, Method, Param},
    types::{simple_name, Bound, Type, TypeParam},
};

// These bits mean different things on fields, methods and classes.
const SYNCHRONIZED: u16 = 0x0020;
const VOLATILE: u16 = 0x0040;
const TRANSIENT: u16 = 0x0080;
const NATIVE: u16 = 0x0100;

const KEYWORDS: [&str; 50] = [
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const",
    "continue", "default", "do", "double", "else", "enum", "extends", "final", "finally", "float",
    "for", "goto", "if", "implements", "import", "instanceof", "int", "interface", "long", "native",
    "new", "package", "private", "protected", "public", "return", "short", "static", "strictfp",
    "super", "switch", "synchronized", "this", "throw", "throws", "transient", "try", "void",
    "volatile", "while",
];

const BODY: &str = " { /* compiled code */ }";
/// Deeper nesting only exists in files made to cause trouble.
const MAX_DEPTH: usize = 50;

/// Java with declarations only. `nested` may hold classes of any depth;
/// anonymous and local ones are left out.
pub fn outline(class: &ClassInfo, nested: &[ClassInfo]) -> String {
    let mut children: HashMap<&str, Vec<&ClassInfo>> = HashMap::new();
    let known: HashSet<&str> = nested.iter().chain([class]).map(|c| c.name.as_str()).collect();
    for c in nested.iter().filter(|c| c.name != class.name && is_named(&c.name)) {
        // `A$1$B` is part of an anonymous class that may not be listed.
        if let Some(parent) = enclosing(&c.name, &known).filter(|p| is_named(&c.name[..=p.len() + 1])) {
            children.entry(parent).or_default().push(c);
        }
    }
    let mut writer =
        Writer { names: Names::new(class, nested), children, out: String::new(), depth: 0 };
    writer.class(class, class.name.rsplit('/').next().unwrap_or_default());

    let mut text = String::new();
    if let Some((package, _)) = class.name.rsplit_once('/') {
        text += &format!("package {};\n\n", package.replace('/', "."));
    }
    for import in &writer.names.imports {
        text += &format!("import {import};\n");
    }
    if !writer.names.imports.is_empty() {
        text.push('\n');
    }
    text + &writer.out
}

/// Anonymous and local classes have names such as `A$1` and `A$1Local`.
fn is_named(name: &str) -> bool {
    !simple_name(name).starts_with(|c: char| c.is_ascii_digit())
}

fn enclosing<'a>(name: &str, known: &HashSet<&'a str>) -> Option<&'a str> {
    name.rmatch_indices('$').find_map(|(i, _)| known.get(&name[..i]).copied())
}

/// How each class is written, given the imports.
struct Names {
    top: String,
    package: String,
    imports: BTreeSet<String>,
    /// Simple names that stand for a class outside this file.
    simple: HashMap<String, String>,
}

impl Names {
    fn new(class: &ClassInfo, nested: &[ClassInfo]) -> Self {
        let mut used = BTreeMap::new();
        for c in nested.iter().chain([class]) {
            let params = c.methods.iter().flat_map(|m| &m.type_params).chain(&c.type_params);
            let methods = c.methods.iter().flat_map(|m| m.params.iter().map(|p| &p.ty).chain([&m.ret]));
            let fields = c.fields.iter().map(|f| &f.ty);
            let supers = if c.flags & ANNOTATION != 0 { &[] } else { c.supers.as_slice() };
            for ty in params.map(|p| &p.bound).chain(methods).chain(fields).chain(supers) {
                collect(ty, &mut used);
            }
        }
        let package = class.name.rsplit_once('/').map_or("", |(p, _)| p);
        let mut names = Self {
            top: class.name.clone(),
            package: package.to_owned(),
            imports: BTreeSet::new(),
            simple: HashMap::new(),
        };
        let own: HashSet<&str> = nested.iter().chain([class]).map(|c| simple_name(&c.name)).collect();
        let (implicit, other): (Vec<String>, Vec<String>) =
            most_used_first(used).partition(|n| names.is_implicit(n));
        for name in implicit.into_iter().chain(other) {
            let simple = name.rsplit('/').next().unwrap_or(&name);
            if own.contains(simple) || names.simple.contains_key(simple) {
                continue;
            }
            if !names.is_implicit(&name) {
                names.imports.insert(name.replace('/', "."));
            }
            names.simple.insert(simple.to_owned(), name);
        }
        names
    }

    fn is_implicit(&self, name: &str) -> bool {
        let package = name.rsplit_once('/').map_or("", |(p, _)| p);
        package == "java/lang" || package == self.package
    }

    fn class(&self, name: &str) -> String {
        let simple = name.rsplit('/').next().unwrap_or(name);
        // `1` is not a name, so anonymous classes are written as `A$1`.
        if simple.split('$').skip(1).any(|p| p.starts_with(|c: char| c.is_ascii_digit())) {
            return simple.to_owned();
        }
        if let Some(inner) = name.strip_prefix(self.top.as_str()).and_then(|r| r.strip_prefix('$')) {
            return with_dots(inner);
        }
        if name == self.top {
            return simple.to_owned();
        }
        let outer = outermost(name);
        let simple = outer.rsplit('/').next().unwrap_or(outer);
        let outer_text = if self.simple.get(simple).is_some_and(|n| n == outer) {
            simple.to_owned()
        } else {
            outer.replace('/', ".")
        };
        match name[outer.len()..].strip_prefix('$') {
            Some(inner) => format!("{outer_text}.{}", with_dots(inner)),
            None => outer_text,
        }
    }

    fn ty(&self, ty: &Type) -> String {
        match ty {
            Type::Primitive(name) => (*name).to_owned(),
            Type::Var(name) => name.clone(),
            Type::Array(inner) => format!("{}[]", self.ty(inner)),
            Type::Wildcard(Bound::Any) => "?".to_owned(),
            Type::Wildcard(Bound::Extends(t)) => format!("? extends {}", self.ty(t)),
            Type::Wildcard(Bound::Super(t)) => format!("? super {}", self.ty(t)),
            Type::Class { name, args } if args.is_empty() => self.class(name),
            Type::Class { name, args } => format!("{}<{}>", self.class(name), self.list(args)),
            Type::Both(all) => all.iter().map(|t| self.ty(t)).collect::<Vec<_>>().join(" & "),
            // Only checks use these. Class files never have them.
            Type::Null | Type::Unknown => "Object".to_owned(),
        }
    }

    fn list(&self, types: &[Type]) -> String {
        types.iter().map(|t| self.ty(t)).collect::<Vec<_>>().join(", ")
    }

    fn type_params(&self, params: &[TypeParam]) -> String {
        if params.is_empty() {
            return String::new();
        }
        let one = |p: &TypeParam| {
            let bounds = std::iter::once(&p.bound).chain(&p.also).filter(|b| **b != Type::object());
            let bounds: Vec<String> = bounds.map(|b| self.ty(b)).collect();
            if bounds.is_empty() { p.name.clone() } else { format!("{} extends {}", p.name, bounds.join(" & ")) }
        };
        format!("<{}>", params.iter().map(one).collect::<Vec<_>>().join(", "))
    }

    fn params(&self, params: &[Param], varargs: bool) -> String {
        let one = |(i, (p, name)): (usize, (&Param, String))| match &p.ty {
            Type::Array(inner) if varargs && i + 1 == params.len() => {
                format!("{}... {name}", self.ty(inner))
            }
            ty => format!("{} {name}", self.ty(ty)),
        };
        params.iter().zip(param_names(params)).enumerate().map(one).collect::<Vec<_>>().join(", ")
    }
}

/// Names guessed from a type can be keywords, such as `class`, or the same as
/// another one, and Kotlin calls some `<set-?>`.
fn param_names(params: &[Param]) -> Vec<String> {
    let mut names: Vec<String> = Vec::with_capacity(params.len());
    for p in params {
        let mut base = p.name.replace(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$'), "");
        if base.is_empty() {
            base.push_str("value");
        } else if base.starts_with(|c: char| c.is_ascii_digit()) {
            base.insert(0, '_');
        } else if KEYWORDS.contains(&base.as_str()) {
            base.push('_');
        }
        let free = |n: &String| !names.contains(n);
        let name = [base.clone()].into_iter().chain((2..).map(|i| format!("{base}{i}"))).find(free);
        names.push(name.unwrap_or(base));
    }
    names
}

/// `java/util/Map$Entry` is inside `java/util/Map`, but `a/$Gson$Types` and
/// `a/Foo$` are names of their own.
fn outermost(name: &str) -> &str {
    let simple = name.rfind('/').map_or(0, |i| i + 1);
    let parts = &name[simple..];
    if parts.split('$').any(str::is_empty) {
        return name;
    }
    parts.find('$').map_or(name, |i| &name[..simple + i])
}

fn with_dots(inner: &str) -> String {
    if inner.split('$').any(str::is_empty) { inner.to_owned() } else { inner.replace('$', ".") }
}

fn most_used_first(used: BTreeMap<String, usize>) -> impl Iterator<Item = String> {
    let mut used: Vec<_> = used.into_iter().collect();
    used.sort_by_key(|(_, count)| Reverse(*count));
    used.into_iter().map(|(name, _)| name)
}

fn collect(ty: &Type, out: &mut BTreeMap<String, usize>) {
    match ty {
        Type::Class { name, args } => {
            *out.entry(outermost(name).to_owned()).or_default() += 1;
            args.iter().for_each(|a| collect(a, out));
        }
        Type::Array(t) | Type::Wildcard(Bound::Extends(t) | Bound::Super(t)) => collect(t, out),
        Type::Both(all) => all.iter().for_each(|t| collect(t, out)),
        Type::Primitive(_) | Type::Var(_) | Type::Wildcard(Bound::Any) | Type::Null | Type::Unknown => {}
    }
}

struct Writer<'a> {
    names: Names,
    children: HashMap<&'a str, Vec<&'a ClassInfo>>,
    out: String,
    depth: usize,
}

fn words(flags: u16, known: &[(u16, &str)]) -> String {
    known.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, word)| format!("{word} ")).collect()
}

const ACCESS: [(u16, &str); 3] = [(PUBLIC, "public"), (PROTECTED, "protected"), (PRIVATE, "private")];

impl<'a> Writer<'a> {
    fn line(&mut self, text: &str) {
        if !text.is_empty() {
            self.out += &"    ".repeat(self.depth);
            self.out += text;
        }
        self.out.push('\n');
    }

    fn deprecated(&mut self, deprecated: bool) {
        if deprecated {
            self.line("@Deprecated");
        }
    }

    fn class(&mut self, c: &'a ClassInfo, simple: &str) {
        let names = &self.names;
        let is_record = c.supers.first() == Some(&Type::class("java/lang/Record"));
        let components: Vec<_> = if is_record {
            c.fields.iter().filter(|f| f.flags & STATIC == 0).collect()
        } else {
            Vec::new()
        };
        let interfaces = c.supers.get(1..).unwrap_or_default();

        let mut head = words(c.flags, &ACCESS);
        let (kind, parents) = if c.flags & ANNOTATION != 0 {
            ("@interface", String::new())
        } else if c.flags & INTERFACE != 0 {
            ("interface", clause("extends", names.list(interfaces)))
        } else if c.flags & ENUM != 0 {
            ("enum", clause("implements", names.list(interfaces)))
        } else if is_record {
            ("record", clause("implements", names.list(interfaces)))
        } else {
            head += &words(c.flags, &[(STATIC, "static"), (ABSTRACT, "abstract"), (FINAL, "final")]);
            let parent = c.supers.first().filter(|t| **t != Type::object());
            let extends = parent.map_or_else(String::new, |t| clause("extends", names.ty(t)));
            ("class", extends + &clause("implements", names.list(interfaces)))
        };
        head += &format!("{kind} {simple}{}", names.type_params(&c.type_params));
        if is_record {
            let list = components.iter().map(|f| format!("{} {}", names.ty(&f.ty), f.name));
            head += &format!("({})", list.collect::<Vec<_>>().join(", "));
        }
        self.deprecated(c.deprecated);
        self.line(&format!("{head}{parents} {{"));
        self.depth += 1;
        self.members(c, simple, &components);
        self.depth -= 1;
        self.line("}");
    }

    fn members(&mut self, c: &'a ClassInfo, simple: &str, components: &[&Field]) {
        let is_enum = c.flags & ENUM != 0;
        let (constants, fields): (Vec<&Field>, Vec<&Field>) = c
            .fields
            .iter()
            .filter(|f| !components.iter().any(|c| std::ptr::eq(*c, *f)))
            .partition(|f| is_enum && f.flags & ENUM != 0);
        let start = self.out.len();
        for (i, f) in constants.iter().enumerate() {
            self.deprecated(f.deprecated);
            self.line(&format!("{}{}", f.name, if i + 1 == constants.len() { ";" } else { "," }));
        }
        if is_enum && constants.is_empty() {
            self.line(";");
        }
        if !fields.is_empty() {
            self.gap(start);
        }
        for f in fields {
            self.field(f, c.flags & INTERFACE != 0);
        }
        for m in &c.methods {
            if !is_implied(c, m, components) {
                self.gap(start);
                self.method(m, c, simple);
            }
        }
        if self.depth < MAX_DEPTH {
            for n in self.children.get(c.name.as_str()).cloned().unwrap_or_default() {
                self.gap(start);
                self.class(n, &n.name[c.name.len() + 1..]);
            }
        }
    }

    fn gap(&mut self, start: usize) {
        if self.out.len() > start {
            self.line("");
        }
    }

    fn field(&mut self, f: &Field, in_interface: bool) {
        let mut text = String::new();
        if !in_interface {
            text += &words(f.flags, &ACCESS);
            text += &words(
                f.flags,
                &[(STATIC, "static"), (FINAL, "final"), (TRANSIENT, "transient"), (VOLATILE, "volatile")],
            );
        }
        text += &format!("{} {};", self.names.ty(&f.ty), f.name);
        self.deprecated(f.deprecated);
        self.line(&text);
    }

    fn method(&mut self, m: &Method, c: &ClassInfo, simple: &str) {
        let in_interface = c.flags & INTERFACE != 0;
        let mut text = words(if in_interface { m.flags & !PUBLIC } else { m.flags }, &ACCESS);
        if in_interface && m.flags & (ABSTRACT | STATIC | PRIVATE) == 0 {
            text += "default ";
        }
        if !in_interface {
            text += &words(m.flags, &[(ABSTRACT, "abstract")]);
        }
        text += &words(
            m.flags,
            &[(STATIC, "static"), (FINAL, "final"), (SYNCHRONIZED, "synchronized"), (NATIVE, "native")],
        );
        let names = &self.names;
        let type_params = names.type_params(&m.type_params);
        if !type_params.is_empty() {
            text += &format!("{type_params} ");
        }
        let mut params = m.params.as_slice();
        if m.name == "<init>" {
            if takes_outer_instance(m, c) {
                params = &params[1..];
            }
            text += simple;
        } else {
            text += &format!("{} {}", names.ty(&m.ret), m.name);
        }
        text += &format!("({})", names.params(params, m.flags & VARARGS != 0));
        text += if m.flags & (ABSTRACT | NATIVE) != 0 { ";" } else { BODY };
        self.deprecated(m.deprecated);
        self.line(&text);
    }
}

fn clause(word: &str, list: String) -> String {
    if list.is_empty() { list } else { format!(" {word} {list}") }
}

/// Inner classes get the object around them as a hidden first parameter.
fn takes_outer_instance(m: &Method, c: &ClassInfo) -> bool {
    let outer = c.name.rsplit_once('$').map(|(outer, _)| outer);
    c.flags & STATIC == 0
        && matches!((&m.params.first(), outer),
            (Some(Param { ty: Type::Class { name, .. }, .. }), Some(outer)) if name == outer)
}

/// Members that the compiler adds, which are not written in source.
fn is_implied(c: &ClassInfo, m: &Method, components: &[&Field]) -> bool {
    if m.name == "<clinit>" {
        return true;
    }
    if c.flags & ENUM != 0 {
        // Constructors start with two hidden parameters, and nobody can
        // call them anyway.
        return match m.name.as_str() {
            "<init>" => true,
            "values" => m.params.is_empty(),
            "valueOf" => m.params.len() == 1 && m.params[0].ty == Type::class("java/lang/String"),
            _ => false,
        };
    }
    !components.is_empty()
        && m.name == "<init>"
        && m.params.len() == components.len()
        && m.params.iter().zip(components).all(|(p, f)| p.ty == f.ty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use featherite_java::{classfile::ClassFile, source::SourceFile, syntax::JavaParser};

    fn shop() -> String {
        let nested = testing::SHOP[1..].iter().map(|n| info(n)).collect::<Vec<_>>();
        outline(&info("fixture/Shop"), &nested)
    }

    fn info(name: &str) -> ClassInfo {
        ClassInfo::from(ClassFile::parse(&testing::class(name)).unwrap())
    }

    #[test]
    fn shop_reads_like_its_source() {
        let expected = std::fs::read_to_string(testing::fixtures().join("Shop.outline")).unwrap();
        assert_eq!(shop(), expected);
    }

    #[test]
    fn the_result_is_valid_java_with_all_classes() {
        let text = shop();
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&text));
        assert!(!tree.root_node().has_error(), "{}", tree.root_node().to_sexp());
        let file = SourceFile::read(&tree, &text);
        let names: Vec<_> = file.classes.iter().map(|c| c.name.as_str()).collect();
        let mut expected: Vec<_> = testing::SHOP.into_iter().filter(|n| is_named(n)).collect();
        expected.sort_unstable();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, expected);
    }

    #[test]
    fn dollar_signs_can_be_part_of_a_name() {
        let text = outline(&info("fixture/$Odd$Name"), &[]);
        assert!(text.contains("public class $Odd$Name {"), "{text}");
        assert!(text.contains("public int one() {"), "{text}");
        assert_eq!(outermost("a/$Odd$Name"), "a/$Odd$Name");
        assert_eq!(outermost("a/Map$Entry$Deep"), "a/Map");
    }

    #[test]
    fn classes_with_the_same_simple_name_stay_apart() {
        let mut c = info("fixture/$Odd$Name");
        for (name, class) in [("a", "x/Date"), ("b", "y/Date"), ("c", "z/String"), ("d", "java/lang/String")] {
            let ty = Type::class(class);
            c.fields.push(Field { name: name.into(), ty, flags: 0, deprecated: false, at: None });
        }
        let text = outline(&c, &[]);
        assert!(text.contains("import x.Date;\n\n"), "{text}");
        for line in ["    Date a;", "    y.Date b;", "    z.String c;", "    String d;"] {
            assert!(text.contains(line), "{line} in {text}");
        }
    }

    #[test]
    fn anonymous_classes_are_left_out_but_can_be_mentioned() {
        let mut c = info("fixture/$Odd$Name");
        c.name = "fixture/A".into();
        let inside = ClassInfo { name: "fixture/A$1$B".into(), ..c.clone() };
        let ty = Type::class("fixture/A$1");
        c.fields.push(Field { name: "a".into(), ty, flags: 0, deprecated: false, at: None });
        let text = outline(&c, &[inside]);
        assert!(text.contains("    A$1 a;") && !text.contains("class 1$B"), "{text}");
        assert_eq!(text.matches("class").count(), 1, "{text}");
    }

    #[test]
    fn guessed_parameter_names_are_usable() {
        let param = |n: &str| Param { name: n.into(), ty: Type::Primitive("int") };
        let params = ["class", "1", "string", "string", "string", "class", "<set-?>", "?"].map(param);
        let expected = ["class_", "_1", "string", "string2", "string3", "class_2", "set", "value"];
        assert_eq!(param_names(&params), expected);
    }

    #[test]
    fn endless_nesting_is_cut_off() {
        let base = info("fixture/$Odd$Name");
        let named = |depth: usize| ClassInfo { name: format!("A{}", "$a".repeat(depth)), ..base.clone() };
        let nested: Vec<_> = (1..3000).map(named).collect();
        assert!(outline(&named(0), &nested).lines().count() < 1000);
    }
}

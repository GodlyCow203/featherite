//! Parameter hints while the arguments of a call are being written.

use std::path::Path;

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::{
    classfile::{PRIVATE, VARARGS},
    infer::{arguments, Code},
    model::{ClassInfo, Method},
    source::SourceFile,
    syntax::{self, JavaParser},
    types::simple_name,
    workspace::Workspace,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelp {
    /// Every overload, such as `get(int index)`.
    pub options: Vec<String>,
    /// Number of the option that fits what was written so far.
    pub best: usize,
    /// Number of the argument the cursor is in, starting at 0.
    pub argument: usize,
}

/// Stands in for an argument that is still missing.
const MARK: &str = "featheriteCaret";

/// The call around byte offset `at`. None outside of the brackets of a call.
pub fn signature_at(ws: &mut Workspace, path: &Path, src: &str, at: usize) -> Option<SignatureHelp> {
    signature_from(ws, path, src, at, None)
}

/// `known` is a slightly older version of the text, which saves reading all
/// of the file again.
pub fn signature_from(
    ws: &mut Workspace,
    path: &Path,
    src: &str,
    at: usize,
    known: Option<(&Rope, &Tree)>,
) -> Option<SignatureHelp> {
    let before = ws.file(path).cloned();
    let found = variants(src, at, known).into_iter().find_map(|(text, tree)| {
        ws.set_file(path, SourceFile::read(&tree, &text));
        let code = Code::new(ws, ws.file(path)?, &text, &tree);
        help(&code, at)
    });
    match before {
        Some(file) => ws.set_file(path, file),
        None => ws.remove_file(path),
    }
    found
}

/// The source with the call at `at` finished in different ways, starting
/// with the one that parses best.
fn variants(src: &str, at: usize, known: Option<(&Rope, &Tree)>) -> Vec<(String, Tree)> {
    let mut parser = JavaParser::default();
    let mut last = known.map(|(rope, tree)| (rope.clone(), tree.clone()));
    let missing = src[..at].trim_end().ends_with(['(', ',']);
    let mut out = Vec::new();
    // The last few are for conditions whose body already follows.
    for finish in ["", ")", ");", "))", "));", ")))", ")));", ") {", ")) {", "))) {"] {
        for mark in [MARK, ""] {
            if !mark.is_empty() && !missing {
                continue;
            }
            let text = format!("{}{mark}{finish}{}", &src[..at], &src[at..]);
            let rope = Rope::from_str(&text);
            let tree = match &last {
                Some((before, old)) => parser.parse_again(old, before, &rope),
                None => parser.parse(&rope),
            };
            last = Some((rope, tree.clone()));
            let errors = syntax::errors(&tree).len();
            out.push((errors, text, tree));
        }
        // An empty pair of brackets needs nothing at all.
        if out.iter().any(|(errors, ..)| *errors == 0) {
            break;
        }
    }
    out.sort_by_key(|(errors, ..)| *errors);
    out.into_iter().map(|(_, text, tree)| (text, tree)).collect()
}

fn help(code: &Code, at: usize) -> Option<SignatureHelp> {
    let (call, list) = call_around(code.tree.root_node(), at)?;
    let commas = list.children(&mut list.walk()).filter(|c| c.kind() == "," && c.end_byte() <= at).count();
    let mut args = arguments(call);
    args.retain(|a| !a.is_error());
    if let [only] = args.as_slice() {
        if &code.src[only.byte_range()] == MARK {
            args.clear();
        }
    }
    let here = code.class_around(call);
    let visible = |owner: &ClassInfo, m: &Method| {
        let outermost = |class: &str| class.split('$').next().map(str::to_owned);
        m.flags & PRIVATE == 0 || here.as_deref().and_then(outermost) == outermost(&owner.name)
    };
    let all: Vec<(i32, _, Method)> =
        code.overloads(call).into_iter().filter(|(_, owner, m)| visible(owner, m)).collect();
    let fits = |m: &Method| {
        let varargs = m.flags & VARARGS != 0;
        let count = m.params.len();
        let nothing_yet = args.is_empty() && commas == 0;
        let room = varargs || nothing_yet || count > commas.max(args.len().saturating_sub(1));
        // Later parameters are still to come, so only compare the first ones.
        let mut so_far = m.clone();
        if !varargs {
            so_far.params.truncate(args.len());
        }
        (room, code.fit(&so_far, &args, &code.argument_types(&args)), std::cmp::Reverse(count))
    };
    let best = all.iter().enumerate().max_by_key(|(i, (_, _, m))| (fits(m), std::cmp::Reverse(*i)))?.0;
    let options = all.iter().map(|(_, owner, m)| {
        let name = if m.name == "<init>" { simple_name(&owner.name) } else { &m.name };
        format!("{name}{}", m.params_text())
    });
    Some(SignatureHelp { options: options.collect(), best, argument: commas })
}

/// The innermost call whose brackets enclose `at`, and those brackets.
fn call_around(root: Node, at: usize) -> Option<(Node, Node)> {
    let mut node = root.descendant_for_byte_range(at, at)?;
    loop {
        // Statements inside of an argument have nothing to do with the call.
        if matches!(node.kind(), "block" | "class_body" | "switch_block")
            && node.start_byte() < at
            && at < node.end_byte()
        {
            return None;
        }
        let parent = node.parent()?;
        let inside = node.start_byte() < at && at < node.end_byte();
        if node.kind() == "argument_list" && inside {
            return Some((parent, node));
        }
        node = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{infer::tests::LIBRARY, workspace::tests::project};

    /// The options at `|` with the best one marked, and the argument number.
    fn hints(src: &str) -> Option<(Vec<String>, usize)> {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        let mut files = LIBRARY.to_vec();
        files.push(("T.java", &src));
        let mut ws = project(&files);
        let help = signature_at(&mut ws, Path::new("T.java"), &src, at)?;
        let mark = |(i, o): (usize, String)| if i == help.best { format!("> {o}") } else { o };
        Some((help.options.into_iter().enumerate().map(mark).collect(), help.argument))
    }

    fn check(body: &str, options: &[&str], argument: usize) {
        let src = format!(
            "import java.util.*; class T {{ T() {{}} T(int a, String b) {{}} void go() {{}} void go(int a) {{}} void go(String a, int b) {{}} void go(int a, String b, int c) {{}} void f(List<String> names, Map<String, Integer> map) {{ {body} }} void after() {{ }} }}"
        );
        let found = hints(&src).unwrap_or_else(|| panic!("no hints for {body}"));
        assert_eq!(found, (options.iter().map(|o| o.to_string()).collect(), argument), "for {body}");
    }

    const GO: [&str; 4] = ["go()", "go(int a)", "go(String a, int b)", "go(int a, String b, int c)"];

    fn go(best: usize) -> Vec<String> {
        let mark = |(i, o): (usize, &&str)| if i == best { format!("> {o}") } else { o.to_string() };
        GO.iter().enumerate().map(mark).collect()
    }

    fn check_go(body: &str, best: usize, argument: usize) {
        let options = go(best);
        check(body, &options.iter().map(String::as_str).collect::<Vec<_>>(), argument);
    }

    #[test]
    fn finished_calls() {
        check("names.get(|0);", &["> get(int index)"], 0);
        check("map.get(names.get(|0));", &["> get(int index)"], 0);
        check("map.get(names.get(0)|);", &["> get(String key)"], 0);
        check_go("go(|);", 0, 0);
        check_go("go(1|);", 1, 0);
        check_go("go(\"a\", 1|);", 2, 1);
        check_go("go(1, \"a\", |3);", 3, 2);
        check("new T(1, |\"\");", &["T()", "> T(int a, String b)"], 1);
    }

    #[test]
    fn unfinished_calls() {
        check_go("go(|", 0, 0);
        check_go("go(1, |", 3, 1);
        check_go("go(1, |)", 3, 1);
        check_go("go(1, |);", 3, 1);
        check_go("go(\"a\", |", 2, 1);
        check_go("go(\"a\", |\n int x = 1; x++;", 2, 1);
        check_go("int x = 1; go(\"a\", x|\n x++;", 2, 1);
        check("map.get(names.get(|", &["> get(int index)"], 0);
        check("String s = names.get(|", &["> get(int index)"], 0);
        check("return new T(|", &["> T()", "T(int a, String b)"], 0);
        check("if (names.get(|", &["> get(int index)"], 0);
        check("if (names.get(0).equals(names.get(|\n names.get(1);\n }", &["> get(int index)"], 0);
        check("List.of(1, 2, |", &["> of(T... items)"], 2);
    }

    #[test]
    fn commas_that_belong_to_something_else() {
        check_go("go(\"a,b\", |1);", 2, 1);
        check_go("go(Math.max(1, 2), |\"\", 1);", 3, 1);
        check_go("go(/* a, b */ 1|);", 1, 0);
    }

    #[test]
    fn constructors_that_are_not_called_by_name() {
        let src = "class T extends B { T(int a) { this(|); } T() { } } class B { B(String s) {} }";
        assert_eq!(hints(src).unwrap().0, ["T(int a)", "> T()"]);
        let src = "class T extends B { T(int a) { super(|\"\"); } } class B { B(String s) {} }";
        assert_eq!(hints(src).unwrap().0, ["> B(String s)"]);
        let src = "enum E { A(|1); E(int i) {} }";
        assert_eq!(hints(src).unwrap().0, ["> E(int i)"]);
    }

    #[test]
    fn nothing_outside_of_a_call() {
        for body in ["go|(1);", "go(1)|;", "|go();", "int a = (1 + |2);", "l(() -> { int a = |1; });", "if (|true) {}"] {
            assert_eq!(hints(&format!("class T {{ void go(int a) {{}} void l(Runnable r) {{}} void f() {{ {body} }} }}")), None, "{body}");
        }
        assert_eq!(hints("class T { void go(int |a) {} }"), None);
    }

    #[test]
    fn private_methods_of_others_are_left_out() {
        let src = "class A { private void go(int a) {} void go(String s) {} } class T { void f(A a) { a.go(|); } }";
        assert_eq!(hints(src).unwrap().0, ["> go(String s)"]);
    }

    #[test]
    fn the_file_is_left_as_it_was() {
        let src = "class T { void f() { f( } }";
        let mut ws = project(&[("T.java", src)]);
        let path = Path::new("T.java");
        let before = ws.file(path).cloned();
        signature_at(&mut ws, path, src, 23);
        assert_eq!(ws.file(path).cloned(), before);
        signature_at(&mut ws, Path::new("New.java"), src, 23);
        assert!(ws.file(Path::new("New.java")).is_none());
    }
}

//! Compares the errors with files where the right ones are marked as
//! `<error descr="...">code</error>`. The tests of IntelliJ IDEA are written
//! like that. They are not part of this project, but anyone can get them:
//!
//! FEATHERITE_MARKED=/path/to/daemonCodeAnalyzer JAVA_HOME=/path/to/jdk \
//!     cargo test --release --test marked_files -- --ignored --nocapture

use std::{
    collections::BTreeMap,
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use featherite_java::{
    analyze, broken, checks, classpath::ClassPath, flow, infer::Code, source::SourceFile, syntax::JavaParser,
    workspace::Workspace,
};
use ropey::Rope;

struct Marked {
    src: String,
    errors: Vec<(Range<usize>, String)>,
}

/// Takes the marks out of a file. None if it has others that would be code.
fn read(text: &str) -> Option<Marked> {
    let (mut src, mut errors, mut open) = (String::new(), Vec::new(), Vec::new());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        src.push_str(&rest[..at]);
        rest = &rest[at..];
        let name: String = rest[1..].trim_start_matches('/').chars().take_while(|c| c.is_alphabetic() || *c == '_').collect();
        let known = ["error", "warning", "weak_warning", "info", "text_attr", "symbolName", "caret", "selection", "textAttributesKey", "EOLError", "EOLWarning"];
        let closing = rest.starts_with("</");
        let after = rest[1 + usize::from(closing) + name.len()..].chars().next();
        if !known.contains(&name.as_str()) || !matches!(after, Some('>' | ' ' | '/' | '\n')) {
            src.push('<');
            rest = &rest[1..];
            continue;
        }
        // The text in quotes can have a `>`.
        let (mut quoted, mut escaped, mut end) = (false, false, None);
        for (i, c) in rest.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = !quoted,
                '>' if !quoted => {
                    end = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let tag = &rest[..=end?];
        rest = &rest[end? + 1..];
        let descr = tag.split_once("descr=\"").map_or("", |(_, d)| d.rsplit_once('"').map_or(d, |(d, _)| d));
        if name == "caret" || name == "selection" {
        } else if closing {
            let (start, kind, descr): (usize, String, String) = open.pop()?;
            // Those tests use an old Java on purpose.
            if kind == "error" && !descr.contains("language level") {
                errors.push((start..src.len(), descr));
            }
        } else if tag.ends_with("/>") {
            if name.to_lowercase().ends_with("error") {
                errors.push((src.len()..src.len(), descr.to_owned()));
            }
        } else {
            open.push((src.len(), name, descr.to_owned()));
        }
    }
    src.push_str(rest);
    open.is_empty().then_some(Marked { src, errors })
}

fn java_files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "java") {
            out.push(path);
        }
    }
}

/// The message without the names in it.
fn kind(message: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    for c in message.chars() {
        if c == '\'' {
            quoted = !quoted;
            out.push_str(if quoted { "'" } else { "_'" });
        } else if !quoted {
            out.push(c);
        }
    }
    out.chars().take(90).collect()
}

#[test]
#[ignore = "needs FEATHERITE_MARKED and JAVA_HOME"]
fn finds_the_marked_errors() {
    let root = PathBuf::from(env::var_os("FEATHERITE_MARKED").expect("FEATHERITE_MARKED is set"));
    let only = env::var("FEATHERITE_ONLY").unwrap_or_default();
    let (class_path, _) = ClassPath::load(env::var_os("JAVA_HOME").map(PathBuf::from).as_deref(), &[]);
    let class_path = Rc::new(class_path);
    let mut folders: Vec<PathBuf> = fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    let (mut lost, mut wrong) = (BTreeMap::<String, (usize, String)>::new(), BTreeMap::<String, (usize, String)>::new());
    let (mut all_found, mut all_marked, mut all_wrong, mut clean, mut count) = (0, 0, 0, 0, 0);
    for folder in folders {
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let skipped = ["quickFix", "advFixture", "javaDoc", "javadocDeclaration", "missingJavadoc", "advHighlightingStringTemplates", "valueClass", "previewfeature", "nonAsciiCharacters", "implicitClass", "implicitClass21", "advHighlightingPatternsWithPrimitives", "uncompleteConstructs", "highlightSeverity"];
        if skipped.contains(&name.as_str()) {
            continue;
        }
        let mut files = Vec::new();
        java_files(&folder, &mut files);
        files.sort();
        let (mut found, mut marked, mut extra, mut good, mut read_files) = (0, 0, 0, 0, 0);
        for path in files {
            let Some(file) = fs::read_to_string(&path).ok().and_then(|t| read(&t.replace("\r\n", "\n"))) else { continue };
            read_files += 1;
            let title = format!("{name}/{}", path.file_name().unwrap().to_string_lossy());
            // These need the classes of a very old JDK, or files next to them.
            if ["_hl.java", "aClassLoader.java"].iter().any(|n| title.ends_with(n)) {
                continue;
            }
            let show = !only.is_empty() && title.contains(&only);
            let src = &file.src;
            let tree = JavaParser::default().parse(&Rope::from_str(src));
            let mut ws = Workspace::sharing(class_path.clone());
            ws.set_file(Path::new("A.java"), SourceFile::read(&tree, src));
            let code = Code::new(&ws, ws.file(Path::new("A.java")).unwrap(), src, &tree);
            let syntax = broken::check(&tree, src);
            let ours = if syntax.is_empty() { [checks::check(&code), flow::check(&code), analyze(&code)].concat() } else { syntax };
            let ours: Vec<_> = ours.iter().filter(|p| p.severity == checks::Severity::Error).collect();
            let line = |at: usize| src[..at.min(src.len())].matches('\n').count();
            let near = |a: &Range<usize>, b: &Range<usize>| a.start <= b.end && b.start <= a.end || line(a.start) == line(b.start);
            let mut fine = true;
            for (range, descr) in &file.errors {
                marked += 1;
                if ours.iter().any(|p| near(&p.range, range)) {
                    found += 1;
                } else {
                    fine = false;
                    let entry = lost.entry(kind(descr)).or_insert((0, title.clone()));
                    entry.0 += 1;
                    if show {
                        println!("lost {title}:{} {descr}\n      {}", line(range.start) + 1, src.lines().nth(line(range.start)).unwrap_or_default().trim());
                    }
                }
            }
            for p in &ours {
                if !file.errors.iter().any(|(range, _)| near(&p.range, range)) {
                    extra += 1;
                    fine = false;
                    let text = src.lines().nth(line(p.range.start)).unwrap_or_default().trim();
                    wrong.entry(kind(&p.message)).or_insert((0, format!("{title}:{} {}", line(p.range.start) + 1, text.chars().take(90).collect::<String>()))).0 += 1;
                    if show {
                        println!("WRONG {title}:{} {}\n      {text}", line(p.range.start) + 1, p.message);
                    }
                }
            }
            good += usize::from(fine);
        }
        (all_found, all_marked, all_wrong, clean, count) = (all_found + found, all_marked + marked, all_wrong + extra, clean + good, count + read_files);
        println!("{name}: {found} of {marked} errors, {extra} wrong, {good} of {read_files} files exactly right");
    }
    let most = |all: &BTreeMap<String, (usize, String)>, what: &str| {
        let mut all: Vec<_> = all.iter().collect();
        all.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        all.iter().take(60).for_each(|(k, (n, at))| println!("  {what} {n} x {k}   [{at}]"));
    };
    most(&lost, "lost");
    most(&wrong, "WRONG");
    println!("ALL: {all_found} of {all_marked} errors ({}%), {all_wrong} wrong, {clean} of {count} files exactly right ({}%)", all_found * 100 / all_marked.max(1), clean * 100 / count.max(1));
}

#[test]
fn marks_are_taken_out() {
    let file = read("class A<T> { <error descr=\"Not > \\\"a\\\"\">int <warning>x</warning></error>; <caret>List<String> l<error descr=\"b\"/>; }").unwrap();
    assert_eq!(file.src, "class A<T> { int x; List<String> l; }");
    assert_eq!(&file.src[file.errors[0].0.clone()], "int x");
    assert_eq!((file.errors[0].1.as_str(), file.errors[1].1.as_str()), ("Not > \\\"a\\\"", "b"));
    assert!(read("<error>x").is_none());
}

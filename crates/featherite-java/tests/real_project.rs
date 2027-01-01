//! Measures how much of a real project the engine understands.
//!
//! FEATHERITE_PROJECT=/path/to/project FEATHERITE_JARS=a.jar:b.jar \
//!     JAVA_HOME=/path/to/jdk cargo test --release --test real_project -- --ignored --nocapture

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use featherite_java::{
    classpath::ClassPath, complete, infer::Code, navigate, source::SourceFile, syntax::JavaParser,
    workspace::Workspace,
};
use ropey::Rope;
use tree_sitter::Node;

fn java_files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            java_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "java") {
            out.push(path);
        }
    }
}

fn names<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if matches!(node.kind(), "identifier" | "type_identifier") {
        out.push(node);
    }
    // Package names and labels don't refer to a declaration.
    if !matches!(node.kind(), "package_declaration" | "import_declaration" | "labeled_statement") {
        for child in node.named_children(&mut node.walk()) {
            names(child, out);
        }
    }
}

#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn understands_a_real_project() {
    let root = PathBuf::from(env::var_os("FEATHERITE_PROJECT").expect("FEATHERITE_PROJECT is set"));
    let jdk = env::var_os("JAVA_HOME").map(PathBuf::from);
    let jars: Vec<PathBuf> =
        env::var_os("FEATHERITE_JARS").map_or_else(Vec::new, |v| env::split_paths(&v).collect());

    let started = Instant::now();
    let (class_path, _) = ClassPath::load(jdk.as_deref(), &jars);
    println!("class path: {} classes in {:?}", class_path.len(), started.elapsed());

    let mut files = Vec::new();
    java_files(&root.join("src"), &mut files);
    let started = Instant::now();
    let mut ws = Workspace::new(class_path);
    let mut parser = JavaParser::default();
    let mut parsed = Vec::new();
    for path in files {
        let src = fs::read_to_string(&path).unwrap();
        let tree = parser.parse(&Rope::from_str(&src));
        ws.set_file(&path, SourceFile::read(&tree, &src));
        parsed.push((path, src, tree));
    }
    println!("sources: {} files in {:?}", parsed.len(), started.elapsed());

    let started = Instant::now();
    let (mut total, mut found) = (0, 0);
    let mut missed: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for (path, src, tree) in &parsed {
        let code = Code::new(&ws, ws.file(path).unwrap(), src, tree);
        let mut all = Vec::new();
        names(tree.root_node(), &mut all);
        for node in all {
            total += 1;
            if navigate::target_of(&code, node).is_some() {
                found += 1;
                continue;
            }
            let line = src[..node.start_byte()].matches('\n').count() + 1;
            let file = path.file_name().unwrap().to_string_lossy();
            let kind = node.parent().map_or("", |p| p.kind()).to_owned();
            let code = src.lines().nth(line - 1).unwrap_or_default().trim();
            let example = format!("{} at {file}:{line}  {code}", &src[node.byte_range()]);
            missed.entry(kind).or_insert((0, example)).0 += 1;
        }
    }
    let percent = found as f64 * 100.0 / total.max(1) as f64;
    println!("names: {found} of {total} understood ({percent:.1}%) in {:?}", started.elapsed());
    for (kind, (count, example)) in &missed {
        println!("  missed {count:4} in {kind}: {example}");
    }

    // Complete after a dot in the largest file, as if it was being typed.
    let (path, src, _) = parsed.iter().max_by_key(|p| p.1.len()).unwrap();
    let dots: Vec<usize> = src.match_indices('.').map(|(i, _)| i + 1).step_by(25).take(40).collect();
    let mut slowest = Duration::ZERO;
    let started = Instant::now();
    for at in &dots {
        let one = Instant::now();
        complete::complete(&mut ws, path, src, *at);
        slowest = slowest.max(one.elapsed());
    }
    println!(
        "completion in a {} KB file: {:?} on average, {slowest:?} at most",
        src.len() / 1024,
        started.elapsed() / dots.len().max(1) as u32
    );
    assert!(percent > 90.0, "only {percent:.1}% understood");
}

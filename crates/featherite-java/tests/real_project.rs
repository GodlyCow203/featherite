//! Measures how much of a real project the engine understands.
//!
//! FEATHERITE_PROJECT=/path/to/project FEATHERITE_JARS=a.jar:b.jar \
//!     JAVA_HOME=/path/to/jdk cargo test --release --test real_project -- --ignored --nocapture

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use featherite_java::{
    checks, classpath::ClassPath, complete, format, infer::Code, navigate, rename, signature,
    source::SourceFile, syntax::JavaParser, workspace::Workspace, Tree,
};
use ropey::Rope;
use tree_sitter::Node;

fn jars() -> Vec<PathBuf> {
    env::var_os("FEATHERITE_JARS").map_or_else(Vec::new, |v| env::split_paths(&v).collect())
}

struct Project {
    root: PathBuf,
    ws: Workspace,
    files: Vec<(PathBuf, String, Tree)>,
}

fn load() -> Project {
    let root = PathBuf::from(env::var_os("FEATHERITE_PROJECT").expect("FEATHERITE_PROJECT is set"));
    let jdk = env::var_os("JAVA_HOME").map(PathBuf::from);
    let started = Instant::now();
    let (class_path, _) = ClassPath::load(jdk.as_deref(), &jars());
    println!("class path: {} classes in {:?}", class_path.len(), started.elapsed());

    let mut paths = Vec::new();
    java_files(&root.join("src"), &mut paths);
    paths.sort();
    let started = Instant::now();
    let mut ws = Workspace::new(class_path);
    let mut parser = JavaParser::default();
    let mut files = Vec::new();
    for path in paths {
        let src = fs::read_to_string(&path).unwrap();
        let tree = parser.parse(&Rope::from_str(&src));
        ws.set_file(&path, SourceFile::read(&tree, &src));
        files.push((path, src, tree));
    }
    println!("sources: {} files in {:?}", files.len(), started.elapsed());
    Project { root, ws, files }
}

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
    let Project { mut ws, files: parsed, .. } = load();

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

/// The project compiles, so every error found in it is a false one.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn finds_no_errors_in_working_code() {
    let Project { ws, files, .. } = load();
    let (mut errors, mut total, mut slowest) = (0, Duration::ZERO, (Duration::ZERO, files[0].0.as_path()));
    for (path, src, tree) in &files {
        let started = Instant::now();
        let code = Code::new(&ws, ws.file(path).unwrap(), src, tree);
        let problems = checks::check(&code);
        total += started.elapsed();
        slowest = slowest.max((started.elapsed(), path.as_path()));
        for p in problems {
            let line = src[..p.range.start].matches('\n').count() + 1;
            let file = path.file_name().unwrap().to_string_lossy();
            println!("  {:?} {file}:{line} {}  {}", p.severity, p.message, src.lines().nth(line - 1).unwrap().trim());
            errors += usize::from(p.severity == checks::Severity::Error);
        }
    }
    println!("checked {} files in {total:?}, {slowest:?} at most", files.len());
    assert_eq!(errors, 0);
}

/// Formats every file in memory and shows what would change.
#[test]
#[ignore = "needs FEATHERITE_PROJECT"]
fn formatting_only_moves_whitespace() {
    let root = PathBuf::from(env::var_os("FEATHERITE_PROJECT").expect("FEATHERITE_PROJECT is set"));
    let mut paths = Vec::new();
    java_files(&root, &mut paths);
    let (mut total, mut slowest) = (Duration::ZERO, Duration::ZERO);
    let (mut lines, mut changed, mut shown, mut skipped) = (0, 0, 0, 0);
    let (mut unstable, mut damaged) = (Vec::new(), Vec::new());
    for path in &paths {
        let Ok(src) = fs::read_to_string(path) else { continue };
        let started = Instant::now();
        let out = format::format(&src);
        total += started.elapsed();
        slowest = slowest.max(started.elapsed());
        let ink = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        if ink(&src) != ink(&out) {
            damaged.push(path);
        }
        if format::format(&out) != out {
            unstable.push(path);
        }
        if JavaParser::default().parse(&Rope::from_str(&src)).root_node().has_error() {
            skipped += 1;
        }
        lines += src.lines().count();
        let before: Vec<&str> = src.lines().collect();
        let differs = |l: &&str| !before.contains(l);
        for line in out.lines().filter(differs) {
            changed += 1;
            // Spread the examples over the project.
            if shown < 60 && changed % 7 == 0 {
                shown += 1;
                println!("  {}: {line}", path.file_name().unwrap().to_string_lossy());
            }
        }
    }
    println!("formatted {} files in {total:?}, {slowest:?} at most", paths.len());
    println!("{changed} of {lines} lines change, {skipped} files have syntax errors");
    assert!(damaged.is_empty(), "text changed in {damaged:?}");
    assert!(unstable.is_empty(), "formatting again changes {unstable:?}");
}

fn calls<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if matches!(node.kind(), "method_invocation" | "object_creation_expression") {
        out.push(node);
    }
    for child in node.named_children(&mut node.walk()) {
        calls(child, out);
    }
}

/// Cuts lines off right behind the opening bracket of a call, as if it was
/// being typed, and asks for parameter hints there.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn gives_parameter_hints_while_typing() {
    let Project { mut ws, files, .. } = load();
    let (mut total, mut found, mut shown) = (0, 0, 0);
    let (mut time, mut slowest) = (Duration::ZERO, Duration::ZERO);
    for (path, src, tree) in &files {
        let mut all = Vec::new();
        calls(tree.root_node(), &mut all);
        for call in all.into_iter().step_by(25) {
            let understood = Code::new(&ws, ws.file(path).unwrap(), src, tree).call(call).is_some();
            if !understood {
                continue;
            }
            let at = call.child_by_field_name("arguments").unwrap().start_byte() + 1;
            let end = src[at..].find('\n').map_or(src.len(), |i| at + i);
            let text = format!("{}{}", &src[..at], &src[end..]);
            let started = Instant::now();
            let help = signature::signature_at(&mut ws, path, &text, at);
            time += started.elapsed();
            slowest = slowest.max(started.elapsed());
            total += 1;
            if help.is_some_and(|h| h.argument == 0) {
                found += 1;
            } else if shown < 15 {
                shown += 1;
                let line = src[..at].matches('\n').count();
                let file = path.file_name().unwrap().to_string_lossy();
                println!("  nothing at {file}:{}: {}", line + 1, src.lines().nth(line).unwrap().trim());
            }
        }
    }
    println!("hints for {found} of {total} calls, {:?} on average, {slowest:?} at most", time / total.max(1));
    assert!(found * 10 > total * 9);
}

/// Compiles sources with the JDK in JAVA_HOME and returns the errors.
fn javac(files: &[(PathBuf, String)], root: &Path, out: &Path) -> Vec<String> {
    let _ = fs::remove_dir_all(out);
    let mut arguments = String::new();
    for (path, src) in files {
        let to = out.join("src").join(path.strip_prefix(root).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(&to, src).unwrap();
        arguments.push_str(&format!("\"{}\"\n", to.display()));
    }
    fs::write(out.join("files"), arguments).unwrap();
    let java = PathBuf::from(env::var_os("JAVA_HOME").expect("JAVA_HOME is set"));
    let result = Command::new(java.join("bin/javac"))
        .args(["-J-Xmx1g", "-proc:none", "-nowarn", "-Xmaxerrs", "100", "-cp"])
        .arg(env::join_paths(jars()).unwrap())
        .arg("-d")
        .arg(out.join("classes"))
        .arg(format!("@{}", out.join("files").display()))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stderr).into_owned();
    let errors: Vec<String> =
        text.lines().filter(|l| l.contains(": error:")).map(str::to_owned).collect();
    assert!(result.status.success() || !errors.is_empty(), "javac failed: {text}");
    errors
}

fn declared_names<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let declares = node.kind().ends_with("_declaration")
        || matches!(
            node.kind(),
            "variable_declarator" | "formal_parameter" | "enum_constant" | "instanceof_expression"
                | "enhanced_for_statement" | "catch_formal_parameter" | "resource"
        );
    out.extend(node.child_by_field_name("name").filter(|n| declares && n.kind() == "identifier"));
    for child in node.named_children(&mut node.walk()) {
        declared_names(child, out);
    }
}

/// Renames declarations all over the project, one after the other, and lets
/// javac check what comes out. Works on a copy in the temp folder.
/// FEATHERITE_STEP=1 renames everything, the default every 40th name.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn renamed_project_still_compiles() {
    rename_all("new", |_, old| {
        let word = if old.starts_with(char::is_uppercase) { "Renamed" } else { "renamed" };
        format!("{word}{old}")
    });
}

/// Names that exist already have to be refused, or be harmless.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn renaming_to_existing_names_still_compiles() {
    let mut turn = 0;
    rename_all("taken", |names, old| {
        turn += 7;
        let same_case = |n: &&&str| {
            **n != old && n.starts_with(char::is_uppercase) == old.starts_with(char::is_uppercase)
        };
        let fitting: Vec<_> = names.iter().filter(same_case).collect();
        fitting.get(turn % fitting.len().max(1)).map_or_else(|| "other".to_owned(), |n| n.to_string())
    });
}

fn rename_all(label: &str, mut new_name: impl FnMut(&[&str], &str) -> String) {
    let Project { root, mut ws, files } = load();
    let mut files: Vec<(PathBuf, String)> = files.into_iter().map(|(p, s, _)| (p, s)).collect();
    let out = env::temp_dir().join(format!("featherite-rename-{label}-{}", std::process::id()));
    let broken_before = javac(&files, &root, &out);
    println!("errors before: {}", broken_before.len());
    for line in broken_before.iter().take(5) {
        println!("  {line}");
    }

    let step: usize = env::var("FEATHERITE_STEP").map_or(40, |s| s.parse().unwrap());
    let mut parser = JavaParser::default();
    let (mut done, mut count, mut slowest) = (0, 0, Duration::ZERO);
    let mut refused: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for i in 0..files.len() {
        let mut nth = i % step;
        loop {
            let (path, src) = files[i].clone();
            let tree = parser.parse(&Rope::from_str(&src));
            let mut names = Vec::new();
            declared_names(tree.root_node(), &mut names);
            let Some(name) = names.get(nth) else { break };
            nth += step;
            count += 1;
            let old = &src[name.byte_range()];
            let all: Vec<&str> = names.iter().map(|n| &src[n.byte_range()]).collect();
            let new = new_name(&all, old);
            let started = Instant::now();
            let sources = |p: &Path| files.iter().find(|f| f.0 == p).map(|f| f.1.clone());
            let result = rename::rename(&ws, &sources, &path, name.start_byte(), &new);
            slowest = slowest.max(started.elapsed());
            let renaming = match result {
                Ok(renaming) => renaming,
                Err(reason) => {
                    let line = src[..name.start_byte()].matches('\n').count() + 1;
                    let at = format!("{old} to {new} at {}:{line}: {reason}", path.file_name().unwrap().to_string_lossy());
                    let kind: String = reason.split('"').step_by(2).collect();
                    refused.entry(kind).or_insert((0, at)).0 += 1;
                    continue;
                }
            };
            done += 1;
            for e in renaming.edits.iter().rev() {
                let file = files.iter_mut().find(|f| f.0 == e.path).unwrap();
                file.1.replace_range(e.range.clone(), &e.text);
            }
            if let Some((from, to)) = &renaming.move_file {
                ws.remove_file(from);
                files.iter_mut().find(|f| f.0 == *from).unwrap().0 = to.clone();
            }
            for (path, src) in &files {
                let moved = renaming.move_file.as_ref().is_some_and(|(_, to)| to == path);
                if moved || renaming.edits.iter().any(|e| e.path == *path) {
                    let tree = parser.parse(&Rope::from_str(src));
                    ws.set_file(path, SourceFile::read(&tree, src));
                }
            }
        }
    }
    println!("renamed {done} of {count} declarations, {slowest:?} at most");
    for (kind, (count, example)) in &refused {
        println!("  refused {count:4}: {kind} -- {example}");
    }
    let broken_after = javac(&files, &root, &out);
    for line in broken_after.iter().take(30) {
        println!("  {line}");
    }
    assert!(broken_after.len() <= broken_before.len(), "{} errors after renaming", broken_after.len());
    fs::remove_dir_all(out).unwrap();
}

/// Prints what the null checks and the spell check say about a real project,
/// to find false alarms by reading.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn lists_doubtful_code_of_a_real_project() {
    use featherite_java::{nulls, spelling::Dictionary};
    let root = PathBuf::from(env::var_os("FEATHERITE_PROJECT").expect("FEATHERITE_PROJECT is set"));
    let jdk = env::var_os("JAVA_HOME").map(PathBuf::from);
    let jars: Vec<PathBuf> =
        env::var_os("FEATHERITE_JARS").map_or_else(Vec::new, |v| env::split_paths(&v).collect());
    let (class_path, _) = ClassPath::load(jdk.as_deref(), &jars);
    let mut ws = Workspace::new(class_path);
    let mut files = Vec::new();
    java_files(&root.join("src"), &mut files);
    let mut parser = JavaParser::default();
    let mut parsed = Vec::new();
    for path in files {
        let src = fs::read_to_string(&path).unwrap();
        let tree = parser.parse(&Rope::from_str(&src));
        ws.set_file(&path, SourceFile::read(&tree, &src));
        parsed.push((path, src, tree));
    }
    let lists = ["/usr/share/dict/american-english", "/usr/share/dict/british-english"];
    let dictionary = Dictionary::load(&lists.map(Path::new));
    let mut words: BTreeMap<String, usize> = BTreeMap::new();
    let mut warnings = 0;
    for (path, src, tree) in &parsed {
        let code = Code::new(&ws, ws.file(path).unwrap(), src, tree);
        for p in nulls::check(&code) {
            warnings += 1;
            let line = src[..p.range.start].matches('\n').count();
            let file = path.file_name().unwrap().to_string_lossy();
            let code = src.lines().nth(line).unwrap_or_default().trim();
            println!("{file}:{}  {}\n      {code}", line + 1, p.message);
        }
        for t in dictionary.iter().flat_map(|d| d.check(tree, src)) {
            *words.entry(t.word.to_lowercase()).or_default() += 1;
        }
    }
    println!("{warnings} warnings in {} files", parsed.len());
    println!("{} typos, {} different words", words.values().sum::<usize>(), words.len());
    println!("{}", words.keys().cloned().collect::<Vec<_>>().join(" "));
}

/// Takes an import away, types the first letters of the class where it is
/// used, and looks at which place of the list the right class is.
#[test]
#[ignore = "needs FEATHERITE_PROJECT, FEATHERITE_JARS and JAVA_HOME"]
fn suggests_the_right_class_first() {
    let Project { mut ws, files, .. } = load();
    for letters in [3, 5, usize::MAX] {
        let (mut places, mut slowest, mut time) = (BTreeMap::<usize, usize>::new(), Duration::ZERO, Duration::ZERO);
        let (mut total, mut missing) = (0, BTreeMap::<String, usize>::new());
        for (path, src, tree) in &files {
            let mut all = Vec::new();
            names(tree.root_node(), &mut all);
            let imports: Vec<_> = tree.root_node().named_children(&mut tree.walk()).filter(|n| n.kind() == "import_declaration").collect();
            for import in imports.iter().step_by(4) {
                let class = src[import.byte_range()].trim_start_matches("import").trim_end_matches(';').trim();
                if class.starts_with("static ") || class.ends_with('*') {
                    continue;
                }
                let simple = class.rsplit('.').next().unwrap();
                let Some(used) = all.iter().find(|n| &src[n.byte_range()] == simple) else { continue };
                let end = simple.char_indices().nth(letters).map_or(simple.len(), |(i, _)| i);
                let mut text = src.clone();
                text.replace_range(used.start_byte() + end..used.end_byte(), "");
                text.replace_range(import.byte_range(), &" ".repeat(import.byte_range().len()));
                let started = Instant::now();
                let items = complete::complete(&mut ws, path, &text, used.start_byte() + end).items;
                if started.elapsed() > Duration::from_millis(60) {
                    println!("  slow: {class} with {letters} letters took {:?}", started.elapsed());
                }
                slowest = slowest.max(started.elapsed());
                time += started.elapsed();
                total += 1;
                let is_it = |i: &complete::Item| i.import.as_deref() == Some(class) || i.insert == class || format!("{}.{}", i.detail, i.label) == class;
                match items.iter().position(is_it) {
                    Some(place) => *places.entry(place.min(9)).or_default() += 1,
                    None => *missing.entry(class.to_owned()).or_default() += 1,
                }
            }
            ws.set_file(path, SourceFile::read(tree, src));
        }
        let first = places.get(&0).copied().unwrap_or(0);
        let lost: usize = missing.values().sum();
        println!("{letters} letters: {first} of {total} first ({}%), {lost} not in the list, {:?} on average, slowest {slowest:?}", first * 100 / total.max(1), time / total.max(1) as u32);
        println!("  places: {places:?}\n  missing: {:?}", missing.iter().take(6).collect::<Vec<_>>());
    }
}

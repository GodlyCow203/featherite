//! Uses the real decompiler, which is downloaded into a temporary folder, and
//! the JDK from JAVA_HOME. Run with `cargo test -- --ignored`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

use featherite_decompile::{declaration, outline, Decompiler, Member, Origin, Place, Source};
use featherite_java::{classpath::ClassPath, model::ClassInfo, syntax::JavaParser};
use ropey::Rope;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("featherite-real-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn jdk() -> PathBuf {
    env::var_os("JAVA_HOME").expect("JAVA_HOME is set").into()
}

fn timed(decompiler: &Decompiler, class: &str, place: &Place) -> Source {
    let started = Instant::now();
    let source = decompiler.source(class, place);
    println!("{class}: {:?}, {} bytes in {:?}", source.origin, source.text.len(), started.elapsed());
    source
}

fn method(class: &str, name: &str, params: &[&str]) -> Member {
    let params = params.iter().map(|p| (*p).to_owned()).collect();
    Member::Method { class: class.into(), name: name.into(), params }
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME and the network"]
fn downloads_the_decompiler_and_reads_classes() {
    let folder = Folder::new("tool");
    let decompiler = Decompiler::new(Some(jdk()), folder.0.clone());
    assert!(!decompiler.tool_ready());
    decompiler.install_tool().unwrap();
    assert!(decompiler.tool_ready());

    let classes = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/classes");
    let place = Place::Folder(classes);
    let shop = timed(&decompiler, "fixture/Shop$Color", &place);
    assert_eq!(shop.origin, Origin::Decompiled, "{:?}", shop.note);
    for part in ["LIMIT = 42;", "\"anonymous\"", "record Price(long amount, String currency)", "default \"none\""] {
        assert!(shop.text.contains(part), "{part} in {}", shop.text);
    }
    let at = declaration(&shop.text, &method("fixture/Shop", "sell", &["String", "int[]"])).unwrap();
    assert!(shop.text[at..].starts_with("sell(String name, int[] counts)"));
    assert_eq!(timed(&decompiler, "fixture/Shop", &place), shop);

    let odd = timed(&decompiler, "fixture/$Odd$Name", &place);
    assert!(odd.text.contains("return 1;"), "{}", odd.text);

    // A JDK without src.zip, to decompile some of the largest classes.
    let home = folder.0.join("jdk");
    fs::create_dir_all(home.join("lib")).unwrap();
    fs::hard_link(jdk().join("lib/modules"), home.join("lib/modules"))
        .or_else(|_| fs::copy(jdk().join("lib/modules"), home.join("lib/modules")).map(|_| ()))
        .unwrap();
    let place = Place::Jdk(home);
    for class in ["java/util/HashMap$Node", "java/lang/String", "java/util/concurrent/ConcurrentHashMap"] {
        let source = timed(&decompiler, class, &place);
        assert_eq!(source.origin, Origin::Decompiled, "{class}: {:?}", source.note);
        assert!(declaration(&source.text, &Member::Class(class.into())).is_some(), "{class}");
    }
}

#[test]
#[ignore = "needs a JDK with src.zip in JAVA_HOME"]
fn reads_the_sources_of_the_jdk() {
    let folder = Folder::new("sources");
    let decompiler = Decompiler::new(Some(jdk()), folder.0.clone());
    let source = timed(&decompiler, "java/util/Map$Entry", &Place::Jdk(jdk()));
    assert_eq!(source.origin, Origin::Sources);
    let at = declaration(&source.text, &method("java/util/Map$Entry", "getKey", &[])).unwrap();
    assert!(source.text[at..].starts_with("getKey()"));
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn outlines_the_jdk_without_the_decompiler() {
    let folder = Folder::new("outline");
    let home = folder.0.join("jdk");
    fs::create_dir_all(home.join("lib")).unwrap();
    fs::hard_link(jdk().join("lib/modules"), home.join("lib/modules"))
        .or_else(|_| fs::copy(jdk().join("lib/modules"), home.join("lib/modules")).map(|_| ()))
        .unwrap();
    let decompiler = Decompiler::new(None, folder.0.join("cache"));
    for class in ["java/util/HashMap", "java/lang/Thread$State", "java/lang/Enum", "java/lang/Object"] {
        let source = timed(&decompiler, class, &Place::Jdk(home.clone()));
        assert_eq!(source.origin, Origin::Outline);
        assert!(declaration(&source.text, &Member::Class(class.into())).is_some(), "{}", source.text);
    }
}

/// Uses the jars in FEATHERITE_JARS if set, or else the JDK.
#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn outlines_of_many_classes_are_valid_java() {
    let jars: Vec<_> = env::var_os("FEATHERITE_JARS").iter().flat_map(env::split_paths).collect();
    let mut places: Vec<_> = jars.into_iter().map(|jar| (None, vec![jar])).collect();
    if places.is_empty() {
        places.push((Some(jdk()), Vec::new()));
    }
    let (mut count, mut bad) = (0, Vec::new());
    for (home, jars) in places {
        let (class_path, _) = ClassPath::load(home.as_deref(), &jars);
        let prefix = if home.is_some() { "java/util/" } else { "" };
        for class in class_path.below(prefix).filter(|n| !n.contains('$')).take(400) {
            let Some(info) = class_path.class(class) else { continue };
            let nested: Vec<_> = class_path
                .below(&format!("{class}$"))
                .filter_map(|n| class_path.class(n))
                .map(ClassInfo::from)
                .collect();
            let info = ClassInfo::from(info);
            // Kotlin allows names that can't be written in Java.
            let plain = |n: &String| !n.contains(['-', ' ', '?']);
            let writable = |c: &ClassInfo| {
                c.fields.iter().all(|f| plain(&f.name)) && c.methods.iter().all(|m| plain(&m.name))
            };
            if !nested.iter().chain([&info]).all(writable) {
                continue;
            }
            let text = outline(&info, &nested);
            count += 1;
            if JavaParser::default().parse(&Rope::from_str(&text)).root_node().has_error() {
                if bad.is_empty() {
                    println!("{text}");
                }
                bad.push(class.to_owned());
            }
        }
    }
    println!("{count} outlines, {} not valid: {bad:?}", bad.len());
    assert!(count > 0 && bad.is_empty());
}

/// Spreads over the classes of each jar in FEATHERITE_JARS.
#[test]
#[ignore = "needs a JDK in JAVA_HOME, jars in FEATHERITE_JARS and the network"]
fn decompiles_classes_of_real_libraries() {
    let folder = Folder::new("libraries");
    let decompiler = Decompiler::new(Some(jdk()), folder.0.clone());
    decompiler.install_tool().unwrap();
    let mut bad = Vec::new();
    for jar in env::split_paths(&env::var_os("FEATHERITE_JARS").expect("FEATHERITE_JARS is set")) {
        let (class_path, _) = ClassPath::load(None, std::slice::from_ref(&jar));
        let classes: Vec<&str> = class_path.below("").collect();
        for class in classes.iter().step_by(classes.len() / 4 + 1) {
            let source = timed(&decompiler, class, &Place::Jar(jar.clone()));
            let found = declaration(&source.text, &Member::Class((*class).to_owned())).is_some();
            if source.origin == Origin::Outline || !found {
                bad.push(format!("{class} {found} {:?}", source.note));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Comments are laid out again, but not a single word of code may change.
#[test]
#[ignore = "needs a JDK with src.zip in JAVA_HOME"]
fn tidy_comments_leave_the_code_alone() {
    let place = Place::Jdk(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is set").into());
    let code = |source: &str| -> Vec<String> {
        let tree = featherite_java::syntax::JavaParser::default().parse(&ropey::Rope::from_str(source));
        let (mut words, mut stack) = (Vec::new(), vec![tree.root_node()]);
        while let Some(node) = stack.pop() {
            if node.child_count() == 0 && !node.kind().ends_with("comment") {
                words.push(source[node.byte_range()].to_owned());
            }
            stack.extend(node.children(&mut node.walk()).collect::<Vec<_>>().into_iter().rev());
        }
        words
    };
    for class in ["String", "Thread", "Class", "Math"].map(|c| format!("java/lang/{c}")).into_iter().chain(
        ["HashMap", "Collections", "List", "Map", "Arrays", "Formatter", "concurrent/ConcurrentHashMap", "regex/Pattern"].map(|c| format!("java/util/{c}")),
    ) {
        let source = Decompiler::real_source(&class, &place).unwrap();
        let started = std::time::Instant::now();
        let tidied = featherite_java::javadoc::tidy(&source).text;
        let time = started.elapsed();
        assert!(code(&source) == code(&tidied), "{class}");
        let html = tidied.lines().filter(|l| l.trim_start().starts_with('*') && (l.contains("{@") || l.contains("<p>") || l.contains("&lt;"))).count();
        println!("{class}: {} lines to {} in {time:?}, {html} lines with signs left", source.lines().count(), tidied.lines().count());
        if class.ends_with("/Map") {
            println!("{}", tidied.lines().skip(30).take(60).collect::<Vec<_>>().join("\n"));
        }
    }
}

//! Uses the real decompiler, which is downloaded into a temporary folder, and
//! the JDK from JAVA_HOME. Run with `cargo test -- --ignored`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

use featherite_decompile::{declaration, Decompiler, Member, Origin, Place, Source};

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

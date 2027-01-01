//! The whole way from a jar to its text, with scripts in place of Java and
//! curl.

use std::{
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    time::{Duration, Instant},
};

use super::*;
use crate::{temp::Folder, testing};

struct Setup {
    folder: Folder,
    decompiler: Decompiler,
    place: Place,
}

impl Setup {
    fn new(mode: &str) -> Self {
        let folder = Folder::new("whole").unwrap();
        let jdk = folder.path().join("jdk");
        fs::create_dir_all(jdk.join("bin")).unwrap();
        symlink(testing::fixtures().join("fake-java"), jdk.join("bin/java")).unwrap();
        fs::write(jdk.join("mode"), mode).unwrap();
        let mut decompiler = Decompiler::new(Some(jdk), folder.path().join("cache"));
        decompiler.tool.sha256 = hash::hex(b"the tool");
        fs::create_dir(folder.path().join("cache")).unwrap();
        fs::write(&decompiler.tool.file, "the tool").unwrap();
        let place = Place::Jar(testing::shop_jar(&folder.path().join("shop.jar")));
        Self { folder, decompiler, place }
    }

    fn jdk(&self, file: &str) -> PathBuf {
        self.folder.path().join("jdk").join(file)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.jdk(file)).unwrap()
    }

    fn source(&self) -> Source {
        self.decompiler.source("fixture/Shop$Shelf", &self.place)
    }

    /// Checks that there is an outline and returns the reason.
    fn reason(&self) -> String {
        let source = self.source();
        assert_eq!(source.origin, Origin::Outline);
        assert!(source.text.contains("void sell(int count)"), "{}", source.text);
        let note = source.note.unwrap();
        let reason = note.strip_prefix("Only declarations are shown because ").unwrap();
        reason.strip_suffix('.').unwrap().to_owned()
    }
}

#[test]
fn decompiles_once_and_then_uses_the_cache() {
    let s = Setup::new("works");
    let first = s.source();
    assert_eq!((first.origin, &first.note), (Origin::Decompiled, &None));
    assert!(first.text.starts_with("package fixture; public class Shop"));
    assert_eq!(s.decompiler.source("fixture/Shop", &s.place), first);
    assert_eq!(s.read("runs"), "run\n");

    // Still there without the program.
    fs::remove_file(&s.decompiler.tool.file).unwrap();
    assert_eq!(s.source(), first);

    // A new version of the library is decompiled again.
    fs::write(&s.decompiler.tool.file, "the tool").unwrap();
    let Place::Jar(jar) = &s.place else { panic!() };
    let later = std::time::SystemTime::now() + Duration::from_secs(9);
    fs::File::options().append(true).open(jar).unwrap().set_modified(later).unwrap();
    s.source();
    assert_eq!(s.read("runs"), "run\nrun\n");
}

#[test]
fn the_decompiler_only_gets_the_needed_classes() {
    let s = Setup::new("works");
    s.source();
    let expected: Vec<_> = testing::SHOP.iter().map(|n| format!("./{n}.class")).collect();
    let mut input: Vec<_> = s.read("input").lines().map(str::to_owned).collect();
    input.sort_by_key(|n| n.replace(".class", ""));
    assert_eq!(input, expected);

    let args = s.read("args");
    assert!(args.starts_with("-Xmx256m\n"));
    let Place::Jar(jar) = &s.place else { panic!() };
    assert!(!args.contains(jar.to_str().unwrap()));
    assert!(!s.read("env").contains("JAVA_TOOL_OPTIONS"));
    let temp = PathBuf::from(args.lines().last().unwrap());
    assert!(!temp.parent().unwrap().exists());
}

#[test]
fn real_sources_come_first() {
    let s = Setup::new("works");
    let jar = s.folder.path().join("shop-sources.jar");
    testing::jar(&jar, &[("fixture/Shop.java", b"package fixture; class Shop {}")]);
    let source = s.source();
    assert_eq!((source.origin, source.text.as_str()), (Origin::Sources, "package fixture; class Shop {}"));
    assert!(!s.jdk("runs").exists());
}

#[test]
fn a_slow_decompiler_is_ended() {
    let mut s = Setup::new("slow");
    s.decompiler.tool.timeout = Duration::from_secs(1);
    let started = Instant::now();
    assert_eq!(s.reason(), "the decompiler took longer than 1 seconds");
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn failures_give_an_outline_and_are_tried_again() {
    for mode in ["broken", "silent", "gives-up"] {
        let s = Setup::new(mode);
        assert_eq!(s.reason(), "the decompiler can't handle this class", "{mode}");
        fs::write(s.jdk("mode"), "works").unwrap();
        assert_eq!(s.source().origin, Origin::Decompiled);
    }
}

#[test]
fn a_changed_program_is_never_run() {
    let s = Setup::new("works");
    fs::write(&s.decompiler.tool.file, "something else").unwrap();
    assert!(!s.decompiler.tool_ready());
    assert_eq!(s.reason(), "the decompiler file is damaged and has to be installed again");
    fs::remove_file(&s.decompiler.tool.file).unwrap();
    assert_eq!(s.reason(), "the decompiler is not installed");
    assert!(!s.jdk("runs").exists());
}

#[test]
fn missing_and_old_jdks_are_explained() {
    let mut s = Setup::new("works");
    fs::write(s.jdk("release"), "JAVA_VERSION=\"1.8.0_392\"\n").unwrap();
    assert_eq!(s.reason(), "the decompiler needs Java 17 or newer and the JDK is Java 8");
    fs::remove_file(s.jdk("release")).unwrap();
    fs::remove_file(s.jdk("bin/java")).unwrap();
    assert!(s.reason().starts_with("the decompiler could not be started ("));
    s.decompiler.jdk = None;
    assert_eq!(s.reason(), "there is no JDK to run the decompiler with");
}

#[test]
fn classes_that_cannot_be_read_are_explained() {
    let s = Setup::new("works");
    let gone = s.decompiler.source("fixture/Gone", &s.place);
    assert_eq!(gone.origin, Origin::Outline);
    assert!(gone.note.unwrap().starts_with("fixture.Gone can't be shown because it is no longer in "));
    assert!(gone.text.starts_with("// fixture.Gone can't be shown"));

    let jar = s.folder.path().join("bad.jar");
    fs::write(&jar, "not a jar").unwrap();
    let bad = s.decompiler.source("a/B", &Place::Jar(jar.clone())).note.unwrap();
    assert!(bad.ends_with("bad.jar can't be read."), "{bad}");

    testing::jar(&jar, &[("a/B.class", b"junk")]);
    fs::write(s.jdk("mode"), "broken").unwrap();
    let junk = s.decompiler.source("a/B", &Place::Jar(jar)).note.unwrap();
    assert_eq!(junk, "a.B can't be shown because its class file is damaged.");
}

#[test]
fn installs_the_program_over_https() {
    let mut s = Setup::new("works");
    let curl = s.folder.path().join("curl");
    symlink(testing::fixtures().join("fake-curl"), &curl).unwrap();
    s.decompiler.tool.curl = curl;
    fs::remove_file(&s.decompiler.tool.file).unwrap();
    let files = || fs::read_dir(s.folder.path().join("cache")).unwrap().count();

    let error = s.decompiler.install_tool().unwrap_err();
    assert_eq!(error, "Could not download the decompiler: curl: (6) Could not resolve host");
    assert_eq!(files(), 0);

    fs::write(s.folder.path().join("answer"), "a different program").unwrap();
    let error = s.decompiler.install_tool().unwrap_err();
    assert!(error.contains("not the expected file"), "{error}");
    assert_eq!(files(), 0);

    fs::write(s.folder.path().join("answer"), "the tool").unwrap();
    s.decompiler.install_tool().unwrap();
    assert!(s.decompiler.tool_ready());
    assert_eq!(files(), 1);
    let args = fs::read_to_string(s.folder.path().join("curl-args")).unwrap();
    assert!(args.starts_with("--disable\n") && args.contains("--proto\n=https\n"));
    assert!(args.trim_end().lines().last().unwrap().starts_with("https://repo1.maven.org/"));
}

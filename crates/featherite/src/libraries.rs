//! Finds the JDK and the library jars of a project.

use std::{
    env,
    ffi::OsStr,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::UNIX_EPOCH,
};

use featherite_build::{
    gradle::{self, Task},
    maven::{self, Tool},
};

const MARKER: &str = "FEATHERITE_JAR:";
/// Stands in front of a folder with source code, in place of a module.
const SOURCE: &str = "source";

/// Adds a task that prints the compile class path. Nothing in the project
/// itself is changed.
const INIT_SCRIPT: &str = r#"
allprojects { p ->
    p.tasks.register("featheriteClasspath") {
        doLast {
            def sets = p.extensions.findByName("sourceSets")
            if (sets != null) {
                sets.each { s -> s.allJava.srcDirs.each { println "FEATHERITE_JAR:source\t" + it } }
            }
            ["compileClasspath", "testCompileClasspath"].each { name ->
                def c = p.configurations.findByName(name)
                if (c != null) {
                    // The sources hold the comments that compiled classes lack.
                    if (System.getenv("FEATHERITE_SOURCES") == "1") {
                        try {
                            def ids = c.incoming.resolutionResult.allComponents.collect { it.id }
                                .findAll { it instanceof org.gradle.api.artifacts.component.ModuleComponentIdentifier }
                            p.dependencies.createArtifactResolutionQuery().forComponents(ids)
                                .withArtifacts(org.gradle.jvm.JvmLibrary, org.gradle.language.base.artifact.SourcesArtifact)
                                .execute().resolvedComponents
                                .each { it.getArtifacts(org.gradle.language.base.artifact.SourcesArtifact).each { a -> a.toString() } }
                        } catch (Exception e) {
                            println "No sources: " + e
                        }
                    }
                    c.incoming.artifactView { lenient = true }.files.each { println "FEATHERITE_JAR:" + p.projectDir + "\t" + it }
                }
            }
        }
    }
}
"#;

/// Whether Gradle also gets the source code of libraries.
pub static SOURCES: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Debug, Default)]
pub struct Libraries {
    pub jdk: Option<PathBuf>,
    pub jars: Vec<PathBuf>,
    /// The folder and the jars of every part of the project, if it has several.
    pub modules: Vec<(PathBuf, Vec<PathBuf>)>,
    /// Folders with source code that is part of the build. Empty if unknown.
    pub sources: Vec<PathBuf>,
    /// The project uses Gradle and its jars are missing or out of date.
    pub needs_gradle: bool,
}

impl Libraries {
    /// Uses what is already on disk. Never runs anything.
    pub fn find(root: &Path, jdk: Option<&Path>) -> Self {
        let cached = read_cache(root);
        let chosen = jdk.filter(|j| j.join("lib/modules").is_file()).map(Path::to_owned);
        Self {
            jdk: chosen.or_else(find_jdk),
            needs_gradle: cached.is_none() && tool(root).is_some(),
            ..Self::of(cached.unwrap_or_default())
        }
    }

    /// Each line is a jar, or the folder of a module, a tab and a jar.
    fn of(lines: Vec<String>) -> Self {
        let mut all = Self::default();
        for line in lines {
            let (folder, jar) = line.split_once('\t').unwrap_or(("", &line));
            let jar = PathBuf::from(jar);
            if folder == SOURCE {
                all.sources.push(jar);
                continue;
            }
            if !folder.is_empty() {
                let i = all.modules.iter().position(|m| m.0 == Path::new(folder)).unwrap_or_else(|| {
                    all.modules.push((folder.into(), Vec::new()));
                    all.modules.len() - 1
                });
                all.modules[i].1.push(jar.clone());
            }
            if !all.jars.contains(&jar) {
                all.jars.push(jar);
            }
        }
        if all.modules.len() < 2 {
            all.modules.clear();
        }
        all
    }

    /// Whether a file is built at all. Some projects keep the code for other
    /// versions next to it.
    pub fn builds(sources: &[PathBuf], file: &Path) -> bool {
        sources.is_empty() || sources.iter().any(|s| file.starts_with(s))
    }

    /// The jars that a file can use.
    pub fn jars_for(&self, file: &Path) -> &[PathBuf] {
        let around = self.modules.iter().filter(|m| file.starts_with(&m.0));
        around.max_by_key(|m| m.0.components().count()).map_or(&self.jars, |m| &m.1)
    }
}

pub fn tool(root: &Path) -> Option<Tool> {
    // Settings alone hold nothing that could be built.
    let scripts = ["build.gradle", "build.gradle.kts", "pom.xml"];
    Tool::of(root).filter(|_| scripts.iter().any(|f| root.join(f).is_file()))
}

/// The newest JDK on this computer.
fn find_jdk() -> Option<PathBuf> {
    all_jdks().into_iter().next()
}

/// Every JDK on this computer, newest first.
pub fn all_jdks() -> Vec<PathBuf> {
    let home = env::home_dir().unwrap_or_default();
    let mut candidates: Vec<PathBuf> = env::var_os("JAVA_HOME").map(PathBuf::from).into_iter().collect();
    for folder in [home.join(".java"), home.join(".jdks"), home.join(".gradle/jdks"), "/usr/lib/jvm".into()] {
        candidates.extend(fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()));
    }
    // Links such as java-25 lead to a folder that is listed anyway.
    let real = candidates.into_iter().filter_map(|p| p.canonicalize().ok());
    let mut jdks: Vec<PathBuf> = real.filter(|p| p.join("lib/modules").is_file()).collect();
    jdks.sort();
    jdks.dedup();
    let version = |p: &PathBuf| jdk_version(&fs::read_to_string(p.join("release")).unwrap_or_default());
    jdks.sort_by_key(|p| std::cmp::Reverse(version(p)));
    jdks
}

/// Reads `JAVA_VERSION="25.0.1"` from a JDK's release file.
fn jdk_version(release: &str) -> Vec<u32> {
    let line = release.lines().find_map(|l| l.strip_prefix("JAVA_VERSION="));
    line.unwrap_or_default().trim_matches('"').split('.').map_while(|p| p.parse().ok()).collect()
}

fn cache_file(root: &Path) -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cache")))?;
    let mut hash = DefaultHasher::new();
    root.hash(&mut hash);
    Some(base.join("featherite").join(format!("{:016x}.classpath", hash.finish())))
}

/// Changes whenever a build file is edited.
fn build_stamp(root: &Path) -> String {
    let files = [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        "gradle.properties",
        "gradle/libs.versions.toml",
    ];
    let time = |f: &&str| {
        let modified = fs::metadata(root.join(f)).ok()?.modified().ok()?;
        Some(format!("{f}={}", modified.duration_since(UNIX_EPOCH).ok()?.as_nanos()))
    };
    if Tool::of(root) == Some(Tool::Maven) {
        let poms = maven::poms(root);
        let names: Vec<String> = poms.iter().filter_map(|p| Some(p.strip_prefix(root).ok()?.to_string_lossy().into_owned())).collect();
        return names.iter().map(String::as_str).filter_map(|f| time(&f)).collect::<Vec<_>>().join(" ");
    }
    files.iter().filter_map(time).collect::<Vec<_>>().join(" ")
}

fn read_cache(root: &Path) -> Option<Vec<String>> {
    let text = fs::read_to_string(cache_file(root)?).ok()?;
    let settings = ["settings.gradle", "settings.gradle.kts"].map(|f| fs::read_to_string(root.join(f)).unwrap_or_default());
    // Lists from before modules were told apart would mix up their versions.
    if settings.iter().any(|s| s.contains("include")) && !text.contains("\nsource\t") {
        return None;
    }
    parse_cache(&text, &build_stamp(root), root)
}

/// The path in a line of the list.
fn jar_of(line: &str) -> &Path {
    Path::new(line.split_once('\t').map_or(line, |(_, jar)| jar))
}

fn parse_cache(text: &str, stamp: &str, root: &Path) -> Option<Vec<String>> {
    let (first, rest) = text.split_once('\n')?;
    let (jars, missing): (Vec<String>, Vec<String>) =
        rest.lines().map(str::to_owned).partition(|j| jar_of(j).exists());
    // Classes and jars that the project builds itself may not be there yet.
    // Downloaded libraries only disappear when a cache was cleaned.
    // Some plugins for Gradle keep their own caches inside of the project.
    let downloaded = |line: &String| {
        let p = jar_of(line);
        if p.starts_with(root) {
            return false;
        }
        let parts: Vec<_> = p.iter().collect();
        parts.contains(&OsStr::new(".m2")) || parts.windows(2).any(|w| w == [".gradle", "caches"])
    };
    (first == stamp && !missing.iter().any(downloaded)).then_some(jars)
}

/// The tasks from the last time Gradle was asked, unless the build changed.
pub fn known_tasks(root: &Path) -> Option<Vec<Task>> {
    if Tool::of(root) == Some(Tool::Maven) {
        return Some(maven::goals());
    }
    let text = fs::read_to_string(cache_file(root)?.with_extension("tasks")).ok()?;
    let (stamp, output) = text.split_once('\n')?;
    (stamp == build_stamp(root)).then(|| gradle::parse_tasks(output))
}

/// Asks Gradle for its tasks. Runs the build scripts, like `ask_gradle`.
pub fn ask_tasks(root: &Path, jdk: Option<&Path>) -> io::Result<Vec<Task>> {
    if Tool::of(root) == Some(Tool::Maven) {
        return Ok(maven::goals());
    }
    let jdk = jdk.filter(|_| env::var_os("JAVA_HOME").is_none());
    let output = gradle::command(root, jdk, &["tasks", "--all"]).stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(io::Error::other(failure(&output.stderr)));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    if let Some(cache) = cache_file(root) {
        fs::create_dir_all(cache.parent().unwrap())?;
        fs::write(cache.with_extension("tasks"), format!("{}\n{text}", build_stamp(root)))?;
    }
    Ok(gradle::parse_tasks(&text))
}

/// The line of Gradle's error output that says what went wrong.
fn failure(stderr: &[u8]) -> String {
    let errors = String::from_utf8_lossy(stderr);
    let mut lines = errors.lines().skip_while(|l| !l.contains("What went wrong"));
    let reason = lines.nth(1).or_else(|| errors.lines().find(|l| !l.trim().is_empty()));
    reason.unwrap_or("Gradle failed without a message").to_owned()
}

fn parse_output(output: &str) -> Vec<String> {
    let mut jars: Vec<String> = Vec::new();
    for line in output.lines() {
        if let Some((_, path)) = line.split_once(MARKER) {
            let path = path.trim().to_owned();
            if !jars.contains(&path) {
                jars.push(path);
            }
        }
    }
    jars
}

/// Asks Gradle for the library jars. This runs the project's build scripts,
/// so it is only called when the user asks for it. Can take minutes.
pub fn ask_gradle(root: &Path, jdk: Option<&Path>) -> io::Result<Libraries> {
    let cache = cache_file(root).ok_or_else(|| io::Error::other("no home folder"))?;
    fs::create_dir_all(cache.parent().unwrap())?;
    if Tool::of(root) == Some(Tool::Maven) {
        let all = ask_maven(root, jdk)?;
        let all = all.iter().map(|j| j.to_string_lossy().into_owned()).collect();
        return remember(root, &cache, all);
    }
    let script = cache.with_extension("init.gradle");
    fs::write(&script, INIT_SCRIPT)?;

    let path = script.to_string_lossy();
    let arguments = ["--no-configuration-cache", "--quiet", "--init-script", &path, "featheriteClasspath"];
    let jdk = jdk.filter(|_| env::var_os("JAVA_HOME").is_none());
    let mut command = gradle::command(root, jdk, &arguments);
    command.stdin(Stdio::null());
    command.env("FEATHERITE_SOURCES", if SOURCES.load(Ordering::Relaxed) { "1" } else { "0" });
    let output = command.output();
    let _ = fs::remove_file(&script);
    let output = output?;
    if !output.status.success() {
        return Err(io::Error::other(failure(&output.stderr)));
    }
    let all = parse_output(&String::from_utf8_lossy(&output.stdout));
    remember(root, &cache, all)
}

fn remember(root: &Path, cache: &Path, all: Vec<String>) -> io::Result<Libraries> {
    fs::write(cache, format!("{}\n{}", build_stamp(root), all.join("\n")))?;
    Ok(Libraries::of(all.into_iter().filter(|j| jar_of(j).exists()).collect()))
}

fn ask_maven(root: &Path, jdk: Option<&Path>) -> io::Result<Vec<PathBuf>> {
    let jdk = jdk.filter(|_| env::var_os("JAVA_HOME").is_none());
    let run = |goals: &[&str]| {
        let output = maven::command(root, jdk, goals, false).stdin(Stdio::null()).output();
        let output = output.map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::other("Maven is not installed, and the project has no mvnw"),
            _ => e,
        })?;
        Ok::<_, io::Error>((output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned()))
    };
    let list = "dependency:build-classpath";
    let (mut done, mut text) = run(&[list])?;
    if !done && maven::poms(root).len() > 1 {
        // Modules that need each other have to be compiled for this.
        (done, text) = run(&["test-compile", list])?;
    }
    if !done {
        return Err(io::Error::other(maven::failure(&text)));
    }
    if SOURCES.load(Ordering::Relaxed) {
        // Only for descriptions, so it may fail.
        let _ = run(&["--fail-never", "dependency:sources"]);
    }
    Ok(maven::parse_class_path(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the real Maven on the project in FEATHERITE_MAVEN.
    #[test]
    #[ignore = "needs Maven and a project"]
    fn real_maven_names_the_libraries() {
        let root = PathBuf::from(env::var_os("FEATHERITE_MAVEN").expect("FEATHERITE_MAVEN is not set"));
        let started = std::time::Instant::now();
        let jars = ask_gradle(&root, None).unwrap().jars;
        println!("{} jars in {:?}", jars.len(), started.elapsed());
        assert!(!jars.is_empty() && jars.iter().all(|j| j.exists()));
        let again = Libraries::find(&root, None);
        assert!(!again.needs_gradle, "the answer is remembered");
        assert_eq!(again.jars, jars);
    }

    #[test]
    fn newest_jdk_version_wins() {
        let v = |s: &str| jdk_version(&format!("IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"{s}\"\n"));
        assert!(v("25.0.1") > v("21.0.13"));
        assert!(v("21.0.13") > v("21.0.2"));
        assert!(jdk_version("").is_empty());
    }

    #[test]
    fn jars_are_read_from_noisy_output() {
        let out = "Welcome!\nFEATHERITE_JAR:/a/b c.jar\nnote\nFEATHERITE_JAR:/d.jar\nFEATHERITE_JAR:/d.jar\n";
        assert_eq!(parse_output(out), ["/a/b c.jar", "/d.jar"]);
    }

    #[test]
    fn modules_keep_their_own_jars() {
        let lines = ["/p/a\t/x-1.jar", "/p/a\t/y.jar", "/p/b\t/x-2.jar", "/p/b\t/y.jar"];
        let all = Libraries::of(lines.map(str::to_owned).to_vec());
        let paths = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(PathBuf::from).collect() };
        assert_eq!(all.jars, paths(&["/x-1.jar", "/y.jar", "/x-2.jar"]));
        assert_eq!(all.jars_for(Path::new("/p/b/src/T.java")), paths(&["/x-2.jar", "/y.jar"]));
        assert_eq!(all.jars_for(Path::new("/p/T.java")).len(), 3);
        let with_sources = Libraries::of(vec!["source\t/p/src/main/java".into(), "/p\t/x.jar".into()]);
        assert_eq!((with_sources.jars.len(), with_sources.sources.len()), (1, 1));
        assert!(Libraries::builds(&with_sources.sources, Path::new("/p/src/main/java/a/T.java")));
        assert!(!Libraries::builds(&with_sources.sources, Path::new("/p/src/old/java/a/T.java")));
        assert!(Libraries::builds(&[], Path::new("/p/T.java")), "nobody asked Gradle yet");
        // One module, and lists from before modules were kept.
        assert!(Libraries::of(vec!["/p\t/x.jar".into()]).modules.is_empty());
        assert_eq!(Libraries::of(vec!["/x.jar".into()]).jars, paths(&["/x.jar"]));
    }

    #[test]
    fn gradle_errors_are_short() {
        let text = "\nFAILURE: Build failed\n\n* What went wrong:\nPlugin x was not found\n\n* Try:\n";
        assert_eq!(failure(text.as_bytes()), "Plugin x was not found");
        assert_eq!(failure(b"\nno java\n"), "no java");
        assert_eq!(failure(b""), "Gradle failed without a message");
    }

    #[test]
    fn cache_is_dropped_when_build_files_or_jars_change() {
        let jar = env!("CARGO_MANIFEST_DIR");
        assert_eq!(parse_cache(&format!("s1\n{jar}"), "s1", Path::new("/p")), Some(vec![jar.into()]));
        assert_eq!(parse_cache(&format!("s1\n{jar}"), "s2", Path::new("/p")), None);
        for gone in ["/home/x/.gradle/caches/modules-2/a.jar", "/home/x/.m2/repository/a.jar"] {
            assert_eq!(parse_cache(&format!("s1\n{jar}\n{gone}"), "s1", Path::new("/p")), None, "{gone}");
        }
    }

    #[test]
    fn a_project_that_was_never_built_still_counts_as_loaded() {
        let jar = env!("CARGO_MANIFEST_DIR");
        let text = format!("s1\n{jar}\n/p/common/build/classes/java/main\n/p/build/moddev/artifacts/a.jar\n/p/.gradle/caches/paperweight/a.jar");
        assert_eq!(parse_cache(&text, "s1", Path::new("/p")), Some(vec![jar.into()]), "the rest is used");
    }

    /// Runs Gradle on the project in FEATHERITE_PROJECT and prints its jars.
    #[test]
    #[ignore = "needs a Gradle project in FEATHERITE_PROJECT"]
    fn asks_gradle_in_a_real_project() {
        let root = PathBuf::from(env::var_os("FEATHERITE_PROJECT").expect("FEATHERITE_PROJECT is set"));
        let jars = ask_gradle(&root, find_jdk().as_deref()).unwrap();
        for jar in &jars.jars {
            println!("{MARKER}{}", jar.display());
        }
        for (folder, own) in &jars.modules {
            println!("{}: {} jars", folder.display(), own.len());
        }
        assert!(!jars.jars.is_empty());
        assert!(!Libraries::find(&root, None).needs_gradle, "the result is remembered");
    }
}

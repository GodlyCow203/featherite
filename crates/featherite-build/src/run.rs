//! What can be started in a project, and the commands for it.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    path::{absolute, Path, PathBuf},
    process::Command,
};

use crate::{gradle, main_class, maven::{self, Tool}};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunConfig {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Gradle {
        tasks: Vec<String>,
    },
    MainClass {
        class: String,
        args: Vec<String>,
    },
    /// A Minecraft server. Relative paths start at the project.
    Server {
        jar: PathBuf,
        folder: PathBuf,
        memory_mb: u32,
        /// Copied into the server's `plugins` folder before the start.
        plugin_jar: Option<PathBuf>,
    },
}

/// Folders below the project that can hold sources or a subproject.
const MAX_DEPTH: usize = 24;
const MAX_MODULE_DEPTH: usize = 3;
const MAX_SOURCE: u64 = 1 << 20;
const SERVER_MEMORY_MB: u32 = 2048;
const SERVER_JARS: [&str; 7] = ["paper", "purpur", "folia", "spigot", "craftbukkit", "leaf", "server"];
const BUILD_FILES: [&str; 3] = ["build.gradle", "build.gradle.kts", "pom.xml"];

/// Makes the JVM of the requested tasks wait for a debugger. Other tasks that
/// run Java, such as code generators, are left alone.
const DEBUG_SCRIPT: &str = r#"
def port = gradle.startParameter.projectProperties["featheriteDebugPort"]
def wanted = gradle.startParameter.taskNames.collect { it.substring(it.lastIndexOf(":") + 1) }
allprojects { p ->
    p.tasks.configureEach { t ->
        if (port != null && wanted.contains(t.name) && (t instanceof JavaExec || t instanceof Test)) {
            t.jvmArgs("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:" + port)
            t.outputs.upToDateWhen { false }
            if (t instanceof Test) {
                t.maxParallelForks = 1
            }
        }
    }
}
"#;

/// Reads the project's files to find out what can be started; the most
/// useful choice comes first. Runs nothing. Reads all sources, so call it on
/// a background thread.
pub fn detect(root: &Path) -> Vec<RunConfig> {
    let mut found = Vec::new();
    let gradle = |name: String| RunConfig { kind: Kind::Gradle { tasks: vec![name.clone()] }, name };
    let is_gradle = ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]
        .iter()
        .any(|f| root.join(f).is_file());
    let mut packaging = Vec::new();
    if is_gradle {
        for (prefix, script) in gradle_modules(root) {
            for task in plugin_tasks(&script) {
                let list = if task == "shadowJar" { &mut packaging } else { &mut found };
                list.push(gradle(format!("{prefix}{task}")));
            }
        }
    }
    found.extend(servers(root));
    let mut classes = Vec::new();
    find_main_classes(root, 0, &mut classes);
    classes.sort();
    classes.dedup();
    found.extend(classes.into_iter().map(|class| RunConfig {
        name: class.rsplit('.').next().unwrap_or_default().to_owned(),
        kind: Kind::MainClass { class, args: Vec::new() },
    }));
    if Tool::of(root) == Some(Tool::Maven) {
        found.extend(["package", "test", "clean package"].map(|goals| RunConfig {
            name: goals.into(),
            kind: Kind::Gradle { tasks: goals.split(' ').map(str::to_owned).collect() },
        }));
    }
    if is_gradle {
        found.extend(["build", "test"].map(|t| gradle(t.into())));
        found.extend(packaging);
    }
    found
}

/// Builds the command. Nothing runs yet, but for a server the plugin is
/// copied. A main class of a Gradle or Maven project must be compiled
/// already; other projects are compiled in memory by Java itself.
///
/// With a debug port, the program waits until a debugger connects to it from
/// this computer.
pub fn command(
    config: &RunConfig,
    root: &Path,
    jdk: Option<&Path>,
    class_path: &[PathBuf],
    debug_port: Option<u16>,
) -> io::Result<Command> {
    let root = &absolute(root)?;
    match &config.kind {
        Kind::Gradle { tasks } if Tool::of(root) == Some(Tool::Maven) => {
            if debug_port.is_some() {
                let text = "Goals of Maven can't be debugged. Choose a main class instead";
                return Err(io::Error::new(io::ErrorKind::Unsupported, text));
            }
            let goals: Vec<&str> = tasks.iter().map(String::as_str).collect();
            Ok(maven::command(root, jdk, &goals, true))
        }
        Kind::Gradle { tasks } => {
            let debug = match debug_port {
                Some(port) => Some((port, cache_folder()?)),
                None => None,
            };
            gradle_command(tasks, root, jdk, debug)
        }
        Kind::MainClass { class, args } => {
            let mut command = java(jdk)?;
            command.current_dir(root).args(debug_port.map(debug_agent));
            add_main_class(&mut command, class, root, class_path)?;
            command.args(args);
            Ok(command)
        }
        Kind::Server { jar, folder, memory_mb, plugin_jar } => {
            let (jar, folder) = (root.join(jar), root.join(folder));
            if !jar.is_file() {
                return Err(not_found(format!("The server {} does not exist", jar.display())));
            }
            if *memory_mb == 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "The server needs some memory"));
            }
            check_eula(&folder)?;
            if let Some(plugin) = plugin_jar {
                copy_plugin(&root.join(plugin), &folder.join("plugins"))?;
            }
            let mut command = java(jdk)?;
            command
                .current_dir(folder)
                .arg(format!("-Xmx{memory_mb}M"))
                .args(debug_port.map(debug_agent))
                // Colours, although the output is not a terminal.
                .args(["-Dterminal.jline=false", "-Dterminal.ansi=true", "-jar"])
                .arg(jar)
                .arg("nogui");
            Ok(command)
        }
    }
}

fn not_found(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}

fn java(jdk: Option<&Path>) -> io::Result<Command> {
    Ok(match jdk {
        Some(jdk) => Command::new(absolute(jdk)?.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" })),
        None => Command::new("java"),
    })
}

fn debug_agent(port: u16) -> String {
    format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:{port}")
}

fn cache_folder() -> io::Result<PathBuf> {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".cache")))
        .map(|base| base.join("featherite"))
        .ok_or_else(|| not_found("There is no home folder".into()))
}

fn gradle_command(
    tasks: &[String],
    root: &Path,
    jdk: Option<&Path>,
    debug: Option<(u16, PathBuf)>,
) -> io::Result<Command> {
    let tasks: Vec<&str> = tasks.iter().map(String::as_str).collect();
    let mut command = gradle::command(root, jdk, &tasks);
    if let Some((port, folder)) = debug {
        let script = folder.join("debug.init.gradle");
        if fs::read_to_string(&script).ok().as_deref() != Some(DEBUG_SCRIPT) {
            fs::create_dir_all(&folder)?;
            fs::write(&script, DEBUG_SCRIPT)?;
        }
        command.arg("--no-configuration-cache").arg(format!("-PfeatheriteDebugPort={port}"));
        command.arg("--init-script").arg(script);
    }
    Ok(command)
}

fn add_main_class(command: &mut Command, class: &str, root: &Path, jars: &[PathBuf]) -> io::Result<()> {
    let is_part = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'));
    if !class.split('.').all(is_part) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{class:?} is not a class name")));
    }
    let mut modules = Vec::new();
    find_modules(root, 0, &mut modules);
    let is_built = !modules.is_empty();
    if !is_built {
        modules.push(root.to_owned());
    }

    let file = class.replace('.', "/");
    let compiled = format!("{file}.class");
    let mut folders = output_folders(&modules);
    // The module of the class wins if two have files of the same name.
    folders.sort_by_key(|f| !f.join(&compiled).is_file());
    let entries: Vec<&PathBuf> = folders.iter().chain(jars).collect();
    let is_compiled = entries.iter().any(|e| e.join(&compiled).is_file());
    let class_path: OsString = env::join_paths(entries).map_err(io::Error::other)?;
    if !class_path.is_empty() {
        command.arg("-cp").arg(class_path);
    }
    if is_compiled {
        command.arg(class);
        return Ok(());
    }
    if is_built {
        return Err(not_found(format!("{class} is not compiled yet. Build the project first")));
    }
    let source = ["src/main/java", "src", ""].iter().map(|s| root.join(s).join(format!("{file}.java")));
    let source = source.into_iter().find(|f| f.is_file());
    command.arg(source.ok_or_else(|| not_found(format!("There is no source file for {class}")))?);
    Ok(())
}

fn output_folders(modules: &[PathBuf]) -> Vec<PathBuf> {
    // All main folders come before test folders, whatever their module.
    let names = [
        "build/classes/java/main",
        "build/resources/main",
        "target/classes",
        "build/classes/java/test",
        "build/resources/test",
        "target/test-classes",
    ];
    let all = names.iter().flat_map(|n| modules.iter().map(move |m| m.join(n)));
    all.filter(|f| f.is_dir()).collect()
}

/// Accepting the licence is up to the user, so this only looks.
fn check_eula(folder: &Path) -> io::Result<()> {
    let file = folder.join("eula.txt");
    let text = fs::read_to_string(&file).unwrap_or_default();
    let accepted = text.lines().filter_map(|l| l.split_once('=')).any(|(key, value)| {
        key.trim() == "eula" && value.trim().eq_ignore_ascii_case("true")
    });
    if accepted {
        return Ok(());
    }
    let message = format!(
        "The Minecraft EULA is not accepted for this server. Read https://aka.ms/MinecraftEULA and, \
         if you agree, write eula=true into {}",
        file.display()
    );
    Err(io::Error::new(io::ErrorKind::PermissionDenied, message))
}

fn copy_plugin(jar: &Path, plugins: &Path) -> io::Result<()> {
    if !jar.is_file() {
        return Err(not_found(format!("The plugin {} does not exist. Build it first", jar.display())));
    }
    let name = jar.file_name().filter(|_| has_extension(jar, "jar")).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("The plugin {} is not a jar", jar.display()))
    })?;
    let target = plugins.join(name);
    if target.canonicalize().is_ok_and(|t| jar.canonicalize().is_ok_and(|j| j == t)) {
        return Ok(());
    }
    fs::create_dir_all(plugins)?;
    // A server that still runs keeps its old jar until the rename.
    let mut part = name.to_owned();
    part.push(".part");
    let part = plugins.join(part);
    let copied = fs::copy(jar, &part).and_then(|_| fs::rename(&part, &target));
    if copied.is_err() {
        let _ = fs::remove_file(&part);
    }
    copied
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension() == Some(OsStr::new(extension))
}

/// Subfolders worth reading. Links are not followed.
fn folders(folder: &Path) -> Vec<PathBuf> {
    let is_source = |name: &str| {
        !name.starts_with('.') && !matches!(name, "build" | "out" | "target" | "bin" | "node_modules" | "run")
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut folders: Vec<PathBuf> = entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && is_source(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    folders.sort();
    folders
}

fn find_modules(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if BUILD_FILES.iter().any(|f| folder.join(f).is_file()) {
        found.push(folder.to_owned());
    }
    if depth < MAX_MODULE_DEPTH {
        folders(folder).iter().for_each(|f| find_modules(f, depth + 1, found));
    }
}

/// The build scripts of the project and its subprojects, with the prefix for
/// their tasks.
fn gradle_modules(root: &Path) -> Vec<(String, String)> {
    let read = |folder: &Path, name: &str| {
        let texts = ["", ".kts"].map(|e| fs::read_to_string(folder.join(format!("{name}.gradle{e}"))));
        texts.into_iter().flatten().collect::<String>()
    };
    let settings = read(root, "settings");
    let mut modules = Vec::new();
    find_modules(root, 0, &mut modules);
    let mut found = Vec::new();
    for module in modules {
        let Ok(path) = module.strip_prefix(root) else { continue };
        let names: Vec<_> = path.iter().map(|n| n.to_string_lossy()).collect();
        if names.last().is_some_and(|n| !settings.contains(&**n)) {
            continue;
        }
        let prefix = names.iter().map(|n| format!("{n}:")).collect();
        found.push((prefix, read(&module, "build")));
    }
    found
}

/// Tasks that come from well known plugins.
fn plugin_tasks(script: &str) -> Vec<&'static str> {
    let lines = || script.lines().map(str::trim).filter(|l| !l.starts_with("//"));
    let uses = |names: &[&str]| lines().any(|l| names.iter().any(|n| l.contains(n)));
    let is_application = |line: &str| {
        let name = line.strip_prefix("id").or_else(|| line.strip_prefix("apply plugin:")).unwrap_or(line);
        name.trim_matches(|c: char| c.is_whitespace() || "()'\"`".contains(c)) == "application"
    };
    let mods = ["fabric-loom", "fabric.loom", "architectury.loom", "net.neoforged", "net.minecraftforge.gradle"];
    let mut tasks = Vec::new();
    if lines().any(is_application) {
        tasks.push("run");
    }
    if uses(&mods) {
        tasks.push("runClient");
    }
    if uses(&mods) || uses(&["xyz.jpenilla.run-paper", "plugins.run.paper", "plugins.runPaper"]) {
        tasks.push("runServer");
    }
    if uses(&["com.gradleup.shadow", "com.github.johnrengelman.shadow", "plugins.shadow"]) {
        tasks.push("shadowJar");
    }
    tasks
}

fn servers(root: &Path) -> Vec<RunConfig> {
    let plugin_jar = plugin_jar(root);
    let mut found = Vec::new();
    for name in ["run", "server", "test-server", "testserver"] {
        let folder = root.join(name);
        let is_server = |jar: &PathBuf| {
            let name = jar.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            SERVER_JARS.iter().any(|s| name.starts_with(s))
        };
        let Some(jar) = newest_jar(&folder, is_server) else { continue };
        let kind =
            Kind::Server { jar, folder, memory_mb: SERVER_MEMORY_MB, plugin_jar: plugin_jar.clone() };
        found.push(RunConfig { name: format!("Minecraft server ({name})"), kind });
    }
    found
}

/// The jar of the last build, if the project is a server plugin.
fn plugin_jar(root: &Path) -> Option<PathBuf> {
    let resources = root.join("src/main/resources");
    ["plugin.yml", "paper-plugin.yml"].iter().find(|f| resources.join(f).is_file())?;
    newest_jar(&root.join("build/libs"), |jar| {
        let name = jar.file_stem().unwrap_or_default().to_string_lossy();
        !["-sources", "-javadoc", "-plain", "-dev"].iter().any(|s| name.ends_with(s))
    })
}

fn newest_jar(folder: &Path, accept: impl Fn(&PathBuf) -> bool) -> Option<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    entries
        .filter(|p| has_extension(p, "jar") && p.is_file() && accept(p))
        .max_by_key(|p| (p.metadata().and_then(|m| m.modified()).ok(), p.clone()))
}

fn find_main_classes(folder: &Path, depth: usize, found: &mut Vec<String>) {
    // Tests are started by the build, not by hand.
    if folder.ends_with("src/test") || depth > MAX_DEPTH {
        return;
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let fits = has_extension(&path, "java")
            && entry.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCE);
        if let Some(source) = fits.then(|| fs::read(&path).ok()).flatten() {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            found.extend(main_class::find(&String::from_utf8_lossy(&source), &stem));
        }
    }
    folders(folder).iter().for_each(|f| find_main_classes(f, depth + 1, found));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::Folder;

    const MAIN: &str = "package dev.sample;\nclass Main { public static void main(String[] a) {} }";

    fn names(configs: &[RunConfig]) -> Vec<&str> {
        configs.iter().map(|c| c.name.as_str()).collect()
    }

    fn args(command: &Command) -> Vec<String> {
        command.get_args().map(|a| a.to_str().unwrap().to_owned()).collect()
    }

    fn main_config(class: &str, args: &[&str]) -> RunConfig {
        let args = args.iter().map(|a| a.to_string()).collect();
        RunConfig { name: "Main".into(), kind: Kind::MainClass { class: class.into(), args } }
    }

    fn server_config(plugin: Option<&str>) -> RunConfig {
        RunConfig {
            name: "Server".into(),
            kind: Kind::Server {
                jar: "server/paper-26.jar".into(),
                folder: "server".into(),
                memory_mb: 1024,
                plugin_jar: plugin.map(PathBuf::from),
            },
        }
    }

    #[test]
    fn plugin_projects_are_understood() {
        let root = Folder::new("run").unwrap();
        let script = "plugins {\n  id 'java'\n  // id 'application'\n  id 'xyz.jpenilla.run-paper' version '3'\n  \
                      id \"com.gradleup.shadow\" version '9'\n}";
        root.file("build.gradle", script);
        root.file("src/main/resources/plugin.yml", "name: Sample");
        root.file("src/main/java/dev/sample/Main.java", MAIN);
        root.file("src/test/java/dev/sample/Try.java", &MAIN.replace("Main", "Try"));
        root.file("build/libs/sample-1.0-sources.jar", "");
        let plugin = root.file("build/libs/sample-1.0.jar", "");
        root.file("server/library.jar", "");
        let jar = root.file("server/paper-26.jar", "");

        let found = detect(root.path());
        assert_eq!(names(&found), ["runServer", "Minecraft server (server)", "Main", "build", "test", "shadowJar"]);
        let folder = root.path().join("server");
        assert_eq!(found[1].kind, Kind::Server { jar, folder, memory_mb: 2048, plugin_jar: Some(plugin) });
        assert_eq!(found[2], main_config("dev.sample.Main", &[]));
    }

    #[test]
    fn subprojects_get_a_prefix() {
        let root = Folder::new("run").unwrap();
        root.file("settings.gradle.kts", "include(\"app\", \"libs:tool\")");
        root.file("app/build.gradle.kts", "plugins {\n    application\n}");
        root.file("libs/tool/build.gradle.kts", "plugins {\n    id(\"application\")\n}");
        root.file("unused/build.gradle", "apply plugin: 'application'");
        assert_eq!(names(&detect(root.path())), ["app:run", "libs:tool:run", "build", "test"]);
    }

    #[test]
    fn plain_folders_only_have_main_classes() {
        let root = Folder::new("run").unwrap();
        assert_eq!(detect(root.path()), []);
        root.file("Hello.java", "void main() {}");
        root.file("out/Old.java", "void main() {}");
        assert_eq!(names(&detect(root.path())), ["Hello"]);
    }

    #[test]
    fn compiled_classes_run_from_the_build_folder() {
        let root = Folder::new("run").unwrap();
        root.file("build.gradle", "");
        root.file("src/main/java/dev/sample/Main.java", MAIN);
        let config = main_config("dev.sample.Main", &["-a b", "$HOME"]);
        let jars = [PathBuf::from("/l/a.jar")];
        let error = command(&config, root.path(), None, &jars, None).unwrap_err();
        assert!(error.to_string().contains("Build the project first"), "{error}");

        root.file("build/classes/java/main/dev/sample/Main.class", "");
        let command = command(&config, root.path(), Some(Path::new("/jdk")), &jars, Some(5005)).unwrap();
        #[cfg(unix)]
        assert_eq!(command.get_program(), "/jdk/bin/java");
        assert_eq!(command.get_current_dir(), Some(root.path()));
        let classes = root.path().join("build/classes/java/main");
        let class_path = env::join_paths([classes, jars[0].clone()]).unwrap().into_string().unwrap();
        let agent = "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:5005";
        assert_eq!(args(&command), [agent, "-cp", &class_path, "dev.sample.Main", "-a b", "$HOME"]);
    }

    #[test]
    fn plain_sources_are_started_by_java_itself() {
        let root = Folder::new("run").unwrap();
        let file = root.file("src/dev/sample/Main.java", MAIN);
        let found = command(&main_config("dev.sample.Main", &["x"]), root.path(), None, &[], None).unwrap();
        assert_eq!(args(&found), [file.to_str().unwrap(), "x"]);
        let error = command(&main_config("dev.Gone", &[]), root.path(), None, &[], None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn class_names_can_not_be_options() {
        for class in ["-javaagent:x.jar", "", "a..B", "@file", "../A", "a b"] {
            let error = command(&main_config(class, &[]), Path::new("/p"), None, &[], None).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{class}");
        }
    }

    #[test]
    fn a_server_needs_an_accepted_eula() {
        let root = Folder::new("run").unwrap();
        root.file("server/paper-26.jar", "");
        root.file("build/libs/p.jar", "new");
        let config = server_config(Some("build/libs/p.jar"));
        let eula = root.path().join("server/eula.txt");
        for text in [None, Some("eula=false\n"), Some("#eula=true\n"), Some("x=eula=true")] {
            if let Some(text) = text {
                root.file("server/eula.txt", text);
            }
            let error = command(&config, root.path(), None, &[], None).unwrap_err().to_string();
            assert!(error.contains("EULA") && error.contains(eula.to_str().unwrap()), "{error}");
            assert_eq!(fs::read_to_string(&eula).ok().as_deref(), text, "the file is left alone");
        }
        assert!(!root.path().join("server/plugins").exists(), "nothing was copied");
    }

    #[test]
    fn a_server_gets_the_plugin_and_its_limits() {
        let root = Folder::new("run").unwrap();
        let jar = root.file("server/paper-26.jar", "");
        root.file("server/eula.txt", "#comment\neula = TRUE\n");
        root.file("server/plugins/p.jar", "old");
        root.file("server/plugins/other.jar", "other");
        root.file("build/libs/p.jar", "new");
        let found = command(&server_config(Some("build/libs/p.jar")), root.path(), None, &[], None).unwrap();
        assert_eq!(found.get_program(), "java");
        assert_eq!(found.get_current_dir(), Some(&*root.path().join("server")));
        let options = ["-Xmx1024M", "-Dterminal.jline=false", "-Dterminal.ansi=true", "-jar"];
        assert_eq!(args(&found)[..4], options);
        assert_eq!(args(&found)[4..], [jar.to_str().unwrap(), "nogui"]);

        let plugins = root.path().join("server/plugins");
        assert_eq!(fs::read_to_string(plugins.join("p.jar")).unwrap(), "new");
        assert_eq!(fs::read_to_string(plugins.join("other.jar")).unwrap(), "other");
        assert_eq!(fs::read_dir(&plugins).unwrap().count(), 2, "no partial copies stay");

        command(&server_config(Some("server/plugins/p.jar")), root.path(), None, &[], None).unwrap();
        assert_eq!(fs::read_to_string(plugins.join("p.jar")).unwrap(), "new", "not copied onto itself");
        for plugin in ["gone.jar", "server/eula.txt"] {
            assert!(command(&server_config(Some(plugin)), root.path(), None, &[], None).is_err());
        }
    }

    #[test]
    fn gradle_is_debugged_through_an_init_script() {
        let root = Folder::new("run").unwrap();
        let tasks = ["app:run".to_owned()];
        let plain = gradle_command(&tasks, root.path(), None, None).unwrap();
        assert_eq!(args(&plain), ["--no-daemon", "--console=plain", "app:run"]);

        let cache = root.path().join("cache");
        let debug = gradle_command(&tasks, root.path(), None, Some((5006, cache.clone()))).unwrap();
        let script = cache.join("debug.init.gradle");
        assert_eq!(
            args(&debug)[3..],
            ["--no-configuration-cache", "-PfeatheriteDebugPort=5006", "--init-script", script.to_str().unwrap()]
        );
        assert!(fs::read_to_string(script).unwrap().contains("address=127.0.0.1:"));
    }
}

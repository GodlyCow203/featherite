//! Suggestions in Gradle scripts: modules, blocks, and libraries that are in
//! Gradle's cache already.

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
};

use featherite_java::complete::{Item, Kind};

/// Name, what follows it, and what it does. `|` is where the cursor goes.
type Word = (&'static str, &'static str, &'static str);

const SETTINGS: &[Word] = &[
    ("include", "(\"|\")", "Add a module"),
    ("includeBuild", "(\"|\")", "Use another build"),
    ("rootProject.name", " = \"|\"", "Name of the project"),
    ("pluginManagement", " {\n    |\n}", "Where Gradle plugins come from"),
    ("dependencyResolutionManagement", " {\n    |\n}", "Repositories for all modules"),
    ("plugins", " {\n    |\n}", "Gradle plugins for the settings"),
    ("enableFeaturePreview", "(\"|\")", "Turn on a new feature of Gradle"),
];
const TOP: &[Word] = &[
    ("plugins", " {\n    |\n}", "Gradle plugins"),
    ("repositories", " {\n    |\n}", "Where libraries come from"),
    ("dependencies", " {\n    |\n}", "Libraries and modules"),
    ("group", " = \"|\"", "Group of the project"),
    ("version", " = \"|\"", "Version of the project"),
    ("description", " = \"|\"", "What the project is"),
    ("java", " {\n    |\n}", "Java settings"),
    ("tasks", " {\n    |\n}", "Change or add tasks"),
    ("allprojects", " {\n    |\n}", "For this and all modules"),
    ("subprojects", " {\n    |\n}", "For all modules"),
    ("configurations", " {\n    |\n}", "Groups of dependencies"),
    ("sourceSets", " {\n    |\n}", "Folders with source code"),
    ("publishing", " {\n    |\n}", "Publish to a repository"),
];
const PLUGINS: &[Word] = &[
    ("id", "(\"|\")", "Plugin by its id"),
    ("java", "", "Java projects"),
    ("application", "", "Programs with a main class"),
    ("`java-library`", "", "Java libraries"),
    ("`maven-publish`", "", "Publish to Maven repositories"),
    ("kotlin", "(\"|\")", "Kotlin plugins"),
    ("version", " \"|\"", "Version of the plugin"),
];
const REPOSITORIES: &[Word] = &[
    ("mavenCentral", "()", "Maven Central"),
    ("mavenLocal", "()", "Libraries in ~/.m2"),
    ("gradlePluginPortal", "()", "Gradle plugins"),
    ("google", "()", "Google's libraries"),
    ("maven", "(\"|\")", "Repository by its address"),
];
const DEPENDENCIES: &[Word] = &[
    ("implementation", "(\"|\")", "Needed to compile and run"),
    ("api", "(\"|\")", "Also visible to users of this library"),
    ("compileOnly", "(\"|\")", "Only needed to compile"),
    ("runtimeOnly", "(\"|\")", "Only needed to run"),
    ("annotationProcessor", "(\"|\")", "Runs while compiling"),
    ("testImplementation", "(\"|\")", "Only for tests"),
    ("testRuntimeOnly", "(\"|\")", "Only to run tests"),
    ("testCompileOnly", "(\"|\")", "Only to compile tests"),
    ("project", "(\":|\")", "Another module"),
    ("platform", "(\"|\")", "Versions from a BOM"),
    ("files", "(\"|\")", "Jar files in the project"),
];
const TASKS: &[Word] = &[
    ("compileJava", " {\n    |\n}", "Compiles the sources"),
    ("processResources", " {\n    |\n}", "Copies the resources"),
    ("jar", " {\n    |\n}", "Packs the jar"),
    ("test", " {\n    |\n}", "Runs the tests"),
    ("build", " {\n    |\n}", "Everything"),
    ("javadoc", " {\n    |\n}", "Writes the API pages"),
    ("register", "(\"|\")", "Add a task"),
    ("named", "(\"|\")", "Change a task"),
    ("useJUnitPlatform", "()", "Use JUnit 5 or newer"),
];
const JAVA: &[Word] = &[
    ("toolchain", " {\n    |\n}", "Java version to build with"),
    ("toolchain.languageVersion", " = JavaLanguageVersion.of(|)", "Java version to build with"),
    ("languageVersion", " = JavaLanguageVersion.of(|)", "Java version"),
    ("withSourcesJar", "()", "Also pack the sources"),
    ("withJavadocJar", "()", "Also pack the API pages"),
    ("sourceCompatibility", " = JavaVersion.VERSION_|", "Oldest Java for the sources"),
    ("targetCompatibility", " = JavaVersion.VERSION_|", "Oldest Java to run with"),
];

pub fn is_script(name: &str) -> bool {
    name.ends_with(".gradle") || name.ends_with(".gradle.kts")
}

/// Names of the blocks around the end of `text`, outermost first, and the
/// quote that is open there, with what was typed behind it.
fn surroundings(text: &str) -> (Vec<String>, Option<&str>) {
    let (mut blocks, mut quote) = (Vec::new(), None);
    let mut word = String::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some((q, _)) = quote {
            match c {
                '\\' => {
                    chars.next();
                }
                _ if c == q || c == '\n' => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '/' if text[i..].starts_with("//") => {
                while chars.peek().is_some_and(|(_, c)| *c != '\n') {
                    chars.next();
                }
            }
            '"' | '\'' => quote = Some((c, i + 1)),
            '{' => blocks.push(std::mem::take(&mut word)),
            '}' => {
                blocks.pop();
                word.clear();
            }
            '\n' | ';' | '(' | ')' => word.clear(),
            c if c.is_whitespace() => {}
            c => word.push(c),
        }
    }
    (blocks, quote.map(|(_, at)| &text[at..]))
}

fn item(label: &str, insert: &str, about: &str, kind: Kind) -> Item {
    let (before, after) = insert.split_once('|').unwrap_or((insert, ""));
    Item {
        label: label.to_owned(),
        params: String::new(),
        detail: about.to_owned(),
        insert: format!("{before}{after}"),
        caret_back: after.chars().count(),
        kind,
        deprecated: false,
        import: None,
        also_import: Vec::new(),
        flags: 0,
        before: 0,
    }
}

/// What fits at the end of `text`. Returns how many chars were typed of it.
pub fn complete(name: &str, text: &str, root: &Path) -> (usize, Vec<Item>) {
    let (blocks, quoted) = surroundings(text);
    if let Some(typed) = quoted {
        let before = &text[..text.len() - typed.len() - 1];
        return (typed.chars().count(), in_quotes(name, before, typed, root, &blocks));
    }
    let typed_at = text
        .rfind(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '`')))
        .map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let typed = &text[typed_at..];
    let words = match blocks.last().map(String::as_str) {
        None if name.starts_with("settings.") => SETTINGS,
        None => TOP,
        Some("plugins") => PLUGINS,
        Some("repositories") => REPOSITORIES,
        Some("dependencies") => DEPENDENCIES,
        Some("tasks") => TASKS,
        Some("java" | "toolchain") => JAVA,
        Some("test" | "tasks.test") => &TASKS[8..],
        Some("pluginManagement" | "dependencyResolutionManagement") => &TOP[..2],
        Some(_) => &[],
    };
    // Behind `id("x") `, only a version makes sense, and nothing behind words.
    let line = text[..typed_at].rsplit('\n').next().unwrap_or_default().trim();
    if !line.is_empty() && !line.ends_with('{') && !(line.ends_with(')') && "version".starts_with(typed)) {
        return (0, Vec::new());
    }
    let groovy = !name.ends_with(".kts");
    let lower = typed.trim_start_matches('`').to_lowercase();
    let fits = |w: &&Word| w.0.trim_start_matches('`').to_lowercase().starts_with(&lower);
    let indent: String = {
        let line = text[..typed_at].rsplit('\n').next().unwrap_or_default();
        line.chars().take_while(|c| *c == ' ').collect()
    };
    let items = words.iter().filter(fits).map(|(word, rest, about)| {
        let rest = rest.replace('\n', &format!("\n{indent}"));
        let insert = match *word {
            "java" | "application" if groovy && blocks.last().is_some_and(|b| b == "plugins") => format!("id '{word}'"),
            _ => format!("{word}{rest}"),
        };
        item(word, &insert, about, if rest.contains('{') { Kind::Keyword } else { Kind::Method })
    });
    (typed.chars().count(), items.collect())
}

fn in_quotes(name: &str, before: &str, typed: &str, root: &Path, blocks: &[String]) -> Vec<Item> {
    let call = before.trim_end().trim_end_matches('(').trim_end();
    let function = call.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default();
    let statement = before.rsplit('\n').next().unwrap_or_default().trim_start();
    if name.starts_with("settings.") && statement.starts_with("include") && !statement.starts_with("includeBuild") {
        let wanted = typed.trim_start_matches(':').to_lowercase();
        let colon = if typed.starts_with(':') { ":" } else { "" };
        let included = before.replace(':', "");
        let all = modules(root).into_iter().filter(|m| m.to_lowercase().starts_with(&wanted));
        let new = all.filter(|m| !included.contains(&format!("\"{}\"", m.replace(':', ""))));
        return new.map(|m| item(&m, &format!("{colon}{m}"), "Folder in this project", Kind::Package)).collect();
    }
    if function == "project" {
        let wanted = typed.trim_start_matches(':').to_lowercase();
        let all = included_modules(root).into_iter().filter(|m| m.to_lowercase().starts_with(&wanted));
        return all.map(|m| item(&m, &format!(":{m}"), "Module", Kind::Package)).collect();
    }
    let libraries = blocks.last().is_some_and(|b| b == "dependencies");
    if libraries && !matches!(function, "files" | "fileTree") {
        return env::home_dir().map_or_else(Vec::new, |h| cached(&h.join(".gradle/caches/modules-2/files-2.1"), typed));
    }
    Vec::new()
}

/// Folders that could be modules: with a build script or sources.
fn modules(root: &Path) -> Vec<String> {
    fn visit(folder: &Path, name: &str, depth: u8, out: &mut Vec<String>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let skipped = file.starts_with('.') || ["build", "src", "gradle", "run", "buildSrc"].contains(&file.as_str());
            if skipped || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = entry.path();
            let name = if name.is_empty() { file } else { format!("{name}:{file}") };
            if ["build.gradle", "build.gradle.kts", "src"].iter().any(|f| path.join(f).exists()) {
                out.push(name.clone());
            }
            if depth > 0 {
                visit(&path, &name, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    visit(root, "", 2, &mut out);
    out.sort();
    out
}

fn included_modules(root: &Path) -> Vec<String> {
    let files = ["settings.gradle.kts", "settings.gradle"];
    let text = files.iter().find_map(|f| fs::read_to_string(root.join(f)).ok()).unwrap_or_default();
    let all = modules(root);
    let used: Vec<String> = all.iter().filter(|m| text.contains(m.as_str())).cloned().collect();
    if used.is_empty() { all } else { used }
}

/// `group:name:version`, one part at a time, from Gradle's cache.
fn cached(cache: &Path, typed: &str) -> Vec<Item> {
    const MOST: usize = 60;
    let names = |folder: PathBuf| -> BTreeSet<String> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    };
    let parts: Vec<&str> = typed.split(':').collect();
    // A plugin may only look into the cache, not above it.
    if parts.iter().any(|p| p.contains('/') || *p == "..") {
        return Vec::new();
    }
    let (folder, last) = match parts.as_slice() {
        [group] => (cache.to_owned(), *group),
        [group, name] => (cache.join(group), *name),
        [group, name, version] => (cache.join(group).join(name), *version),
        _ => return Vec::new(),
    };
    let done = &typed[..typed.len() - last.len()];
    let wanted = last.to_lowercase();
    let mut found: Vec<String> = names(folder).into_iter().filter(|n| n.to_lowercase().contains(&wanted)).collect();
    if parts.len() == 3 {
        found.reverse();
    }
    found.sort_by_key(|n| !n.to_lowercase().starts_with(&wanted));
    let about = ["Group", "Library", "Version"][parts.len() - 1];
    let colon = if parts.len() < 3 { ":" } else { "" };
    let items = found.into_iter().take(MOST);
    items.map(|n| item(&n, &format!("{done}{n}{colon}"), about, Kind::Package)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        env::temp_dir().join(format!("featherite-gradle-{name}-{}", std::process::id()))
    }

    fn labels(name: &str, text: &str, root: &Path) -> Vec<String> {
        complete(name, text, root).1.into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn modules_are_suggested_in_settings() {
        let root = temp("modules");
        for folder in ["core/src", "api", "libs/text/src", "docs", "build/src"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(root.join("api/build.gradle.kts"), "").unwrap();
        fs::write(root.join("settings.gradle.kts"), "include(\"core\")").unwrap();
        let settings = |text: &str| labels("settings.gradle.kts", text, &root);
        assert_eq!(settings("include(\""), ["api", "core", "libs:text"]);
        assert_eq!(settings("include(\":li"), ["libs:text"]);
        assert_eq!(settings("include(\"core\", \""), ["api", "libs:text"], "core is there already");
        let (typed, items) = complete("settings.gradle.kts", "include(\":a", &root);
        assert_eq!((typed, items[0].insert.as_str()), (2, ":api"));
        let build = "dependencies {\n    implementation(project(\":";
        assert_eq!(labels("build.gradle.kts", build, &root), ["core"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn words_depend_on_the_block() {
        let root = Path::new("/none");
        assert_eq!(labels("settings.gradle.kts", "inc", root), ["include", "includeBuild"]);
        assert_eq!(labels("build.gradle.kts", "dep", root), ["dependencies"]);
        assert_eq!(labels("build.gradle.kts", "repositories {\n    mavenC", root), ["mavenCentral"]);
        assert_eq!(labels("build.gradle.kts", "dependencies {\n    a(\"x\") { }\n    compile", root), ["compileOnly"]);
        assert_eq!(labels("build.gradle.kts", "plugins {\n    java\n}\n\ntas", root), ["tasks"]);
        assert_eq!(labels("build.gradle.kts", "plugins {\n    id(\"x\") ver", root), ["version"]);
        assert!(labels("build.gradle.kts", "val dep", root).is_empty());
        assert!(labels("build.gradle.kts", "foo {\n    x", root).is_empty());
        assert!(labels("build.gradle.kts", "// dep", root).is_empty());
    }

    #[test]
    fn the_cursor_lands_inside() {
        let root = Path::new("/none");
        let (_, items) = complete("build.gradle.kts", "dependencies {\n    implem", root);
        assert_eq!((items[0].insert.as_str(), items[0].caret_back), ("implementation(\"\")", 2));
        let (_, items) = complete("build.gradle.kts", "depend", root);
        assert_eq!((items[0].insert.as_str(), items[0].caret_back), ("dependencies {\n    \n}", 2));
        let (_, items) = complete("build.gradle", "plugins {\n    jav", root);
        assert_eq!(items[0].insert, "id 'java'");
    }

    #[test]
    fn libraries_come_from_the_cache() {
        let cache = temp("cache");
        for folder in ["com.google.code.gson/gson/2.10", "com.google.code.gson/gson/2.11", "org.junit/junit-bom/5"] {
            fs::create_dir_all(cache.join(folder)).unwrap();
        }
        let found = |typed: &str| cached(&cache, typed).into_iter().map(|i| i.insert).collect::<Vec<_>>();
        assert_eq!(found("gson"), ["com.google.code.gson:"]);
        assert_eq!(found("com.google.code.gson:g"), ["com.google.code.gson:gson:"]);
        assert_eq!(found("com.google.code.gson:gson:"), ["com.google.code.gson:gson:2.11", "com.google.code.gson:gson:2.10"]);
        assert!(found("../x").is_empty() && found("a:b:c:d").is_empty());
        fs::remove_dir_all(cache).unwrap();
    }
}

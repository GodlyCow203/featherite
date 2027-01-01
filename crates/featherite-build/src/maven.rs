//! Calls Maven, and finds out which tool builds a project.

use std::{
    fs,
    path::{absolute, Path, PathBuf},
    process::Command,
};

use crate::{diagnostics::{Diagnostic, Severity}, gradle::{self, Task}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Gradle,
    Maven,
}

impl Tool {
    /// None if the project has no build file.
    pub fn of(root: &Path) -> Option<Self> {
        let has = |names: &[&str]| names.iter().any(|f| root.join(f).is_file());
        if has(&["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]) {
            return Some(Self::Gradle);
        }
        has(&["pom.xml"]).then_some(Self::Maven)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Gradle => "Gradle",
            Self::Maven => "Maven",
        }
    }
}

/// Uses the project's wrapper, or the installed Maven if there is none.
pub fn command(root: &Path, jdk: Option<&Path>, goals: &[&str], colors: bool) -> Command {
    let root = absolute(root).unwrap_or_else(|_| root.to_owned());
    let wrapper = root.join(if cfg!(windows) { "mvnw.cmd" } else { "mvnw" });
    let mut command = match wrapper.is_file() {
        // Works without the permission to run it, too.
        true if !cfg!(windows) => {
            let mut command = Command::new("sh");
            command.arg(wrapper);
            command
        }
        true => Command::new(wrapper),
        false => Command::new("mvn"),
    };
    let options = gradle::options();
    command.current_dir(root).args(["--batch-mode", "--no-transfer-progress"]);
    command.arg(if colors { "-Dstyle.color=always" } else { "-Dstyle.color=never" });
    if options.offline {
        command.arg("--offline");
    }
    if options.workers > 0 {
        command.arg("--threads").arg(options.workers.to_string());
    }
    command.args(goals);
    if let Some(jdk) = jdk {
        command.env("JAVA_HOME", jdk);
    }
    command
}

/// What can be run in every Maven project.
pub fn goals() -> Vec<Task> {
    let all = [
        ("Lifecycle", "clean", "Delete everything that was built"),
        ("Lifecycle", "validate", "Check that the project is complete"),
        ("Lifecycle", "compile", "Compile the code"),
        ("Lifecycle", "test", "Compile and run the tests"),
        ("Lifecycle", "package", "Test and build the jar"),
        ("Lifecycle", "verify", "Run all checks on the jar"),
        ("Lifecycle", "install", "Put the jar into ~/.m2 for other projects"),
        ("Dependencies", "dependency:tree", "Show where every library comes from"),
        ("Dependencies", "dependency:analyze", "Find libraries that are not used"),
    ];
    let task = |(group, name, about): (&str, &str, &str)| Task {
        name: name.into(),
        group: group.into(),
        description: about.into(),
    };
    all.into_iter().map(task).collect()
}

/// The pom.xml of the project and of its modules.
pub fn poms(root: &Path) -> Vec<PathBuf> {
    fn add(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let pom = folder.join("pom.xml");
        let Ok(text) = fs::read_to_string(&pom) else { return };
        if out.contains(&pom) {
            return;
        }
        out.push(pom);
        if depth == 0 {
            return;
        }
        for part in text.split("<module>").skip(1) {
            if let Some((module, _)) = part.split_once("</module>") {
                add(&folder.join(module.trim()), depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    add(root, 4, &mut out);
    out
}

/// The jars that `dependency:build-classpath` lists for all modules.
pub fn parse_class_path(output: &str) -> Vec<PathBuf> {
    let mut jars: Vec<PathBuf> = Vec::new();
    let mut lines = output.lines();
    while let Some(line) = lines.next() {
        if !line.trim_end().ends_with("Dependencies classpath:") {
            continue;
        }
        for path in std::env::split_paths(lines.next().unwrap_or_default().trim()) {
            if path.is_absolute() && !jars.contains(&path) {
                jars.push(path);
            }
        }
    }
    jars
}

/// The line of Maven's output that says what went wrong.
pub fn failure(output: &str) -> String {
    let errors = || output.lines().filter_map(|l| l.trim().strip_prefix("[ERROR]")).map(str::trim);
    let found = errors().find(|l| !l.is_empty() && !l.starts_with("COMPILATION ERROR"));
    // Everything behind this is about how to get more output.
    let text = found.unwrap_or("Maven failed without a message");
    text.split(" -> [Help").next().unwrap_or(text).to_owned()
}

/// `[ERROR] /a/B.java:[10,5] message`
pub fn diagnostic(line: &str) -> Option<Diagnostic> {
    let line = line.trim();
    let (severity, rest) = match line.strip_prefix("[ERROR]") {
        Some(rest) => (Severity::Error, rest),
        None => (Severity::Warning, line.strip_prefix("[WARNING]")?),
    };
    let (path, rest) = rest.trim_start().split_once(":[")?;
    let (place, message) = rest.split_once(']')?;
    let (row, column) = place.split_once(',')?;
    if !path.ends_with(".java") && !path.ends_with(".kt") {
        return None;
    }
    Some(Diagnostic {
        path: path.into(),
        line: row.parse().ok()?,
        column: Some(column.parse().ok()?),
        severity,
        message: message.trim().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::Folder;

    #[test]
    fn modules_are_found_by_their_names() {
        let root = Folder::new("maven").unwrap();
        let write = |path: &str, text: &str| {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("pom.xml", "<modules><module>a</module>\n<module> b/c </module><module>gone</module><module>.</module></modules>");
        write("a/pom.xml", "<project/>");
        write("b/c/pom.xml", "<project/>");
        write("other/pom.xml", "<project/>");
        let found: Vec<_> = poms(root.path()).iter().map(|p| p.parent().unwrap().strip_prefix(root.path()).unwrap().to_owned()).collect();
        assert_eq!(found[..3], [PathBuf::from(""), "a".into(), "b/c".into()]);
        assert_eq!(Tool::of(root.path()), Some(Tool::Maven));
        write("build.gradle", "");
        assert_eq!(Tool::of(root.path()), Some(Tool::Gradle), "Gradle can hold a pom.xml for others");
    }

    #[test]
    fn jars_of_all_modules_are_read() {
        let output = "[INFO] x\n[INFO] Dependencies classpath:\n/m/a.jar:/m/b.jar\n[INFO] --- y\n[INFO] Dependencies classpath:\n/m/b.jar:/m/c.jar\n[INFO] Dependencies classpath:\n\n[INFO] BUILD SUCCESS\n";
        assert_eq!(parse_class_path(output), [PathBuf::from("/m/a.jar"), "/m/b.jar".into(), "/m/c.jar".into()]);
    }

    #[test]
    fn errors_say_what_and_where() {
        let output = "[INFO] a\n[ERROR] COMPILATION ERROR : \n[ERROR] Failed to execute goal x: no -> [Help 1]\n[ERROR] \n";
        assert_eq!(failure(output), "Failed to execute goal x: no");
        let found = diagnostic("[ERROR] /p/src/A.java:[12,7] ';' expected").unwrap();
        assert_eq!((found.line, found.column, found.message.as_str()), (12, Some(7), "';' expected"));
        assert_eq!(diagnostic("[WARNING] /p/A.java:[1,2] [removal] x").unwrap().severity, Severity::Warning);
        assert!(diagnostic("[ERROR] Failed to execute goal").is_none() && diagnostic("[INFO] /A.java:[1,2] x").is_none());
    }
}

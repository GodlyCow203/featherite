//! Calls Gradle and reads its list of tasks.

use std::{
    path::{absolute, Path},
    process::Command,
    sync::{Mutex, PoisonError},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// As Gradle accepts it, with the subproject: `app:run`.
    pub name: String,
    /// Such as `Build` or `Verification`.
    pub group: String,
    pub description: String,
}

/// What the user wants for every run of Gradle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Stay in memory, which makes the next build start faster.
    pub daemon: bool,
    pub offline: bool,
    /// How much runs at the same time. 0 lets Gradle decide.
    pub workers: u16,
}

static OPTIONS: Mutex<Options> = Mutex::new(Options { daemon: false, offline: false, workers: 0 });

pub fn configure(options: Options) {
    *OPTIONS.lock().unwrap_or_else(PoisonError::into_inner) = options;
}

pub fn options() -> Options {
    *OPTIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Options {
    fn arguments(self) -> Vec<String> {
        let mut out = vec![if self.daemon { "--daemon" } else { "--no-daemon" }.to_owned()];
        out.push("--console=plain".into());
        if self.offline {
            out.push("--offline".into());
        }
        if self.workers > 0 {
            out.push(format!("--max-workers={}", self.workers));
        }
        out
    }
}

/// Uses the project's wrapper, or our own copy of it if there is none.
/// Without a `jdk`, Gradle finds Java by itself.
pub fn command(root: &Path, jdk: Option<&Path>, tasks: &[&str]) -> Command {
    let root = absolute(root).unwrap_or_else(|_| root.to_owned());
    let wrapper = root.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
    let mut command = if !wrapper.is_file() {
        // An installed Gradle is often only known to terminals.
        crate::wrapper::outside(&root).map_or_else(|_| Command::new("gradle"), Command::new)
    } else if is_executable(&wrapper) {
        Command::new(wrapper)
    } else {
        // Common after a checkout made on Windows or from a zip file.
        let mut command = Command::new("sh");
        command.arg(wrapper);
        command
    };
    command
        .current_dir(root)
        .args(options().arguments())
        .args(tasks);
    if let Some(jdk) = jdk {
        command.env("JAVA_HOME", jdk);
    }
    command
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

/// Reads the output of `gradlew tasks --all`.
pub fn parse_tasks(output: &str) -> Vec<Task> {
    let mut tasks: Vec<Task> = Vec::new();
    let mut group: Option<&str> = None;
    let mut lines = output.lines().peekable();
    while let Some(line) = lines.next() {
        let underlined = lines
            .peek()
            .is_some_and(|next| !next.is_empty() && next.len() == line.len() && next.bytes().all(|b| b == b'-'));
        if underlined {
            group = line.strip_suffix(" tasks");
            lines.next();
            continue;
        }
        if line.trim().is_empty() {
            group = None;
            continue;
        }
        let Some(group) = group else { continue };
        let (name, description) = line.split_once(" - ").unwrap_or((line, ""));
        // Anything else is a further line of the description above, or a
        // name that Gradle would take for an option.
        if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
            continue;
        }
        tasks.push(Task { name: name.into(), group: group.into(), description: description.trim().into() });
    }
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::Folder;
    use std::{ffi::OsStr, fs};

    fn args(command: &Command) -> Vec<&OsStr> {
        command.get_args().collect()
    }

    #[test]
    fn tasks_are_read_with_group_and_description() {
        let tasks = parse_tasks(include_str!("../tests/fixtures/gradle-tasks.txt"));
        let short: Vec<_> = tasks.iter().map(|t| (t.group.as_str(), t.name.as_str())).collect();
        assert_eq!(
            short,
            [
                ("Application", "app:run"),
                ("Build", "assemble"),
                ("Build", "build"),
                ("Build", "app:jar"),
                ("Run Paper", "runServer"),
                ("Verification", "test"),
                ("Other", "compileJava"),
                ("Other", "processResources"),
            ]
        );
        assert_eq!(tasks[1].description, "Assembles the outputs of this project.");
        assert_eq!(tasks[4].description, "Run a Paper server - for plugin testing.");
        assert_eq!(tasks[7].description, "");
    }

    #[test]
    fn output_without_tasks_gives_none() {
        assert_eq!(parse_tasks(""), []);
        assert_eq!(parse_tasks("FAILURE: Build failed with an exception.\n\n* What went wrong:\nx - y\n"), []);
    }

    #[test]
    fn options_become_arguments() {
        assert_eq!(Options::default().arguments(), ["--no-daemon", "--console=plain"]);
        let all = Options { daemon: true, offline: true, workers: 2 };
        assert_eq!(all.arguments(), ["--daemon", "--console=plain", "--offline", "--max-workers=2"]);
    }

    #[test]
    fn the_wrapper_is_preferred_and_needs_no_permission() {
        let root = Folder::new("gradle").unwrap();
        let command = super::command(root.path(), None, &["build"]);
        let program = Path::new(command.get_program());
        assert!(program.is_absolute() && program.is_file() && !program.starts_with(root.path()));
        assert_eq!(command.get_current_dir(), Some(root.path()));
        assert_eq!(args(&command), ["--no-daemon", "--console=plain", "build"]);

        let wrapper = root.path().join("gradlew");
        fs::write(&wrapper, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let command = super::command(root.path(), None, &["build"]);
            assert_eq!(command.get_program(), "sh");
            assert_eq!(args(&command)[0], wrapper);
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            let command = super::command(root.path(), None, &["build"]);
            assert_eq!(command.get_program(), wrapper);
            assert_eq!(command.get_current_dir(), Some(root.path()));
        }
    }

    #[test]
    fn tasks_are_never_read_by_a_shell() {
        let command = super::command(Path::new("/p"), Some(Path::new("/jdk 25")), &["a; rm -rf x", "$(b)"]);
        assert_eq!(args(&command)[2..], ["a; rm -rf x", "$(b)"]);
        let home = command.get_envs().find(|(k, _)| *k == "JAVA_HOME").unwrap().1;
        assert_eq!(home, Some(OsStr::new("/jdk 25")));
    }
}

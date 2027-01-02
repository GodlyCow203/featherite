//! Asks the real Java compiler about a file after it was saved. It knows
//! everything, but needs a second and some memory, so the quick checks come
//! first and only one compiler runs at a time.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use featherite_build::{
    diagnostics::{Diagnostic, Severity},
    explain, javac,
};
use featherite_java::checks::Rule;
use featherite_text::Buffer;

use crate::{
    inspection::{Finding, Kind},
    libraries::Libraries,
    project_tree::HIDDEN,
};

struct Job {
    path: PathBuf,
    revision: u64,
    jdk: PathBuf,
    jars: Vec<PathBuf>,
}

pub struct Answer {
    pub path: PathBuf,
    /// Of the text that was compiled.
    pub revision: u64,
    pub found: Vec<Diagnostic>,
}

#[derive(Default)]
pub struct CompileCheck {
    running: Option<Receiver<Option<Answer>>>,
    /// Only the last saved file matters.
    next: Option<Job>,
}

/// Folders with sources, also those of other modules and generated ones.
fn source_roots(project: &Path) -> Vec<PathBuf> {
    fn look(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        for inside in ["src/main/java", "src/test/java"].map(|f| folder.join(f)) {
            if inside.is_dir() {
                out.push(inside);
            }
        }
        for generated in ["build/generated/sources", "target/generated-sources"].map(|f| folder.join(f)) {
            java_folders(&generated, 4, out);
        }
        if depth == 0 {
            return;
        }
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let skip = name == "src" || name.to_string_lossy().starts_with('.') || HIDDEN.iter().any(|h| name == *h);
            if !skip && entry.file_type().is_ok_and(|t| t.is_dir()) {
                look(&entry.path(), depth - 1, out);
            }
        }
    }
    /// `build/generated/sources/<tool>/java/main`
    fn java_folders(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) || depth == 0 {
                continue;
            }
            if folder.ends_with("java") || folder.ends_with("target/generated-sources") {
                out.push(entry.path());
            } else {
                java_folders(&entry.path(), depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    look(project, 2, &mut out);
    if out.is_empty() {
        out.push(if project.join("src").is_dir() { project.join("src") } else { project.to_owned() });
    }
    out
}

/// Whether other programs write classes that javac alone would miss.
fn needs_more_than_javac(jars: &[PathBuf], roots: &[PathBuf]) -> bool {
    let lombok = jars.iter().any(|j| j.file_name().is_some_and(|n| n.to_string_lossy().starts_with("lombok")));
    let others = || roots.iter().filter_map(|r| r.parent()).any(|main| main.join("kotlin").is_dir() || main.join("groovy").is_dir());
    lombok || others()
}

impl CompileCheck {
    /// Does nothing until the libraries are known, as everything would be
    /// an error.
    pub fn ask(&mut self, project: &Path, path: &Path, revision: u64, libraries: &Libraries, wake: impl Fn() + Send + 'static) {
        let Some(jdk) = libraries.jdk.clone().filter(|_| !libraries.needs_gradle) else { return };
        self.next = Some(Job { path: path.to_owned(), revision, jdk, jars: libraries.jars_for(path).to_vec() });
        self.start(project, wake);
    }

    fn start(&mut self, project: &Path, wake: impl Fn() + Send + 'static) {
        if self.running.is_some() {
            return;
        }
        let Some(job) = self.next.take() else { return };
        let (tx, rx) = mpsc::channel();
        let project = project.to_owned();
        thread::spawn(move || {
            let roots = source_roots(&project);
            let answer = if needs_more_than_javac(&job.jars, &roots) {
                None
            } else {
                match javac::check(&job.jdk, &job.jars, &roots, std::slice::from_ref(&job.path), None) {
                    Ok(found) => {
                        let own = found.into_iter().filter(|d| d.path == job.path).collect();
                        Some(Answer { path: job.path, revision: job.revision, found: own })
                    }
                    Err(e) => {
                        featherite_control::log::write("warn", &format!("The compiler could not check a file: {e}"));
                        None
                    }
                }
            };
            let _ = tx.send(answer);
            wake();
        });
        self.running = Some(rx);
    }

    /// What the compiler said, once it is done. Goes on with the next file.
    pub fn poll(&mut self, project: &Path, wake: impl Fn() + Send + 'static) -> Option<Answer> {
        let answer = match self.running.as_ref()?.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.running = None;
        self.start(project, wake);
        answer
    }
}

/// The word that a message points at, in chars.
fn place(buffer: &Buffer, d: &Diagnostic) -> Range<usize> {
    let line = d.line.saturating_sub(1).min(buffer.len_lines() - 1);
    let (start, end) = (buffer.line_start(line), buffer.line_end(line));
    let text: Vec<char> = buffer.line(line).chars().collect();
    let indent = text.iter().take_while(|c| c.is_whitespace()).count();
    let mut from = d.column.map_or(indent, |c| c - 1).min(text.len());
    // javac points at the dot in `a.b()`.
    if text.get(from) == Some(&'.') {
        from += 1;
    }
    let word = text[from..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').count();
    let to = (start + from + word.max(1)).min(end);
    (start + from).min(to)..to
}

pub fn findings(buffer: &Buffer, found: &[Diagnostic]) -> Vec<Finding> {
    let finding = |d: &Diagnostic| {
        let kind = if d.severity == Severity::Error { Kind::Error } else { Kind::Warning };
        let mut message = explain::headline(&d.message);
        if let Some(first) = message.get(..1).map(str::to_uppercase) {
            message.replace_range(..1, &first);
        }
        let details = explain::explain(&d.message).unwrap_or("This comes from the Java compiler.").to_owned();
        Finding { rule: Rule::Compiler, details, ..Finding::plain(kind, place(buffer, d), message) }
    };
    found.iter().map(finding).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn messages_point_at_a_word() {
        let buffer = Buffer::new("class A {\n    void f() { ä.foo(1); }\n}\n");
        let found = |line, column, message: &str| Diagnostic { path: "A.java".into(), line, column, severity: Severity::Error, message: message.into() };
        let all = findings(&buffer, &[found(2, Some(17), "cannot find symbol\nsymbol: method foo(int)"), found(2, None, "x"), found(99, Some(99), "y")]);
        let text = |f: &Finding| buffer.rope().slice(f.range.clone()).to_string();
        assert_eq!((text(&all[0]).as_str(), all[0].message.as_str()), ("foo", "Cannot find method foo(int)"));
        assert_eq!(text(&all[1]), "void");
        assert!(all[2].range.end <= buffer.len_chars());
    }

    #[test]
    fn sources_of_all_modules_are_found() {
        let root = std::env::temp_dir().join(format!("featherite-roots-{}", std::process::id()));
        for folder in ["src/main/java", "api/src/main/java", "api/src/test/java", "build/generated/sources/tool/java/main", ".hidden/src/main/java", "deep/a/b/src/main/java"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let mut found: Vec<String> = source_roots(&root).iter().map(|r| r.strip_prefix(&root).unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, ["api/src/main/java", "api/src/test/java", "build/generated/sources/tool/java/main", "src/main/java"]);
        assert!(!needs_more_than_javac(&["/x/paper-api.jar".into()], &source_roots(&root)));
        assert!(needs_more_than_javac(&["/x/lombok-1.18.jar".into()], &[]));
        fs::create_dir_all(root.join("src/main/kotlin")).unwrap();
        assert!(needs_more_than_javac(&[], &source_roots(&root)));
        fs::remove_dir_all(root).unwrap();
    }

    /// FEATHERITE_JDK is the folder of a JDK.
    #[test]
    #[ignore = "needs a JDK in FEATHERITE_JDK"]
    fn the_real_compiler_answers() {
        let root = std::env::temp_dir().join(format!("featherite-compile-{}", std::process::id()));
        fs::create_dir_all(root.join("src/main/java")).unwrap();
        let path = root.join("src/main/java/A.java");
        fs::write(&path, "class A {\n    Runnable r = () -> { int x = \"a\"; };\n}\n").unwrap();
        let libraries = Libraries { jdk: std::env::var_os("FEATHERITE_JDK").map(Into::into), ..Libraries::default() };
        let (mut check, started) = (CompileCheck::default(), std::time::Instant::now());
        check.ask(&root, &path, 7, &libraries, || {});
        let answer = loop {
            if let Some(answer) = check.poll(&root, || {}) {
                break answer;
            }
            assert!(started.elapsed().as_secs() < 30);
            thread::sleep(std::time::Duration::from_millis(10));
        };
        println!("{:?}: {:?}", started.elapsed(), answer.found);
        assert_eq!((answer.revision, answer.found[0].line), (7, 2));
        assert!(!root.join("src/main/java/A.class").exists());
        fs::remove_dir_all(root).unwrap();
    }
}

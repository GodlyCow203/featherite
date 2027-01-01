//! Copies files and folders inside the project, and shows them in other
//! programs.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

use featherite_java::syntax::{self, JavaParser, Token};
use regex::Regex;

use crate::new_file::package_of;

/// Copies `from` into `folder` and returns the copy. A number is added if the
/// name is taken. Java classes get the name and the package of their new place.
pub fn copy_into(from: &Path, folder: &Path) -> Result<PathBuf, String> {
    let name = from.file_name().ok_or("This can't be copied")?;
    if !from.exists() {
        return Err(format!("{} is not there anymore", name.to_string_lossy()));
    }
    if from.is_dir() && folder.starts_with(from) {
        return Err("A folder can't be copied into itself".into());
    }
    let to = free_name(&folder.join(name), from.is_dir());
    copy(from, &to).map_err(|e| format!("Can't copy it: {e}"))?;
    Ok(to)
}

fn free_name(wanted: &Path, is_dir: bool) -> PathBuf {
    let text = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, end) = match wanted.extension().filter(|_| !is_dir) {
        Some(end) => (text(wanted.file_stem()), format!(".{}", end.to_string_lossy())),
        None => (text(wanted.file_name()), String::new()),
    };
    let others = (2..).map(|n| wanted.with_file_name(format!("{stem}{n}{end}")));
    std::iter::once(wanted.to_owned()).chain(others).find(|p| fs::symlink_metadata(p).is_err()).expect("numbers don't end")
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if from.is_symlink() {
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    }
    if from.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    if from.extension().is_some_and(|e| e == "java") {
        if let Ok(text) = fs::read_to_string(from) {
            return fs::write(to, moved_class(&text, from, to));
        }
    }
    fs::copy(from, to).map(drop)
}

/// The source of a class at its new place.
fn moved_class(text: &str, from: &Path, to: &Path) -> String {
    let stem = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (old, new) = (stem(from), stem(to));
    let mut text = text.to_owned();
    if old != new {
        let tree = JavaParser::default().parse(&ropey::Rope::from_str(&text));
        let spans = syntax::highlight(&tree, 0..text.len());
        let is_text = |at: usize| spans.iter().any(|s| s.range.contains(&at) && matches!(s.token, Token::Comment | Token::String));
        let Ok(word) = Regex::new(&format!(r"\b{}\b", regex::escape(&old))) else { return text };
        let places: Vec<_> = word.find_iter(&text).map(|m| m.range()).filter(|r| !is_text(r.start)).collect();
        places.into_iter().rev().for_each(|r| text.replace_range(r, &new));
    }
    let package = |p: &Path| p.parent().and_then(package_of);
    if let (Some(before), Some(now)) = (package(from), package(to)) {
        if before != now && !now.is_empty() {
            let line = Regex::new(r"(?m)^[ \t]*package\s+[\w.]+\s*;").expect("the pattern is valid");
            text = line.replace(&text, format!("package {now};")).into_owned();
        }
    }
    text
}

/// Shows something in the file manager of the desktop.
pub fn show_in_file_manager(path: &Path) {
    if cfg!(test) {
        return;
    }
    let path = path.to_owned();
    thread::spawn(move || {
        let run = |command: &mut Command| command.output().is_ok_and(|o| o.status.success());
        if cfg!(target_os = "macos") {
            return run(Command::new("open").arg("-R").arg(&path));
        }
        if cfg!(windows) {
            return run(Command::new("explorer").arg(format!("/select,{}", path.display())));
        }
        // Selects the file. Not every file manager knows this.
        let items = format!("['{}']", address(&path));
        let selected = run(Command::new("gdbus").args([
            "call", "--session", "--dest", "org.freedesktop.FileManager1", "--object-path", "/org/freedesktop/FileManager1",
            "--method", "org.freedesktop.FileManager1.ShowItems", &items, "",
        ]));
        selected || run(Command::new("xdg-open").arg(path.parent().unwrap_or(&path)))
    });
}

/// `file://` with everything special as `%20`.
fn address(path: &Path) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b);
    let bytes = path.as_os_str().as_encoded_bytes().iter();
    bytes.fold("file://".to_owned(), |out, &b| if plain(b) { out + &char::from(b).to_string() } else { format!("{out}%{b:02X}") })
}

/// What a shell needs to go to a folder.
pub fn go_to_command(folder: &Path) -> String {
    format!("cd '{}'\n", folder.to_string_lossy().replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_get_free_names_and_their_package() {
        let root = std::env::temp_dir().join(format!("featherite-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (a, b) = (root.join("src/main/java/a"), root.join("src/main/java/b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let source = "// A is A\npackage a;\n\nclass A {\n    String s = \"A\";\n    A() {\n        AB.x(A.class);\n    }\n}\n";
        fs::write(a.join("A.java"), source).unwrap();
        fs::write(a.join(".env"), "x").unwrap();

        let copy = copy_into(&a.join("A.java"), &a).unwrap();
        assert_eq!(copy, a.join("A2.java"));
        let text = fs::read_to_string(copy).unwrap();
        assert_eq!(text, "// A is A\npackage a;\n\nclass A2 {\n    String s = \"A\";\n    A2() {\n        AB.x(A2.class);\n    }\n}\n");
        assert_eq!(copy_into(&a.join("A.java"), &a).unwrap(), a.join("A3.java"));
        assert_eq!(copy_into(&a.join(".env"), &a).unwrap(), a.join(".env2"));

        let copy = copy_into(&a.join("A.java"), &b).unwrap();
        assert_eq!(fs::read_to_string(copy).unwrap(), source.replace("package a;", "package b;"));
        let copy = copy_into(&a, &b).unwrap();
        assert_eq!(copy, b.join("a"));
        assert!(fs::read_to_string(copy.join("A.java")).unwrap().contains("package b.a;"));
        assert_eq!(copy_into(&a, a.parent().unwrap()).unwrap(), a.with_file_name("a2"));
        assert!(copy_into(&a, &a).is_err() && copy_into(&root.join("gone"), &a).is_err());
        assert_eq!(fs::read_to_string(a.join("A.java")).unwrap(), source, "the original stays as it is");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paths_are_safe_for_other_programs() {
        assert_eq!(address(Path::new("/a b/ü'.txt")), "file:///a%20b/%C3%BC%27.txt");
        assert_eq!(go_to_command(Path::new("/it's $x")), "cd '/it'\\''s $x'\n");
    }
}

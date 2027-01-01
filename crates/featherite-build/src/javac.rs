//! Asks the real compiler for errors, without leaving class files behind.

use std::{
    env, fs, io,
    path::{absolute, Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{
    diagnostics::{is_java_notice, Diagnostic, Parser, Severity},
    temp::Folder,
};

/// Compiles `files` as they are on disk and returns what javac says. Other
/// classes come from the source roots and the class path. Takes seconds, so
/// call it on a background thread.
///
/// Annotation processors don't run, because that would run code of the
/// project. Code that needs generated classes, as with Lombok, gets errors
/// here that the build doesn't have.
pub fn check(
    jdk: &Path,
    class_path: &[PathBuf],
    source_roots: &[PathBuf],
    files: &[PathBuf],
    release: Option<u32>,
) -> io::Result<Vec<Diagnostic>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let folder = Folder::new("javac")?;
    // A class path can be too long for the command line.
    let arguments = folder.path().join("arguments");
    fs::write(&arguments, argument_file(folder.path(), class_path, source_roots, files, release)?)?;
    let javac = absolute(jdk)?.join("bin").join(if cfg!(windows) { "javac.exe" } else { "javac" });
    let output = Command::new(&javac)
        .args(["-J-Xmx1g", "-J-XX:+UseSerialGC", "-J-XX:TieredStopAtLevel=1", "-J-Duser.language=en"])
        .args(["-J-Dfile.encoding=UTF-8", "-J-Dstderr.encoding=UTF-8", "-J-Dsun.stderr.encoding=UTF-8"])
        .arg(format!("@{}", arguments.display()))
        // An empty class path means the current folder to javac.
        .current_dir(folder.path())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io::Error::new(e.kind(), format!("Could not start {}: {e}", javac.display())))?;
    read_result(&String::from_utf8_lossy(&output.stderr), output.status.success())
}

fn read_result(output: &str, success: bool) -> io::Result<Vec<Diagnostic>> {
    let mut parser = Parser::new();
    let mut found: Vec<Diagnostic> = output.lines().filter_map(|l| parser.line(l)).collect();
    found.extend(parser.finish());
    if success || found.iter().any(|d| d.severity == Severity::Error) {
        return Ok(found);
    }
    let lines = || output.lines().filter(|l| !l.trim().is_empty() && !is_java_notice(l));
    let reason = lines().find_map(|l| l.strip_prefix("error: ")).or_else(|| lines().next());
    Err(io::Error::other(format!("javac failed: {}", reason.unwrap_or("it gave no reason"))))
}

fn argument_file(
    output: &Path,
    class_path: &[PathBuf],
    source_roots: &[PathBuf],
    files: &[PathBuf],
    release: Option<u32>,
) -> io::Result<String> {
    let mut options: Vec<String> = [
        "-proc:none",
        "-implicit:none",
        // Stops before class files are made. The output folder is a second
        // guard, should a compiler not know this option.
        "-XDshould-stop.ifNoError=FLOW",
        "-Xlint:deprecation,removal,unchecked",
        "-Xmaxerrs",
        "500",
        "-Xmaxwarns",
        "500",
        "-encoding",
        "UTF-8",
        "-d",
    ]
    .map(String::from)
    .into();
    options.push(text(output)?);
    options.extend(["-classpath".into(), joined(class_path)?]);
    options.extend(["-sourcepath".into(), joined(source_roots)?]);
    if let Some(release) = release {
        options.extend(["--release".into(), release.to_string()]);
    }
    for file in files {
        options.push(text(&absolute(file)?)?);
    }
    Ok(options.iter().map(|o| quoted(o)).collect())
}

fn joined(paths: &[PathBuf]) -> io::Result<String> {
    let paths = paths.iter().map(absolute).collect::<io::Result<Vec<_>>>()?;
    text(Path::new(&env::join_paths(paths).map_err(io::Error::other)?))
}

fn text(path: &Path) -> io::Result<String> {
    let error = || io::Error::other(format!("{} has a name that javac can't read", path.display()));
    path.to_str().map(String::from).ok_or_else(error)
}

fn quoted(option: &str) -> String {
    let mut line = String::from("\"");
    for c in option.chars() {
        match c {
            '"' | '\\' => line.extend(['\\', c]),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            c => line.push(c),
        }
    }
    line + "\"\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted() {
        assert_eq!(quoted("a b"), "\"a b\"\n");
        assert_eq!(quoted("C:\\a\"b\n-d"), "\"C:\\\\a\\\"b\\n-d\"\n");
    }

    #[test]
    fn options_and_paths_are_complete() {
        let paths = |p: &[&str]| p.iter().map(PathBuf::from).collect::<Vec<_>>();
        let (jars, roots) = (paths(&["/l/a.jar", "/l/b c.jar"]), paths(&["/p/src"]));
        let text = argument_file(Path::new("/t"), &jars, &roots, &paths(&["/p/src/A.java"]), Some(21)).unwrap();
        #[cfg(unix)]
        assert!(text.contains("\"-classpath\"\n\"/l/a.jar:/l/b c.jar\"\n\"-sourcepath\"\n\"/p/src\"\n"));
        assert!(text.contains("\"--release\"\n\"21\"\n"));
        assert!(text.contains("\"-proc:none\"\n"));
        assert!(text.ends_with("\"/p/src/A.java\"\n"));
    }

    #[test]
    fn failures_without_a_place_are_errors() {
        let output = "Picked up JAVA_TOOL_OPTIONS: -Dx=1\nerror: release version 99 not supported\nUsage: x\n";
        assert_eq!(read_result(output, false).unwrap_err().to_string(), "javac failed: release version 99 not supported");
        assert_eq!(read_result("Picked up JAVA_TOOL_OPTIONS: -Dx=1\n", true).unwrap(), []);
        assert_eq!(read_result("A.java:1: error: x\n", false).unwrap().len(), 1);
    }

    #[test]
    fn nothing_is_started_without_files() {
        assert_eq!(check(Path::new("/no/jdk"), &[], &[], &[], None).unwrap(), []);
        let error = check(Path::new("/no/jdk"), &[], &[], &["A.java".into()], None).unwrap_err();
        assert!(error.to_string().contains("/no/jdk"), "{error}");
    }

    #[test]
    #[ignore = "needs a JDK in JAVA_HOME"]
    fn the_real_compiler_reports_errors_and_leaves_nothing() {
        let jdk = PathBuf::from(env::var_os("JAVA_HOME").expect("JAVA_HOME is set"));
        let project = Folder::new("project").unwrap();
        let good = project.file("my src/dev/Good.java", "package dev;\nclass Good { Other other; }\n");
        project.file("my src/dev/Other.java", "package dev;\nclass Other {}\n");
        let bad = project.file("my src/dev/Bad.java", "package dev;\nclass Bad {\n\tString é = \"😀\"; int y = é;\n}\n");
        let roots = [project.path().join("my src")];

        assert_eq!(check(&jdk, &[], &roots, std::slice::from_ref(&good), Some(17)).unwrap(), []);
        let found = check(&jdk, &[], &roots, &[good, bad.clone()], None).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((&found[0].path, found[0].line, found[0].column), (&bad, 3, Some(26)));
        assert_eq!(found[0].message, "incompatible types: String cannot be converted to int");
        let error = check(&jdk, &[], &roots, &[bad], Some(99)).unwrap_err();
        assert!(error.to_string().contains("99"), "{error}");

        let files = fs::read_dir(project.path().join("my src/dev")).unwrap().count();
        assert_eq!(files, 3, "no class files");
    }
}

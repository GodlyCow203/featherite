//! Finds errors, warnings and places in the code in the output of javac,
//! Gradle and running programs.

use std::{collections::HashSet, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    /// As printed, so it can be relative.
    pub path: PathBuf,
    /// From 1.
    pub line: usize,
    /// In characters, from 1.
    pub column: Option<usize>,
    pub severity: Severity,
    /// Further lines, such as the symbol that was not found, follow the first.
    pub message: String,
}

/// javac speaks the language of the system.
const LABELS: [(&str, Severity); 7] = [
    ("error: ", Severity::Error),
    ("warning: ", Severity::Warning),
    ("Fehler: ", Severity::Error),
    ("Warnung: ", Severity::Warning),
    ("エラー: ", Severity::Error),
    ("警告: ", Severity::Warning),
    ("错误: ", Severity::Error),
];

/// More lines than this between a message and its `^` mean that there is none.
const MAX_WAITING: usize = 30;

enum Phase {
    /// The code and the `^` below it are still to come.
    BeforeCaret(Vec<String>),
    /// Indented lines add details.
    Details,
    /// Everything up to an empty line belongs to the message.
    Paragraph,
    Complete,
}

struct Pending {
    diagnostic: Diagnostic,
    /// Gradle indents javac's output when it repeats it.
    indent: usize,
    phase: Phase,
}

/// Reads the output of one build line by line. Use one parser for each
/// stream, because lines of two streams can be mixed.
#[derive(Default)]
pub struct Parser {
    pending: Option<Pending>,
    /// The build script that Gradle is about to complain about.
    script: Option<(PathBuf, usize)>,
    seen: HashSet<Diagnostic>,
}

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a message once the line after it shows that it is complete.
    /// Messages that Gradle repeats are returned once.
    pub fn line(&mut self, text: &str) -> Option<Diagnostic> {
        let text = text.trim_end();
        if is_java_notice(text) {
            return None;
        }
        let next = self.begin(text);
        if next.is_none() && self.pending.as_mut().is_some_and(|p| p.add(text)) {
            return None;
        }
        let done = self.finish();
        self.pending = next;
        done
    }

    /// Call at the end of the output for the last message.
    pub fn finish(&mut self) -> Option<Diagnostic> {
        let mut pending = self.pending.take()?;
        if let Phase::BeforeCaret(lines) = &pending.phase {
            let details = lines.iter().take_while(|l| l.starts_with(char::is_whitespace));
            details.for_each(|l| add_line(&mut pending.diagnostic.message, l));
        }
        let found = pending.diagnostic;
        self.seen.insert(found.clone()).then_some(found)
    }

    fn begin(&mut self, text: &str) -> Option<Pending> {
        if let Some(diagnostic) = javac_header(text) {
            let indent = text.len() - text.trim_start().len();
            return Some(Pending { diagnostic, indent, phase: Phase::BeforeCaret(Vec::new()) });
        }
        if let Some(diagnostic) = crate::maven::diagnostic(text) {
            return Some(Pending { diagnostic, indent: 0, phase: Phase::Details });
        }
        if let Some(diagnostic) = kotlin_message(text) {
            return Some(Pending { diagnostic, indent: 0, phase: Phase::Complete });
        }
        if let Some(script) = script_place(text) {
            self.script = Some(script);
        } else if text == "* What went wrong:" {
            let (path, line) = self.script.take()?;
            let message = String::new();
            let diagnostic = Diagnostic { path, line, column: None, severity: Severity::Error, message };
            return Some(Pending { diagnostic, indent: 0, phase: Phase::Paragraph });
        }
        None
    }
}

impl Pending {
    /// Returns false if the line belongs to something else.
    fn add(&mut self, text: &str) -> bool {
        let indent = text.bytes().take(self.indent).take_while(|b| *b == b' ').count();
        let text = &text[indent..];
        let message = &mut self.diagnostic.message;
        match &mut self.phase {
            Phase::BeforeCaret(lines) => {
                if text.trim_start() == "^" {
                    let code = lines.pop().unwrap_or_default();
                    self.diagnostic.column = Some(column(&code, text.len() - 1));
                    lines.iter().for_each(|l| add_line(message, l));
                    self.phase = Phase::Details;
                    return true;
                }
                if lines.len() == MAX_WAITING || ends_messages(text) {
                    return false;
                }
                lines.push(text.to_owned());
                true
            }
            Phase::Details => {
                let belongs = text.starts_with(char::is_whitespace);
                if belongs {
                    add_line(message, text);
                }
                belongs
            }
            Phase::Paragraph => {
                if !text.is_empty() {
                    add_line(message, text);
                }
                !text.is_empty()
            }
            Phase::Complete => false,
        }
    }
}

fn add_line(message: &mut String, line: &str) {
    if !message.is_empty() {
        message.push('\n');
    }
    message.push_str(line);
}

/// Java prints this on stderr when options come from the environment.
pub(crate) fn is_java_notice(text: &str) -> bool {
    let text = text.strip_prefix("NOTE: ").unwrap_or(text);
    text.starts_with("Picked up ") && text.contains("_OPTIONS:")
}

/// `offset` counts like Java does, in UTF-16 units.
fn column(code: &str, offset: usize) -> usize {
    let mut units = 0;
    1 + code
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= offset
        })
        .count()
}

fn ends_messages(text: &str) -> bool {
    let is_count = text.split_once(' ').is_some_and(|(n, what)| {
        n.parse::<usize>().is_ok() && matches!(what, "error" | "errors" | "warning" | "warnings")
    });
    is_count || ["Note: ", "> Task ", "FAILURE: ", "BUILD "].iter().any(|s| text.starts_with(s))
}

/// `/p/A.java:3: error: ';' expected`
fn javac_header(text: &str) -> Option<Diagnostic> {
    const EXTENSION: &str = ".java";
    for (at, _) in text.match_indices(".java:") {
        let (path, rest) = text.split_at(at + EXTENSION.len());
        let Some((line, rest)) = rest[1..].split_once(": ") else { continue };
        let Ok(line) = line.parse() else { continue };
        let label = LABELS.iter().find_map(|(l, severity)| Some((rest.strip_prefix(l)?, *severity)));
        if let Some((message, severity)) = label {
            let path = path.trim_start().into();
            return Some(Diagnostic { path, line, column: None, severity, message: message.into() });
        }
    }
    None
}

/// `e: file:///p/build.gradle.kts:3:5: message`, or `e: /p/A.kt: (3, 5): message`
/// from older versions.
fn kotlin_message(text: &str) -> Option<Diagnostic> {
    let (rest, severity) = match text.split_at_checked(3)? {
        ("e: ", rest) => (rest, Severity::Error),
        ("w: ", rest) => (rest, Severity::Warning),
        _ => return None,
    };
    let end = rest.find(".kts:").map(|i| i + 4).or_else(|| rest.find(".kt:").map(|i| i + 3))?;
    let (path, rest) = (&rest[..end], &rest[end + 1..]);
    let (line, column, message) = match rest.strip_prefix(" (") {
        Some(rest) => {
            let (place, message) = rest.split_once("): ")?;
            let (line, column) = place.split_once(", ")?;
            (line, column, message)
        }
        None => {
            let (line, rest) = rest.split_once(':')?;
            let (column, message) = rest.split_once(' ')?;
            (line, column.trim_end_matches(':'), message)
        }
    };
    let path = match path.strip_prefix("file://") {
        Some(url) => percent_decoded(url),
        None => path.to_owned(),
    };
    Some(Diagnostic {
        path: path.into(),
        line: line.parse().ok()?,
        column: column.parse().ok(),
        severity,
        message: message.into(),
    })
}

fn percent_decoded(url: &str) -> String {
    let mut bytes = Vec::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| *first == b'%');
        let code = code.and_then(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `Build file '/p/build.gradle' line: 12`
fn script_place(text: &str) -> Option<(PathBuf, usize)> {
    let (kind, rest) = text.split_once(" '")?;
    if !matches!(kind, "Build file" | "Settings file" | "Script" | "Initialization script") {
        return None;
    }
    let (path, line) = rest.rsplit_once("' line: ")?;
    Some((path.into(), line.parse().ok()?))
}

/// Finds the class, file and line in `at a.b.C.m(C.java:12)`, also inside a
/// log line. The class has its binary name, such as `a.b.C$Inner`.
pub fn stack_frame(line: &str) -> Option<(String, String, usize)> {
    line.match_indices("at ").find_map(|(at, _)| {
        if line[..at].ends_with(|c: char| !c.is_whitespace()) {
            return None;
        }
        let (method, rest) = line[at + 3..].split_once('(')?;
        let (place, _) = rest.split_once(')')?;
        let (file, number) = place.rsplit_once(':')?;
        // A class loader, jar or module can come before the class.
        let method = method.rsplit('/').next()?;
        let (class, _) = method.rsplit_once('.')?;
        let sound = !class.is_empty() && !class.contains(char::is_whitespace) && file.contains('.');
        sound.then_some((class.into(), file.into(), number.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(output: &str) -> Vec<Diagnostic> {
        let mut parser = Parser::new();
        let mut found: Vec<_> = output.lines().filter_map(|l| parser.line(l)).collect();
        found.extend(parser.finish());
        found
    }

    fn places(found: &[Diagnostic]) -> Vec<(&str, usize, Option<usize>, Severity)> {
        found.iter().map(|d| (d.path.to_str().unwrap(), d.line, d.column, d.severity)).collect()
    }

    use Severity::{Error, Warning};

    #[test]
    fn javac_messages_keep_their_details() {
        let found = read(include_str!("../tests/fixtures/javac.txt"));
        assert_eq!(
            places(&found),
            [
                ("src/A.java", 1, Some(11), Error),
                ("src/A.java", 3, Some(10), Error),
                ("src/A.java", 4, Some(18), Error),
                ("src/A.java", 5, Some(39), Error),
                ("src/A.java", 5, Some(49), Error),
                ("src/my dir/B.java", 9, Some(79), Warning),
            ]
        );
        assert_eq!(found[0].message, "package foo does not exist");
        assert_eq!(
            found[2].message,
            "method f in class A cannot be applied to given types;\n  required: int\n  \
             found:    String,int\n  reason: actual and formal argument lists differ in length"
        );
        assert_eq!(found[4].message, "cannot find symbol\n  symbol:   variable zz\n  location: class A");
        assert!(found[5].message.ends_with("extends Object declared in interface List"));
    }

    #[test]
    fn repeated_messages_in_gradle_output_are_given_once() {
        let found = read(include_str!("../tests/fixtures/gradle-compile.txt"));
        assert_eq!(
            places(&found),
            [("/p/src/main/java/A.java", 3, Some(18), Error), ("/p/src/main/java/B.java", 7, Some(9), Warning)]
        );
        assert_eq!(found[0].message, "';' expected");
    }

    #[test]
    fn messages_without_code_end_at_other_output() {
        let found = read("A.java:1: warning: [processing] no\n  detail\nsomething else\n\n> Task :test\nnoise\n");
        assert_eq!(places(&found), [("A.java", 1, None, Warning)]);
        assert_eq!(found[0].message, "[processing] no\n  detail");
    }

    #[test]
    fn messages_arrive_when_the_next_one_starts() {
        let mut parser = Parser::new();
        assert_eq!(parser.line("A.java:1: error: one"), None);
        assert_eq!(parser.line("class A"), None);
        assert_eq!(parser.line("Picked up JAVA_TOOL_OPTIONS: -Dx=1"), None);
        assert_eq!(parser.line("      ^"), None);
        let first = parser.line("B.java:2: error: two").unwrap();
        assert_eq!((first.message.as_str(), first.column), ("one", Some(7)));
        assert_eq!(parser.finish().unwrap().message, "two");
        assert_eq!(parser.finish(), None);
    }

    #[test]
    fn other_languages_and_windows_paths_work() {
        let found = read("C:\\p\\A.java:3: Fehler: ';' erwartet\r\nint x\r\n     ^\r\n1 Fehler\r\n");
        assert_eq!(places(&found), [("C:\\p\\A.java", 3, Some(6), Error)]);
    }

    #[test]
    fn errors_in_build_scripts_are_found() {
        let found = read(include_str!("../tests/fixtures/gradle-script.txt"));
        assert_eq!(places(&found), [("/p/build.gradle", 12, None, Error)]);
        assert_eq!(
            found[0].message,
            "A problem occurred evaluating root project 'sample'.\n> Could not find method foo()."
        );

        let found = read(
            "e: file:///p/my%20app/build.gradle.kts:3:5: Unresolved reference 'foo'.\n\
             w: /p/A.kt: (7, 2): unused\ne: no place\n",
        );
        assert_eq!(places(&found), [("/p/my app/build.gradle.kts", 3, Some(5), Error), ("/p/A.kt", 7, Some(2), Warning)]);
        assert_eq!(found[0].message, "Unresolved reference 'foo'.");
    }

    #[test]
    fn ordinary_output_is_not_a_message() {
        for line in ["at a.B.c(B.java:12)", "B.java:12", "error: no file", "A.java:x: error: y", "é", ""] {
            assert_eq!(read(line), [], "{line}");
        }
    }

    #[test]
    fn stack_frames_link_to_code() {
        let frame = |line: &str| stack_frame(line).map(|(c, f, n)| format!("{c} {f} {n}"));
        for (line, expected) in [
            ("\tat dev.sample.Main.main(Main.java:12)", "dev.sample.Main Main.java 12"),
            ("at dev.sample.A$B.<init>(A.java:3)", "dev.sample.A$B A.java 3"),
            ("\tat java.base/java.util.ArrayList.get(ArrayList.java:427)", "java.util.ArrayList ArrayList.java 427"),
            ("    at app//dev.ATest.lambda$x$0(ATest.java:9)", "dev.ATest ATest.java 9"),
            ("[12:00:01 WARN]: \tat my-plugin.jar/dev.P.onEnable(P.java:20) ~[my-plugin.jar:?]", "dev.P P.java 20"),
            ("Main.main(Main.java:1)", ""),
            ("\tat java.base/java.lang.Thread.run0(Native Method)", ""),
            ("look at this (A.java:3)", ""),
            ("\tat a.B.c(Unknown Source)", ""),
            ("\t... 12 more", ""),
        ] {
            assert_eq!(frame(line).unwrap_or_default(), expected, "{line}");
        }
    }
}

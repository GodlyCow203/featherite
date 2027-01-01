//! Reads the test results that Gradle leaves in `build/test-results`.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use quick_xml::{
    events::{BytesStart, Event},
    Reader, XmlVersion,
};

/// A file can contain everything that the tests printed.
const MAX_FILE: u64 = 64 << 20;
/// Folders below the project that can hold a subproject.
const MAX_DEPTH: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Suite {
    /// Usually the name of the test class.
    pub name: String,
    pub time: Duration,
    pub cases: Vec<Case>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub name: String,
    pub class: String,
    pub time: Duration,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Passed,
    Skipped,
    Failed { message: String, trace: String },
}

#[derive(Debug, Default)]
pub struct Results {
    pub suites: Vec<Suite>,
    /// Files that could not be read, and why.
    pub problems: Vec<(PathBuf, String)>,
}

impl Suite {
    pub fn failed(&self) -> usize {
        self.cases.iter().filter(|c| matches!(c.outcome, Outcome::Failed { .. })).count()
    }

    pub fn skipped(&self) -> usize {
        self.cases.iter().filter(|c| c.outcome == Outcome::Skipped).count()
    }
}

/// Reads the results of a project and its subprojects.
pub fn read(root: &Path) -> Results {
    let mut files = Vec::new();
    find_results(root, 0, &mut files);
    files.sort();
    let mut results = Results::default();
    for file in files {
        match read_file(&file).map_err(|e| e.to_string()).and_then(|text| parse(&text)) {
            Ok(suites) => results.suites.extend(suites),
            Err(problem) => results.problems.push((file, problem)),
        }
    }
    results
}

fn find_results(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    collect_xml(&folder.join("build/test-results"), 0, files);
    if depth == MAX_DEPTH {
        return;
    }
    for (path, name, is_folder) in entries(folder) {
        let skip = name.starts_with('.') || matches!(&*name, "build" | "src" | "node_modules" | "target");
        if is_folder && !skip {
            find_results(&path, depth + 1, files);
        }
    }
}

fn collect_xml(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    for (path, name, is_folder) in entries(folder) {
        if is_folder && depth < MAX_DEPTH {
            collect_xml(&path, depth + 1, files);
        } else if !is_folder && name.ends_with(".xml") {
            files.push(path);
        }
    }
}

/// Links are not followed, so this can't go round in circles.
fn entries(folder: &Path) -> impl Iterator<Item = (PathBuf, String, bool)> {
    fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| {
        let kind = e.file_type().ok().filter(|k| !k.is_symlink())?;
        Some((e.path(), e.file_name().to_string_lossy().into_owned(), kind.is_dir()))
    })
}

fn read_file(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads one result file.
pub fn parse(xml: &str) -> Result<Vec<Suite>, String> {
    let mut reader = Reader::from_str(xml);
    let mut suites: Vec<Suite> = Vec::new();
    // Suites can contain others; the cases belong to the innermost one.
    let mut open: Vec<Suite> = Vec::new();
    let mut case: Option<Case> = None;
    let mut in_failure = false;
    let mut is_report = false;
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        // `<skipped/>` has no end event.
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                b"testsuites" => is_report = true,
                b"testsuite" => {
                    is_report = true;
                    let suite = Suite { name: attribute(&tag, "name"), time: time(&tag), cases: Vec::new() };
                    if is_empty { suites.push(suite) } else { open.push(suite) }
                }
                b"testcase" => {
                    let found = Case {
                        name: attribute(&tag, "name"),
                        class: attribute(&tag, "classname"),
                        time: time(&tag),
                        outcome: Outcome::Passed,
                    };
                    if !is_empty {
                        case = Some(found);
                    } else if let Some(suite) = open.last_mut() {
                        suite.cases.push(found);
                    }
                }
                b"skipped" => {
                    if let Some(case) = &mut case {
                        case.outcome = Outcome::Skipped;
                    }
                }
                b"failure" | b"error" => {
                    if let Some(case) = &mut case {
                        // Only the first of several failures is kept.
                        if !matches!(case.outcome, Outcome::Failed { .. }) {
                            let mut message = attribute(&tag, "message");
                            if message.is_empty() {
                                message = attribute(&tag, "type");
                            }
                            case.outcome = Outcome::Failed { message, trace: String::new() };
                            in_failure = !is_empty;
                        }
                    }
                }
                _ => {}
            },
            Event::End(tag) => match tag.local_name().as_ref() {
                b"testsuite" => suites.extend(open.pop()),
                b"testcase" => {
                    if let (Some(suite), Some(case)) = (open.last_mut(), case.take()) {
                        suite.cases.push(case);
                    }
                }
                b"failure" | b"error" => in_failure = false,
                _ => {}
            },
            Event::Eof => break,
            other if in_failure => {
                if let Some(Case { outcome: Outcome::Failed { trace, .. }, .. }) = &mut case {
                    add_text(&other, trace);
                }
            }
            _ => {}
        }
    }
    if !open.is_empty() {
        return Err("the file ends too early".into());
    }
    if !is_report {
        return Err("this is not a test report".into());
    }
    Ok(suites)
}

fn add_text(event: &Event, text: &mut String) {
    match event {
        Event::Text(t) => text.push_str(&t.decode().unwrap_or_default()),
        Event::CData(t) => text.push_str(&t.decode().unwrap_or_default()),
        Event::GeneralRef(name) => match name.resolve_char_ref() {
            Ok(Some(c)) => text.push(c),
            _ => text.push_str(match name.as_ref() {
                b"lt" => "<",
                b"gt" => ">",
                b"amp" => "&",
                b"quot" => "\"",
                b"apos" => "'",
                _ => "\u{fffd}",
            }),
        },
        _ => {}
    }
}

fn attribute(tag: &BytesStart, name: &str) -> String {
    let Ok(Some(found)) = tag.try_get_attribute(name) else { return String::new() };
    match found.normalized_value(XmlVersion::Implicit1_0) {
        Ok(value) => value.into_owned(),
        // Java can write characters that XML does not allow.
        Err(_) => String::from_utf8_lossy(&found.value).into_owned(),
    }
}

fn time(tag: &BytesStart) -> Duration {
    // Some versions write `1,234.5`.
    let seconds = attribute(tag, "time").replace(',', "").parse().unwrap_or(0.0);
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::Folder;

    const REPORT: &str = include_str!("../tests/fixtures/TEST-dev.sample.GreeterTest.xml");

    #[test]
    fn cases_have_time_outcome_and_trace() {
        let suites = parse(REPORT).unwrap();
        assert_eq!(suites.len(), 1);
        let suite = &suites[0];
        assert_eq!((suite.name.as_str(), suite.time), ("dev.sample.GreeterTest", Duration::from_millis(1234_500)));
        assert_eq!((suite.cases.len(), suite.failed(), suite.skipped()), (5, 2, 1));

        assert_eq!(suite.cases[0].name, "greets()");
        assert_eq!(suite.cases[0].class, "dev.sample.GreeterTest");
        assert_eq!(suite.cases[0].time, Duration::from_millis(12));
        assert_eq!(suite.cases[0].outcome, Outcome::Passed);
        assert_eq!(suite.cases[1].outcome, Outcome::Skipped);

        let Outcome::Failed { message, trace } = &suite.cases[2].outcome else { panic!() };
        assert_eq!(message, "expected: <a & b> but was: <c>\nsecond line");
        assert!(trace.starts_with("org.opentest4j.AssertionFailedError: expected: <a & b> but was: <c>\n"));
        let frame = trace.lines().find_map(crate::diagnostics::stack_frame).unwrap();
        assert_eq!(frame, ("dev.sample.GreeterTest".into(), "GreeterTest.java".into(), 21));

        let Outcome::Failed { message, trace } = &suite.cases[3].outcome else { panic!() };
        assert_eq!(message, "java.lang.IllegalStateException");
        assert!(trace.contains("<init>"), "{trace}");
        assert_eq!(suite.cases[4].name, "[1] é < 2");
    }

    #[test]
    fn nested_suites_keep_their_own_cases() {
        let xml = r#"<testsuites><testsuite name="a"><testcase name="x"/>
            <testsuite name="b"><testcase name="y" time="wrong"/></testsuite>
            <testcase name="z"/></testsuite><testsuite name="c"/></testsuites>"#;
        let suites = parse(xml).unwrap();
        let names: Vec<(&str, Vec<&str>)> =
            suites.iter().map(|s| (&*s.name, s.cases.iter().map(|c| &*c.name).collect())).collect();
        assert_eq!(names, [("b", vec!["y"]), ("a", vec!["x", "z"]), ("c", vec![])]);
    }

    #[test]
    fn broken_reports_are_errors() {
        for xml in ["", "no xml", "<html/>", "<testsuite><testcase>", "<testsuite></testcase>", "<testsuite name='a"] {
            assert!(parse(xml).is_err(), "{xml}");
        }
        assert!(parse("<testsuites/>").unwrap().is_empty());
    }

    #[test]
    fn results_of_all_subprojects_are_found() {
        let root = Folder::new("junit").unwrap();
        root.file("build/test-results/test/TEST-A.xml", "<testsuite name='A'/>");
        root.file("build/test-results/test/binary/output.bin", "x");
        root.file("build/test-results/test/TEST-Broken.xml", "<testsuite");
        root.file("libs/core/build/test-results/integration/TEST-B.xml", "<testsuite name='B'/>");
        root.file("build/reports/other.xml", "<testsuite name='C'/>");
        let results = read(root.path());
        let names: Vec<_> = results.suites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(results.problems.len(), 1);
        assert!(results.problems[0].0.ends_with("TEST-Broken.xml"));
    }
}

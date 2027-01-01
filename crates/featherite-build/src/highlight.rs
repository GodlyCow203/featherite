//! Colours for output that comes without any. Gradle leaves them out when
//! it does not run in a terminal.

use crate::ansi::{Color, Span};

fn span(text: &str, color: Option<Color>, bold: bool) -> Span {
    Span { text: text.to_owned(), color, bold }
}

/// The same text in coloured pieces.
pub fn highlight(line: &str) -> Vec<Span> {
    use Color::{BrightBlack as Quiet, Cyan, Green, Red, Yellow};
    let whole = |color, bold| vec![span(line, Some(color), bold)];
    let text = line.trim_start();
    if text.starts_with("BUILD SUCCESSFUL") {
        return whole(Green, true);
    }
    if text.starts_with("BUILD FAILED") || text.starts_with("FAILURE:") {
        return whole(Red, true);
    }
    for start in ["> Task ", "> Configure project ", "> Transform "] {
        let Some(rest) = line.strip_prefix(start) else { continue };
        let (name, state) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut out = vec![span(start, Some(Quiet), false), span(name, Some(Cyan), false)];
        if !state.is_empty() {
            let color = if state == "FAILED" { Red } else { Quiet };
            out.push(span(&format!(" {state}"), Some(color), false));
        }
        return out;
    }
    if text.starts_with("* ") || text.contains("warning:") || text.starts_with("Deprecated Gradle features") {
        return whole(Yellow, false);
    }
    if text.contains("error:") || text.starts_with("Caused by:") || text.starts_with("Exception in thread") {
        return whole(Red, false);
    }
    // A test, such as `MainTest > greets() PASSED`.
    if let Some((test, state)) = line.rsplit_once(' ').filter(|(test, _)| test.contains(" > ")) {
        let color = match state {
            "PASSED" => Some(Green),
            "FAILED" => Some(Red),
            "SKIPPED" => Some(Yellow),
            _ => None,
        };
        if color.is_some() {
            return vec![span(&format!("{test} "), None, false), span(state, color, false)];
        }
    }
    let quiet = text.starts_with("at ") && line.starts_with([' ', '\t'])
        || text.contains(" actionable task")
        || text.starts_with("To honour the JVM settings")
        || text.starts_with("Daemon will be stopped")
        || text.starts_with("Picked up JAVA_TOOL_OPTIONS");
    if quiet {
        return whole(Quiet, false);
    }
    server(line).unwrap_or_else(|| vec![span(line, None, false)])
}

/// A line of a Minecraft server: `[12:00:00 WARN]: text`, or with the thread
/// as `[12:00:00] [Server thread/WARN]: text`.
fn server(line: &str) -> Option<Vec<Span>> {
    let digits = line.strip_prefix('[')?.as_bytes().get(..8)?;
    let is_time = digits.iter().enumerate().all(|(i, b)| if i % 3 == 2 { *b == b':' } else { b.is_ascii_digit() });
    if !is_time {
        return None;
    }
    let (head, text) = line.split_once("]: ")?;
    let level = head.rsplit([' ', '/']).next()?;
    let color = match level {
        "WARN" => Some(Color::Yellow),
        "ERROR" | "FATAL" => Some(Color::Red),
        _ => None,
    };
    let start = span(&format!("{head}]: "), Some(color.unwrap_or(Color::BrightBlack)), false);
    Some(vec![start, span(text, color, false)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors(line: &str) -> Vec<Option<Color>> {
        let spans = highlight(line);
        assert_eq!(spans.iter().map(|s| s.text.as_str()).collect::<String>(), line, "no text is lost");
        spans.into_iter().map(|s| s.color).collect()
    }

    #[test]
    fn gradle_gets_its_colours_back() {
        use Color::*;
        assert_eq!(colors("BUILD SUCCESSFUL in 2s"), [Some(Green)]);
        assert_eq!(colors("BUILD FAILED in 1s"), [Some(Red)]);
        assert_eq!(colors("> Task :compileJava"), [Some(BrightBlack), Some(Cyan)]);
        assert_eq!(colors("> Task :jar UP-TO-DATE"), [Some(BrightBlack), Some(Cyan), Some(BrightBlack)]);
        assert_eq!(colors("> Task :test FAILED")[2], Some(Red));
        assert_eq!(colors("/a/B.java:3: error: ';' expected"), [Some(Red)]);
        assert_eq!(colors("/a/B.java:3: warning: [x] y"), [Some(Yellow)]);
        assert_eq!(colors("MainTest > greets() PASSED"), [None, Some(Green)]);
        assert_eq!(colors("4 actionable tasks: 4 executed"), [Some(BrightBlack)]);
        assert_eq!(colors("\tat a.B.c(B.java:1)"), [Some(BrightBlack)]);
        assert_eq!(colors("Hello, world!"), [None]);
        assert_eq!(colors(""), [None]);
    }

    #[test]
    fn servers_show_what_is_wrong() {
        use Color::*;
        assert_eq!(colors("[12:00:00 INFO]: Done (3.2s)!"), [Some(BrightBlack), None]);
        assert_eq!(colors("[12:00:00 WARN]: Can't keep up!"), [Some(Yellow), Some(Yellow)]);
        assert_eq!(colors("[12:00:00] [Server thread/ERROR]: x: y"), [Some(Red), Some(Red)]);
        assert_eq!(colors("[é12:00:0]: x"), [None]);
    }
}

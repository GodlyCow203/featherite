//! Draws the small part of Markdown that answers use: paragraphs, headings,
//! lists, bold, inline code and code blocks.

use std::path::Path;

use eframe::egui::{self, text::LayoutJob, FontId, Frame, Label, ScrollArea, TextFormat, Ui};

use featherite_java::syntax::{self, JavaParser};

use crate::{
    icons::{self, Icon},
    theme,
};

#[derive(Debug, PartialEq, Eq)]
enum Block<'a> {
    Text(&'a str),
    Heading(&'a str),
    Item { mark: &'a str, text: &'a str, depth: usize },
    Code { language: &'a str, text: String },
}

fn blocks(source: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut code: Option<String> = None;
    let mut language = "";
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            match code.take() {
                Some(text) => out.push(Block::Code { language, text }),
                None => {
                    language = trimmed.trim_start_matches('`').trim();
                    code = Some(String::new());
                }
            }
        } else if let Some(text) = &mut code {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line);
        } else if trimmed.starts_with('#') {
            out.push(Block::Heading(trimmed.trim_start_matches('#').trim()));
        } else if let Some((mark, text)) = list_item(trimmed) {
            out.push(Block::Item { mark, text, depth: (line.len() - trimmed.len()) / 2 });
        } else if !trimmed.is_empty() {
            out.push(Block::Text(trimmed));
        }
    }
    // The answer is still arriving, or the block was never closed.
    out.extend(code.map(|text| Block::Code { language, text }));
    out
}

fn list_item(line: &str) -> Option<(&str, &str)> {
    if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("•", text));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let text = line[digits..].strip_prefix(". ")?;
    (1..=3).contains(&digits).then(|| (&line[..=digits], text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Code,
}

fn inline(text: &str) -> Vec<(&str, Style)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next = [("`", Style::Code), ("**", Style::Bold)]
            .into_iter()
            .filter_map(|(mark, style)| {
                let start = rest.find(mark)?;
                let inner = start + mark.len();
                let len = rest[inner..].find(mark).filter(|l| *l > 0)?;
                Some((start, inner, inner + len, mark.len(), style))
            })
            .min_by_key(|f| f.0);
        let Some((start, from, to, mark, style)) = next else {
            out.push((rest, Style::Plain));
            break;
        };
        if start > 0 {
            out.push((&rest[..start], Style::Plain));
        }
        out.push((&rest[from..to], style));
        rest = &rest[to + mark..];
    }
    out
}

/// Something in an answer that was clicked.
pub enum Click {
    /// Code for the editor.
    Insert(String),
    /// A place such as `src/Main.java:12`.
    Open(String),
}

/// Whether inline code names a file of the project, maybe with a line.
fn is_place(text: &str, project: &Path) -> bool {
    let path = text.split(':').next().unwrap_or(text);
    let plain = path.contains('.') && !path.contains(|c: char| c.is_whitespace() || "()<>*\"".contains(c));
    plain && !path.starts_with(['/', '.']) && !path.contains("..") && project.join(path).is_file()
}

/// `project` makes files that it has clickable.
fn paragraph(ui: &mut Ui, text: &str, size: f32, project: Option<&Path>) -> Option<Click> {
    let mut job = LayoutJob::default();
    let mut places = Vec::new();
    for (part, style) in inline(text) {
        let font = match style {
            Style::Plain => FontId::proportional(size),
            Style::Bold => theme::strong(size),
            Style::Code => FontId::monospace(size - 1.0),
        };
        let mut format = TextFormat::simple(font, theme::text());
        if style == Style::Code {
            format.background = theme::editor();
            if project.is_some_and(|p| is_place(part, p)) {
                format.color = theme::accent();
                let from = job.text.chars().count();
                places.push((from..from + part.chars().count(), part));
            }
        }
        job.append(part, 0.0, format);
    }
    if places.is_empty() {
        ui.add(Label::new(job).wrap());
        return None;
    }
    job.wrap.max_width = ui.available_width();
    let galley = ui.painter().layout_job(job);
    let label = ui.add(Label::new(galley.clone()).sense(egui::Sense::click()));
    let at = label.hover_pos().map(|p| galley.cursor_from_pos(p - label.rect.min).index.0);
    let (_, place) = at.and_then(|at| places.into_iter().find(|(range, _)| range.contains(&at)))?;
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    label.clicked().then(|| Click::Open(place.to_owned()))
}

pub fn show(ui: &mut Ui, source: &str) {
    sized(ui, source, 14.0, None);
}

/// As large as the text of the window around it.
pub fn small(ui: &mut Ui, source: &str) {
    sized(ui, source, 13.0, None);
}

/// An answer in the chat. Its code can be copied and used, and files opened.
pub fn chat(ui: &mut Ui, source: &str, project: &Path) -> Option<Click> {
    sized(ui, source, 13.5, Some(project))
}

fn sized(ui: &mut Ui, source: &str, size: f32, project: Option<&Path>) -> Option<Click> {
    let mut click = None;
    for (i, block) in blocks(source).into_iter().enumerate() {
        match block {
            Block::Text(text) => click = click.or(paragraph(ui, text, size, project)),
            Block::Heading(text) => {
                ui.add(Label::new(egui::RichText::new(text).font(theme::strong(size + 1.0))).wrap());
            }
            Block::Item { mark, text, depth } => {
                let new = ui.horizontal_top(|ui| {
                    ui.add_space(depth as f32 * 12.0);
                    ui.colored_label(theme::muted(), mark);
                    ui.vertical(|ui| paragraph(ui, text, size, project)).inner
                });
                click = click.or(new.inner);
            }
            Block::Code { language, text } => {
                let frame = Frame::new().fill(theme::editor()).corner_radius(6).inner_margin(8);
                frame.show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if project.is_some() {
                        click = click.take().or(code_bar(ui, language, &text));
                    }
                    ScrollArea::horizontal().id_salt(i).show(ui, |ui| {
                        ui.add(Label::new(colored(language, &text, size - 1.0)).extend());
                    });
                });
            }
        }
    }
    click
}

/// The name of the language, and what can be done with the code.
fn code_bar(ui: &mut Ui, language: &str, text: &str) -> Option<Click> {
    let mut click = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(egui::RichText::new(language).small().color(theme::muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icons::small(ui, Icon::Copy, "Copy code").clicked() {
                ui.ctx().copy_text(text.to_owned());
            }
            if icons::small(ui, Icon::Insert, "Insert at the cursor").clicked() {
                click = Some(Click::Insert(text.to_owned()));
            }
        });
    });
    click
}

fn colored(language: &str, text: &str, size: f32) -> LayoutJob {
    let font = FontId::monospace(size);
    let spans = match language {
        "java" => syntax::highlight(&JavaParser::default().parse(&ropey::Rope::from_str(text)), 0..text.len()),
        _ => Vec::new(),
    };
    let (mut job, mut done) = (LayoutJob::default(), 0);
    for span in spans.into_iter().filter(|s| !s.range.is_empty()) {
        if span.range.start < done {
            continue;
        }
        job.append(&text[done..span.range.start], 0.0, TextFormat::simple(font.clone(), theme::text()));
        job.append(&text[span.range.clone()], 0.0, TextFormat::simple(font.clone(), theme::token(span.token)));
        done = span.range.end;
    }
    job.append(&text[done..], 0.0, TextFormat::simple(font, theme::text()));
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_told_apart() {
        let text = "# Title\n\nHello\n- one\n  - two\n12. twelve\n```java\nint x;\n\n  y();\n```\nend";
        assert_eq!(
            blocks(text),
            [
                Block::Heading("Title"),
                Block::Text("Hello"),
                Block::Item { mark: "•", text: "one", depth: 0 },
                Block::Item { mark: "•", text: "two", depth: 1 },
                Block::Item { mark: "12.", text: "twelve", depth: 0 },
                Block::Code { language: "java", text: "int x;\n\n  y();".into() },
                Block::Text("end"),
            ]
        );
    }

    #[test]
    fn unfinished_code_is_shown_while_it_arrives() {
        assert_eq!(blocks("```\nint x"), [Block::Code { language: "", text: "int x".into() }]);
    }

    #[test]
    fn only_files_of_the_project_are_places() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"));
        for (text, expected) in [
            ("src/main.rs", true),
            ("src/main.rs:12", true),
            ("src/nope.rs", false),
            ("main()", false),
            ("../featherite/src/main.rs", false),
            ("src", false),
            ("/etc/hosts.conf", false),
        ] {
            assert_eq!(is_place(text, project), expected, "{text}");
        }
    }

    #[test]
    fn inline_styles() {
        assert_eq!(
            inline("Use `a**b` and **this** now"),
            [
                ("Use ", Style::Plain),
                ("a**b", Style::Code),
                (" and ", Style::Plain),
                ("this", Style::Bold),
                (" now", Style::Plain),
            ]
        );
        assert_eq!(inline("2 * 3 ` é"), [("2 * 3 ` é", Style::Plain)]);
    }
}

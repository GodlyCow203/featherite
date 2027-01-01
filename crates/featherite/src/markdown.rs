//! Draws the small part of Markdown that answers use: paragraphs, headings,
//! lists, bold, inline code and code blocks.

use eframe::egui::{self, text::LayoutJob, FontId, Frame, Label, ScrollArea, TextFormat, Ui};

use crate::theme;

#[derive(Debug, PartialEq, Eq)]
enum Block<'a> {
    Text(&'a str),
    Heading(&'a str),
    Item { mark: &'a str, text: &'a str, depth: usize },
    Code(String),
}

fn blocks(source: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut code: Option<String> = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            match code.take() {
                Some(text) => out.push(Block::Code(text)),
                None => code = Some(String::new()),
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
    out.extend(code.map(Block::Code));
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

fn paragraph(ui: &mut Ui, text: &str, size: f32) {
    let mut job = LayoutJob::default();
    for (part, style) in inline(text) {
        let font = match style {
            Style::Plain => FontId::proportional(size),
            Style::Bold => theme::strong(size),
            Style::Code => FontId::monospace(size - 1.0),
        };
        let mut format = TextFormat::simple(font, theme::text());
        if style == Style::Code {
            format.background = theme::editor();
        }
        job.append(part, 0.0, format);
    }
    ui.add(Label::new(job).wrap());
}

pub fn show(ui: &mut Ui, source: &str) {
    sized(ui, source, 14.0);
}

/// As large as the text of the window around it.
pub fn small(ui: &mut Ui, source: &str) {
    sized(ui, source, 13.0);
}

fn sized(ui: &mut Ui, source: &str, size: f32) {
    for (i, block) in blocks(source).into_iter().enumerate() {
        match block {
            Block::Text(text) => paragraph(ui, text, size),
            Block::Heading(text) => {
                ui.add(Label::new(egui::RichText::new(text).font(theme::strong(15.0))).wrap());
            }
            Block::Item { mark, text, depth } => {
                ui.horizontal_top(|ui| {
                    ui.add_space(depth as f32 * 12.0);
                    ui.colored_label(theme::muted(), mark);
                    ui.vertical(|ui| paragraph(ui, text, size));
                });
            }
            Block::Code(text) => {
                Frame::new().fill(theme::editor()).corner_radius(3).inner_margin(8).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ScrollArea::horizontal().id_salt(i).show(ui, |ui| {
                        let text = egui::RichText::new(text).font(FontId::monospace(13.0));
                        ui.add(Label::new(text).extend());
                    });
                });
            }
        }
    }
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
                Block::Code("int x;\n\n  y();".into()),
                Block::Text("end"),
            ]
        );
    }

    #[test]
    fn unfinished_code_is_shown_while_it_arrives() {
        assert_eq!(blocks("```\nint x"), [Block::Code("int x".into())]);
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

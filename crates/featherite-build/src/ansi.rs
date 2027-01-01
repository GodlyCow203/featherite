//! Splits console output into coloured pieces and removes everything else
//! that terminals understand.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    /// `None` is the normal text colour.
    pub color: Option<Color>,
    pub bold: bool,
}

const NAMED: [Color; 16] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::White,
    Color::BrightBlack,
    Color::BrightRed,
    Color::BrightGreen,
    Color::BrightYellow,
    Color::BrightBlue,
    Color::BrightMagenta,
    Color::BrightCyan,
    Color::BrightWhite,
];

/// Colours start fresh on every line. Text before a carriage return is
/// replaced by what follows it, as progress bars expect.
pub fn parse(line: &str) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let (mut color, mut bold, mut returned) = (None, false, false);
    let mut rest = line.chars();
    while let Some(c) = rest.next() {
        match c {
            '\x1b' => {
                let after = rest.clone().next();
                match after {
                    Some('[') => {
                        rest.next();
                        if let Some(codes) = control_sequence(&mut rest) {
                            apply(&codes, &mut color, &mut bold);
                        }
                    }
                    // Window titles, links and other strings.
                    Some(']' | 'P' | 'X' | '^' | '_') => {
                        rest.next();
                        skip_string(&mut rest);
                    }
                    _ => {
                        while let Some(' '..='/') = rest.clone().next() {
                            rest.next();
                        }
                        if let Some('0'..='~') = rest.clone().next() {
                            rest.next();
                        }
                    }
                }
            }
            '\u{9b}' => {
                if let Some(codes) = control_sequence(&mut rest) {
                    apply(&codes, &mut color, &mut bold);
                }
            }
            '\r' => returned = true,
            c if c.is_control() && c != '\t' => {}
            c => {
                if std::mem::take(&mut returned) {
                    spans.clear();
                }
                match spans.last_mut() {
                    Some(s) if s.color == color && s.bold == bold => s.text.push(c),
                    _ => spans.push(Span { text: c.into(), color, bold }),
                }
            }
        }
    }
    spans
}

/// Reads to the end of a control sequence. Returns its parameters if it sets
/// colours.
fn control_sequence(rest: &mut std::str::Chars) -> Option<String> {
    let mut codes = String::new();
    loop {
        match rest.clone().next()? {
            c @ ' '..='?' => codes.push(c),
            c @ '@'..='~' => {
                rest.next();
                let plain = codes.chars().all(|c| matches!(c, '0'..='9' | ';' | ':'));
                return (c == 'm' && plain).then_some(codes);
            }
            // Broken sequence: the character belongs to the text.
            _ => return None,
        }
        rest.next();
    }
}

fn skip_string(rest: &mut std::str::Chars) {
    while let Some(c) = rest.next() {
        match c {
            '\x07' | '\u{9c}' => return,
            '\x1b' if rest.clone().next() == Some('\\') => {
                rest.next();
                return;
            }
            _ => {}
        }
    }
}

fn apply(codes: &str, color: &mut Option<Color>, bold: &mut bool) {
    let mut parts = codes.split(';');
    while let Some(part) = parts.next() {
        // `38:2::r:g:b` keeps its values inside one part.
        if let Some((kind, values)) = part.split_once(':') {
            if kind == "38" {
                let values: Vec<&str> = values.split(':').collect();
                let found = match values[..] {
                    ["5", n] => number(n).map(indexed),
                    ["2", r, g, b] | ["2", _, r, g, b] => rgb(r, g, b),
                    _ => None,
                };
                *color = found.or(*color);
            }
            continue;
        }
        match if part.is_empty() { Some(0) } else { number(part) } {
            Some(0) => (*color, *bold) = (None, false),
            Some(1) => *bold = true,
            Some(22) => *bold = false,
            Some(n @ 30..=37) => *color = Some(NAMED[n as usize - 30]),
            Some(n @ 90..=97) => *color = Some(NAMED[n as usize - 90 + 8]),
            Some(39) => *color = None,
            Some(n @ (38 | 48 | 58)) => {
                let found = match parts.next() {
                    Some("5") => parts.next().and_then(number).map(indexed),
                    Some("2") => {
                        let mut next = || parts.next().unwrap_or_default();
                        rgb(next(), next(), next())
                    }
                    _ => None,
                };
                if n == 38 {
                    *color = found.or(*color);
                }
            }
            _ => {}
        }
    }
}

fn number(s: &str) -> Option<u8> {
    s.parse().ok()
}

fn rgb(r: &str, g: &str, b: &str) -> Option<Color> {
    Some(Color::Rgb(number(r)?, number(g)?, number(b)?))
}

/// The usual 256 colour table: 16 named, a 6x6x6 cube, then greys.
fn indexed(n: u8) -> Color {
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    match n {
        0..=15 => NAMED[n as usize],
        16..=231 => {
            let n = n - 16;
            Color::Rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        232.. => {
            let v = 8 + (n - 232) * 10;
            Color::Rgb(v, v, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, color: Option<Color>, bold: bool) -> Span {
        Span { text: text.into(), color, bold }
    }

    fn plain(line: &str) -> String {
        parse(line).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn text_without_codes_is_one_span() {
        assert_eq!(parse("a\tbé"), [span("a\tbé", None, false)]);
        assert_eq!(parse(""), []);
    }

    #[test]
    fn colours_and_bold_start_and_end() {
        let line = "a \x1b[1;31mred\x1b[22m thin\x1b[0m b \x1b[92mok\x1b[39m.\x1b[m";
        assert_eq!(
            parse(line),
            [
                span("a ", None, false),
                span("red", Some(Color::Red), true),
                span(" thin", Some(Color::Red), false),
                span(" b ", None, false),
                span("ok", Some(Color::BrightGreen), false),
                span(".", None, false),
            ]
        );
    }

    #[test]
    fn large_colour_tables_are_understood() {
        let color = |codes: &str| parse(&format!("\x1b[{codes}mx"))[0].color;
        assert_eq!(color("38;2;1;2;255"), Some(Color::Rgb(1, 2, 255)));
        assert_eq!(color("38:2::1:2:3"), Some(Color::Rgb(1, 2, 3)));
        assert_eq!(color("38:2:1:2:3"), Some(Color::Rgb(1, 2, 3)));
        assert_eq!(color("38;5;9"), Some(Color::BrightRed));
        assert_eq!(color("38;5;16"), Some(Color::Rgb(0, 0, 0)));
        assert_eq!(color("38;5;231"), Some(Color::Rgb(255, 255, 255)));
        assert_eq!(color("38;5;255"), Some(Color::Rgb(238, 238, 238)));
    }

    #[test]
    fn background_colours_do_not_change_the_text_colour() {
        assert_eq!(parse("\x1b[32;48;5;31;44mx"), [span("x", Some(Color::Green), false)]);
        assert_eq!(parse("\x1b[48;2;31;32;33mx"), [span("x", None, false)]);
    }

    #[test]
    fn other_control_sequences_disappear() {
        assert_eq!(plain("\x1b[2K\x1b[1A\x1b[?25lhi\x1b[10;20Hthere\x07"), "hithere");
        assert_eq!(plain("\x1b]0;title\x07a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\"), "alink");
        assert_eq!(plain("\x1b(Ba\x1b7b\x1b=c\u{9b}31md"), "abcd");
    }

    #[test]
    fn broken_sequences_do_no_harm() {
        for line in ["\x1b", "\x1b[", "\x1b[38;5", "\x1b]never closed", "\x1b[38;2;999;1;1m"] {
            assert_eq!(plain(line), "", "{line:?}");
        }
        assert_eq!(plain("\x1b[3é"), "é");
        assert_eq!(plain("\x1b[38;5;999mx"), "x");
    }

    #[test]
    fn a_carriage_return_starts_the_line_over() {
        assert_eq!(plain("10%\r50%\r100%"), "100%");
        assert_eq!(plain("done\r"), "done");
    }
}

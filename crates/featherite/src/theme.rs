use std::{cell::Cell, sync::Arc};

use eframe::egui::{
    self,
    epaint::text::VariationCoords,
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Frame, Margin, Stroke,
    TextStyle,
};
use featherite_java::syntax::Token;
use serde::{Deserialize, Serialize};

/// A named set of colours. Each one is Featherite's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeName {
    /// Dark grey.
    #[default]
    Graphite,
    /// Close to black.
    Midnight,
    /// White.
    Paper,
}

impl ThemeName {
    pub const ALL: [Self; 3] = [Self::Graphite, Self::Midnight, Self::Paper];

    pub fn label(self) -> &'static str {
        match self {
            Self::Graphite => "Graphite (dark)",
            Self::Midnight => "Midnight (darker)",
            Self::Paper => "Paper (white)",
        }
    }

    fn palette(self) -> &'static Palette {
        match self {
            Self::Graphite => &GRAPHITE,
            Self::Midnight => &MIDNIGHT,
            Self::Paper => &PAPER,
        }
    }
}

struct Palette {
    light: bool,
    /// Behind the panes.
    canvas: Color32,
    editor: Color32,
    panel: Color32,
    raised: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    go: Color32,
    error: Color32,
    breakpoint: Color32,
    stopped: Color32,
    current_line: Color32,
    found: Color32,
    selection: Color32,
    /// In the order of `token`.
    code: [Color32; 9],
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const GRAPHITE: Palette = Palette {
    light: false,
    canvas: rgb(0x191c22),
    editor: rgb(0x1c2027),
    panel: rgb(0x232831),
    raised: rgb(0x323945),
    border: rgb(0x39414e),
    text: rgb(0xdfe3e8),
    muted: rgb(0xa5aebb),
    accent: rgb(0xf0935a),
    go: rgb(0x74c98a),
    error: rgb(0xff9292),
    breakpoint: rgb(0x8e353f),
    stopped: rgb(0x3f3b21),
    current_line: rgb(0x242a33),
    found: rgb(0x55481f),
    selection: rgb(0x235058),
    code: [
        rgb(0x8fb9ea),
        rgb(0x7dcbbb),
        rgb(0xe6d39a),
        rgb(0xc6b4ea),
        rgb(0xc6b4ea),
        rgb(0xaccd8a),
        rgb(0xe2adca),
        rgb(0x8d9ba9),
        rgb(0xbfc582),
    ],
};

const MIDNIGHT: Palette = Palette {
    light: false,
    canvas: rgb(0x090b10),
    editor: rgb(0x10141b),
    panel: rgb(0x171c25),
    raised: rgb(0x262e3b),
    border: rgb(0x2a3240),
    text: rgb(0xdde3ea),
    muted: rgb(0x9aa6b5),
    accent: rgb(0xff9a5c),
    go: rgb(0x6fcf8b),
    error: rgb(0xff8f8f),
    breakpoint: rgb(0x8a2f3b),
    stopped: rgb(0x37331a),
    current_line: rgb(0x171d27),
    found: rgb(0x4d411b),
    selection: rgb(0x1b4a52),
    code: [
        rgb(0x86b6f0),
        rgb(0x6fcbb9),
        rgb(0xe8d28c),
        rgb(0xc3aff0),
        rgb(0xc3aff0),
        rgb(0xa6cd80),
        rgb(0xe5a6c8),
        rgb(0x8391a1),
        rgb(0xc0c674),
    ],
};

const PAPER: Palette = Palette {
    light: true,
    canvas: rgb(0xe6e9e3),
    editor: rgb(0xffffff),
    panel: rgb(0xfbfbf9),
    raised: rgb(0xe9ebe6),
    border: rgb(0xd5d9d2),
    text: rgb(0x1e2624),
    muted: rgb(0x55615d),
    accent: rgb(0xa8430f),
    go: rgb(0x1b7540),
    error: rgb(0xb3261e),
    breakpoint: rgb(0xf2b8bd),
    stopped: rgb(0xfbf2c4),
    current_line: rgb(0xf3f6f2),
    found: rgb(0xfbe08a),
    selection: rgb(0xbfe3dc),
    code: [
        rgb(0x1c4fa8),
        rgb(0x0b6b60),
        rgb(0x7a5300),
        rgb(0x6a3ea6),
        rgb(0x6a3ea6),
        rgb(0x336b1b),
        rgb(0xa02c68),
        rgb(0x5d6773),
        rgb(0x6b6200),
    ],
};

thread_local! {
    /// Only the window's thread draws, and every test has its own window.
    static CURRENT: Cell<ThemeName> = const { Cell::new(ThemeName::Graphite) };
}

fn current() -> &'static Palette {
    CURRENT.get().palette()
}

pub fn canvas() -> Color32 {
    current().canvas
}

pub fn editor() -> Color32 {
    current().editor
}

pub fn panel() -> Color32 {
    current().panel
}

pub fn raised() -> Color32 {
    current().raised
}

pub fn border() -> Color32 {
    current().border
}

pub fn text() -> Color32 {
    current().text
}

pub fn muted() -> Color32 {
    current().muted
}

/// Only for the cursor and the open tab. See DESIGN.md.
pub fn accent() -> Color32 {
    current().accent
}

/// Starting a program.
pub fn go() -> Color32 {
    current().go
}

pub fn error() -> Color32 {
    current().error
}

pub fn breakpoint() -> Color32 {
    current().breakpoint
}

/// The line where a debugged program stopped.
pub fn stopped() -> Color32 {
    current().stopped
}

pub fn current_line() -> Color32 {
    current().current_line
}

pub fn found() -> Color32 {
    current().found
}

pub fn selection() -> Color32 {
    current().selection
}

const STRONG: &str = "strong";

pub fn token(token: Token) -> Color32 {
    let index = match token {
        Token::Keyword => 0,
        Token::Type => 1,
        Token::Method => 2,
        Token::Field => 3,
        Token::Constant => 4,
        Token::String => 5,
        Token::Number => 6,
        Token::Comment => 7,
        Token::Annotation => 8,
    };
    current().code[index]
}

/// A separate surface on the canvas. Panes never touch each other.
pub fn pane(fill: Color32, inner: impl Into<Margin>) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border()))
        .corner_radius(10)
        .outer_margin(3)
        .inner_margin(inner)
}

/// The heavier weight, for names that head a panel.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

fn font(bytes: &'static [u8], weight: f32) -> Arc<FontData> {
    let tweak = FontTweak { coords: VariationCoords::new([(b"wght", weight)]), ..Default::default() };
    Arc::new(FontData::from_static(bytes).tweak(tweak))
}

fn fonts() -> FontDefinitions {
    const INTER: &[u8] = include_bytes!("../assets/fonts/Inter.ttf");
    const MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("next".into(), font(INTER, 420.0));
    fonts.font_data.insert("next-strong".into(), font(INTER, 650.0));
    fonts.font_data.insert("mono".into(), font(MONO, 420.0));
    // The bundled fonts stay behind ours for characters ours don't have.
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let mut strong = vec!["next-strong".to_owned()];
    strong.extend(fallback);
    fonts.families.insert(FontFamily::Name(STRONG.into()), strong);
    for (family, name) in [(FontFamily::Proportional, "next"), (FontFamily::Monospace, "mono")] {
        fonts.families.entry(family).or_default().insert(0, name.to_owned());
    }
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    set(ctx, CURRENT.get());
}

pub fn set(ctx: &egui::Context, name: ThemeName) {
    CURRENT.set(name);
    let light = current().light;
    ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.all_styles_mut(|style| {
        style.visuals = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
        for (kind, size) in [
            (TextStyle::Small, 12.5),
            (TextStyle::Body, 14.0),
            (TextStyle::Button, 14.0),
            (TextStyle::Monospace, 13.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&kind) {
                font.size = size;
            }
        }
        style.text_styles.insert(TextStyle::Heading, strong(18.0));
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        let v = &mut style.visuals;
        v.override_text_color = Some(text());
        v.weak_text_color = Some(muted());
        v.panel_fill = panel();
        v.window_fill = panel();
        v.window_stroke = Stroke::new(1.0, border());
        v.extreme_bg_color = editor();
        v.selection.bg_fill = selection();
        v.selection.stroke = Stroke::new(1.0, text());
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
        v.widgets.inactive.weak_bg_fill = raised();
        v.widgets.inactive.bg_fill = raised();
        v.widgets.hovered.weak_bg_fill = border();
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.active.weak_bg_fill = selection();
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.corner_radius = CornerRadius::same(7);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let part = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    const TOKENS: [Token; 9] = [
        Token::Keyword,
        Token::Type,
        Token::Method,
        Token::Field,
        Token::Constant,
        Token::String,
        Token::Number,
        Token::Comment,
        Token::Annotation,
    ];

    #[test]
    fn all_text_is_readable_in_every_theme() {
        for name in ThemeName::ALL {
            CURRENT.set(name);
            let check = |what: &str, text, surface| {
                let ratio = contrast(text, surface);
                assert!(ratio >= 4.5, "{name:?}: {what} {text:?} on {surface:?} is {ratio:.2}");
            };
            for surface in [canvas(), editor(), panel(), raised(), current_line()] {
                for (what, color) in
                    [("text", text()), ("muted", muted()), ("error", error())]
                {
                    check(what, color, surface);
                }
            }
            for surface in [editor(), panel()] {
                check("accent", accent(), surface);
                check("go", go(), surface);
            }
            for t in TOKENS {
                check(&format!("{t:?}"), token(t), editor());
                check(&format!("{t:?}"), token(t), current_line());
            }
            for surface in [selection(), found(), stopped(), breakpoint()] {
                check("text", text(), surface);
            }
        }
    }

    #[test]
    fn code_never_uses_the_accent() {
        for name in ThemeName::ALL {
            CURRENT.set(name);
            assert!(TOKENS.iter().all(|t| token(*t) != accent()));
        }
    }
}

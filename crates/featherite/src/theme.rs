use std::{cell::Cell, sync::Arc};

use eframe::egui::{
    self,
    epaint::text::VariationCoords,
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Stroke,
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
    editor: rgb(0x1b1c20),
    panel: rgb(0x27292e),
    raised: rgb(0x35383f),
    border: rgb(0x3b3e46),
    text: rgb(0xd8dade),
    muted: rgb(0xa0a5ae),
    accent: rgb(0xe58a57),
    go: rgb(0x6fc27f),
    error: rgb(0xff8f8f),
    breakpoint: rgb(0x8e353f),
    stopped: rgb(0x3d3a22),
    current_line: rgb(0x23252a),
    found: rgb(0x524622),
    selection: rgb(0x2b4a72),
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
    editor: rgb(0x08090c),
    panel: rgb(0x101216),
    raised: rgb(0x20242b),
    border: rgb(0x262a32),
    text: rgb(0xd3d7de),
    muted: rgb(0x959ca8),
    accent: rgb(0xef9461),
    go: rgb(0x63c27a),
    error: rgb(0xff8b8b),
    breakpoint: rgb(0x86303a),
    stopped: rgb(0x332f16),
    current_line: rgb(0x11141a),
    found: rgb(0x473c18),
    selection: rgb(0x1f3f69),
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
    editor: rgb(0xffffff),
    panel: rgb(0xf3f4f6),
    raised: rgb(0xe2e5ea),
    border: rgb(0xd0d4db),
    text: rgb(0x1f242b),
    muted: rgb(0x57606c),
    accent: rgb(0xb4480f),
    go: rgb(0x1d7a3a),
    error: rgb(0xb3261e),
    breakpoint: rgb(0xf2b8bd),
    stopped: rgb(0xfbf2c4),
    current_line: rgb(0xf4f6f9),
    found: rgb(0xfbe08a),
    selection: rgb(0xc6dcf8),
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
            (TextStyle::Small, 12.0),
            (TextStyle::Body, 13.0),
            (TextStyle::Button, 13.0),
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
            w.corner_radius = CornerRadius::same(5);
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
            for surface in [editor(), panel(), raised(), current_line()] {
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

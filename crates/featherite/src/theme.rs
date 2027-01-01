use std::{cell::Cell, sync::Arc};

use eframe::egui::{
    self,
    epaint::text::VariationCoords,
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Frame, Margin, Stroke,
    TextStyle,
};
use featherite_java::syntax::Token;
use serde::{Deserialize, Serialize};

use crate::icons::FAMILY;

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
    canvas: rgb(0x2a2c31),
    editor: rgb(0x1e1f23),
    panel: rgb(0x2a2c31),
    raised: rgb(0x3b3e45),
    border: rgb(0x3a3c42),
    text: rgb(0xd5d7dc),
    muted: rgb(0xabafb8),
    accent: rgb(0x7f9cf5),
    go: rgb(0x62b575),
    error: rgb(0xf28b8b),
    breakpoint: rgb(0x7d3038),
    stopped: rgb(0x3a3820),
    current_line: rgb(0x25272c),
    found: rgb(0x514620),
    selection: rgb(0x2f4269),
    code: [
        rgb(0xd39bb0),
        rgb(0xd5d7dc),
        rgb(0x8fb0e6),
        rgb(0xbda9dd),
        rgb(0xbda9dd),
        rgb(0x97bb88),
        rgb(0x86bcc9),
        rgb(0x8b919c),
        rgb(0xb9b57c),
    ],
};

const MIDNIGHT: Palette = Palette {
    light: false,
    canvas: rgb(0x17181c),
    editor: rgb(0x0f1013),
    panel: rgb(0x17181c),
    raised: rgb(0x2b2e35),
    border: rgb(0x282a30),
    text: rgb(0xd3d5da),
    muted: rgb(0x9fa3ad),
    accent: rgb(0x86a2fa),
    go: rgb(0x5fb673),
    error: rgb(0xf08787),
    breakpoint: rgb(0x74292f),
    stopped: rgb(0x302e19),
    current_line: rgb(0x16171b),
    found: rgb(0x463c1a),
    selection: rgb(0x26385c),
    code: [
        rgb(0xd396ad),
        rgb(0xd3d5da),
        rgb(0x8bacea),
        rgb(0xb9a4dc),
        rgb(0xb9a4dc),
        rgb(0x93b983),
        rgb(0x82bac8),
        rgb(0x858a95),
        rgb(0xb7b378),
    ],
};

const PAPER: Palette = Palette {
    light: true,
    canvas: rgb(0xf6f7f9),
    editor: rgb(0xffffff),
    panel: rgb(0xf6f7f9),
    raised: rgb(0xdcdfe5),
    border: rgb(0xdadde3),
    text: rgb(0x23262b),
    muted: rgb(0x595f69),
    accent: rgb(0x3558c9),
    go: rgb(0x1f7a3d),
    error: rgb(0xb4292e),
    breakpoint: rgb(0xf3c0c3),
    stopped: rgb(0xfbf3cd),
    current_line: rgb(0xf5f7fa),
    found: rgb(0xfae293),
    selection: rgb(0xcbdafb),
    code: [
        rgb(0x94305a),
        rgb(0x23262b),
        rgb(0x285aa8),
        rgb(0x6a45a0),
        rgb(0x6a45a0),
        rgb(0x3a6c2a),
        rgb(0x1d6a7a),
        rgb(0x626974),
        rgb(0x6a6412),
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

/// Under the pointer. Half way to `raised`, so it never looks selected.
pub fn hover() -> Color32 {
    panel().lerp_to_gamma(raised(), 0.5)
}

/// Every panel is flat. Lines separate them, not boxes.
pub fn pane(fill: Color32, inner: impl Into<Margin>) -> Frame {
    Frame::new().fill(fill).inner_margin(inner)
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
    const ICONS: &[u8] = include_bytes!("../assets/fonts/Phosphor.ttf");
    const MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("next".into(), font(INTER, 400.0));
    fonts.font_data.insert("next-strong".into(), font(INTER, 600.0));
    fonts.font_data.insert("mono".into(), font(MONO, 400.0));
    fonts.font_data.insert(FAMILY.into(), Arc::new(FontData::from_static(ICONS)));
    fonts.families.insert(FontFamily::Name(FAMILY.into()), vec![FAMILY.to_owned()]);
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
        style.text_styles.insert(TextStyle::Heading, strong(16.0));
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
        v.widgets.hovered.weak_bg_fill = hover();
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.active.weak_bg_fill = selection();
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.corner_radius = CornerRadius::same(4);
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

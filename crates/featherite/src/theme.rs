use std::{cell::Cell, sync::Arc};

use eframe::egui::{
    self,
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Stroke,
    TextStyle,
};
use featherite_java::syntax::Token;
use serde::{Deserialize, Serialize};

use crate::icons::{FAMILY, FILLED_FAMILY};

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
    code: [Color32; 11],
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const GRAPHITE: Palette = Palette {
    light: false,
    canvas: rgb(0x29292c),
    editor: rgb(0x1c1c1e),
    panel: rgb(0x29292c),
    raised: rgb(0x3d3d42),
    border: rgb(0x3b3b3f),
    text: rgb(0xdcdcde),
    muted: rgb(0xaaaaaf),
    accent: rgb(0x4f90f8),
    go: rgb(0x55b86a),
    error: rgb(0xf39090),
    breakpoint: rgb(0x7d2b30),
    stopped: rgb(0x3b371c),
    current_line: rgb(0x252528),
    found: rgb(0x57471a),
    selection: rgb(0x264a80),
    code: [
        rgb(0xbe8059),
        rgb(0xb3b5b8),
        rgb(0x5f93c7),
        rgb(0xa87eb2),
        rgb(0xa87eb2),
        rgb(0x6c9865),
        rgb(0x4c99a0),
        rgb(0x8b8d8f),
        rgb(0x9c9050),
        rgb(0x68997f),
        rgb(0x82b598),
    ],
};

const MIDNIGHT: Palette = Palette {
    light: false,
    canvas: rgb(0x151516),
    editor: rgb(0x0c0c0d),
    panel: rgb(0x151516),
    raised: rgb(0x2c2c2f),
    border: rgb(0x29292b),
    text: rgb(0xd8d8da),
    muted: rgb(0x9c9ca1),
    accent: rgb(0x4a8df8),
    go: rgb(0x52b567),
    error: rgb(0xf06a6a),
    breakpoint: rgb(0x742529),
    stopped: rgb(0x2f2b16),
    current_line: rgb(0x141415),
    found: rgb(0x4b3c13),
    selection: rgb(0x1f4073),
    code: [
        rgb(0xb27550),
        rgb(0xa8aaae),
        rgb(0x588bbf),
        rgb(0x9d74a8),
        rgb(0x9d74a8),
        rgb(0x658f5f),
        rgb(0x458e95),
        rgb(0x7f8188),
        rgb(0x93884b),
        rgb(0x619178),
        rgb(0x78a98d),
    ],
};

const PAPER: Palette = Palette {
    light: true,
    canvas: rgb(0xf5f5f6),
    editor: rgb(0xffffff),
    panel: rgb(0xf5f5f6),
    raised: rgb(0xdddde0),
    border: rgb(0xd8d8db),
    text: rgb(0x1b1b1d),
    muted: rgb(0x58585d),
    accent: rgb(0x1f63d6),
    go: rgb(0x1b7a37),
    error: rgb(0xb3261e),
    breakpoint: rgb(0xf5bfc1),
    stopped: rgb(0xfbf2c8),
    current_line: rgb(0xf4f5f8),
    found: rgb(0xfbe08c),
    selection: rgb(0xbcd5fb),
    code: [
        rgb(0xa8470f),
        rgb(0x1b1b1d),
        rgb(0x0f5fae),
        rgb(0x8a2c93),
        rgb(0x8a2c93),
        rgb(0x2b6e26),
        rgb(0x0d6d78),
        rgb(0x64646a),
        rgb(0x6e6200),
        rgb(0x3b7150),
        rgb(0x1f5a38),
    ],
};

thread_local! {
    /// Only the window's thread draws, and every test has its own window.
    static CURRENT: Cell<ThemeName> = const { Cell::new(ThemeName::Graphite) };
    static ACCENT: Cell<Option<Strong>> = const { Cell::new(None) };
    static LIGATURES: Cell<bool> = const { Cell::new(false) };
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

/// Behind a message that has to be noticed.
pub fn notice() -> Color32 {
    let (a, b) = (current().raised, icon(Strong::Yellow));
    let share = if current().light { 0.24 } else { 0.2 };
    let mix = |a: u8, b: u8| (f32::from(a) * (1.0 - share) + f32::from(b) * share) as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Only for the cursor and the open tab. See DESIGN.md.
pub fn accent() -> Color32 {
    ACCENT.get().map_or(current().accent, icon)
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
        Token::Doc => 9,
        Token::DocTag => 10,
    };
    current().code[index]
}

/// Code that does nothing. Readable, but it stays in the background.
pub fn faded() -> Color32 {
    muted().lerp_to_gamma(editor(), 0.38)
}

/// Under the pointer. Half way to `raised`, so it never looks selected.
pub fn hover() -> Color32 {
    panel().lerp_to_gamma(raised(), 0.5)
}

/// The colour behind something that can be clicked. It comes and goes softly.
pub fn fade(ui: &egui::Ui, response: &egui::Response) -> Color32 {
    let time = ui.style().animation_time * 1.2;
    let on = ui.is_enabled() && (response.hovered() || response.has_focus());
    hover().gamma_multiply(ui.ctx().animate_bool_with_time(response.id.with("fade"), on, time))
}

/// The frame of a window that asks something.
pub fn dialog(ui: &egui::Ui) -> Frame {
    Frame::popup(ui.style()).inner_margin(20).corner_radius(10)
}

/// The button that most people want. Only one in a window.
pub fn primary(ui: &mut egui::Ui, on: bool, text: &str) -> egui::Response {
    let (text, fill) = match on {
        true => (egui::RichText::new(text).color(Color32::WHITE), rgb(0x1f6ae6)),
        false => (egui::RichText::new(text), raised()),
    };
    ui.add_enabled(on, egui::Button::new(text).fill(fill))
}

/// Every panel is flat. Lines separate them, not boxes.
pub fn pane(fill: Color32, inner: impl Into<Margin>) -> Frame {
    Frame::new().fill(fill).inner_margin(inner)
}

/// Strong colours for icons. They need a darker shade on white.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Strong {
    Blue,
    Green,
    Orange,
    Yellow,
    Teal,
    Violet,
}

pub fn icon(color: Strong) -> Color32 {
    let (dark, light) = match color {
        Strong::Blue => (0x3d8bff, 0x1a5fd0),
        Strong::Green => (0x35c04f, 0x18803a),
        Strong::Orange => (0xff7a1f, 0xc74a00),
        Strong::Yellow => (0xf0b41c, 0x8f6400),
        Strong::Teal => (0x22b8c4, 0x0a7480),
        Strong::Violet => (0xb277f5, 0x7a35c4),
    };
    rgb(if current().light { light } else { dark })
}

/// The heavier weight, for names that head a panel.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

/// Renames the feature for ligatures in the font, so nothing looks for it.
/// egui has no setting for this.
fn without_ligatures(font: &[u8]) -> Vec<u8> {
    let mut font = font.to_vec();
    let number = |at: usize, size: usize| -> Option<usize> {
        let bytes = font.get(at..at + size)?;
        Some(bytes.iter().fold(0, |n, b| n << 8 | usize::from(*b)))
    };
    let find = || -> Option<usize> {
        let mut tables = (0..number(4, 2)?).map(|i| 12 + 16 * i);
        let table = number(tables.find(|t| font.get(*t..t + 4) == Some(b"GSUB"))? + 8, 4)?;
        let features = table + number(table + 6, 2)?;
        let mut tags = (0..number(features, 2)?).map(|i| features + 2 + 6 * i);
        tags.find(|t| font.get(*t..t + 4) == Some(b"calt"))
    };
    if let Some(at) = find() {
        // Unknown to everybody, and the list stays in order.
        font[at..at + 4].copy_from_slice(b"calu");
    }
    font
}

fn fonts() -> FontDefinitions {
    // Inter 3.19 and JetBrains Mono 2.304, as single weights. Later versions
    // of Inter have other letter shapes.
    const INTER: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.otf");
    const INTER_STRONG: &[u8] = include_bytes!("../assets/fonts/Inter-Medium.otf");
    const MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
    // For Arabic letters, which neither of them has.
    const ARABIC: &[u8] = include_bytes!("../assets/fonts/NotoSansArabic-Regular.ttf");
    const ICONS: &[u8] = include_bytes!("../assets/fonts/Phosphor.ttf");
    const FILLED: &[u8] = include_bytes!("../assets/fonts/Phosphor-Fill.ttf");
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in
        [("inter", INTER), ("inter-strong", INTER_STRONG), ("mono", MONO), ("arabic", ARABIC), (FAMILY, ICONS), (FILLED_FAMILY, FILLED)]
    {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    if !LIGATURES.get() {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_owned(without_ligatures(MONO))));
    }
    for family in [FAMILY, FILLED_FAMILY] {
        fonts.families.insert(FontFamily::Name(family.into()), vec![family.to_owned()]);
    }
    // The bundled fonts stay behind ours for characters ours don't have.
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let mut strong = vec!["inter-strong".to_owned()];
    strong.extend(fallback);
    strong.insert(1, "arabic".to_owned());
    fonts.families.insert(FontFamily::Name(STRONG.into()), strong);
    for (family, name) in [(FontFamily::Proportional, "inter"), (FontFamily::Monospace, "mono")] {
        let names = fonts.families.entry(family).or_default();
        names.splice(0..0, [name.to_owned(), "arabic".to_owned()]);
    }
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    set(ctx, CURRENT.get());
}

pub fn set_accent(accent: Option<Strong>) {
    ACCENT.set(accent);
}

pub fn set_animations(ctx: &egui::Context, on: bool) {
    let usual = egui::Style::default();
    ctx.all_styles_mut(|style| {
        style.animation_time = if on { usual.animation_time } else { 0.0 };
        style.scroll_animation = if on { usual.scroll_animation } else { egui::style::ScrollAnimation::none() };
    });
}

/// Whether code shows signs such as `!=` as one.
pub fn set_ligatures(ctx: &egui::Context, on: bool) {
    if LIGATURES.replace(on) != on {
        ctx.set_fonts(fonts());
    }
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
        style.text_styles.insert(TextStyle::Heading, strong(17.0));
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 5.0);
        style.spacing.menu_margin = Margin::same(6);
        let v = &mut style.visuals;
        v.menu_corner_radius = CornerRadius::same(8);
        v.override_text_color = Some(text());
        v.text_cursor.blink = !cfg!(test);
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
            w.corner_radius = CornerRadius::same(5);
        }
    });
}

#[cfg(test)]
fn luminance(c: Color32) -> f32 {
    let part = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
}

/// Contrast of two colours as WCAG defines it.
#[cfg(test)]
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKENS: [Token; 11] = [
        Token::Keyword,
        Token::Type,
        Token::Method,
        Token::Field,
        Token::Constant,
        Token::String,
        Token::Number,
        Token::Comment,
        Token::Annotation,
        Token::Doc,
        Token::DocTag,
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

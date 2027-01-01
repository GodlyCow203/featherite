use std::sync::Arc;

use eframe::egui::{
    self,
    epaint::text::VariationCoords,
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Stroke,
    TextStyle,
};
use featherite_java::syntax::Token;

pub const EDITOR: Color32 = Color32::from_rgb(0x1b, 0x1c, 0x20);
pub const PANEL: Color32 = Color32::from_rgb(0x27, 0x29, 0x2e);
pub const RAISED: Color32 = Color32::from_rgb(0x35, 0x38, 0x3f);
pub const BORDER: Color32 = Color32::from_rgb(0x3b, 0x3e, 0x46);
pub const TEXT: Color32 = Color32::from_rgb(0xd8, 0xda, 0xde);
pub const MUTED: Color32 = Color32::from_rgb(0xa0, 0xa5, 0xae);
/// Only for the cursor, the open tab and the main action. See DESIGN.md.
pub const ACCENT: Color32 = Color32::from_rgb(0xe5, 0x8a, 0x57);
/// Starting a program.
pub const GO: Color32 = Color32::from_rgb(0x6f, 0xc2, 0x7f);
pub const ERROR: Color32 = Color32::from_rgb(0xff, 0x8f, 0x8f);
pub const BREAKPOINT: Color32 = Color32::from_rgb(0x8e, 0x35, 0x3f);
/// The line where a debugged program stopped.
pub const STOPPED: Color32 = Color32::from_rgb(0x3d, 0x3a, 0x22);
pub const CURRENT_LINE: Color32 = Color32::from_rgb(0x23, 0x25, 0x2a);
pub const MATCH: Color32 = Color32::from_rgb(0x52, 0x46, 0x22);
pub const SELECTION: Color32 = Color32::from_rgb(0x2b, 0x4a, 0x72);

const STRONG: &str = "strong";

pub fn token(token: Token) -> Color32 {
    let (r, g, b) = match token {
        Token::Keyword => (0x8f, 0xb9, 0xea),
        Token::Type => (0x7d, 0xcb, 0xbb),
        Token::Method => (0xe6, 0xd3, 0x9a),
        Token::Field | Token::Constant => (0xc6, 0xb4, 0xea),
        Token::String => (0xac, 0xcd, 0x8a),
        Token::Number => (0xe2, 0xad, 0xca),
        Token::Comment => (0x8d, 0x9b, 0xa9),
        Token::Annotation => (0xbf, 0xc5, 0x82),
    };
    Color32::from_rgb(r, g, b)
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
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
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
        v.override_text_color = Some(TEXT);
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.extreme_bg_color = EDITOR;
        v.selection.bg_fill = SELECTION;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.hovered.weak_bg_fill = BORDER;
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.active.weak_bg_fill = SELECTION;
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

    #[test]
    fn all_text_is_readable() {
        for surface in [EDITOR, PANEL, RAISED, CURRENT_LINE] {
            for text in [TEXT, MUTED, ACCENT, ERROR, GO] {
                let ratio = contrast(text, surface);
                assert!(ratio >= 4.5, "{text:?} on {surface:?} is {ratio:.2}");
            }
        }
        use Token::*;
        for t in [Keyword, Type, Method, Field, Constant, String, Number, Comment, Annotation] {
            for surface in [EDITOR, CURRENT_LINE] {
                let ratio = contrast(token(t), surface);
                assert!(ratio >= 4.5, "{t:?} on {surface:?} is {ratio:.2}");
            }
        }
        for surface in [SELECTION, MATCH, STOPPED, BREAKPOINT] {
            assert!(contrast(TEXT, surface) >= 4.5);
        }
    }

    #[test]
    fn code_never_uses_the_accent() {
        use Token::*;
        for t in [Keyword, Type, Method, Field, Constant, String, Number, Comment, Annotation] {
            assert_ne!(token(t), ACCENT);
        }
    }
}

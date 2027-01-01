use eframe::egui::{self, Color32, CornerRadius, Stroke};
use featherite_java::syntax::Token;

pub const EDITOR: Color32 = Color32::from_rgb(0x15, 0x19, 0x1d);
pub const PANEL: Color32 = Color32::from_rgb(0x1b, 0x20, 0x25);
pub const RAISED: Color32 = Color32::from_rgb(0x27, 0x2e, 0x35);
pub const BORDER: Color32 = Color32::from_rgb(0x2c, 0x34, 0x3b);
pub const TEXT: Color32 = Color32::from_rgb(0xd6, 0xdc, 0xe0);
pub const MUTED: Color32 = Color32::from_rgb(0x8c, 0x98, 0xa1);
pub const ACCENT: Color32 = Color32::from_rgb(0xe3, 0x8b, 0x5c);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x71, 0x78);
pub const CURRENT_LINE: Color32 = Color32::from_rgb(0x1c, 0x22, 0x27);
pub const MATCH: Color32 = Color32::from_rgb(0x4d, 0x40, 0x25);
pub const SELECTION: Color32 = Color32::from_rgb(0x36, 0x47, 0x54);

pub fn token(token: Token) -> Color32 {
    let (r, g, b) = match token {
        Token::Keyword => (0xe3, 0x8b, 0x5c),
        Token::Type => (0x7f, 0xc8, 0xc2),
        Token::Method => (0xe6, 0xcb, 0x8a),
        Token::Field | Token::Constant => (0xb9, 0xa7, 0xe0),
        Token::String => (0xa3, 0xc4, 0x85),
        Token::Number => (0x86, 0xb4, 0xe0),
        Token::Comment => (0x7d, 0x8a, 0x93),
        Token::Annotation => (0xd4, 0xb0, 0x62),
    };
    Color32::from_rgb(r, g, b)
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        let v = &mut style.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = PANEL;
        v.window_fill = RAISED;
        v.extreme_bg_color = EDITOR;
        v.selection.bg_fill = SELECTION;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.hovered.weak_bg_fill = BORDER;
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.corner_radius = CornerRadius::same(4);
        }
    });
}

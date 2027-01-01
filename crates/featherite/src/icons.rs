//! Icons from the Phosphor set, so all of them share one weight and grid.

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Painter, Pos2, Response, Sense, Ui, Vec2,
};
use featherite_java::syntax::Token;

use crate::theme;

/// Name of the icon font in the font definitions.
pub const FAMILY: &str = "icons";
const SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Menu,
    Folder,
    SourceFolder,
    Java,
    Build,
    Config,
    File,
    Files,
    Branch,
    Search,
    Run,
    Debug,
    Stop,
    Console,
    Problems,
    Assistant,
    Settings,
    Library,
    Hide,
    Close,
    Down,
    Right,
    Reload,
    Copy,
    Feather,
    Warning,
    Spelling,
    Check,
}

impl Icon {
    pub fn for_file(name: &str) -> Self {
        let extension = name.rsplit('.').next().unwrap_or_default();
        match extension {
            "java" => Self::Java,
            "gradle" | "kts" => Self::Build,
            "yml" | "yaml" | "json" | "toml" | "properties" | "xml" => Self::Config,
            _ => Self::File,
        }
    }

    fn glyph(self) -> char {
        match self {
            Self::Menu => '\u{e2f0}',
            Self::Folder | Self::SourceFolder => '\u{e24a}',
            Self::Java => '\u{e1c2}',
            Self::Build => '\u{e80e}',
            Self::Config => '\u{e434}',
            Self::File => '\u{e23a}',
            Self::Files => '\u{e25a}',
            Self::Branch => '\u{e278}',
            Self::Search => '\u{e30c}',
            Self::Run => '\u{e3d0}',
            Self::Debug => '\u{e5f4}',
            Self::Stop => '\u{e46c}',
            Self::Console => '\u{eae8}',
            Self::Problems => '\u{e4e2}',
            Self::Assistant => '\u{e16e}',
            Self::Settings => '\u{e272}',
            Self::Library => '\u{e758}',
            Self::Hide => '\u{e32a}',
            Self::Close => '\u{e4f6}',
            Self::Down => '\u{e136}',
            Self::Right => '\u{e13a}',
            Self::Reload => '\u{e036}',
            Self::Copy => '\u{e1ca}',
            Self::Warning => '\u{e4e0}',
            Self::Spelling => '\u{e6ee}',
            Self::Check => '\u{e184}',
            Self::Feather => '\u{e9c0}',
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Java => theme::token(Token::Keyword),
            Self::SourceFolder => theme::token(Token::Method),
            Self::Build => theme::token(Token::String),
            Self::Config => theme::token(Token::Annotation),
            Self::Run | Self::Debug => theme::go(),
            Self::Stop => theme::error(),
            _ => theme::muted(),
        }
    }

    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        let font = FontId::new(size, FontFamily::Name(FAMILY.into()));
        painter.text(center, Align2::CENTER_CENTER, self.glyph(), font, color);
    }
}

/// A square button with only an icon. `name` is its tooltip and its name for
/// screen readers.
pub fn button(ui: &mut Ui, icon: Icon, name: &str, on: bool, color: Color32) -> Response {
    sized(ui, icon, name, on, color, 30.0, 18.0)
}

/// The smaller button for panel headers.
pub fn small(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    sized(ui, icon, name, false, theme::muted(), 24.0, SIZE)
}

fn sized(ui: &mut Ui, icon: Icon, name: &str, on: bool, color: Color32, side: f32, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if enabled && (on || response.hovered() || response.has_focus()) {
        let fill = if on { theme::raised() } else { theme::hover() };
        ui.painter().rect_filled(rect, 5.0, fill);
    }
    let color = if on { theme::text() } else { color };
    icon.paint(ui.painter(), rect.center(), size, color);
    response.on_hover_text(name)
}

/// An icon in front of a piece of text.
pub fn inline(ui: &mut Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(SIZE), Sense::hover());
    icon.paint(ui.painter(), rect.center(), SIZE, icon.color());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_an_icon_for_their_kind() {
        assert_eq!(Icon::for_file("Main.java"), Icon::Java);
        assert_eq!(Icon::for_file("build.gradle.kts"), Icon::Build);
        assert_eq!(Icon::for_file("plugin.yml"), Icon::Config);
        assert_eq!(Icon::for_file("LICENSE"), Icon::File);
    }
}

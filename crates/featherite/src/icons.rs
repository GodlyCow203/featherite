//! Icons from the Phosphor set, so all of them share one weight and grid.

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Painter, Pos2, Response, Sense, Ui, Vec2,
};
use featherite_java::{
    classfile::{ANNOTATION, ENUM, INTERFACE},
    source::SourceFile,
    types::Type,
};

use crate::theme::{self, Strong};

/// Name of the icon font in the font definitions.
pub const FAMILY: &str = "icons";
/// The same icons as solid shapes, for folders.
pub const FILLED_FAMILY: &str = "icons-filled";
const SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Menu,
    Folder,
    SourceFolder,
    ResourceFolder,
    TestFolder,
    Package,
    Java,
    Build,
    Config,
    Yaml,
    Json,
    Markdown,
    Picture,
    Archive,
    File,
    Files,
    Branch,
    Search,
    Run,
    Debug,
    Stop,
    Console,
    Terminal,
    Usages,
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
    Trash,
    Palette,
    Plugin,
    Plus,
    NewWindow,
    Window,
    Box,
    Leaf,
    Globe,
    Robot,
    Cube,
    OpenFolder,
    Keyboard,
    /// What a Java file declares. Known once the project is loaded.
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
    Warning,
    Spelling,
    Check,
    Send,
    Thought,
    History,
    Insert,
    Database,
    Flask,
    List,
    Gauge,
    Seal,
    Stack,
    Pen,
}

impl Icon {
    pub fn for_file(name: &str) -> Self {
        let extension = name.rsplit('.').next().unwrap_or_default();
        match extension {
            "java" => Self::Java,
            "gradle" | "kts" => Self::Build,
            "yml" | "yaml" => Self::Yaml,
            "json" => Self::Json,
            "md" => Self::Markdown,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" => Self::Picture,
            "jar" | "zip" | "gz" => Self::Archive,
            "class" => Self::Java,
            "dat" | "dat_old" | "nbt" | "snbt" | "schem" | "schematic" | "litematic" | "mca" | "mcfunction" => Self::Cube,
            "ini" | "cfg" | "conf" | "mcmeta" | "json5" => Self::Config,
            "sh" | "bat" | "ps1" | "cmd" => Self::Terminal,
            "html" | "css" => Self::Globe,
            "toml" | "properties" | "xml" => Self::Config,
            _ => Self::File,
        }
    }

    /// Folders are coloured by what belongs into them. `inside` is the path
    /// within the project.
    pub fn for_folder(inside: &str) -> Self {
        let parts: Vec<&str> = inside.split('/').collect();
        let Some(src) = parts.iter().position(|p| *p == "src") else { return Self::Folder };
        let set = parts.get(src + 1).copied();
        let kind = parts.get(src + 2).copied();
        let roots = ["java", "kotlin", "groovy"];
        match (set, kind) {
            (_, Some("resources")) => Self::ResourceFolder,
            (_, Some(kind)) if roots.contains(&kind) && parts.len() > src + 3 => Self::Package,
            (Some("test"), _) => Self::TestFolder,
            _ => Self::SourceFolder,
        }
    }

    /// The badge for the main type of a source file.
    pub fn for_source(file: &SourceFile) -> Option<Self> {
        let class = file.classes.first()?;
        let parent = class.supers.first();
        Some(match class.flags {
            f if f & ANNOTATION != 0 => Self::Annotation,
            f if f & INTERFACE != 0 => Self::Interface,
            f if f & ENUM != 0 => Self::Enum,
            _ if parent == Some(&Type::class("java/lang/Record")) => Self::Record,
            _ => Self::Class,
        })
    }

    /// Letter and colour of the badges for Java files.
    fn badge(self) -> Option<(char, Color32)> {
        let (letter, color) = match self {
            Self::Class => ('C', Strong::Blue),
            Self::Interface => ('I', Strong::Green),
            Self::Enum => ('E', Strong::Yellow),
            Self::Record => ('R', Strong::Teal),
            Self::Annotation => ('@', Strong::Violet),
            _ => return None,
        };
        Some((letter, theme::icon(color)))
    }

    fn glyph(self) -> char {
        match self {
            Self::Menu => '\u{e2f0}',
            Self::Folder
            | Self::SourceFolder
            | Self::ResourceFolder
            | Self::TestFolder
            | Self::Package => '\u{e24a}',
            Self::Java => '\u{e1c2}',
            Self::Build => '\u{e80e}',
            Self::Config => '\u{e434}',
            Self::Yaml => '\u{e67c}',
            Self::Json => '\u{e860}',
            Self::Markdown => '\u{e508}',
            Self::Picture => '\u{e2ca}',
            Self::Archive => '\u{eb2a}',
            Self::File => '\u{e23a}',
            Self::Files => '\u{e25a}',
            Self::Branch => '\u{e278}',
            Self::Search => '\u{e30c}',
            Self::Run => '\u{e3d0}',
            Self::Debug => '\u{e5f4}',
            Self::Stop => '\u{e46c}',
            Self::Console => '\u{e3d2}',
            Self::Usages => '\u{ebe0}',
            Self::Terminal => '\u{eae8}',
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
            Self::Window => '\u{e5da}',
            Self::Box => '\u{e390}',
            Self::Leaf => '\u{e2da}',
            Self::Globe => '\u{e288}',
            Self::Robot => '\u{e762}',
            Self::Cube => '\u{e1da}',
            Self::NewWindow => '\u{e5de}',
            Self::OpenFolder => '\u{e256}',
            Self::Plus => '\u{e3d4}',
            Self::Plugin => '\u{e596}',
            Self::Palette => '\u{e6c8}',
            Self::Keyboard => '\u{e2d8}',
            Self::Trash => '\u{e4a6}',
            Self::Warning => '\u{e4e0}',
            Self::Spelling => '\u{e6ee}',
            Self::Check => '\u{e184}',
            Self::Send => '\u{e08e}',
            Self::Thought => '\u{e2dc}',
            Self::History => '\u{e1a0}',
            Self::Insert => '\u{e018}',
            Self::Database => '\u{e1de}',
            Self::Flask => '\u{e79e}',
            Self::List => '\u{e2f4}',
            Self::Gauge => '\u{e628}',
            Self::Seal => '\u{e606}',
            Self::Stack => '\u{e466}',
            Self::Pen => '\u{e3b4}',
            Self::Class | Self::Interface | Self::Enum | Self::Record | Self::Annotation => ' ',
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Java => theme::icon(Strong::Orange),
            Self::SourceFolder | Self::Markdown => theme::icon(Strong::Blue),
            Self::ResourceFolder => theme::icon(Strong::Yellow),
            Self::TestFolder => theme::icon(Strong::Green),
            Self::Build => theme::icon(Strong::Green),
            Self::Config | Self::Json => theme::icon(Strong::Yellow),
            Self::Yaml => theme::icon(Strong::Violet),
            Self::Picture | Self::Globe => theme::icon(Strong::Teal),
            Self::Cube => theme::icon(Strong::Green),
            Self::Run | Self::Debug => theme::go(),
            Self::Stop => theme::error(),
            _ => theme::muted(),
        }
    }

    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        if let Some((letter, color)) = self.badge() {
            // A crystal: a hexagon as light as the line icons around it.
            let radius = size * 0.5;
            let corner = |i: u8| {
                let turn = (f32::from(i) * 60.0 - 90.0).to_radians();
                center + egui::vec2(turn.cos(), turn.sin()) * radius
            };
            let outline: Vec<Pos2> = (0..6).map(corner).collect();
            let edge = egui::Stroke::new(size * 0.07, color);
            painter.add(egui::Shape::convex_polygon(outline, color.gamma_multiply(0.16), edge));
            let small = if letter == '@' { 0.5 } else { 0.56 };
            painter.text(center, Align2::CENTER_CENTER, letter, theme::strong(size * small), color);
            return;
        }
        // The cup fills its square more than the other icons do.
        let size = if self == Self::Java { size * 0.88 } else { size };
        let folders = [Self::Folder, Self::SourceFolder, Self::ResourceFolder, Self::TestFolder, Self::Package];
        let family = if folders.contains(&self) { FILLED_FAMILY } else { FAMILY };
        let font = FontId::new(size, FontFamily::Name(family.into()));
        painter.text(center, Align2::CENTER_CENTER, self.glyph(), font, color);
    }
}

/// The icon and colour that a template or plugin asks for.
pub fn named(name: &str) -> (Icon, Color32) {
    let (icon, color) = match name {
        "java" => (Icon::Java, Strong::Orange),
        "package" => (Icon::Box, Strong::Yellow),
        "terminal" => (Icon::Terminal, Strong::Teal),
        "window" => (Icon::Window, Strong::Blue),
        "leaf" => (Icon::Leaf, Strong::Green),
        "globe" => (Icon::Globe, Strong::Teal),
        "robot" => (Icon::Robot, Strong::Violet),
        "cube" => (Icon::Cube, Strong::Green),
        "database" => (Icon::Database, Strong::Blue),
        "test" => (Icon::Flask, Strong::Green),
        "branch" => (Icon::Branch, Strong::Violet),
        "braces" => (Icon::Json, Strong::Yellow),
        "log" => (Icon::List, Strong::Teal),
        "speed" => (Icon::Gauge, Strong::Orange),
        "check" => (Icon::Seal, Strong::Green),
        "container" => (Icon::Stack, Strong::Blue),
        "pen" => (Icon::Pen, Strong::Violet),
        _ => (Icon::File, Strong::Blue),
    };
    (icon, theme::icon(color))
}

/// An icon on a small square in its own colour.
pub fn tile(painter: &Painter, center: Pos2, side: f32, name: &str) {
    let (icon, color) = named(name);
    let area = egui::Rect::from_center_size(center, Vec2::splat(side));
    painter.rect_filled(area, side * 0.22, color.gamma_multiply(0.16));
    icon.paint(painter, center, side * 0.56, color);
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
    let fill = if enabled && on { theme::raised() } else { theme::fade(ui, &response) };
    ui.painter().rect_filled(rect, 5.0, fill);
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
    fn badges_stand_out_in_every_theme() {
        let ctx = egui::Context::default();
        for name in theme::ThemeName::ALL {
            theme::set(&ctx, name);
            for icon in [Icon::Class, Icon::Interface, Icon::Enum, Icon::Record, Icon::Annotation] {
                let (_, color) = icon.badge().unwrap();
                for surface in [theme::panel(), theme::raised(), theme::editor()] {
                    let ratio = theme::contrast(color, surface);
                    assert!(ratio >= 3.0, "{icon:?} in {name:?} is {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn badges_say_what_a_file_declares() {
        use featherite_java::syntax::JavaParser;
        let icon = |src: &str| {
            let tree = JavaParser::default().parse(&ropey::Rope::from_str(src));
            Icon::for_source(&SourceFile::read(&tree, src))
        };
        assert_eq!(icon("public final class A { enum B {} }"), Some(Icon::Class));
        assert_eq!(icon("interface A {}"), Some(Icon::Interface));
        assert_eq!(icon("enum A { B }"), Some(Icon::Enum));
        assert_eq!(icon("record A(int b) {}"), Some(Icon::Record));
        assert_eq!(icon("@interface A {}"), Some(Icon::Annotation));
        assert_eq!(icon("package a;"), None);
    }

    #[test]
    fn folders_show_their_role() {
        for (path, icon) in [
            ("gradle/wrapper", Icon::Folder),
            ("src/main", Icon::SourceFolder),
            ("src/main/java", Icon::SourceFolder),
            ("src/main/java/a/b", Icon::Package),
            ("src/main/resources", Icon::ResourceFolder),
            ("src/main/resources/lang", Icon::ResourceFolder),
            ("src/test/java", Icon::TestFolder),
            ("core/src/main/java", Icon::SourceFolder),
        ] {
            assert_eq!(Icon::for_folder(path), icon, "{path}");
        }
    }

    #[test]
    fn files_get_an_icon_for_their_kind() {
        assert_eq!(Icon::for_file("Main.java"), Icon::Java);
        assert_eq!(Icon::for_file("build.gradle.kts"), Icon::Build);
        assert_eq!(Icon::for_file("plugin.yml"), Icon::Yaml);
        assert_eq!(Icon::for_file("en.json"), Icon::Json);
        assert_eq!(Icon::for_file("LICENSE"), Icon::File);
    }
}

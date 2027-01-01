//! Featherite's own icons, drawn as lines so they stay sharp at any size.

use eframe::egui::{
    self, vec2, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2,
};
use featherite_java::syntax::Token;

use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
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
    Feather,
    Settings,
    Library,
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

    pub fn color(self) -> Color32 {
        match self {
            Self::Java => theme::token(Token::Type),
            Self::SourceFolder => theme::token(Token::Keyword),
            Self::Build => theme::token(Token::String),
            Self::Config => theme::token(Token::Method),
            Self::Run | Self::Debug => theme::go(),
            Self::Stop => theme::error(),
            _ => theme::muted(),
        }
    }

    /// Draws into a square around `center`. Points are on a 16 by 16 grid.
    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        let unit = size / 16.0;
        let at = |x: f32, y: f32| center + vec2(x - 8.0, y - 8.0) * unit;
        let stroke = Stroke::new(1.3 * unit, color);
        let line = |points: &[(f32, f32)]| {
            painter.add(Shape::line(points.iter().map(|p| at(p.0, p.1)).collect(), stroke));
        };
        let closed = |points: &[(f32, f32)]| {
            let points = points.iter().map(|p| at(p.0, p.1)).collect();
            painter.add(Shape::closed_line(points, stroke));
        };
        let filled = |points: &[(f32, f32)], color: Color32| {
            let points = points.iter().map(|p| at(p.0, p.1)).collect();
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        };
        const FOLDER: [(f32, f32); 6] =
            [(1.5, 3.5), (6.0, 3.5), (7.5, 5.5), (14.5, 5.5), (14.5, 13.0), (1.5, 13.0)];
        const SHEET: [(f32, f32); 5] =
            [(3.5, 1.5), (9.5, 1.5), (12.5, 4.5), (12.5, 14.5), (3.5, 14.5)];
        match self {
            Self::Folder => closed(&FOLDER),
            Self::SourceFolder => {
                closed(&FOLDER);
                line(&[(6.5, 7.5), (4.8, 9.3), (6.5, 11.0)]);
                line(&[(9.5, 7.5), (11.2, 9.3), (9.5, 11.0)]);
            }
            Self::Java => {
                // A cut crystal, for the mineral in the name.
                let edge = [(8.0, 1.5), (13.5, 5.0), (13.5, 11.0), (8.0, 14.5), (2.5, 11.0), (2.5, 5.0)];
                filled(&edge, color.gamma_multiply(0.22));
                closed(&edge);
                line(&[(2.5, 5.0), (8.0, 8.0), (13.5, 5.0)]);
                line(&[(8.0, 8.0), (8.0, 14.5)]);
            }
            Self::Build => {
                closed(&[(2.0, 9.0), (8.0, 6.0), (14.0, 9.0), (8.0, 12.0)]);
                line(&[(2.0, 9.0), (2.0, 11.5), (8.0, 14.5), (14.0, 11.5), (14.0, 9.0)]);
                line(&[(8.0, 1.5), (8.0, 5.0)]);
                line(&[(6.0, 3.2), (8.0, 5.0), (10.0, 3.2)]);
            }
            Self::Config => {
                for (y, knob) in [(4.0, 10.5), (8.0, 5.5), (12.0, 9.0)] {
                    line(&[(2.0, y), (14.0, y)]);
                    painter.circle_filled(at(knob, y), 1.9 * unit, color);
                }
            }
            Self::File => {
                closed(&SHEET);
                line(&[(6.0, 7.5), (10.0, 7.5)]);
                line(&[(6.0, 10.5), (10.0, 10.5)]);
            }
            Self::Files => {
                line(&[(3.0, 2.0), (3.0, 12.5), (7.0, 12.5)]);
                line(&[(3.0, 6.0), (7.0, 6.0)]);
                closed(&[(7.0, 4.0), (13.5, 4.0), (13.5, 8.0), (7.0, 8.0)]);
                closed(&[(7.0, 10.5), (13.5, 10.5), (13.5, 14.5), (7.0, 14.5)]);
            }
            Self::Branch => {
                line(&[(4.5, 5.0), (4.5, 11.0)]);
                line(&[(11.5, 5.0), (11.5, 6.5), (4.5, 9.5)]);
                for (x, y) in [(4.5, 3.2), (4.5, 12.8), (11.5, 3.2)] {
                    painter.circle_stroke(at(x, y), 1.8 * unit, stroke);
                }
            }
            Self::Search => {
                painter.circle_stroke(at(7.0, 7.0), 4.6 * unit, stroke);
                line(&[(10.4, 10.4), (14.2, 14.2)]);
            }
            Self::Run => filled(&[(4.0, 2.5), (13.5, 8.0), (4.0, 13.5)], color),
            Self::Debug => {
                painter.circle_stroke(at(8.0, 8.0), 5.8 * unit, stroke);
                painter.circle_filled(at(8.0, 8.0), 2.4 * unit, color);
                for (a, b) in [((8.0, 0.8), (8.0, 3.4)), ((8.0, 12.6), (8.0, 15.2)), ((0.8, 8.0), (3.4, 8.0)), ((12.6, 8.0), (15.2, 8.0))] {
                    line(&[a, b]);
                }
            }
            Self::Stop => filled(&[(3.5, 3.5), (12.5, 3.5), (12.5, 12.5), (3.5, 12.5)], color),
            Self::Console => {
                closed(&[(1.5, 2.5), (14.5, 2.5), (14.5, 13.5), (1.5, 13.5)]);
                line(&[(4.0, 6.0), (6.3, 8.0), (4.0, 10.0)]);
                line(&[(8.0, 10.2), (11.5, 10.2)]);
            }
            Self::Problems => {
                closed(&[(8.0, 2.0), (14.8, 13.8), (1.2, 13.8)]);
                line(&[(8.0, 6.3), (8.0, 10.0)]);
                painter.circle_filled(at(8.0, 12.0), 0.9 * unit, color);
            }
            Self::Library => {
                closed(&[(2.0, 2.5), (5.5, 2.5), (5.5, 13.5), (2.0, 13.5)]);
                closed(&[(5.5, 4.5), (9.0, 4.5), (9.0, 13.5), (5.5, 13.5)]);
                closed(&[(9.6, 4.6), (12.4, 3.8), (14.6, 12.7), (11.8, 13.5)]);
            }
            Self::Settings => {
                painter.circle_stroke(at(8.0, 8.0), 2.3 * unit, stroke);
                painter.circle_stroke(at(8.0, 8.0), 5.0 * unit, stroke);
                for i in 0..8u8 {
                    let turn = f32::from(i) * std::f32::consts::FRAC_PI_4;
                    let out = vec2(turn.cos(), turn.sin()) * unit;
                    painter.line_segment([center + out * 5.0, center + out * 7.3], stroke);
                }
            }
            Self::Feather => {
                line(&[(2.0, 14.0), (13.5, 2.5)]);
                line(&[(4.5, 11.5), (3.8, 7.5), (8.5, 2.8), (13.5, 2.5)]);
                line(&[(4.5, 11.5), (8.5, 12.2), (13.2, 7.5), (13.5, 2.5)]);
                line(&[(7.0, 9.0), (6.6, 5.8)]);
                line(&[(7.0, 9.0), (10.2, 9.4)]);
            }
        }
    }
}

/// A square button with only an icon. `name` is its tooltip and its name for
/// screen readers.
pub fn button(ui: &mut Ui, icon: Icon, name: &str, on: bool, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    if on || response.hovered() || response.has_focus() {
        let fill = if on { theme::selection() } else { theme::raised() };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let color = if on { theme::text() } else { color };
    icon.paint(ui.painter(), rect.center(), 17.0, color);
    response.on_hover_text(name)
}

/// An icon in front of a piece of text.
pub fn inline(ui: &mut Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    icon.paint(ui.painter(), Rect::center(&rect), 15.0, icon.color());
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

//! The icon of Featherite, drawn with shapes. `assets/art/art.py` makes the
//! files for the desktop and the README from the same numbers.

use eframe::egui::{vec2, Color32, IconData, Painter, Pos2, Rect, Shape, Stroke};

const PICTURE: &[u8] = include_bytes!("../../../assets/art/icon.png");
/// The size that the numbers below are made for.
const SIZE: f32 = 256.0;

type Facet = ([(f32, f32); 4], [u8; 3]);

const FEATHER: [Facet; 7] = [
    ([(-3.0, -114.0), (-24.0, -84.0), (-37.0, -44.0), (-3.0, -12.0)], [255, 255, 255]),
    ([(-3.0, -3.0), (-42.0, -40.0), (-47.0, 0.0), (-3.0, 32.0)], [220, 233, 255]),
    ([(-3.0, 41.0), (-47.0, 9.0), (-38.0, 42.0), (-3.0, 64.0)], [185, 210, 255]),
    ([(3.0, -114.0), (20.0, -82.0), (30.0, -52.0), (3.0, -28.0)], [220, 233, 255]),
    ([(3.0, -19.0), (34.0, -46.0), (38.0, -12.0), (3.0, 16.0)], [185, 210, 255]),
    ([(3.0, 25.0), (39.0, -4.0), (33.0, 38.0), (3.0, 64.0)], [148, 185, 251]),
    ([(-4.0, 70.0), (4.0, 70.0), (3.0, 116.0), (-3.0, 116.0)], [255, 255, 255]),
];

/// For the window and the taskbar.
pub fn window_icon() -> IconData {
    eframe::icon_data::from_png_bytes(PICTURE).unwrap_or_default()
}

pub fn paint(painter: &Painter, center: Pos2, size: f32) {
    let scale = size / SIZE;
    let corner = |i: usize| {
        let (sin, cos) = (i as f32 * 60.0 - 90.0).to_radians().sin_cos();
        center + vec2(cos, sin) * 114.0 * scale
    };
    let tile: Vec<Pos2> = (0..6).map(corner).collect();
    let halves = [(Rect::EVERYTHING, Color32::from_rgb(0x2a, 0x63, 0xd4)), {
        let left = Rect::everything_left_of(center.x);
        (left, Color32::from_rgb(0x3f, 0x7d, 0xf0))
    }];
    for (area, color) in halves {
        let half = painter.with_clip_rect(area.intersect(painter.clip_rect()));
        half.add(Shape::convex_polygon(tile.clone(), color, Stroke::NONE));
        // Round corners, like the wide line around the tile in the file.
        let radius = 11.4 * scale;
        for i in 0..6 {
            half.circle_filled(tile[i], radius, color);
            half.line_segment([tile[i], tile[(i + 1) % 6]], Stroke::new(radius * 2.0, color));
        }
    }
    let (sin, cos) = 36f32.to_radians().sin_cos();
    let turned = |(x, y): (f32, f32)| {
        center + (vec2(x * cos - y * sin, x * sin + y * cos) * 0.98 - vec2(2.0, 0.0)) * scale
    };
    for (shape, [r, g, b]) in FEATHER {
        let shape = shape.map(turned).to_vec();
        painter.add(Shape::convex_polygon(shape, Color32::from_rgb(r, g, b), Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_has_an_icon() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert!(icon.rgba.chunks(4).any(|p| p[3] == 255) && icon.rgba[3] == 0);
    }
}

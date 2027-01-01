//! Shows pictures, and says why other files can't be opened.

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use eframe::egui::{
    self, Color32, ColorImage, Key, Rect, RichText, ScrollArea, Sense, Stroke, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, Ui, Vec2,
};

use crate::{
    icons::{self, Icon},
    theme,
};

const MAX_TEXT: u64 = 30 * 1024 * 1024;
/// Graphics cards don't take more than this.
const MAX_SIDE: u32 = 8192;

pub struct Picture {
    image: ColorImage,
    texture: Option<TextureHandle>,
    /// None fits it into the window.
    zoom: Option<f32>,
    bytes: u64,
    written: Option<SystemTime>,
}

fn written_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

pub fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

impl Picture {
    pub fn open(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|e| e.to_string())?;
        // Width and height are at a fixed place. Looking there first keeps a
        // broken file from asking for a lot of memory.
        let number = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let (Some(width), Some(height)) = (number(16), number(20)) else {
            return Err("The picture is damaged.".into());
        };
        if width > MAX_SIDE || height > MAX_SIDE {
            return Err(format!("The picture has {width} × {height} pixels. Up to {MAX_SIDE} on each side can be shown."));
        }
        let icon = eframe::icon_data::from_png_bytes(&data).map_err(|_| "The picture is damaged.".to_owned())?;
        let image = ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        Ok(Self { image, texture: None, zoom: None, bytes: data.len() as u64, written: written_at(path) })
    }

    /// Reads it again if another program saved it. Keeps the size.
    pub fn refresh(&mut self, path: &Path) {
        if written_at(path) != self.written {
            if let Ok(new) = Self::open(path) {
                *self = Self { zoom: self.zoom, ..new };
            }
        }
    }

    pub fn summary(&self) -> String {
        let [width, height] = self.image.resolution();
        format!("{width} × {height} pixels, {}", size(self.bytes))
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let pixels = Vec2::new(self.image.resolution()[0] as f32, self.image.resolution()[1] as f32);
        let room = ui.available_size() - egui::vec2(48.0, 84.0);
        let fitting = (room.x / pixels.x).min(room.y / pixels.y).max(0.02);
        // Small textures look best when every pixel is equally large.
        let fitting = if fitting >= 1.0 { fitting.floor().min(24.0) } else { fitting };
        let mut zoom = self.zoom.unwrap_or(fitting);
        let bar = egui::Frame::new().fill(theme::panel()).inner_margin(egui::Margin::symmetric(12, 4));
        bar.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new(self.summary()).color(theme::muted()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Fit").clicked() {
                        self.zoom = None;
                        zoom = fitting;
                    }
                    if ui.button("100 %").clicked() {
                        zoom = 1.0;
                        self.zoom = Some(zoom);
                    }
                    if icons::small(ui, Icon::Plus, "Larger").clicked() {
                        zoom *= 1.5;
                        self.zoom = Some(zoom);
                    }
                    ui.label(format!("{:.0} %", zoom * 100.0));
                    if icons::small(ui, Icon::Hide, "Smaller").clicked() {
                        zoom /= 1.5;
                        self.zoom = Some(zoom);
                    }
                });
            });
        });
        let wheel = ui.input(|i| i.zoom_delta());
        if wheel != 1.0 && ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
            zoom *= wheel;
            self.zoom = Some(zoom);
        }
        self.zoom = self.zoom.map(|z| z.clamp(0.02, 64.0));
        zoom = zoom.clamp(0.02, 64.0);
        let texture = self.texture.get_or_insert_with(|| {
            let options = TextureOptions {
                magnification: TextureFilter::Nearest,
                minification: TextureFilter::Linear,
                wrap_mode: TextureWrapMode::ClampToEdge,
                mipmap_mode: None,
            };
            ui.ctx().load_texture("picture", self.image.clone(), options)
        });
        ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            let space = ui.available_size().max(pixels * zoom + Vec2::splat(32.0));
            let (area, response) = ui.allocate_exact_size(space, Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Picture"));
            let place = Rect::from_center_size(area.center(), pixels * zoom);
            squares(ui, place);
            let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(texture.id(), place, whole, Color32::WHITE);
            let line = Stroke::new(1.0, theme::border());
            ui.painter().rect_stroke(place, 0.0, line, egui::StrokeKind::Outside);
        });
    }
}

/// The usual pattern behind parts that can be seen through.
fn squares(ui: &Ui, place: Rect) {
    const SIDE: f32 = 10.0;
    let seen = place.intersect(ui.clip_rect());
    if !seen.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(seen);
    painter.rect_filled(seen, 0.0, theme::panel());
    let first = |from: f32, start: f32| ((from - start) / SIDE).floor() as i32;
    for row in first(seen.top(), place.top())..=first(seen.bottom(), place.top()) {
        for column in first(seen.left(), place.left())..=first(seen.right(), place.left()) {
            if (row + column) % 2 == 0 {
                let at = place.min + egui::vec2(column as f32, row as f32) * SIDE;
                painter.rect_filled(Rect::from_min_size(at, Vec2::splat(SIDE)), 0.0, theme::raised());
            }
        }
    }
}

pub enum Answer {
    None,
    Close,
    Bytes(PathBuf),
}

/// A file that can't be shown, and why.
pub struct Refused {
    path: PathBuf,
    reason: String,
}

impl Refused {
    pub fn new(path: &Path, reason: String) -> Self {
        Self { path: path.to_owned(), reason }
    }

    /// Checked before a file is read as text.
    pub fn check(path: &Path) -> Option<Self> {
        let length = fs::metadata(path).ok().filter(fs::Metadata::is_file)?.len();
        let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let reason = match ending.as_str() {
            "jar" | "zip" | "gz" | "bz2" | "zst" | "tar" | "7z" | "rar" | "xz" => "It is an archive with other files inside, not a text.",
            "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => "Only PNG pictures can be shown so far.",
            "ogg" | "mp3" | "wav" | "mp4" | "webm" => "Sounds and videos can't be played here.",
            _ if length > MAX_TEXT => "",
            _ if !starts_like_text(path) => "It is not a text file.",
            _ => return None,
        };
        let reason = match reason {
            "" => format!("It has {}. Files up to {} can be edited.", size(length), size(MAX_TEXT)),
            reason => reason.to_owned(),
        };
        Some(Self::new(path, reason))
    }

    fn title(&self) -> String {
        format!("{} can't be opened", self.path.file_name().unwrap_or_default().to_string_lossy())
    }

    pub fn message(&self) -> String {
        format!("{}. {}", self.title(), self.reason)
    }

    pub fn show(&self, ui: &Ui) -> Answer {
        let mut answer = Answer::None;
        let modal = egui::Modal::new(egui::Id::unique("refused")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.vertical_centered(|ui| {
                let (spot, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                Icon::Warning.paint(ui.painter(), spot.center(), 38.0, theme::icon(theme::Strong::Yellow));
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(self.title()).font(theme::strong(15.0))).wrap());
                ui.add(egui::Label::new(RichText::new(&self.reason).color(theme::muted())).wrap());
                ui.add_space(12.0);
                // Two buttons in the middle need to know their width first.
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 190.0).max(0.0) / 2.0);
                    if theme::primary(ui, true, "OK").clicked() {
                        answer = Answer::Close;
                    }
                    if ui.button("Show the bytes").clicked() {
                        answer = Answer::Bytes(self.path.clone());
                    }
                });
            });
        });
        let done = ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, Key::Escape) | i.consume_key(egui::Modifiers::NONE, Key::Enter)
        });
        if matches!(answer, Answer::None) && (done || modal.backdrop_response.clicked()) {
            return Answer::Close;
        }
        answer
    }
}

/// Text never has a zero byte, and nearly everything else has one early on.
fn starts_like_text(path: &Path) -> bool {
    use std::io::Read;
    let mut start = Vec::new();
    let read = fs::File::open(path).and_then(|f| f.take(8192).read_to_end(&mut start));
    read.is_err() || !start.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_text_is_read_as_text() {
        let folder = std::env::temp_dir().join(format!("featherite-refused-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let refused = |name: &str, content: &[u8]| {
            let path = folder.join(name);
            fs::write(&path, content).unwrap();
            Refused::check(&path).map(|r| r.message())
        };
        assert_eq!(refused("a.txt", "é\n".as_bytes()), None);
        assert_eq!(refused("empty", b""), None);
        assert!(refused("a.jar", b"PK").unwrap().starts_with("a.jar can't be opened. It is an archive"));
        assert!(refused("level.dat", b"\x0a\x00\x00").unwrap().contains("not a text file"));
        assert!(Refused::check(&folder).is_none() && Refused::check(&folder.join("none")).is_none());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn broken_and_huge_pictures_are_refused() {
        let folder = std::env::temp_dir().join(format!("featherite-picture-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.png");
        let real = include_bytes!("../../../assets/art/icon.png");
        fs::write(&path, real).unwrap();
        assert!(Picture::open(&path).unwrap().summary().starts_with("256 × 256 pixels, "));
        fs::write(&path, &real[..200]).unwrap();
        assert!(Picture::open(&path).is_err());
        fs::write(&path, b"\x89PNG").unwrap();
        assert!(Picture::open(&path).is_err());
        let mut huge = real.to_vec();
        huge[16..20].copy_from_slice(&1_000_000u32.to_be_bytes());
        fs::write(&path, huge).unwrap();
        assert!(Picture::open(&path).err().unwrap().contains("1000000 × 256"));
        fs::remove_dir_all(folder).unwrap();
    }
}

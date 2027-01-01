//! The window itself: first the start screen, then a project.

use std::path::{Path, PathBuf};

use eframe::egui::{self, CentralPanel, Frame, Ui};
use featherite_control::log;

use crate::{app::App, libraries::Libraries, start::{self, Start}, theme};

enum Screen {
    Start(Start),
    Project(Box<App>),
}

pub struct Shell {
    screen: Screen,
    scaled: bool,
}

/// How much to enlarge everything on a screen with very small pixels whose
/// system reports no scaling.
fn zoom(screen_height: f32, system_scale: f32) -> f32 {
    if system_scale > 1.0 || screen_height < 1800.0 { 1.0 } else { 1.5 }
}

impl Shell {
    pub fn new(ctx: &egui::Context, root: Option<PathBuf>, files: Vec<PathBuf>) -> Self {
        let screen = match root {
            Some(root) => Screen::Project(Box::new(open(ctx, &root, &files))),
            None => Screen::Start(Start::new(ctx)),
        };
        Self { screen, scaled: false }
    }

    fn scale(&mut self, ctx: &egui::Context) {
        if self.scaled {
            return;
        }
        let (size, native) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().native_pixels_per_point));
        if let (Some(size), Some(native)) = (size, native) {
            self.scaled = true;
            ctx.set_zoom_factor(zoom(size.y * ctx.zoom_factor(), native));
        }
    }
}

fn open(ctx: &egui::Context, root: &Path, files: &[PathBuf]) -> App {
    if let Err(e) = log::init(root) {
        eprintln!("There will be no log: {e}");
    }
    log::write("info", concat!("Featherite ", env!("CARGO_PKG_VERSION"), " started"));
    start::remember(root);
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} - Featherite")));
    let mut app = App::new(root.to_owned(), files, Libraries::find(root));
    app.accept_ai(ctx);
    app.use_git(ctx);
    app
}

impl eframe::App for Shell {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Screen::Project(app) = &mut self.screen {
            app.serve_ai();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.scale(ui.ctx());
        let chosen = match &mut self.screen {
            Screen::Project(app) => {
                app.show(ui);
                None
            }
            Screen::Start(start) => {
                let frame = Frame::new().fill(theme::PANEL);
                CentralPanel::no_frame().frame(frame).show(ui, |ui| start.show(ui)).inner
            }
        };
        if let Some(root) = chosen {
            self.screen = Screen::Project(Box::new(open(ui.ctx(), &root, &[])));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unscaled_high_resolution_screens_are_enlarged() {
        assert_eq!(zoom(2160.0, 1.0), 1.5);
        assert_eq!(zoom(1080.0, 1.0), 1.0);
        assert_eq!(zoom(1440.0, 1.5), 1.0);
    }
}

//! The window itself: first the start screen, then a project.

use std::path::{Path, PathBuf};

use eframe::egui::{self, CentralPanel, Frame, Ui};
use featherite_control::log;

use crate::{
    app::App,
    libraries::Libraries,
    marketplace::Marketplace,
    new_project::{self, NewProject},
    plugins::Store,
    settings::Settings,
    settings_window::SettingsWindow,
    start::{self, Action, Start},
    theme,
};

enum Screen {
    Start(Start),
    Project(Box<App>),
}

pub struct Shell {
    screen: Screen,
    scaled: bool,
    /// Open on the start screen, with what it changes.
    settings: Option<(SettingsWindow, Settings)>,
    plugins: Option<Marketplace>,
    new_project: Option<NewProject>,
    /// Size that the user chose, if they did.
    scale: Option<f32>,
}

/// How much to enlarge everything on a screen with very small pixels whose
/// system reports no scaling.
fn zoom(screen_height: f32, system_scale: f32) -> f32 {
    if system_scale > 1.0 || screen_height < 1800.0 { 1.0 } else { 1.5 }
}

impl Shell {
    pub fn new(ctx: &egui::Context, root: Option<PathBuf>, files: Vec<PathBuf>) -> Self {
        let settings = Settings::load();
        theme::set(ctx, settings.theme);
        let scale = settings.scale;
        let root = root.or_else(|| start::last().filter(|_| settings.reopen_last));
        let screen = match root {
            Some(root) => Screen::Project(Box::new(open(ctx, &root, &files))),
            None => Screen::Start(Start::new(ctx)),
        };
        Self { screen, scaled: false, scale, settings: None, plugins: None, new_project: None }
    }

    fn scale(&mut self, ctx: &egui::Context) {
        if self.scaled {
            return;
        }
        let (size, native) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().native_pixels_per_point));
        if let (Some(size), Some(native)) = (size, native) {
            self.scaled = true;
            let fitting = zoom(size.y * ctx.zoom_factor(), native);
            ctx.set_zoom_factor(self.scale.unwrap_or(fitting));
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
    let settings = Settings::load();
    let libraries = Libraries::find(root, settings.jdk.as_deref());
    let mut app = App::new(root.to_owned(), files, libraries);
    app.settings = settings;
    app.use_plugins(Store::open());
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
        let mut chosen = match &mut self.screen {
            Screen::Project(app) => {
                app.show(ui);
                None
            }
            Screen::Start(start) => {
                let frame = Frame::new().fill(theme::panel());
                let panel = CentralPanel::no_frame().frame(frame);
                let busy = self.settings.is_some() || self.plugins.is_some() || self.new_project.is_some();
                let action = panel
                    .show(ui, |ui| ui.add_enabled_ui(!busy, |ui| start.show(ui)).inner)
                    .inner;
                match action {
                    Action::None => None,
                    Action::Plugins => {
                        self.plugins = Some(Marketplace::new());
                        None
                    }
                    Action::New => {
                        let plugins = Store::open().plugins;
                        let templates: Vec<_> = plugins.into_iter().flat_map(|p| p.templates).collect();
                        if templates.is_empty() {
                            // Templates come from plugins.
                            self.plugins = Some(Marketplace::new());
                        } else {
                            self.new_project = Some(NewProject::new(templates));
                        }
                        None
                    }
                    Action::Open(root) => Some(root),
                    Action::Settings => {
                        let window = SettingsWindow::new(crate::libraries::all_jdks());
                        self.settings = Some((window, Settings::load()));
                        None
                    }
                }
            }
        };
        if let Some((window, settings)) = &mut self.settings {
            let before = settings.clone();
            let open = window.show(ui, settings, None);
            if *settings != before {
                theme::set(ui.ctx(), settings.theme);
                if let Some(scale) = settings.scale.filter(|s| Some(*s) != before.scale) {
                    ui.ctx().set_zoom_factor(scale);
                }
                if let Err(e) = settings.save() {
                    log::write("warn", &format!("Can't save the settings: {e}"));
                }
            }
            if !open {
                self.settings = None;
            }
        }
        if let Some(window) = &mut self.plugins {
            if !window.show(ui, &mut Store::open()).0 {
                self.plugins = None;
            }
        }
        if let Some(window) = &mut self.new_project {
            match window.show(ui) {
                new_project::Action::None => {}
                new_project::Action::Close => self.new_project = None,
                new_project::Action::Created(folder) => {
                    self.new_project = None;
                    chosen = Some(folder);
                }
            }
        }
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

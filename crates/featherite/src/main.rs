mod app;
#[cfg(test)]
mod app_tests;
mod commands;
mod document;
mod editor;
mod engine;
mod find_bar;
mod libraries;
mod palette;
mod popup;
mod project_tree;
mod search;
mod search_panel;
mod theme;

use std::{env, path::PathBuf, process::ExitCode};

use eframe::egui;

const USAGE: &str = "Usage: featherite [PROJECT FOLDER] [FILES...]";

fn main() -> ExitCode {
    let mut root = None;
    let mut files = Vec::new();
    for arg in env::args_os().skip(1) {
        if arg == "--help" {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        match PathBuf::from(&arg).canonicalize() {
            Ok(path) if path.is_dir() => root = Some(path),
            Ok(path) => files.push(path),
            Err(e) => {
                eprintln!("{}: {e}\n{USAGE}", arg.to_string_lossy());
                return ExitCode::FAILURE;
            }
        }
    }
    let root = root
        .or_else(|| files.first().and_then(|f| f.parent()).map(PathBuf::from))
        .or_else(|| env::current_dir().ok())
        .unwrap_or_default();
    let title = format!("{} - Featherite", root.file_name().unwrap_or_default().to_string_lossy());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&title)
            .with_app_id("featherite")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([600.0, 400.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "featherite",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new({
                let libraries = libraries::Libraries::find(&root);
                app::App::new(root, &files, libraries)
            }))
        }),
    );
    if let Err(e) = result {
        eprintln!("Featherite could not open a window: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

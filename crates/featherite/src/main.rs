mod app;
#[cfg(test)]
mod app_tests;
mod assistant_panel;
mod changes_panel;
mod commands;
mod debug;
mod dock;
mod document;
mod editor;
mod engine;
mod find_bar;
mod git;
mod libraries;
mod markdown;
mod palette;
mod popup;
mod project_tree;
mod rescue;
mod runner;
mod search;
mod search_panel;
mod theme;

use std::{env, path::PathBuf, process::ExitCode};

use eframe::egui;

const USAGE: &str = "Usage: featherite [PROJECT FOLDER] [FILES...]
       featherite --mcp PROJECT_FOLDER   let an AI control the IDE
       featherite --rescue [PROJECT_FOLDER]   ask Claude why it won't start";

fn main() -> ExitCode {
    let first: Vec<_> = env::args_os().skip(1).take(2).collect();
    match first.first().and_then(|f| f.to_str()) {
        Some("--mcp") if first.len() == 2 => {
            return match featherite_control::mcp::run_stdio(first[1].as_ref()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("--rescue") => {
            let project = first.get(1).map(PathBuf::from).or_else(|| env::current_dir().ok());
            return match project.unwrap_or_default().canonicalize() {
                Ok(project) => rescue::run(&project),
                Err(e) => {
                    eprintln!("Can't open the project folder: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {}
    }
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

    if let Err(e) = featherite_control::log::init(&root) {
        eprintln!("There will be no log: {e}");
    }
    featherite_control::log::install_panic_hook();
    featherite_control::log::write("info", concat!("Featherite ", env!("CARGO_PKG_VERSION"), " started"));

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
                let mut app = app::App::new(root, &files, libraries);
                app.accept_ai(&cc.egui_ctx);
                app.use_git(&cc.egui_ctx);
                app
            }))
        }),
    );
    if let Err(e) = result {
        eprintln!("Featherite could not open a window: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

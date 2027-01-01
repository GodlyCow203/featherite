mod app;
#[cfg(test)]
mod app_tests;
mod assistant_panel;
mod branches;
mod changes_panel;
mod commands;
mod compile_check;
mod debug;
mod dock;
mod document;
mod editor;
mod engine;
mod file_copy;
mod find_bar;
mod git;
mod gradle_panel;
mod gradle_complete;
mod helpers;
mod hint;
mod icons;
mod inspection;
mod keys;
mod languages;
mod line_layout;
mod libraries;
mod library_tree;
mod logo;
mod main_menu;
mod markdown;
mod marketplace;
mod new_file;
mod new_project;
mod notice;
mod palette;
mod picture;
mod preview;
mod plugins;
mod popup;
mod project_search;
mod project_tree;
mod rename;
mod rescue;
mod runner;
mod search;
mod search_box;
mod session;
mod settings;
mod settings_window;
mod shell;
mod start;
mod terminal;
mod theme;
mod usages;

use std::{env, path::PathBuf, process::ExitCode};

use eframe::egui;

/// When the program started, to see in the log how long things take.
pub static STARTED: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

const USAGE: &str = "Usage: featherite [PROJECT FOLDER] [FILES...]
       featherite --mcp PROJECT_FOLDER   let an AI control the IDE
       featherite --rescue [PROJECT_FOLDER]   ask Claude why it won't start";

fn main() -> ExitCode {
    std::sync::LazyLock::force(&STARTED);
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
    // Started from a menu or a file manager, the current folder says nothing.
    let root = root
        .or_else(|| files.first().and_then(|f| f.parent()).map(PathBuf::from))
        .or_else(|| env::current_dir().ok().filter(|d| start::is_project(d)));
    featherite_control::log::install_panic_hook();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Featherite")
            .with_app_id("featherite")
            .with_icon(logo::window_icon())
            .with_inner_size([1280.0, 800.0])
            .with_maximized(true)
            .with_min_inner_size([600.0, 400.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "featherite",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(shell::Shell::new(&cc.egui_ctx, root, files)))
        }),
    );
    if let Err(e) = result {
        eprintln!("Featherite could not open a window: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

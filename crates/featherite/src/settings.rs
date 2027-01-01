//! What the user can change, and where it is kept.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use eframe::egui;
use featherite_build::gradle;

use crate::{
    commands::Access,
    keys,
    theme::{self, Strong, ThemeName},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeName,
    /// None uses the one of the theme.
    pub accent: Option<Strong>,
    /// Panels and switches move instead of jumping.
    pub animations: bool,
    /// Size of everything. None picks one that suits the screen.
    pub scale: Option<f32>,
    pub code_size: f32,
    pub line_height: f32,
    /// Draw signs such as `!=` and `->` as one.
    pub ligatures: bool,
    /// Mark the line with the cursor.
    pub current_line: bool,
    pub indent_guides: bool,
    pub line_numbers: bool,
    /// Show spaces and tabs as small signs.
    pub show_spaces: bool,
    /// Marks at the right edge for problems and changes in the whole file.
    pub overview: bool,
    /// Mark the brackets and names that belong to the cursor.
    pub highlight_names: bool,
    /// Explain what the mouse rests on.
    pub hints: bool,
    /// The project tree shows where the open file is.
    pub follow_file: bool,
    pub cursor_width: f32,
    pub cursor_blink: bool,
    /// Room below the last line.
    pub scroll_past_end: bool,
    /// Lines that stay visible above and below the cursor.
    pub scroll_margin: usize,
    /// How fast the text moves when a selection is dragged over the edge.
    pub drag_speed: f32,
    /// How far one step of the mouse wheel goes.
    pub scroll_speed: f32,
    /// Column of the line length mark. 0 for none.
    pub line_limit: u16,
    pub indent_width: usize,
    /// Add the closing bracket or quote while typing.
    pub pair_brackets: bool,
    pub pair_quotes: bool,
    /// Start new lines below the text of the line above.
    pub auto_indent: bool,
    /// Save files without being asked.
    pub auto_save: bool,
    /// Seconds without typing before a file is saved.
    pub save_delay: f32,
    /// Also save when another file or window is used.
    pub save_on_leave: bool,
    /// Remove spaces at the end of lines when saving.
    pub trim_spaces: bool,
    /// End files with a line break when saving.
    pub final_newline: bool,
    /// Start with the last project instead of the list.
    pub reopen_last: bool,
    /// Open the files again that were open in a project.
    pub restore_files: bool,
    /// Show where the cursor is in the status bar.
    pub breadcrumbs: bool,
    /// Show doubtful code, not only errors.
    pub warnings: bool,
    pub null_warnings: bool,
    pub import_warnings: bool,
    pub unused_warnings: bool,
    /// Suggestions for simpler code.
    pub hints_for_code: bool,
    /// Ask the Java compiler after saving.
    pub compile_on_save: bool,
    pub spelling: bool,
    /// Seconds without typing before a file is checked.
    pub check_delay: f32,
    /// Show suggestions without being asked.
    pub suggest_while_typing: bool,
    /// Enter takes a suggestion. Tab always does.
    pub enter_accepts: bool,
    pub suggestion_rows: usize,
    /// Show the parameters of a call while it is written.
    pub parameter_help: bool,
    pub terminal_size: f32,
    pub terminal_lines: usize,
    /// Empty for the shell of the user.
    pub shell: String,
    pub console_size: f32,
    /// Keep Gradle in memory between builds.
    pub gradle_daemon: bool,
    pub gradle_offline: bool,
    /// Get the source code of libraries, for their comments.
    pub library_sources: bool,
    /// 0 lets Gradle decide.
    pub gradle_workers: u16,
    pub shortcuts: keys::Changes,
    /// What a connected AI may do when a window opens.
    pub ai_access: Access,
    /// None for what is chosen in Claude Code.
    pub ai_model: Option<String>,
    pub ai_effort: Option<String>,
    /// None uses the newest JDK that is found.
    pub jdk: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeName::default(),
            accent: None,
            animations: true,
            scale: None,
            code_size: 13.0,
            line_height: 1.2,
            ligatures: false,
            current_line: true,
            indent_guides: true,
            line_numbers: true,
            show_spaces: false,
            overview: true,
            highlight_names: true,
            hints: true,
            follow_file: true,
            cursor_width: 2.0,
            cursor_blink: false,
            scroll_past_end: true,
            scroll_margin: 1,
            drag_speed: 1.0,
            scroll_speed: 2.0,
            line_limit: 120,
            indent_width: 4,
            pair_brackets: true,
            pair_quotes: true,
            auto_indent: true,
            auto_save: true,
            save_delay: 1.0,
            save_on_leave: true,
            trim_spaces: false,
            final_newline: false,
            reopen_last: false,
            restore_files: true,
            breadcrumbs: true,
            warnings: true,
            null_warnings: true,
            import_warnings: true,
            unused_warnings: true,
            hints_for_code: true,
            compile_on_save: true,
            spelling: true,
            check_delay: 0.4,
            suggest_while_typing: true,
            enter_accepts: true,
            suggestion_rows: 10,
            parameter_help: true,
            terminal_size: 13.0,
            terminal_lines: 10_000,
            shell: String::new(),
            console_size: 13.0,
            gradle_daemon: false,
            gradle_offline: false,
            library_sources: true,
            gradle_workers: 0,
            shortcuts: keys::Changes::new(),
            ai_access: Access::Look,
            ai_model: None,
            ai_effort: None,
            jdk: None,
        }
    }
}

fn file() -> Option<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let config = config.or_else(|| Some(env::home_dir()?.join(".config")))?;
    Some(config.join("featherite/settings.json"))
}

fn read(file: &Path) -> io::Result<Settings> {
    let text = match fs::read_to_string(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        text => text?,
    };
    let mut settings: Settings = serde_json::from_str(&text).map_err(io::Error::other)?;
    // Nobody chose the first defaults, so they follow the new ones.
    if (settings.code_size, settings.line_height) == (13.5, 1.35) {
        let new = Settings::default();
        (settings.code_size, settings.line_height) = (new.code_size, new.line_height);
    }
    Ok(in_range(settings))
}

/// Values that would make the window unusable are brought back.
pub fn in_range(mut settings: Settings) -> Settings {
    settings.code_size = settings.code_size.clamp(8.0, 40.0);
    settings.save_delay = settings.save_delay.clamp(0.5, 60.0);
    settings.indent_width = settings.indent_width.clamp(1, 16);
    settings.line_height = settings.line_height.clamp(1.0, 2.5);
    settings.cursor_width = settings.cursor_width.clamp(1.0, 6.0);
    settings.scroll_margin = settings.scroll_margin.min(20);
    settings.scroll_speed = settings.scroll_speed.clamp(0.25, 10.0);
    settings.drag_speed = settings.drag_speed.clamp(0.25, 4.0);
    settings.check_delay = settings.check_delay.clamp(0.1, 10.0);
    settings.suggestion_rows = settings.suggestion_rows.clamp(3, 30);
    settings.terminal_size = settings.terminal_size.clamp(8.0, 40.0);
    settings.terminal_lines = settings.terminal_lines.clamp(100, 200_000);
    settings.console_size = settings.console_size.clamp(8.0, 40.0);
    settings.scale = settings.scale.map(|s| s.clamp(0.5, 4.0));
    settings
}

fn write(file: &Path, settings: &Settings) -> io::Result<()> {
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    let text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    fs::write(file, text)
}

impl Settings {
    /// Falls back to the defaults when the file can't be read.
    pub fn load() -> Self {
        let loaded = file().map_or_else(|| Ok(Self::default()), |f| read(&f));
        loaded.unwrap_or_else(|e| {
            featherite_control::log::write("warn", &format!("Can't read the settings: {e}"));
            Self::default()
        })
    }

    /// Everything that is not read while drawing.
    pub fn apply(&self, ctx: &egui::Context) {
        keys::set(&self.shortcuts);
        theme::set_accent(self.accent);
        theme::set(ctx, self.theme);
        theme::set_ligatures(ctx, self.ligatures);
        theme::set_animations(ctx, self.animations);
        let usual = egui::InputOptions::default().line_scroll_speed;
        ctx.options_mut(|o| o.input_options.line_scroll_speed = usual * self.scroll_speed);
        crate::libraries::SOURCES.store(self.library_sources, std::sync::atomic::Ordering::Relaxed);
        gradle::configure(gradle::Options {
            daemon: self.gradle_daemon,
            offline: self.gradle_offline,
            workers: self.gradle_workers,
        });
    }

    pub fn save(&self) -> io::Result<()> {
        // Tests change settings too, and must not touch the user's.
        if cfg!(test) {
            return Ok(());
        }
        file().map_or(Ok(()), |f| write(&f, self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart() {
        let folder = env::temp_dir().join(format!("featherite-settings-{}", std::process::id()));
        let file = folder.join("deep/settings.json");
        assert_eq!(read(&file).unwrap(), Settings::default(), "nothing saved yet");
        let changed = Settings { theme: ThemeName::Paper, code_size: 16.0, ..Settings::default() };
        write(&file, &changed).unwrap();
        assert_eq!(read(&file).unwrap(), changed);
        fs::write(&file, r#"{"code_size": 900, "from_a_newer_version": 1}"#).unwrap();
        let read_back = read(&file).unwrap();
        assert_eq!(read_back, Settings { code_size: 40.0, ..Settings::default() });
        // Nonsense in the file must not make the window unusable.
        fs::write(&file, r#"{"scroll_margin": 9000, "suggestion_rows": 0, "terminal_size": 0, "accent": "Teal"}"#).unwrap();
        let read_back = read(&file).unwrap();
        assert_eq!((read_back.scroll_margin, read_back.suggestion_rows), (20, 3));
        assert_eq!((read_back.terminal_size, read_back.accent), (8.0, Some(Strong::Teal)));
        fs::write(&file, "{").unwrap();
        assert!(read(&file).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}

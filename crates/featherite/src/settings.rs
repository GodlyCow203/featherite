//! What the user can change, and where it is kept.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::theme::ThemeName;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeName,
    /// Size of everything. None picks one that suits the screen.
    pub scale: Option<f32>,
    pub code_size: f32,
    pub line_height: f32,
    /// Draw signs such as `!=` and `->` as one.
    pub ligatures: bool,
    /// Mark the line with the cursor.
    pub current_line: bool,
    pub indent_guides: bool,
    /// Column of the line length mark. 0 for none.
    pub line_limit: u16,
    pub indent_width: usize,
    /// Add the closing bracket or quote while typing.
    pub pair_brackets: bool,
    /// Save files without being asked.
    pub auto_save: bool,
    /// Seconds without typing before a file is saved.
    pub save_delay: f32,
    /// Start with the last project instead of the list.
    pub reopen_last: bool,
    /// Show where the cursor is in the status bar.
    pub breadcrumbs: bool,
    /// Show doubtful code, not only errors.
    pub warnings: bool,
    pub spelling: bool,
    /// Show suggestions without being asked.
    pub suggest_while_typing: bool,
    /// None uses the newest JDK that is found.
    pub jdk: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeName::default(),
            scale: None,
            code_size: 13.0,
            line_height: 1.2,
            ligatures: false,
            current_line: true,
            indent_guides: true,
            line_limit: 120,
            indent_width: 4,
            pair_brackets: true,
            auto_save: true,
            save_delay: 1.0,
            reopen_last: false,
            breadcrumbs: true,
            warnings: true,
            spelling: true,
            suggest_while_typing: true,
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
    settings.code_size = settings.code_size.clamp(8.0, 40.0);
    settings.save_delay = settings.save_delay.clamp(0.5, 60.0);
    settings.indent_width = settings.indent_width.clamp(1, 16);
    settings.line_height = settings.line_height.clamp(1.0, 2.5);
    settings.scale = settings.scale.map(|s| s.clamp(0.5, 4.0));
    Ok(settings)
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
        fs::write(&file, "{").unwrap();
        assert!(read(&file).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}

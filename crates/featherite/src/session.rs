//! Remembers which files of a project were open, and where the cursor was.

use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Inside of the project, with the line and column of the cursor.
    pub files: Vec<(PathBuf, usize, usize)>,
    pub active: usize,
}

fn file(root: &Path) -> Option<PathBuf> {
    // Tests must not touch what the user has open.
    if cfg!(test) {
        return None;
    }
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let state = state.or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    let mut hash = DefaultHasher::new();
    root.hash(&mut hash);
    Some(state.join(format!("featherite/open-files/{:016x}.json", hash.finish())))
}

fn read(file: &Path) -> Option<Session> {
    serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
}

fn write(file: &Path, session: &Session) -> io::Result<()> {
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    fs::write(file, serde_json::to_string(session).map_err(io::Error::other)?)
}

/// What was open last time, without files that are gone.
pub fn load(root: &Path) -> Session {
    let mut session = file(root).and_then(|f| read(&f)).unwrap_or_default();
    let active = session.files.get(session.active).map(|f| f.0.clone());
    session.files.retain(|f| f.0.is_relative() && root.join(&f.0).is_file());
    session.active = session.files.iter().position(|f| Some(&f.0) == active.as_ref()).unwrap_or(0);
    session
}

pub fn save(root: &Path, session: &Session) {
    if let Some(Err(e)) = file(root).map(|f| write(&f, session)) {
        featherite_control::log::write("warn", &format!("Can't remember the open files: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_files_survive_a_restart() {
        let folder = env::temp_dir().join(format!("featherite-session-{}", std::process::id()));
        let file = folder.join("deep/a.json");
        assert_eq!(read(&file), None);
        let session = Session { files: vec![("src/A.java".into(), 3, 4)], active: 0 };
        write(&file, &session).unwrap();
        assert_eq!(read(&file), Some(session));
        fs::write(&file, "nonsense").unwrap();
        assert_eq!(read(&file), None);
        fs::remove_dir_all(folder).unwrap();
    }
}

//! Where the socket and the logs of a project live.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Dirs {
    /// Sockets and locks, gone after a reboot.
    pub runtime: PathBuf,
    /// Logs and crash reports.
    pub state: PathBuf,
}

impl Dirs {
    pub fn from_env() -> io::Result<Self> {
        let folder = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let in_home = |sub: &str| {
            folder("HOME").map(|h| h.join(sub)).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "no home folder is set for this user")
            })
        };
        if cfg!(windows) {
            let base = folder("LOCALAPPDATA").map_or_else(|| in_home("AppData/Local"), Ok)?;
            let base = base.join("featherite");
            return Ok(Self { runtime: base.join("run"), state: base.join("state") });
        }
        let runtime = match folder("XDG_RUNTIME_DIR").filter(|p| p.is_dir()) {
            Some(dir) => dir.join("featherite"),
            None => folder("XDG_CACHE_HOME")
                .map_or_else(|| in_home(".cache"), Ok)?
                .join("featherite/run"),
        };
        let state = folder("XDG_STATE_HOME").map_or_else(|| in_home(".local/state"), Ok)?;
        Ok(Self { runtime, state: state.join("featherite") })
    }

    #[cfg(unix)]
    pub fn socket(&self, project: &Path) -> io::Result<PathBuf> {
        Ok(self.runtime.join(format!("{}.sock", project_key(project)?)))
    }

    #[cfg(unix)]
    pub fn lock(&self, project: &Path) -> io::Result<PathBuf> {
        Ok(self.runtime.join(format!("{}.lock", project_key(project)?)))
    }

    pub fn logs(&self, project: &Path) -> io::Result<PathBuf> {
        Ok(self.state.join(project_key(project)?))
    }
}

/// A short file name for a project: readable, and unique through the hash of
/// the whole path. Socket paths may only be about 100 bytes long.
fn project_key(project: &Path) -> io::Result<String> {
    let path = project.canonicalize()?;
    let name: String = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(20)
        .collect();
    // FNV-1a, because std's hasher may change between Rust versions and the
    // IDE and the MCP process can be different builds.
    let hash = path.as_os_str().as_encoded_bytes().iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    Ok(format!("{name}-{hash:016x}"))
}

/// Creates a folder only this user can open. Fails if it belongs to someone else.
pub fn private_folder(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::other(format!("{} is not a real folder", path.display())));
        }
        // Only the owner may change permissions, so this also checks the owner.
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Temp;

    #[test]
    fn a_project_has_one_key_however_its_path_is_written() {
        let temp = Temp::new();
        let (a, b) = (temp.path().join("My App"), temp.path().join("other/My App"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let key = project_key(&a).unwrap();
        assert!(key.starts_with("MyApp-"));
        assert_eq!(key, project_key(&b.join("../../My App")).unwrap());
        assert_ne!(key, project_key(&b).unwrap());
        assert!(project_key(&temp.path().join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_folders_are_closed_to_others() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = Temp::new();
        let dir = temp.path().join("a");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        private_folder(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);

        symlink(&dir, temp.path().join("link")).unwrap();
        assert!(private_folder(&temp.path().join("link")).is_err());
    }
}

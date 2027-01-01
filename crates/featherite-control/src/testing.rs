use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::paths::Dirs;

/// A folder that is removed with the test, even if the test fails.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        // Short, because socket paths have a length limit.
        let path = env::temp_dir().join(format!("fc-{}-{n}", process::id()));
        fs::create_dir_all(path.join("project")).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    pub fn dirs(&self) -> Dirs {
        Dirs { runtime: self.0.join("run"), state: self.0.join("state") }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

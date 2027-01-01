use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::run::Git;

/// A working copy of a repository. All paths given to it and returned from it
/// are relative to its root, except where the type is a `PathBuf`.
#[derive(Clone, Debug)]
pub struct Repo(Arc<Places>);

#[derive(Debug)]
struct Places {
    root: PathBuf,
    git_dir: PathBuf,
}

impl Repo {
    /// Finds the repository around a file or folder, which does not have to exist.
    pub fn find(path: &Path) -> Option<Repo> {
        let dir = path.ancestors().find(|p| p.is_dir())?;
        let ask = |what: &str| {
            let git = Git::read(dir, "rev-parse").args(["--path-format=absolute", what]);
            let mut answer = git.run().ok()?;
            answer.pop_if(|b| *b == b'\n');
            (!answer.is_empty()).then(|| to_path(answer))
        };
        Some(Self(Arc::new(Places {
            root: ask("--show-toplevel")?,
            git_dir: ask("--git-common-dir")?,
        })))
    }

    pub fn root(&self) -> &Path {
        &self.0.root
    }

    /// The git folder that all worktrees of the repository share. It stays
    /// when a worktree is removed.
    pub(crate) fn shared_git_dir(&self) -> &Path {
        &self.0.git_dir
    }

    /// The path of a file the way all other calls expect it, or None if it is
    /// outside the repository. Folders on the way may be symbolic links.
    pub fn relative(&self, path: &Path) -> Option<String> {
        let inside = match path.strip_prefix(self.root()) {
            Ok(inside) => inside.to_owned(),
            Err(_) => {
                let folder = path.parent()?.canonicalize().ok()?;
                let root = self.root().canonicalize().ok()?;
                folder.strip_prefix(root).ok()?.join(path.file_name()?)
            }
        };
        let parts: Option<Vec<_>> = inside.iter().map(|part| part.to_str()).collect();
        Some(parts?.join("/"))
    }

    pub(crate) fn has_commits(&self) -> Result<bool, String> {
        let git = Git::read(self.root(), "rev-parse").args(["--verify", "--quiet", "HEAD"]);
        let answer = git.answer()?;
        match answer.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(answer.explanation()),
        }
    }
}

#[cfg(unix)]
fn to_path(bytes: Vec<u8>) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into()
}

#[cfg(not(unix))]
fn to_path(bytes: Vec<u8>) -> PathBuf {
    crate::run::into_text(bytes).into()
}

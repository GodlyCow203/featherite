//! Repositories for tests, each in its own temporary folder.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Once,
    },
};

use featherite_git::{Change, FileStatus, Repo};

pub struct TestRepo {
    /// Holds the repository and everything that belongs to the test.
    pub base: PathBuf,
    pub root: PathBuf,
    pub repo: Repo,
}

impl Drop for TestRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Cuts all tests in this process off from the settings of the user and from
/// repositories around the temporary folder.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let names: Vec<_> = env::vars_os().map(|(name, _)| name).collect();
        for name in names {
            if name.to_string_lossy().starts_with("GIT_") || name == "EMAIL" {
                env::remove_var(name);
            }
        }
        env::set_var("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" });
        env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        env::set_var("GIT_CEILING_DIRECTORIES", temp_dir());
        env::set_var("LC_ALL", "C.UTF-8");
    });
}

fn temp_dir() -> PathBuf {
    env::temp_dir().canonicalize().unwrap()
}

pub fn new_folder() -> PathBuf {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    isolate();
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let folder = temp_dir().join(format!("featherite-git-test-{}-{number}", process::id()));
    fs::create_dir(&folder).unwrap();
    folder
}

/// Runs git directly and returns what it printed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

pub fn set_identity(dir: &Path) {
    git(dir, &["config", "user.name", "Ann Example"]);
    git(dir, &["config", "user.email", "ann@example.invalid"]);
}

impl TestRepo {
    /// A repository without commits on the branch `main`.
    pub fn empty() -> Self {
        let base = new_folder();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet", "--initial-branch=main"]);
        set_identity(&root);
        let repo = Repo::find(&root).expect("the new repository is found");
        Self { base, root, repo }
    }

    /// A repository with these files in its first commit.
    pub fn with(files: &[(&str, &str)]) -> Self {
        let test = Self::empty();
        for (path, text) in files {
            test.write(path, text);
        }
        test.commit_all("First commit");
        test
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.root, args)
    }

    pub fn commit_all(&self, message: &str) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn files(&self) -> Vec<FileStatus> {
        self.repo.status().unwrap().files
    }

    #[cfg(unix)]
    pub fn hook(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.root.join(".git/hooks").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

pub fn file(path: &str, staged: Option<Change>, unstaged: Option<Change>) -> FileStatus {
    FileStatus { path: path.to_owned(), staged, unstaged }
}

pub fn list(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

//! Throwing changes away, with a copy kept in the git folder.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{run::Git, Change, FileStatus, Repo};

/// What has to happen to the chosen files.
#[derive(Default)]
struct Plan {
    /// Tracked files that get their staged version back.
    restore: Vec<String>,
    /// New files that leave the working copy.
    remove: Vec<String>,
    /// New files that git only knows by name (`git add --intent-to-add`).
    forget: Vec<String>,
}

impl Repo {
    /// Throws away unstaged changes of files, or of all files in a folder.
    /// Staged changes stay. Untracked files disappear from the working copy.
    ///
    /// Everything is saved first, in the returned folder inside the git folder
    /// that all worktrees share. If anything fails, the error names that folder.
    pub fn discard(&self, paths: &[String]) -> Result<PathBuf, String> {
        let plan = self.plan(paths)?;
        let folder = new_folder(&self.shared_git_dir().join("featherite-discarded"))
            .map_err(|e| format!("No folder for the discarded files could be made: {e}"))?;
        self.carry_out(&plan, &folder)
            .map(|()| folder.clone())
            .map_err(|e| format!("{e}\nWhat was saved before that is in {}", folder.display()))
    }

    /// Checks everything that can be checked before any file is touched.
    fn plan(&self, paths: &[String]) -> Result<Plan, String> {
        if paths.is_empty() {
            return Err("No files were chosen".to_owned());
        }
        let files = self.status()?.files;
        let mut plan = Plan::default();
        for path in paths {
            let folder = format!("{}/", path.trim_end_matches('/'));
            let mut chosen = files
                .iter()
                .filter(|f| f.unstaged.is_some())
                .filter(|f| f.path == *path || f.path.starts_with(&folder))
                .peekable();
            if chosen.peek().is_none() {
                return Err(format!("{path} has no unstaged changes"));
            }
            for file in chosen {
                plan.add(file)?;
            }
        }
        for list in [&mut plan.restore, &mut plan.remove, &mut plan.forget] {
            list.sort();
            list.dedup();
        }
        for path in plan.restore.iter().chain(&plan.remove) {
            self.check_place(path)?;
        }
        Ok(plan)
    }

    /// Git would delete whatever is in the way of a file that it restores.
    fn check_place(&self, path: &str) -> Result<(), String> {
        for parent in Path::new(path).ancestors().skip(1) {
            if let Ok(meta) = fs::symlink_metadata(self.root().join(parent)) {
                if !meta.is_dir() {
                    let parent = parent.display();
                    return Err(format!("{path} cannot be restored, {parent} is not a folder any more"));
                }
            }
        }
        match fs::symlink_metadata(self.root().join(path)) {
            Ok(meta) if !meta.is_file() && !meta.is_symlink() => {
                Err(format!("{path} is not a file, so its changes cannot be saved and discarded"))
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{path}: {e}")),
            _ => Ok(()),
        }
    }

    fn carry_out(&self, plan: &Plan, folder: &Path) -> Result<(), String> {
        for path in &plan.restore {
            save(&self.root().join(path), &folder.join(path), copy)
                .map_err(|e| format!("{path} could not be saved, so nothing was discarded: {e}"))?;
        }
        for path in &plan.remove {
            save(&self.root().join(path), &folder.join(path), move_away)
                .map_err(|e| format!("{path} could not be moved away: {e}"))?;
        }
        if !plan.forget.is_empty() {
            self.unstage(&plan.forget)?;
        }
        if !plan.restore.is_empty() {
            Git::new(self.root(), &[], "restore")
                .args(["--worktree"])
                .many_paths(&plan.restore)
                .run()?;
        }
        Ok(())
    }
}

impl Plan {
    fn add(&mut self, file: &FileStatus) -> Result<(), String> {
        let path = file.path.clone();
        match &file.unstaged {
            Some(Change::Conflicted) => {
                return Err(format!("{path} has a merge conflict that has to be solved first"));
            }
            Some(Change::Untracked) => self.remove.push(path),
            Some(Change::Added) => {
                self.remove.push(path.clone());
                self.forget.push(path);
            }
            Some(Change::Renamed { from }) => {
                self.restore.push(from.clone());
                self.remove.push(path.clone());
                self.forget.push(path);
            }
            Some(Change::Modified | Change::Deleted) => self.restore.push(path),
            None => {}
        }
        Ok(())
    }
}

/// A deleted file has nothing to save.
fn save(from: &Path, to: &Path, how: fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    if fs::symlink_metadata(from).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    how(from, to)
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.is_symlink() {
        return copy_link(from, to);
    }
    fs::copy(from, to).map(drop)
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

/// Creating links needs special rights on Windows, so their target is saved as text.
#[cfg(not(unix))]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::write(to, fs::read_link(from)?.to_string_lossy().as_bytes())
}

/// The git folder of a worktree can be on another disk, where renaming fails.
fn move_away(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to).or_else(|_| {
        copy(from, to)?;
        fs::remove_file(from)
    })
}

/// Creates a folder named after the current time that did not exist before.
fn new_folder(parent: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(parent)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let name = date_name(now);
    let mut folder = parent.join(&name);
    let mut number = 2;
    loop {
        match fs::create_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                folder = parent.join(format!("{name}-{number}"));
                number += 1;
            }
            result => return result.map(|()| folder),
        }
    }
}

/// The time in UTC, like `2027-01-31_18-05-09_UTC`.
fn date_name(seconds: u64) -> String {
    let (mut days, time) = (seconds / 86_400, seconds % 86_400);
    let is_leap = |y: u64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut year = 1970;
    while days >= 365 + u64::from(is_leap(year)) {
        days -= 365 + u64::from(is_leap(year));
        year += 1;
    }
    let february = 28 + u64::from(is_leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let (day, hour, minute, second) = (days + 1, time / 3600, time / 60 % 60, time % 60);
    format!("{year}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}_UTC")
}

#[cfg(test)]
mod tests {
    use super::date_name;

    #[test]
    fn names_folders_after_the_date() {
        assert_eq!(date_name(0), "1970-01-01_00-00-00_UTC");
        assert_eq!(date_name(951_827_696), "2000-02-29_12-34-56_UTC");
        assert_eq!(date_name(1_798_761_599), "2026-12-31_23-59-59_UTC");
        assert_eq!(date_name(1_798_761_600), "2027-01-01_00-00-00_UTC");
    }
}

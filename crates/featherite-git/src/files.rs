//! Single files: their changes, their last version and the staging area.

use crate::{
    run::{into_text, Git},
    Repo,
};

/// Keeps the format independent of the user's settings and runs no other programs.
pub(crate) const PLAIN_DIFF: [&str; 5] =
    ["--no-color", "--no-ext-diff", "--no-textconv", "--src-prefix=a/", "--dst-prefix=b/"];

impl Repo {
    /// The staged or the unstaged changes of a file or folder as a patch. An
    /// untracked file is shown as completely new.
    pub fn diff(&self, path: &str, staged: bool) -> Result<String, String> {
        let git = Git::read(self.root(), "diff").args(PLAIN_DIFF).args(["--find-renames"]);
        if staged {
            let old = self.staged_renames()?.remove(path);
            let paths: Vec<&str> = old.as_deref().into_iter().chain([path]).collect();
            return git.args(["--cached"]).paths(&paths).text();
        }
        let diff = git.paths(&[path]).text()?;
        if !diff.is_empty() || !self.is_untracked_file(path)? {
            return Ok(diff);
        }
        let git = Git::read(self.root(), "diff").args(PLAIN_DIFF).args(["--no-index"]);
        let answer = git.paths(&["/dev/null", path]).answer()?;
        // Like `diff`, it reports a difference with exit status 1.
        match answer.status.code() {
            Some(0 | 1) => Ok(into_text(answer.out)),
            _ => Err(answer.explanation()),
        }
    }

    fn is_untracked_file(&self, path: &str) -> Result<bool, String> {
        if !self.root().join(path).is_file() {
            return Ok(false);
        }
        let git = Git::read(self.root(), "ls-files").args(["-z", "--others", "--exclude-standard"]);
        Ok(!git.paths(&[path]).run()?.is_empty())
    }

    /// The text of a file in the last commit, or None if it is not part of it.
    /// Line endings are converted the way git does it for the working copy.
    pub fn base_text(&self, path: &str) -> Result<Option<String>, String> {
        if !self.has_commits()? {
            return Ok(None);
        }
        let entry = Git::read(self.root(), "ls-tree").args(["-z", "HEAD"]).paths(&[path]).text()?;
        let Some((info, _)) = entry.split_once('\t') else { return Ok(None) };
        let [_, "blob", id] = info.split(' ').collect::<Vec<_>>()[..] else { return Ok(None) };
        let args = ["--filters".to_owned(), format!("--path={path}"), id.to_owned()];
        Git::read(self.root(), "cat-file").args(args).text().map(Some)
    }

    /// Also stages that a file was deleted.
    pub fn stage(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        Git::new(self.root(), &[], "add").args(["--all"]).many_paths(paths).run().map(drop)
    }

    /// Leaves the files themselves alone. A rename is unstaged as a whole.
    pub fn unstage(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut renames = self.staged_renames()?;
        let mut all = paths.to_vec();
        all.extend(paths.iter().filter_map(|p| renames.remove(p)));
        Git::new(self.root(), &[], "reset").args(["--quiet"]).many_paths(&all).run().map(drop)
    }
}

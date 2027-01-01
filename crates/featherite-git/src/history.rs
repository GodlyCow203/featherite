//! Making commits and looking at earlier ones.

use std::{collections::HashMap, time::Duration};

use crate::{
    files::PLAIN_DIFF,
    run::{into_text, Git},
    Repo,
};

/// Hooks may run a whole test suite.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub author: String,
    /// When it was written, in seconds since 1970.
    pub time: i64,
    /// The first paragraph of the message in one line.
    pub subject: String,
}

impl Commit {
    /// Blame uses an id of zeros for lines that are not committed yet.
    pub fn is_uncommitted(&self) -> bool {
        self.id.bytes().all(|b| b == b'0')
    }
}

impl Repo {
    /// Commits what is staged and returns the id of the new commit.
    pub fn commit(&self, message: &str) -> Result<String, String> {
        // Without a configured identity git would make one up from the computer's name.
        let options = ["-c", "user.useConfigOnly=true", "-c", "i18n.commitEncoding=UTF-8"];
        // This cleanup keeps lines that start with `#`.
        Git::new(self.root(), &options, "commit")
            .args(["--quiet", "--cleanup=whitespace", "--file=-"])
            .input(message)
            .timeout(COMMIT_TIMEOUT)
            .run()?;
        let id = Git::read(self.root(), "rev-parse").args(["--verify", "HEAD"]).text()?;
        Ok(id.trim().to_owned())
    }

    /// The newest commits first. The history of a single file includes its earlier names.
    pub fn log(&self, path: Option<&str>, limit: usize) -> Result<Vec<Commit>, String> {
        if limit == 0 || !self.has_commits()? {
            return Ok(Vec::new());
        }
        let git = Git::read(self.root(), "log")
            .args(["-z", "--no-color", "--no-show-signature", "--no-patch", "--encoding=UTF-8"])
            .args(["--format=%H%x00%an%x00%at%x00%s", &format!("--max-count={limit}")]);
        let out = match path {
            Some(path) => git.args(["--follow"]).paths(&[path]),
            None => git.paths(&[]),
        }
        .text()?;
        let fields: Vec<&str> = out.split('\0').collect();
        let commits = fields.chunks_exact(4).map(|f| Commit {
            id: f[0].to_owned(),
            author: f[1].to_owned(),
            time: f[2].parse().unwrap_or(0),
            subject: f[3].to_owned(),
        });
        Ok(commits.collect())
    }

    /// A commit with its message and changes, as `git show` prints it.
    pub fn show(&self, id: &str) -> Result<String, String> {
        if id.is_empty() || id.starts_with(['-', '^']) {
            return Err(format!("\"{id}\" is not a commit"));
        }
        Git::read(self.root(), "show")
            .args(PLAIN_DIFF)
            .args(["--no-show-signature", "--encoding=UTF-8", "--format=medium"])
            .args([format!("{id}^{{commit}}")])
            .paths(&[])
            .text()
    }

    /// Who last changed each line of the file as it is on disk.
    pub fn blame(&self, path: &str) -> Result<Vec<Commit>, String> {
        let out = Git::read(self.root(), "blame")
            .args(["--porcelain", "--no-textconv", "--encoding=UTF-8"])
            .paths(&[path])
            .run()?;
        Ok(read_blame(&out))
    }
}

/// Every line has a header with the id, details the first time a commit appears,
/// and then the line itself after a tab.
fn read_blame(out: &[u8]) -> Vec<Commit> {
    let mut lines = out.split(|b| *b == b'\n').map(|l| into_text(l.to_vec()));
    let mut known: HashMap<String, Commit> = HashMap::new();
    let mut result = Vec::new();
    while let Some(header) = lines.next() {
        let Some((id, _)) = header.split_once(' ') else { break };
        let commit = known.entry(id.to_owned()).or_insert_with(|| Commit {
            id: id.to_owned(),
            author: String::new(),
            time: 0,
            subject: String::new(),
        });
        for line in lines.by_ref().take_while(|l| !l.starts_with('\t')) {
            match line.split_once(' ') {
                Some(("author", name)) => commit.author = name.to_owned(),
                Some(("author-time", time)) => commit.time = time.parse().unwrap_or(0),
                Some(("summary", subject)) => commit.subject = subject.to_owned(),
                _ => {}
            }
        }
        result.push(commit.clone());
    }
    result
}

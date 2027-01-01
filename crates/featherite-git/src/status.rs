//! Which files changed, read from `git status`.

use std::collections::HashMap;

use crate::{run::Git, Repo};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed { from: String },
    Untracked,
    Conflicted,
}

/// A changed file. Untracked and conflicted files only have an `unstaged` change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    /// Relative to the root of the repository, with `/` on every system. An
    /// untracked folder that is a repository of its own ends with `/`.
    pub path: String,
    pub staged: Option<Change>,
    pub unstaged: Option<Change>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// None if no branch is checked out.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub files: Vec<FileStatus>,
}

impl Repo {
    pub fn status(&self) -> Result<Status, String> {
        let out = Git::read(self.root(), "status")
            .args(["--porcelain=v2", "-z", "--branch", "--ahead-behind"])
            .args(["--untracked-files=all", "--find-renames"])
            .run()?;
        parse(&out).ok_or_else(|| "The answer of git status was not understood".to_owned())
    }

    /// The old names of files that are staged under a new one.
    pub(crate) fn staged_renames(&self) -> Result<HashMap<String, String>, String> {
        let renames = self.status()?.files.into_iter().filter_map(|f| match f.staged {
            Some(Change::Renamed { from }) => Some((f.path, from)),
            _ => None,
        });
        Ok(renames.collect())
    }
}

fn parse(out: &[u8]) -> Option<Status> {
    let mut status = Status::default();
    let mut entries =
        out.split(|b| *b == 0).filter(|e| !e.is_empty()).map(|e| String::from_utf8_lossy(e));
    while let Some(entry) = entries.next() {
        let (kind, rest) = entry.split_once(' ')?;
        let file = match kind {
            "#" => {
                read_header(&mut status, rest);
                continue;
            }
            "?" => unstaged(rest, Change::Untracked),
            "u" => unstaged(rest.splitn(10, ' ').nth(9)?, Change::Conflicted),
            "1" => {
                let (staged, unstaged) = changes(rest, "")?;
                FileStatus { path: rest.splitn(8, ' ').nth(7)?.to_owned(), staged, unstaged }
            }
            "2" => {
                let (staged, unstaged) = changes(rest, &entries.next()?)?;
                FileStatus { path: rest.splitn(9, ' ').nth(8)?.to_owned(), staged, unstaged }
            }
            _ => continue,
        };
        status.files.push(file);
    }
    Some(status)
}

fn read_header(status: &mut Status, header: &str) {
    match header.split_once(' ') {
        Some(("branch.head", name)) if name != "(detached)" => status.branch = Some(name.to_owned()),
        Some(("branch.upstream", name)) => status.upstream = Some(name.to_owned()),
        Some(("branch.ab", counts)) => {
            let mut counts = counts.split(' ').map(|c| c[1..].parse().unwrap_or(0));
            status.ahead = counts.next().unwrap_or(0);
            status.behind = counts.next().unwrap_or(0);
        }
        _ => {}
    }
}

fn unstaged(path: &str, change: Change) -> FileStatus {
    FileStatus { path: path.to_owned(), staged: None, unstaged: Some(change) }
}

/// Reads the two letters for the staged and the unstaged change.
fn changes(entry: &str, from: &str) -> Option<(Option<Change>, Option<Change>)> {
    let change = |letter| match letter {
        '.' => None,
        'A' | 'C' => Some(Change::Added),
        'D' => Some(Change::Deleted),
        'R' => Some(Change::Renamed { from: from.to_owned() }),
        _ => Some(Change::Modified),
    };
    let mut letters = entry.chars();
    Some((change(letters.next()?), change(letters.next()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_entry() {
        let out = b"# branch.oid 1234\0# branch.head work\0# branch.upstream origin/work\0\
            # branch.ab +2 -3\0\
            1 MD N... 100644 100644 000000 aa bb a file\nwith breaks\0\
            2 RM N... 100644 100644 100644 aa bb R100 new name\0old name\0\
            u UU N... 100644 100644 100644 100644 aa bb cc both sides\0\
            ? \xc3\xa9 new\0";
        let status = parse(out).unwrap();
        assert_eq!(status.branch.as_deref(), Some("work"));
        assert_eq!(status.upstream.as_deref(), Some("origin/work"));
        assert_eq!((status.ahead, status.behind), (2, 3));
        let file = |path: &str, staged, unstaged| FileStatus { path: path.into(), staged, unstaged };
        let from = "old name".to_owned();
        assert_eq!(
            status.files,
            [
                file("a file\nwith breaks", Some(Change::Modified), Some(Change::Deleted)),
                file("new name", Some(Change::Renamed { from }), Some(Change::Modified)),
                file("both sides", None, Some(Change::Conflicted)),
                file("\u{e9} new", None, Some(Change::Untracked)),
            ]
        );
    }

    #[test]
    fn rejects_cut_off_output() {
        assert_eq!(parse(b"1 M. N... 100644"), None);
        assert_eq!(parse(b"2 R. N... 1 1 1 a b R100 new\0"), None);
    }
}

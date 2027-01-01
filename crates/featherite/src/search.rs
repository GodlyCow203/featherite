use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
};

use ignore::WalkBuilder;
use regex::{Regex, RegexBuilder};

use crate::project_tree::HIDDEN;

const MAX_HITS: usize = 2_000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// None while the query is empty.
fn matcher(query: &str, match_case: bool) -> Option<Regex> {
    if query.is_empty() {
        return None;
    }
    RegexBuilder::new(&regex::escape(query)).case_insensitive(!match_case).build().ok()
}

/// Byte ranges of every match in `text`.
pub fn find_all(text: &str, query: &str, match_case: bool) -> Vec<Range<usize>> {
    matcher(query, match_case)
        .map_or_else(Vec::new, |re| re.find_iter(text).map(|m| m.range()).collect())
}

/// How well `query` fits `path`, or None if its letters don't occur in order.
/// Starts of words count extra, so "pjl" finds PlayerJoinListener.
pub fn fuzzy_score(query: &str, path: &str) -> Option<i32> {
    let name_start = path.rfind('/').map_or(0, |i| i + 1);
    let in_name = subsequence_score(query, &path[name_start..]).map(|s| s + 100);
    in_name.or_else(|| subsequence_score(query, path)).map(|s| s - path.len() as i32 / 8)
}

fn subsequence_score(query: &str, text: &str) -> Option<i32> {
    let mut score = 0;
    let mut wanted = query.chars().filter(|c| !c.is_whitespace()).peekable();
    let mut previous = '/';
    let mut previous_matched = true;
    for c in text.chars() {
        let Some(&q) = wanted.peek() else { break };
        let matched = c.to_lowercase().eq(q.to_lowercase());
        if matched {
            let word_start = !previous.is_alphanumeric() || (c.is_uppercase() && previous.is_lowercase());
            score += 1 + if word_start { 8 } else { 0 } + if previous_matched { 5 } else { 0 };
            wanted.next();
        }
        previous_matched = matched;
        previous = c;
    }
    wanted.peek().is_none().then_some(score)
}

pub fn walk(root: &Path) -> impl Iterator<Item = PathBuf> {
    WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(|e| !HIDDEN.iter().any(|h| e.file_name() == *h))
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(|e| e.into_path())
}

/// Paths relative to `root`, sent once the whole project has been listed.
pub fn list_files(root: &Path, done: impl FnOnce() + Send + 'static) -> Receiver<Vec<String>> {
    let (tx, rx) = mpsc::channel();
    let root = root.to_owned();
    thread::spawn(move || {
        let mut files: Vec<String> = walk(&root)
            .filter_map(|p| Some(p.strip_prefix(&root).ok()?.to_string_lossy().into_owned()))
            .collect();
        files.sort();
        let _ = tx.send(files);
        done();
    });
    rx
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// Line and char column, counted from 0.
    pub line: usize,
    pub col: usize,
    pub len: usize,
    pub text: String,
}

/// A search through all project files. Dropping it stops the search.
pub struct ProjectSearch {
    rx: Receiver<Vec<Hit>>,
    stop: Arc<AtomicBool>,
    pub hits: Vec<Hit>,
    pub running: bool,
}

impl ProjectSearch {
    pub fn start(
        root: &Path,
        query: &str,
        match_case: bool,
        progress: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let re = matcher(query, match_case)?;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (root, stopped) = (root.to_owned(), stop.clone());
        thread::spawn(move || {
            let mut left = MAX_HITS;
            for path in walk(&root) {
                if left == 0 || stopped.load(Ordering::Relaxed) {
                    break;
                }
                let small = path.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES);
                let Some(text) = small.then(|| std::fs::read_to_string(&path).ok()).flatten()
                else {
                    continue;
                };
                let hits = search_text(&path, &text, &re, left);
                if !hits.is_empty() {
                    left -= hits.len();
                    if tx.send(hits).is_err() {
                        break;
                    }
                    progress();
                }
            }
            drop(tx);
            progress();
        });
        Some(Self { rx, stop, hits: Vec::new(), running: true })
    }

    /// Collects what the background thread found since the last call.
    pub fn poll(&mut self) {
        while self.running {
            match self.rx.try_recv() {
                Ok(hits) => self.hits.extend(hits),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => self.running = false,
            }
        }
    }

    pub fn is_truncated(&self) -> bool {
        self.hits.len() >= MAX_HITS
    }
}

impl Drop for ProjectSearch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn search_text(path: &Path, text: &str, re: &Regex, limit: usize) -> Vec<Hit> {
    let hits = text.lines().enumerate().flat_map(|(line, content)| {
        re.find_iter(content).map(move |m| Hit {
            path: path.to_owned(),
            line,
            col: content[..m.start()].chars().count(),
            len: m.as_str().chars().count(),
            text: content.trim().chars().take(200).collect(),
        })
    });
    hits.take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_ignores_case_unless_asked() {
        assert_eq!(find_all("Foo foo", "foo", false), [0..3, 4..7]);
        assert_eq!(find_all("Foo foo", "foo", true), [4..7]);
        assert!(find_all("abc", "", false).is_empty());
    }

    #[test]
    fn special_characters_are_literal() {
        assert_eq!(find_all("a.b() axb()", ".b(", false), [1..4]);
    }

    #[test]
    fn fuzzy_prefers_word_starts_and_file_names() {
        let score = |p| fuzzy_score("pjl", p).unwrap();
        assert!(score("src/PlayerJoinListener.java") > score("src/apjlication.java"));
        assert!(fuzzy_score("main", "src/Main.java") > fuzzy_score("main", "src/main/A.java"));
        assert_eq!(fuzzy_score("xyz", "src/Main.java"), None);
    }

    #[test]
    fn project_search_reports_positions_and_skips_build_output() {
        let root = std::env::temp_dir().join(format!("featherite-search-{}", std::process::id()));
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(root.join("A.java"), "x\n  é needle").unwrap();
        std::fs::write(root.join("build/B.java"), "needle").unwrap();
        let mut search = ProjectSearch::start(&root, "NEEDLE", false, || {}).unwrap();
        while search.running {
            search.poll();
            thread::yield_now();
        }
        assert_eq!(search.hits.len(), 1);
        let hit = &search.hits[0];
        assert_eq!((hit.line, hit.col, hit.len, hit.text.as_str()), (1, 4, 6, "é needle"));
        let files = list_files(&root, || {}).recv().unwrap();
        assert_eq!(files, ["A.java"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}

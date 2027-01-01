//! Compares two versions of a text line by line, in memory.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    /// Lines are missing directly above this one.
    DeletedAbove,
}

/// Above these limits the differing part is marked as modified as a whole.
const MAX_EDITS: usize = 1000;
const MAX_STEPS: usize = 4_000_000;

/// The marks for the lines of `current`, from top to bottom, at most one per line.
///
/// Lines are counted like in the editor: a text that ends with a line break has
/// an empty last line. If lines are missing at the very end of a text without a
/// final line break, the mark is on the line after the last one.
/// Different line endings do not count as a change.
pub fn line_changes(base: &str, current: &str) -> Vec<(usize, LineChange)> {
    if base == current {
        return Vec::new();
    }
    let (old, new) = (split(base), split(current));
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);

    let mut marks = Vec::new();
    let (mut old_at, mut new_at) = (0, 0);
    for (o, n) in common_lines(old, new).into_iter().chain([(old.len(), new.len())]) {
        mark(&mut marks, o - old_at, start + new_at..start + n);
        (old_at, new_at) = (o + 1, n + 1);
    }
    marks
}

fn split(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

fn mark(marks: &mut Vec<(usize, LineChange)>, removed: usize, lines: Range<usize>) {
    if lines.is_empty() {
        if removed > 0 {
            marks.push((lines.start, LineChange::DeletedAbove));
        }
        return;
    }
    let change = if removed > 0 { LineChange::Modified } else { LineChange::Added };
    marks.extend(lines.map(|l| (l, change)));
}

/// Pairs of equal lines in rising order, or none if finding them is too much work.
fn common_lines(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    if old.is_empty() || new.is_empty() {
        return Vec::new();
    }
    // Lines that exist on one side only can never be part of a pair. Leaving
    // them out first keeps large pasted blocks cheap.
    let mut ids = HashMap::new();
    for line in old {
        let next = ids.len();
        ids.entry(*line).or_insert(next);
    }
    let new: Vec<(usize, usize)> =
        new.iter().enumerate().filter_map(|(i, l)| Some((i, *ids.get(l)?))).collect();
    let shared: HashSet<usize> = new.iter().map(|(_, id)| *id).collect();
    let old: Vec<(usize, usize)> = old
        .iter()
        .enumerate()
        .map(|(i, l)| (i, ids[l]))
        .filter(|(_, id)| shared.contains(id))
        .collect();
    let pairs = shortest_edit(&old, &new).unwrap_or_default();
    pairs.into_iter().map(|(o, n)| (old[o].0, new[n].0)).collect()
}

/// The greedy algorithm by Myers. Every item is a line number with the id of its text.
fn shortest_edit(a: &[(usize, usize)], b: &[(usize, usize)]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (a.len() + b.len()).min(MAX_EDITS) as isize;
    // `reach[k + middle]` is how far diagonal k (x - y) got in `a`.
    let middle = max + 1;
    let mut reach = vec![0isize; (2 * max + 3) as usize];
    let mut history: Vec<Vec<isize>> = Vec::new();
    let mut steps = 0;
    for d in 0..=max {
        history.push(reach[(middle - d - 1) as usize..=(middle + d + 1) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let from = previous_diagonal(k, d, |k| reach[(k + middle) as usize]);
            let mut x = reach[(from + middle) as usize] + isize::from(from < k);
            while x < n && x - k < m && a[x as usize].1 == b[(x - k) as usize].1 {
                x += 1;
                steps += 1;
            }
            reach[(k + middle) as usize] = x;
            if x >= n && x - k >= m {
                return Some(walk_back(&history, n, m));
            }
        }
        if steps > MAX_STEPS {
            return None;
        }
    }
    None
}

fn previous_diagonal(k: isize, d: isize, reach: impl Fn(isize) -> isize) -> isize {
    if k == -d || (k != d && reach(k - 1) < reach(k + 1)) {
        k + 1
    } else {
        k - 1
    }
}

fn walk_back(history: &[Vec<isize>], mut x: isize, mut y: isize) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (d, reach) in history.iter().enumerate().rev() {
        let d = d as isize;
        let at = |k: isize| reach[(k + d + 1) as usize];
        let from = previous_diagonal(x - y, d, at);
        let (from_x, from_y) = (at(from), at(from) - from);
        while x > from_x && y > from_y && x > 0 && y > 0 {
            (x, y) = (x - 1, y - 1);
            pairs.push((x as usize, y as usize));
        }
        (x, y) = (from_x, from_y);
    }
    pairs.reverse();
    pairs
}

#[cfg(test)]
mod tests {
    use super::{LineChange::*, *};

    #[test]
    fn finds_added_modified_and_deleted_lines() {
        assert_eq!(line_changes("a\nb\n", "a\nb\n"), []);
        assert_eq!(line_changes("a\nb\n", "a\nx\ny\nb\n"), [(1, Added), (2, Added)]);
        assert_eq!(line_changes("a\nb\nc\n", "a\nX\nc\n"), [(1, Modified)]);
        assert_eq!(line_changes("a\nb\nc\n", "a\nc\n"), [(1, DeletedAbove)]);
        assert_eq!(line_changes("a\nb\nc\n", "b\nc\n"), [(0, DeletedAbove)]);
    }

    #[test]
    fn keeps_separate_changes_separate() {
        let base = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        let current = "zero\none\ntwo\nTHREE\nfour\nsix\nseven\neight\n";
        assert_eq!(
            line_changes(base, current),
            [(0, Added), (3, Modified), (5, DeletedAbove), (7, Added)]
        );
    }

    #[test]
    fn handles_empty_texts_and_missing_final_line_breaks() {
        assert_eq!(line_changes("", ""), []);
        assert_eq!(line_changes("", "a\nb\n"), [(0, Added), (1, Added)]);
        assert_eq!(line_changes("a\nb\n", ""), [(0, DeletedAbove)]);
        assert_eq!(line_changes("a\nb", "a"), [(1, DeletedAbove)]);
        assert_eq!(line_changes("a", "a\n"), [(1, Added)]);
    }

    #[test]
    fn ignores_line_endings() {
        assert_eq!(line_changes("a\nb\nc\n", "a\r\nB\r\nc\r\n"), [(1, Modified)]);
    }

    #[test]
    fn large_paste_does_not_hide_other_changes() {
        let base: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let pasted: String = (0..5000).map(|i| format!("pasted {i}\n")).collect();
        let current = base
            .replace("line 10\n", "changed\n")
            .replace("line 1500\n", &format!("line 1500\n{pasted}"))
            .replace("line 2900\n", "");
        let marks = line_changes(&base, &current);
        assert_eq!(marks.first(), Some(&(10, Modified)));
        assert_eq!(marks.last(), Some(&(7900, DeletedAbove)));
        assert_eq!(marks.len(), 5002);
        assert!(marks[1..5001].iter().all(|m| m.1 == Added));
    }

    #[test]
    fn gives_up_on_exactness_instead_of_hanging() {
        let mut random = Random(7);
        let mut text = || (0..60_000).map(|_| format!("{}\n", random.below(50))).collect::<String>();
        let (base, current) = (format!("same\n{}", text()), format!("same\n{}", text()));
        let started = std::time::Instant::now();
        let marks = line_changes(&base, &current);
        assert!(started.elapsed().as_secs() < 10);
        assert!(marks.len() > 50_000);
        assert!(marks.iter().all(|m| m.0 > 0 && m.1 == Modified));
    }

    #[test]
    fn unmarked_lines_always_come_from_the_base() {
        let mut random = Random(42);
        for _ in 0..2000 {
            let mut text = || {
                let len = random.below(12);
                (0..len).map(|_| ["a", "b", "c", "d"][random.below(4)]).collect::<Vec<_>>().join("\n")
            };
            let (base, current) = (text(), text());
            let marks = line_changes(&base, &current);
            assert_eq!(marks.is_empty(), base == current, "{base:?} {current:?}");
            assert!(marks.windows(2).all(|w| w[0].0 < w[1].0), "{base:?} {current:?}");

            let changed: Vec<usize> =
                marks.iter().filter(|m| m.1 != DeletedAbove).map(|m| m.0).collect();
            let mut old = base.split('\n');
            for (i, line) in current.split('\n').enumerate() {
                if !changed.contains(&i) {
                    assert!(old.any(|o| o == line), "{base:?} {current:?}");
                }
            }
        }
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }
}

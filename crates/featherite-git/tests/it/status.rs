use std::fs;

use featherite_git::{Change::*, Repo};

use crate::setup::{file, git, list, new_folder, TestRepo};

#[test]
fn finds_the_repository_from_anywhere_inside() {
    let t = TestRepo::with(&[("src/app/Main.java", "class Main {}\n")]);
    for inside in ["", "src", "src/app/Main.java", "src/not/there/yet.java"] {
        let repo = Repo::find(&t.root.join(inside)).unwrap();
        assert_eq!(repo.root(), t.root);
    }
    let main = t.root.join("src/app/Main.java");
    assert_eq!(t.repo.relative(&main).as_deref(), Some("src/app/Main.java"));
    assert_eq!(t.repo.relative(&t.base.join("other")), None);
}

#[test]
fn a_plain_folder_is_not_a_repository() {
    let folder = new_folder();
    assert!(Repo::find(&folder).is_none());
    fs::remove_dir_all(folder).unwrap();
}

#[cfg(unix)]
#[test]
fn understands_paths_through_links() {
    let t = TestRepo::with(&[("a.txt", "a\n")]);
    let link = t.base.join("link");
    std::os::unix::fs::symlink(&t.root, &link).unwrap();
    let repo = Repo::find(&link).unwrap();
    assert_eq!(repo.relative(&link.join("a.txt")).as_deref(), Some("a.txt"));
}

#[test]
fn reports_staged_and_unstaged_changes() {
    let t = TestRepo::with(&[("both", "1\n"), ("gone", "1\n"), ("old", "some text\n"), ("same", "1\n")]);
    assert_eq!(t.files(), []);
    t.write("both", "2\n");
    t.write("added", "1\n");
    t.git(&["mv", "old", "new"]);
    t.git(&["add", "both", "added"]);
    t.write("both", "3\n");
    t.write("folder/fresh", "1\n");
    fs::remove_file(t.root.join("gone")).unwrap();
    assert_eq!(
        t.files(),
        [
            file("added", Some(Added), None),
            file("both", Some(Modified), Some(Modified)),
            file("gone", None, Some(Deleted)),
            file("new", Some(Renamed { from: "old".into() }), None),
            file("folder/fresh", None, Some(Untracked)),
        ]
    );
}

#[test]
fn handles_unusual_file_names() {
    let names = [" space ", "*.txt", "-dash", ":(top)x", "a\nb", "quote\"", "tab\there", "\u{fc}\u{65e5}\u{672c}"];
    let t = TestRepo::with(&[("plain.txt", "1\n")]);
    // Different texts, or the history would take the files for copies of each other.
    let text = |name: &str| format!("text of {name:?}\n");
    for name in names {
        t.write(name, &text(name));
    }
    t.write("plain.txt", "2\n");
    let mut expected = vec![file("plain.txt", None, Some(Modified))];
    expected.extend(names.map(|n| file(n, None, Some(Untracked))));
    assert_eq!(t.files(), expected);

    t.repo.stage(&list(&names)).unwrap();
    let mut files = t.files();
    files.retain(|f| f.path != "plain.txt");
    assert_eq!(files, names.map(|n| file(n, Some(Added), None)));
    assert_eq!(t.files().len(), names.len() + 1);

    t.repo.commit("Unusual names").unwrap();
    for name in names {
        assert_eq!(t.repo.base_text(name).unwrap().as_deref(), Some(text(name).as_str()), "{name:?}");
        assert_eq!(t.repo.log(Some(name), 5).unwrap().len(), 1, "{name:?}");
        assert_eq!(t.repo.blame(name).unwrap().len(), 1, "{name:?}");
        t.write(name, "2\n");
        assert!(t.repo.diff(name, false).unwrap().ends_with(&format!("-{}+2\n", text(name))), "{name:?}");
    }
    t.repo.stage(&list(&names)).unwrap();
    t.repo.unstage(&list(&["*.txt"])).unwrap();
    assert_eq!(t.files().iter().filter(|f| f.staged.is_some()).count(), names.len() - 1);
}

#[test]
fn reports_conflicts() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["switch", "-q", "-c", "other"]);
    t.write("a", "other\n");
    t.commit_all("Other");
    t.git(&["switch", "-q", "main"]);
    t.write("a", "main\n");
    t.commit_all("Main");
    let merge = std::process::Command::new("git")
        .current_dir(&t.root)
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    assert_eq!(t.files(), [file("a", None, Some(Conflicted))]);
}

#[test]
fn works_before_the_first_commit() {
    let t = TestRepo::empty();
    t.write("a", "1\n");
    let status = t.repo.status().unwrap();
    assert_eq!((status.branch.as_deref(), status.upstream), (Some("main"), None));
    assert_eq!(status.files, [file("a", None, Some(Untracked))]);
    assert_eq!(t.repo.base_text("a").unwrap(), None);
    assert_eq!(t.repo.log(None, 10).unwrap(), []);
    assert_eq!(t.repo.branches().unwrap(), Vec::<String>::new());

    t.repo.stage(&list(&["a"])).unwrap();
    assert_eq!(t.files(), [file("a", Some(Added), None)]);
    assert!(t.repo.diff("a", true).unwrap().ends_with("+1\n"));
    t.repo.unstage(&list(&["a"])).unwrap();
    assert_eq!(t.files(), [file("a", None, Some(Untracked))]);
    t.repo.stage(&list(&["a"])).unwrap();
    let id = t.repo.commit("Start").unwrap();
    assert_eq!(t.repo.log(None, 10).unwrap()[0].id, id);
}

#[test]
fn works_with_a_detached_head() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["switch", "-q", "--detach"]);
    assert_eq!(t.repo.status().unwrap().branch, None);
    t.write("a", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    let id = t.repo.commit("Detached").unwrap();
    assert_eq!(t.git(&["rev-parse", "HEAD"]), id);
    assert!(t.repo.pull().unwrap_err().contains("No branch"));
}

#[test]
fn works_in_a_worktree() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let root = t.base.join("second tree");
    t.git(&["worktree", "add", "-q", "-b", "second", root.to_str().unwrap()]);
    let repo = Repo::find(&root).unwrap();
    assert_eq!(repo.root(), root);
    fs::write(root.join("a"), "2\n").unwrap();
    let status = repo.status().unwrap();
    assert_eq!(status.branch.as_deref(), Some("second"));
    assert_eq!(status.files, [file("a", None, Some(Modified))]);
    assert_eq!(t.files(), []);

    // The saved copy must outlive the worktree.
    let saved = repo.discard(&list(&["a"])).unwrap();
    assert!(saved.starts_with(t.root.join(".git/featherite-discarded")));
    git(&t.root, &["worktree", "remove", root.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(saved.join("a")).unwrap(), "2\n");
}

#[test]
fn reading_does_not_touch_the_repository() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "2\n");
    t.write("new", "1\n");
    // The same content with a new time is what makes git want to refresh its index.
    t.write("b", "1\n");
    let index = fs::read(t.root.join(".git/index")).unwrap();
    // A lock left by another program must not get in the way of reading.
    fs::write(t.root.join(".git/index.lock"), "").unwrap();

    t.repo.status().unwrap();
    for path in ["a", "b", "new"] {
        t.repo.diff(path, false).unwrap();
        t.repo.diff(path, true).unwrap();
        t.repo.base_text(path).unwrap();
    }
    t.repo.log(None, 5).unwrap();
    t.repo.blame("a").unwrap();
    t.repo.show("HEAD").unwrap();
    t.repo.branches().unwrap();
    assert_eq!(fs::read(t.root.join(".git/index")).unwrap(), index);

    assert!(t.repo.stage(&list(&["a"])).unwrap_err().contains("index.lock"));
}

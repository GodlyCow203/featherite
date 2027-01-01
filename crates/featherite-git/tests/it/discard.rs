use std::fs;

use featherite_git::Change::*;

use crate::setup::{file, list, TestRepo};

#[test]
fn saves_every_file_before_restoring_it() {
    let t = TestRepo::with(&[("src/a b", "1\n"), ("gone", "1\n"), ("other", "1\n")]);
    t.write("src/a b", "my work\n");
    t.write("src/new\n\u{e9}", "new work\n");
    t.write("other", "stays\n");
    fs::remove_file(t.root.join("gone")).unwrap();

    let saved = t.repo.discard(&list(&["src/a b", "src/new\n\u{e9}", "gone"])).unwrap();
    assert!(saved.starts_with(t.root.join(".git/featherite-discarded")));
    assert_eq!(fs::read_to_string(saved.join("src/a b")).unwrap(), "my work\n");
    assert_eq!(fs::read_to_string(saved.join("src/new\n\u{e9}")).unwrap(), "new work\n");
    assert!(!saved.join("gone").exists());

    assert_eq!((t.read("src/a b"), t.read("gone")), ("1\n".into(), "1\n".into()));
    assert!(!t.exists("src/new\n\u{e9}"));
    assert_eq!(t.read("other"), "stays\n");
    assert_eq!(t.files(), [file("other", None, Some(Modified))]);
}

#[test]
fn every_call_gets_its_own_folder() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let mut folders = Vec::new();
    for text in ["first\n", "second\n", "third\n"] {
        t.write("a", text);
        let folder = t.repo.discard(&list(&["a"])).unwrap();
        assert_eq!(fs::read_to_string(folder.join("a")).unwrap(), text);
        folders.push(folder);
    }
    folders.dedup();
    assert_eq!(folders.len(), 3);
}

#[test]
fn staged_changes_stay() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "staged\n");
    t.repo.stage(&list(&["a"])).unwrap();
    assert!(t.repo.discard(&list(&["a"])).unwrap_err().contains("no unstaged changes"));
    t.write("a", "later\n");
    t.repo.discard(&list(&["a"])).unwrap();
    assert_eq!(t.read("a"), "staged\n");
    assert_eq!(t.files(), [file("a", Some(Modified), None)]);
}

#[test]
fn discards_a_whole_folder_but_not_its_neighbours() {
    let t = TestRepo::with(&[("src/a", "1\n"), ("src2/a", "1\n"), ("*", "1\n")]);
    for path in ["src/a", "src/deep/new", "src2/a", "*"] {
        t.write(path, "2\n");
    }
    t.repo.discard(&list(&["src"])).unwrap();
    assert_eq!(t.files(), [file("*", None, Some(Modified)), file("src2/a", None, Some(Modified))]);
    t.repo.discard(&list(&["*"])).unwrap();
    assert_eq!(t.files(), [file("src2/a", None, Some(Modified))]);
}

#[test]
fn checks_all_files_before_touching_any() {
    let t = TestRepo::with(&[("a", "1\n"), ("clean", "1\n"), (".gitignore", "ignored\n")]);
    t.write("a", "2\n");
    t.write("ignored", "1\n");
    for bad in ["clean", "unknown", "ignored", "../outside", ""] {
        assert!(t.repo.discard(&list(&["a", bad])).is_err(), "{bad}");
    }
    assert!(t.repo.discard(&[]).is_err());
    assert_eq!(t.read("a"), "2\n");
    assert!(t.exists("ignored"));
    assert!(!t.exists(".git/featherite-discarded"));
}

#[test]
fn forgets_files_that_were_only_announced() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("new", "work\n");
    t.git(&["add", "--intent-to-add", "new"]);
    assert_eq!(t.files(), [file("new", None, Some(Added))]);
    let saved = t.repo.discard(&list(&["new"])).unwrap();
    assert_eq!(fs::read_to_string(saved.join("new")).unwrap(), "work\n");
    assert!(!t.exists("new"));
    assert_eq!(t.files(), []);
}

#[test]
fn works_before_the_first_commit() {
    let t = TestRepo::empty();
    t.write("a", "1\n");
    let saved = t.repo.discard(&list(&["a"])).unwrap();
    assert!(!t.exists("a") && saved.join("a").exists());
}

#[test]
fn leaves_what_took_the_place_of_a_file_or_folder() {
    let t = TestRepo::with(&[("file", "1\n"), ("dir/inner", "1\n")]);
    fs::remove_file(t.root.join("file")).unwrap();
    t.write("file/work", "precious\n");
    fs::remove_dir_all(t.root.join("dir")).unwrap();
    t.write("dir", "precious too\n");
    assert!(t.repo.discard(&list(&["file"])).is_err());
    assert!(t.repo.discard(&list(&["dir/inner"])).is_err());
    assert_eq!(t.read("file/work"), "precious\n");
    assert_eq!(t.read("dir"), "precious too\n");
}

#[test]
fn refuses_repositories_inside_the_repository() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("inner/file", "1\n");
    crate::setup::git(&t.root.join("inner"), &["init", "-q"]);
    assert_eq!(t.files(), [file("inner/", None, Some(Untracked))]);
    assert!(t.repo.discard(&list(&["inner/"])).is_err());
    assert!(t.exists("inner/file"));
}

#[test]
fn a_locked_repository_loses_nothing() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    fs::write(t.root.join(".git/index.lock"), "").unwrap();
    let error = t.repo.discard(&list(&["a"])).unwrap_err();
    assert!(error.contains("index.lock") && error.contains("featherite-discarded"), "{error}");
    assert_eq!(t.read("a"), "2\n");
}

#[cfg(unix)]
#[test]
fn saves_links_as_links() {
    use std::os::unix::fs::symlink;
    let t = TestRepo::with(&[("a", "1\n")]);
    symlink("a", t.root.join("link")).unwrap();
    t.commit_all("Link");
    fs::remove_file(t.root.join("link")).unwrap();
    symlink("/nowhere", t.root.join("link")).unwrap();
    let saved = t.repo.discard(&list(&["link"])).unwrap();
    assert_eq!(fs::read_link(saved.join("link")).unwrap().to_str(), Some("/nowhere"));
    assert_eq!(fs::read_link(t.root.join("link")).unwrap().to_str(), Some("a"));
}

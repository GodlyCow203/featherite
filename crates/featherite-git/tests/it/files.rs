use std::fs;

use featherite_git::Change::*;

use crate::setup::{file, list, TestRepo};

#[test]
fn shows_staged_and_unstaged_changes_apart() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    t.write("a", "3\n");
    assert!(t.repo.diff("a", true).unwrap().ends_with("-1\n+2\n"));
    assert!(t.repo.diff("a", false).unwrap().ends_with("-2\n+3\n"));
}

#[test]
fn the_format_of_a_diff_ignores_settings() {
    let t = TestRepo::with(&[("a", "1\n")]);
    for (key, value) in
        [("color.ui", "always"), ("diff.external", "false"), ("diff.mnemonicPrefix", "true"), ("diff.noprefix", "true")]
    {
        t.git(&["config", key, value]);
    }
    t.write("a", "2\n");
    let diff = t.repo.diff("a", false).unwrap();
    assert!(diff.starts_with("diff --git a/a b/a\n"), "{diff}");
}

#[test]
fn shows_untracked_files_as_new() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("new one", "x\ny\n");
    let diff = t.repo.diff("new one", false).unwrap();
    assert!(diff.contains("new file mode"), "{diff}");
    assert!(diff.ends_with("+x\n+y\n"), "{diff}");
    assert_eq!(t.repo.diff("new one", true).unwrap(), "");
    assert_eq!(t.repo.diff("a", false).unwrap(), "");
}

#[test]
fn treats_a_rename_as_one_change() {
    let t = TestRepo::with(&[("old", "one\ntwo\nthree\nfour\n")]);
    fs::remove_file(t.root.join("old")).unwrap();
    t.write("new", "one\ntwo\nthree\nFOUR\n");
    t.repo.stage(&list(&["old", "new"])).unwrap();
    assert_eq!(t.files(), [file("new", Some(Renamed { from: "old".into() }), None)]);
    let diff = t.repo.diff("new", true).unwrap();
    assert!(diff.contains("rename from old\nrename to new\n"), "{diff}");
    assert!(!diff.contains("+one"), "{diff}");

    t.repo.unstage(&list(&["new"])).unwrap();
    assert_eq!(t.files(), [file("old", None, Some(Deleted)), file("new", None, Some(Untracked))]);
}

#[test]
fn stages_deleted_files_and_whole_folders() {
    let t = TestRepo::with(&[("gone", "1\n"), ("src/a", "1\n"), ("other", "1\n")]);
    fs::remove_file(t.root.join("gone")).unwrap();
    for path in ["src/a", "src/b", "other"] {
        t.write(path, "2\n");
    }
    t.repo.stage(&list(&["gone", "src"])).unwrap();
    assert_eq!(
        t.files(),
        [
            file("gone", Some(Deleted), None),
            file("other", None, Some(Modified)),
            file("src/a", Some(Modified), None),
            file("src/b", Some(Added), None),
        ]
    );
}

#[test]
fn an_empty_list_changes_nothing() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "2\n");
    t.repo.stage(&[]).unwrap();
    assert_eq!(t.files(), [file("a", None, Some(Modified))]);
    t.repo.stage(&list(&["a"])).unwrap();
    t.repo.unstage(&[]).unwrap();
    assert_eq!(t.files(), [file("a", Some(Modified), None)]);
}

#[test]
fn staging_reports_unknown_files() {
    let t = TestRepo::with(&[("a", "1\n")]);
    assert!(t.repo.stage(&list(&["nothing"])).unwrap_err().contains("nothing"));
}

#[test]
fn returns_the_text_of_the_last_commit() {
    let t = TestRepo::with(&[("src/a", "committed \u{e9}\n")]);
    t.write("src/a", "staged\n");
    t.repo.stage(&list(&["src/a"])).unwrap();
    t.write("src/a", "on disk\n");
    t.write("new", "1\n");
    assert_eq!(t.repo.base_text("src/a").unwrap().as_deref(), Some("committed \u{e9}\n"));
    assert_eq!(t.repo.base_text("new").unwrap(), None);
    assert_eq!(t.repo.base_text("src").unwrap(), None);
}

#[test]
fn the_last_version_has_the_line_endings_of_the_working_copy() {
    let t = TestRepo::with(&[(".gitattributes", "*.bat text eol=crlf\n"), ("run.bat", "a\r\nb\r\n")]);
    assert_eq!(t.git(&["cat-file", "-s", "HEAD:run.bat"]), "4");
    assert_eq!(t.repo.base_text("run.bat").unwrap().as_deref(), Some("a\r\nb\r\n"));
}

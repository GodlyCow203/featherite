use crate::setup::{list, TestRepo};

#[test]
fn commits_staged_files_only() {
    let t = TestRepo::with(&[("a", "1\n"), ("b", "1\n")]);
    t.write("a", "2\n");
    t.write("b", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    let id = t.repo.commit("Change a").unwrap();
    assert_eq!(id, t.git(&["rev-parse", "HEAD"]));
    assert_eq!(t.git(&["show", "--format=", "--name-only", "HEAD"]), "a");
    assert_eq!(t.files().len(), 1);
}

#[test]
fn keeps_the_message_and_identity_as_they_are() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.git(&["config", "commit.cleanup", "strip"]);
    t.git(&["config", "i18n.commitEncoding", "ISO-8859-1"]);
    t.write("a", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    let message = "Fix \u{e9} and \u{65e5}\n\n# not a comment\n-- \"quoted\" $HOME";
    t.repo.commit(message).unwrap();
    assert_eq!(t.git(&["log", "-1", "--encoding=UTF-8", "--format=%B"]), message);
    assert_eq!(
        t.git(&["log", "-1", "--format=%an <%ae> %cn <%ce>"]),
        "Ann Example <ann@example.invalid> Ann Example <ann@example.invalid>"
    );
}

#[test]
fn says_why_a_commit_failed() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let before = t.git(&["rev-parse", "HEAD"]);
    assert!(t.repo.commit("Nothing").unwrap_err().contains("nothing to commit"));
    t.write("a", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    assert!(t.repo.commit(" \n").unwrap_err().contains("empty commit message"));
    t.git(&["config", "--unset", "user.name"]);
    t.git(&["config", "--unset", "user.email"]);
    let error = t.repo.commit("No name").unwrap_err();
    assert!(error.contains("user.email"), "{error}");
    assert_eq!(t.git(&["rev-parse", "HEAD"]), before);
}

#[cfg(unix)]
#[test]
fn a_hook_can_refuse_a_commit() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.hook("pre-commit", "echo 'the style check failed'; exit 1");
    t.write("a", "2\n");
    t.repo.stage(&list(&["a"])).unwrap();
    assert_eq!(t.repo.commit("Refused").unwrap_err(), "the style check failed");
    assert_eq!(t.repo.log(None, 5).unwrap().len(), 1);
}

#[test]
fn lists_commits_from_new_to_old() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("b", "1\n");
    t.git(&["add", "b"]);
    let date = "--date=2001-02-03T04:05:06Z";
    t.git(&["commit", "-q", date, "--author=Bo \u{d8} <b@example.invalid>", "-m", "Two\nlines\n\nBody"]);
    let log = t.repo.log(None, 10).unwrap();
    assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["Two lines", "First commit"]);
    assert_eq!((log[0].author.as_str(), log[0].time), ("Bo \u{d8}", 981_173_106));
    assert_eq!(log[0].id, t.git(&["rev-parse", "HEAD"]));
    assert_eq!(t.repo.log(None, 1).unwrap(), log[..1]);
    assert_eq!(t.repo.log(None, 0).unwrap(), []);
    assert_eq!(t.repo.log(Some("a"), 10).unwrap(), log[1..]);
    assert_eq!(t.repo.log(Some("unknown"), 10).unwrap(), []);
}

#[test]
fn the_log_of_a_file_follows_renames() {
    let t = TestRepo::with(&[("old", "one\ntwo\nthree\n")]);
    t.git(&["mv", "old", "new"]);
    t.commit_all("Rename");
    let subjects: Vec<_> = t.repo.log(Some("new"), 10).unwrap().into_iter().map(|c| c.subject).collect();
    assert_eq!(subjects, ["Rename", "First commit"]);
}

#[test]
fn shows_a_commit() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.write("a", "2\n");
    let id = t.commit_all("Second");
    let text = t.repo.show(&id).unwrap();
    assert!(text.starts_with(&format!("commit {id}\nAuthor: Ann Example")), "{text}");
    assert!(text.contains("    Second\n") && text.ends_with("-1\n+2\n"), "{text}");
    assert_eq!(t.repo.show(&id[..10]).unwrap(), text);
}

#[test]
fn ids_cannot_be_options() {
    let t = TestRepo::with(&[("a", "1\n")]);
    let target = t.base.join("written");
    let option = format!("--output={}", target.display());
    for id in [&option, "-1", "", "^HEAD", "unknown", "HEAD:a"] {
        assert!(t.repo.show(id).is_err(), "{id}");
    }
    assert!(!target.exists());
}

#[test]
fn blames_every_line() {
    let t = TestRepo::with(&[("a", "one\n\ttwo\nthree\n")]);
    let first = t.git(&["rev-parse", "HEAD"]);
    t.write("a", "one\n\ttwo\nTHREE\none\n");
    let second = t.commit_all("Louder");
    t.write("a", "one\n\ttwo\nnot yet\nTHREE\none\n");
    let blame = t.repo.blame("a").unwrap();
    let ids: Vec<&str> = blame.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, [&first, &first, blame[2].id.as_str(), &second, &second]);
    assert!(blame[2].is_uncommitted() && !blame[0].is_uncommitted());
    assert_eq!(blame[4], t.repo.log(None, 1).unwrap()[0]);
    assert!(t.repo.blame("unknown").is_err());
}

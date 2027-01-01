use std::{fs, path::PathBuf};

use featherite_git::Repo;

use crate::setup::{git, list, set_identity, TestRepo};

/// A repository with an upstream branch in a bare repository, and a second clone of it.
fn shared() -> (TestRepo, PathBuf, PathBuf) {
    let t = TestRepo::with(&[("a", "1\n"), (".gitignore", "local\n")]);
    let (bare, clone) = (t.base.join("bare.git"), t.base.join("clone"));
    git(&t.base, &["clone", "-q", "--bare", "project", "bare.git"]);
    t.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    t.git(&["fetch", "-q"]);
    t.git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    git(&t.base, &["clone", "-q", "bare.git", "clone"]);
    set_identity(&clone);
    (t, bare, clone)
}

fn commit(t: &TestRepo, path: &str, text: &str) -> String {
    t.write(path, text);
    t.repo.stage(&list(&[path])).unwrap();
    t.repo.commit(&format!("Change {path}")).unwrap()
}

fn commit_and_push(clone: &PathBuf, path: &str, text: &str) -> String {
    fs::write(clone.join(path), text).unwrap();
    git(clone, &["add", "--force", path]);
    git(clone, &["commit", "-q", "-m", "From the clone"]);
    git(clone, &["push", "-q"]);
    git(clone, &["rev-parse", "HEAD"])
}

#[test]
fn pushes_and_counts_commits() {
    let (t, bare, _) = shared();
    let config = t.read(".git/config");
    let id = commit(&t, "a", "2\n");
    let status = t.repo.status().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (1, 0));
    assert!(t.repo.push().unwrap().contains("main -> main"));
    assert_eq!(git(&bare, &["rev-parse", "main"]), id);
    assert_eq!(t.repo.status().unwrap().ahead, 0);
    assert_eq!(t.read(".git/config"), config);
}

#[test]
fn pulls_new_commits() {
    let (t, _, clone) = shared();
    let id = commit_and_push(&clone, "a", "2\n");
    t.repo.pull().unwrap();
    assert_eq!(t.git(&["rev-parse", "HEAD"]), id);
    assert_eq!(t.read("a"), "2\n");
}

#[test]
fn refuses_to_push_or_merge_split_histories() {
    let (t, bare, clone) = shared();
    t.git(&["config", "pull.rebase", "true"]);
    let theirs = commit_and_push(&clone, "b", "1\n");
    let mine = commit(&t, "a", "2\n");
    assert!(t.repo.push().unwrap_err().contains("rejected"));
    assert!(t.repo.pull().unwrap_err().contains("fast-forward"));
    assert_eq!(t.git(&["rev-parse", "HEAD"]), mine);
    assert_eq!(git(&bare, &["rev-parse", "main"]), theirs);
    let status = t.repo.status().unwrap();
    assert_eq!((status.ahead, status.behind), (1, 1));
}

#[test]
fn pulling_never_overwrites_files() {
    let (t, _, clone) = shared();
    commit_and_push(&clone, "local", "from the clone\n");
    t.write("local", "my settings\n");
    assert!(t.repo.pull().unwrap_err().contains("local"));
    assert_eq!(t.read("local"), "my settings\n");
}

#[test]
fn never_forces_a_push_even_if_set_up_that_way() {
    let (t, bare, clone) = shared();
    let theirs = commit_and_push(&clone, "b", "1\n");
    commit(&t, "a", "2\n");
    for (key, value) in
        [("remote.origin.push", "+refs/heads/*:refs/heads/*"), ("remote.origin.mirror", "true")]
    {
        t.git(&["config", key, value]);
        assert!(t.repo.push().unwrap_err().contains("force"), "{key}");
        t.git(&["config", "--unset", key]);
    }
    assert_eq!(git(&bare, &["rev-parse", "main"]), theirs);

    t.git(&["config", "remote.backup.mirror", "true"]);
    assert!(t.repo.push().unwrap_err().contains("rejected"), "only the used remote counts");
}

#[test]
fn explains_a_missing_upstream_branch() {
    let (t, bare, _) = shared();
    t.repo.create_branch("fresh").unwrap();
    t.repo.switch("fresh").unwrap();
    for setting in ["false", "true"] {
        t.git(&["config", "push.autoSetupRemote", setting]);
        let config = t.read(".git/config");
        assert!(t.repo.push().unwrap_err().contains("no upstream branch"));
        assert!(t.repo.pull().unwrap_err().contains("no upstream branch"));
        assert_eq!(t.read(".git/config"), config);
    }
    assert_eq!(git(&bare, &["branch", "--format=%(refname:short)"]), "main");
}

#[test]
fn switching_does_not_set_up_remote_branches() {
    let (t, bare, _) = shared();
    git(&bare, &["branch", "theirs", "main"]);
    t.git(&["fetch", "-q"]);
    let config = t.read(".git/config");
    assert!(t.repo.switch("theirs").is_err());
    assert_eq!(t.read(".git/config"), config);
}

#[cfg(unix)]
#[test]
fn a_hook_can_refuse_a_push() {
    let (t, bare, _) = shared();
    let before = git(&bare, &["rev-parse", "main"]);
    commit(&t, "a", "2\n");
    t.hook("pre-push", "echo 'not on a Friday' >&2; exit 1");
    assert!(t.repo.push().unwrap_err().contains("not on a Friday"));
    assert_eq!(git(&bare, &["rev-parse", "main"]), before);
}

#[test]
fn reports_an_unreachable_remote() {
    let (t, bare, _) = shared();
    fs::remove_dir_all(bare).unwrap();
    commit(&t, "a", "2\n");
    let repo = Repo::find(&t.root).unwrap();
    assert!(repo.push().unwrap_err().contains("bare.git"));
    assert!(repo.pull().unwrap_err().contains("bare.git"));
}

use crate::setup::TestRepo;

#[test]
fn creates_lists_and_switches_branches() {
    let t = TestRepo::with(&[("a", "1\n")]);
    t.repo.create_branch("feature/\u{e9}").unwrap();
    assert_eq!(t.repo.branches().unwrap(), ["feature/\u{e9}", "main"]);
    assert_eq!(t.repo.status().unwrap().branch.as_deref(), Some("main"));
    t.repo.switch("feature/\u{e9}").unwrap();
    assert_eq!(t.repo.status().unwrap().branch.as_deref(), Some("feature/\u{e9}"));
}

#[test]
fn refuses_names_that_are_options_or_invalid() {
    let t = TestRepo::with(&[("a", "1\n")]);
    for name in ["-d", "--force", "-", "", "two words", "a..b"] {
        assert!(t.repo.create_branch(name).is_err(), "{name}");
        assert!(t.repo.switch(name).is_err(), "{name}");
    }
    assert_eq!(t.repo.branches().unwrap(), ["main"]);
    assert!(t.repo.create_branch("main").unwrap_err().contains("already exists"));
}

#[test]
fn switching_never_overwrites_files() {
    let t = TestRepo::with(&[("a", "1\n"), (".gitignore", "local\n")]);
    t.git(&["switch", "-q", "-c", "other"]);
    t.write("a", "2\n");
    t.write("local", "from the branch\n");
    t.git(&["add", "--force", "local"]);
    t.commit_all("Other");
    t.git(&["switch", "-q", "main"]);

    t.write("local", "my settings\n");
    assert!(t.repo.switch("other").unwrap_err().contains("local"));
    assert_eq!(t.read("local"), "my settings\n");
    std::fs::remove_file(t.root.join("local")).unwrap();

    t.write("a", "mine\n");
    assert!(t.repo.switch("other").unwrap_err().contains("would be overwritten"));
    assert_eq!(t.read("a"), "mine\n");
    assert_eq!(t.repo.status().unwrap().branch.as_deref(), Some("main"));
}

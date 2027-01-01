//! Branches and the exchange with other repositories.

use std::time::Duration;

use crate::{run::Git, Repo};

const NETWORK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const SWITCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl Repo {
    /// The local branches. A new repository has none before its first commit.
    pub fn branches(&self) -> Result<Vec<String>, String> {
        let git = Git::read(self.root(), "for-each-ref");
        let out = git.args(["--format=%(refname:lstrip=2)", "refs/heads"]).text()?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    /// Switches to a local branch. Git refuses if that would overwrite any changes.
    pub fn switch(&self, branch: &str) -> Result<(), String> {
        check_name(branch)?;
        // Guessing would set up a branch for a remote one and write that to the config.
        Git::new(self.root(), &[], "switch")
            .args(["--quiet", "--no-guess", "--no-overwrite-ignore", branch])
            .timeout(SWITCH_TIMEOUT)
            .run()
            .map(drop)
    }

    /// Branches of other repositories that have no local one yet, such as
    /// `origin/fix`.
    pub fn remote_branches(&self) -> Result<Vec<String>, String> {
        let local = self.branches()?;
        let git = Git::read(self.root(), "for-each-ref");
        let out = git.args(["--format=%(refname:lstrip=2)", "refs/remotes"]).text()?;
        let new = |name: &&str| {
            name.split_once('/').is_some_and(|(_, branch)| branch != "HEAD" && local.iter().all(|l| l != branch))
        };
        Ok(out.lines().filter(new).map(str::to_owned).collect())
    }

    /// Creates the local branch for one of another repository, and switches to it.
    pub fn switch_to_remote(&self, name: &str) -> Result<(), String> {
        check_name(name)?;
        Git::new(self.root(), &[], "switch")
            .args(["--quiet", "--no-overwrite-ignore", "--track", name])
            .timeout(SWITCH_TIMEOUT)
            .run()
            .map(drop)
    }

    /// Creates a branch at the current commit without switching to it.
    pub fn create_branch(&self, name: &str) -> Result<(), String> {
        check_name(name)?;
        if !self.has_commits()? {
            return Err("A branch can be created after the first commit".to_owned());
        }
        Git::new(self.root(), &[], "branch").args(["--no-track", name]).run().map(drop)
    }

    /// Pushes the way the repository is set up for `git push` and returns git's report.
    pub fn push(&self) -> Result<String, String> {
        let status = self.status()?;
        let branch = status.branch.unwrap_or_default();
        self.refuse_forced_push(&branch)?;
        if status.upstream.is_none() && !branch.is_empty() {
            self.refuse_upstream_setup(&branch)?;
        }
        network(Git::new(self.root(), &[], "push"))
    }

    /// Settings can turn a plain `git push` into a forced one.
    fn refuse_forced_push(&self, branch: &str) -> Result<(), String> {
        let git = Git::read(self.root(), "for-each-ref").args(["--format=%(push:remotename)"]);
        let remote = git.args([format!("refs/heads/{branch}")]).text()?;
        let remote = remote.lines().next().unwrap_or_default();

        let git = Git::read(self.root(), "config");
        let answer = git.args(["-z", "--get-regexp", r"^remote\..*\.(push|mirror)$"]).answer()?;
        // Status 1 means that there are no such settings.
        if !matches!(answer.status.code(), Some(0 | 1)) {
            return Err(answer.explanation());
        }
        let settings = String::from_utf8_lossy(&answer.out);
        let forced = settings.split('\0').filter(|s| !s.is_empty()).any(|setting| {
            let (key, value) = setting.split_once('\n').unwrap_or((setting, "true"));
            let (name, kind) = key["remote.".len()..].rsplit_once('.').unwrap_or_default();
            let dangerous = match kind {
                "push" => value.starts_with('+'),
                _ => !matches!(value.to_lowercase().as_str(), "false" | "no" | "off" | "0" | ""),
            };
            dangerous && (remote.is_empty() || remote == name)
        });
        if forced {
            return Err("This repository is set up to force every push, which can delete commits \
                        of others. Featherite does not do that."
                .to_owned());
        }
        Ok(())
    }

    /// With `push.autoSetupRemote`, git writes the upstream branch to the config.
    /// Git 2.43 ignores an attempt to turn it off for a single push.
    fn refuse_upstream_setup(&self, branch: &str) -> Result<(), String> {
        let git = Git::read(self.root(), "config");
        let answer = git.args(["--type=bool", "--get", "push.autoSetupRemote"]).answer()?;
        if answer.out.starts_with(b"true") {
            return Err(format!(
                "The branch {branch} has no upstream branch. Featherite does not change the git \
                 config, so push it once in a terminal: git push"
            ));
        }
        Ok(())
    }

    /// Fetches and moves the branch forward. Fails if there are own commits
    /// that the upstream branch does not have, instead of merging.
    pub fn pull(&self) -> Result<String, String> {
        let status = self.status()?;
        let Some(branch) = status.branch else {
            return Err("No branch is checked out, so there is nothing to pull into".to_owned());
        };
        if status.upstream.is_none() {
            return Err(format!("The branch {branch} has no upstream branch to pull from"));
        }
        // Not `git pull`, as only `git merge` can be told to keep ignored files.
        let fetched = network(Git::new(self.root(), &[], "fetch"))?;
        let merged = Git::new(self.root(), &[], "merge")
            .args(["--ff-only", "--no-squash", "--no-overwrite-ignore", "--no-autostash", "@{upstream}"])
            .timeout(SWITCH_TIMEOUT)
            .answer()?;
        if !merged.status.success() {
            return Err(merged.explanation());
        }
        let parts = [fetched, merged.messages()];
        Ok(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n"))
    }
}

fn network(git: Git) -> Result<String, String> {
    let answer = git.timeout(NETWORK_TIMEOUT).answer()?;
    if answer.status.success() {
        Ok(answer.messages())
    } else {
        Err(answer.explanation())
    }
}

fn check_name(branch: &str) -> Result<(), String> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err(format!("\"{branch}\" is not a valid branch name"));
    }
    Ok(())
}

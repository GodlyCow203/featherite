//! Runs git on its own thread and keeps the last known state for the window.

use std::{
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

use featherite_git::{Repo, Status};

type Work = Box<dyn FnOnce(&Repo) -> Option<Result<String, String>> + Send>;

enum Job {
    Refresh,
    Base(PathBuf),
    /// Changes the repository, so the state is read again afterwards.
    Do(Work),
}

enum Reply {
    Status(Result<Status, String>),
    Branches(Vec<String>, Vec<String>),
    Base(PathBuf, Option<String>),
    Done(Option<Result<String, String>>),
}

pub enum News {
    /// The committed text of a file, or None if it was never committed.
    Base(PathBuf, Option<String>),
    /// Something was committed, switched or discarded.
    Changed,
}

pub struct Git {
    pub repo: Repo,
    tx: Sender<Job>,
    rx: Receiver<Reply>,
    pub status: Option<Status>,
    pub branches: Vec<String>,
    /// Those without a local branch.
    pub remote_branches: Vec<String>,
    /// Result of the last action, for the panel.
    pub message: Option<Result<String, String>>,
    running: usize,
}

impl Git {
    pub fn start(project: &Path, wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let repo = Repo::find(project)?;
        let (tx, jobs) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let (worker, wake) = (repo.clone(), Arc::new(wake));
        thread::spawn(move || {
            while let Ok(first) = jobs.recv() {
                let batch: Vec<Job> = std::iter::once(first).chain(jobs.try_iter()).collect();
                let mut refresh = false;
                for job in batch {
                    let reply = match job {
                        Job::Refresh => {
                            refresh = true;
                            continue;
                        }
                        Job::Base(path) => {
                            let inside = worker.relative(&path);
                            let text = inside.and_then(|p| worker.base_text(&p).ok().flatten());
                            Reply::Base(path, text)
                        }
                        Job::Do(work) => {
                            refresh = true;
                            Reply::Done(work(&worker))
                        }
                    };
                    let _ = replies.send(reply);
                }
                if refresh {
                    let _ = replies.send(Reply::Status(worker.status()));
                    let (own, others) = (worker.branches(), worker.remote_branches());
                    let _ = replies.send(Reply::Branches(own.unwrap_or_default(), others.unwrap_or_default()));
                }
                wake();
            }
        });
        let git = Self { repo, tx, rx, status: None, branches: Vec::new(), remote_branches: Vec::new(), message: None, running: 0 };
        git.refresh();
        Some(git)
    }

    fn send(&self, job: Job) {
        // Fails only if the thread is gone; the rest of the IDE still works.
        let _ = self.tx.send(job);
    }

    pub fn refresh(&self) {
        self.send(Job::Refresh);
    }

    pub fn ask_base(&self, path: &Path) {
        self.send(Job::Base(path.to_owned()));
    }

    /// Runs an action and shows its result in the panel.
    pub fn act(&mut self, work: impl FnOnce(&Repo) -> Result<String, String> + Send + 'static) {
        self.running += 1;
        self.message = None;
        self.send(Job::Do(Box::new(|repo| Some(work(repo)))));
    }

    /// Runs something that reports its result elsewhere, such as to an AI.
    pub fn quietly(&mut self, work: impl FnOnce(&Repo) + Send + 'static) {
        self.running += 1;
        self.send(Job::Do(Box::new(|repo| {
            work(repo);
            None
        })));
    }

    pub fn is_busy(&self) -> bool {
        self.running > 0
    }

    pub fn poll(&mut self) -> Option<News> {
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Status(Ok(status)) => self.status = Some(status),
                Reply::Branches(own, others) => (self.branches, self.remote_branches) = (own, others),
                Reply::Status(Err(e)) => self.message = Some(Err(e)),
                Reply::Base(path, text) => return Some(News::Base(path, text)),
                Reply::Done(result) => {
                    self.running = self.running.saturating_sub(1);
                    if result.is_some() {
                        self.message = result;
                    }
                    return Some(News::Changed);
                }
            }
        }
        None
    }
}

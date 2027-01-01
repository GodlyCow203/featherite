//! Git for the IDE. Runs the installed `git` program and reads its output.
//!
//! All calls wait for git, so they belong on a background thread. Errors are
//! texts for the user, mostly in git's own words.

mod branches;
mod discard;
mod files;
mod history;
mod lines;
mod repo;
mod run;
mod status;

pub use history::Commit;
pub use lines::{line_changes, LineChange};
pub use repo::Repo;
pub use status::{Change, FileStatus, Status};

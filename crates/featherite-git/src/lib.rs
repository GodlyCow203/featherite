//! Git for the IDE. Runs the installed `git` program and reads its output.

mod lines;

pub use lines::{line_changes, LineChange};

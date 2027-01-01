//! Builds, runs and tests Java projects. Nothing here starts a project's
//! code unless the app passes a command to [`process::Process::start`].

pub mod ansi;
pub mod diagnostics;
pub mod gradle;
mod group;
pub mod javac;
pub mod junit;
pub mod process;
mod temp;

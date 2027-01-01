//! Builds, runs and tests Java projects. Nothing here starts a project's
//! code unless the app passes a command to [`process::Process::start`].

pub mod ansi;
pub mod diagnostics;
pub mod explain;
pub mod gradle;
pub mod highlight;
mod group;
pub mod javac;
pub mod junit;
mod main_class;
pub mod maven;
pub mod process;
pub mod run;
mod temp;
pub mod wrapper;

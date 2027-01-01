//! Lets an AI control the running IDE, and look at its logs when it is not running.
//!
//! The IDE starts a [`Server`] on a private Unix socket. `featherite --mcp` is a
//! separate process that speaks the Model Context Protocol and uses that socket.

// Without Unix sockets only the log is in use.
#![cfg_attr(not(unix), allow(dead_code))]

#[cfg(unix)]
mod client;
pub mod log;
pub mod mcp;
mod paths;
mod server;
#[cfg(test)]
mod testing;
#[cfg(unix)]
mod wire;

pub use server::{Call, Server};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Risk {
    /// Only looks.
    Read,
    /// Changes files or the editor.
    Edit,
    /// Starts programs, or is hard to undo.
    Run,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    /// Words joined by dots, like `file.open` or `file.save_all`.
    pub id: String,
    pub title: String,
    pub description: String,
    /// A JSON Schema object that describes the arguments.
    pub params: serde_json::Value,
    pub risk: Risk,
}

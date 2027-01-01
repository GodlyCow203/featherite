//! The Model Context Protocol server that `featherite --mcp` runs.

use std::{io, path::Path};

#[cfg(unix)]
mod ide;
#[cfg(unix)]
mod protocol;

/// Serves MCP on stdin and stdout until stdin closes. Works without a running
/// IDE. Nothing else in the process may print to stdout.
pub fn run_stdio(project: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return protocol::run_stdio(project);
    #[cfg(not(unix))]
    {
        let _ = project;
        let message = "AI control needs Unix sockets and is not available on this system yet";
        Err(io::Error::new(io::ErrorKind::Unsupported, message))
    }
}

/// `file.save_all` becomes `file_save__all`, because many clients don't allow
/// dots. `None` for ids where this could not be undone, or that are taken.
#[cfg(unix)]
/// The name that AI clients see for a command: `file.open` is `file_open`.
pub fn tool_name(id: &str) -> Option<String> {
    let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let valid = id.split('.').all(|word| {
        edge(word.chars().next())
            && edge(word.chars().last())
            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    });
    let name = id.replace('_', "__").replace('.', "_");
    (valid && name.len() <= 64 && !ide::OWN_TOOLS.contains(&name.as_str())).then_some(name)
}

/// The id that `tool_name` made this name from.
#[cfg(unix)]
pub(crate) fn command_id(name: &str) -> String {
    name.split("__").map(|part| part.replace('_', ".")).collect::<Vec<_>>().join("_")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn tool_names_can_be_turned_back() {
        assert_eq!(tool_name("file.open").unwrap(), "file_open");
        assert_eq!(tool_name("file.save_all").unwrap(), "file_save__all");
        for id in ["file.open", "file.save_all", "a.b_c.d-e", "a__b.c", "a___b", "quit"] {
            assert_eq!(command_id(&tool_name(id).unwrap()), id);
        }
        let long = "a".repeat(65);
        for id in ["", ".", "a.", "a._b", "a_.b", "a b", "é", "ide.status", long.as_str()] {
            assert_eq!(tool_name(id), None, "{id}");
        }
    }
}

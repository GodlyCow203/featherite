//! `featherite --rescue`: help from Claude in the terminal, for when the
//! window does not open or keeps crashing. Needs nothing from the window.

use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const LOG_LINES: usize = 200;

pub fn run(project: &Path) -> ExitCode {
    let log = featherite_control::log::recent(project, LOG_LINES)
        .unwrap_or_else(|e| format!("There is no log for this project: {e}"));
    println!("Starting Claude Code with the log of {}.", project.display());
    println!("It asks before it changes anything.\n");
    match command(Path::new("claude"), project, &log).status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            eprintln!("Claude Code is not installed. This is the log:\n\n{log}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("Can't start Claude Code: {e}. This is the log:\n\n{log}");
            ExitCode::FAILURE
        }
    }
}

/// An ordinary Claude Code session, with its normal permission questions.
fn command(claude: &Path, project: &Path, log: &str) -> Command {
    let program = env::current_exe().unwrap_or_else(|_| PathBuf::from("featherite"));
    let server = serde_json::json!({
        "mcpServers": {"featherite": {"command": program, "args": ["--mcp", project]}}
    });
    let mut command = Command::new(claude);
    command
        .current_dir(project)
        .arg(featherite_ai::rescue_prompt(project, log))
        .arg("--mcp-config")
        .arg(server.to_string());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_gets_the_log_and_the_ide_tools_but_no_extra_rights() {
        let command = command(Path::new("claude"), Path::new("/p"), "the window closed");
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args[0].contains("the window closed"));
        assert_eq!(args[1], "--mcp-config");
        let server: serde_json::Value = serde_json::from_str(&args[2]).unwrap();
        assert_eq!(server["mcpServers"]["featherite"]["args"], serde_json::json!(["--mcp", "/p"]));
        assert_eq!(args.len(), 3, "permissions stay as the user has them");
        assert_eq!(command.get_current_dir(), Some(Path::new("/p")));
    }
}

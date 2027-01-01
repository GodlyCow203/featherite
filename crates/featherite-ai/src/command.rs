//! Finds the `claude` program and decides which flags it gets.

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use serde_json::json;

use crate::{prompt, Options, SERVER};

const PROGRAM: &str = if cfg!(windows) { "claude.exe" } else { "claude" };

pub(crate) fn find_program() -> Option<PathBuf> {
    let on_path = env::var_os("PATH");
    let on_path = on_path.iter().flat_map(env::split_paths);
    // A program started from the desktop often misses the PATH that terminals have.
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let usual = home.iter().flat_map(|h| [h.join(".local/bin"), h.join(".claude/local")]);
    let usual = usual.chain(["/usr/local/bin".into(), "/opt/homebrew/bin".into()]);
    find_in(on_path.chain(usual))
}

fn find_in(folders: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    // Relative entries would depend on the folder the IDE was started in.
    folders.filter(|f| f.is_absolute()).map(|f| f.join(PROGRAM)).find(|p| is_program(p))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

/// See [`Options`] for what the combinations mean.
pub(crate) fn arguments(options: &Options, project: &Path, session: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--print",
        "--output-format=stream-json",
        "--verbose",
        "--include-partial-messages",
        "--restricted",
        "--permission-mode=dontAsk",
        "--permission-prompts=none",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-chrome",
    ]
    .map(OsString::from)
    .into();

    let mut tools = vec!["Read", "Glob", "Grep"];
    let mut allowed: Vec<String> = vec![];
    if options.may_edit {
        tools.extend(["Edit", "Write"]);
        allowed.extend(["Edit".into(), "Write".into()]);
        if options.may_run {
            tools.push("Bash");
            allowed.push("Bash".into());
        }
    }
    let mut denied = vec![];
    if options.control {
        let ide = &options.ide_tools;
        for (names, on) in
            [(&ide.read, true), (&ide.edit, options.may_edit), (&ide.run, options.may_run)]
        {
            let names = names.iter().filter(|name| is_tool_name(name));
            let names = names.map(|name| format!("mcp__{SERVER}__{name}"));
            if on { allowed.extend(names) } else { denied.extend(names) }
        }
        args.push(format!("--mcp-config={}", mcp_config(options, project)).into());
    }
    args.push(format!("--tools={}", tools.join(",")).into());
    if !allowed.is_empty() {
        args.push(format!("--allowedTools={}", allowed.join(",")).into());
    }
    if !denied.is_empty() {
        args.push(format!("--disallowedTools={}", denied.join(",")).into());
    }
    args.push(format!("--append-system-prompt={}", prompt::SYSTEM).into());
    for (flag, value) in [("model", &options.model), ("effort", &options.effort)] {
        if let Some(value) = value.as_deref().filter(|v| is_choice(v)) {
            args.push(format!("--{flag}={value}").into());
        }
    }
    if let Some(session) = session {
        args.push(format!("--resume={session}").into());
    }
    args
}

fn is_choice(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || "-._[]".contains(c))
}

/// Anything else, such as `*` or a comma, could allow more than one tool.
fn is_tool_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn mcp_config(options: &Options, project: &Path) -> String {
    let server = json!({
        "type": "stdio",
        "command": options.ide_executable.to_string_lossy(),
        "args": ["--mcp", project.to_string_lossy()],
    });
    json!({ "mcpServers": { SERVER: server } }).to_string()
}

/// The line that connects an ordinary Claude Code session to the IDE.
///
/// It enters the project first, because Claude Code remembers the server for the folder the
/// command runs in.
pub fn setup_command(ide_executable: &Path, project: &Path) -> String {
    let (ide, project) = (quoted(ide_executable), quoted(project));
    format!("cd {project} && claude mcp add {SERVER} -- {ide} --mcp {project}")
}

fn quoted(path: &Path) -> String {
    let path = path.to_string_lossy();
    let plain = |c: char| c.is_alphanumeric() || "/._-+:".contains(c) || (cfg!(windows) && c == '\\');
    if !path.is_empty() && path.chars().all(plain) {
        path.into_owned()
    } else if cfg!(windows) {
        format!("\"{path}\"")
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IdeTools;

    fn options(control: bool, may_edit: bool, may_run: bool) -> Options {
        let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        Options {
            ide_executable: "/opt/Feather \"ite\"/featherite".into(),
            control,
            may_edit,
            may_run,
            ide_tools: IdeTools {
                read: names(&["ide_status", "file_open"]),
                edit: names(&["editor_replace"]),
                run: names(&["build_run"]),
            },
            model: None,
            effort: None,
        }
    }

    fn flags(options: &Options) -> Vec<String> {
        let args = arguments(options, Path::new("/work/app"), None);
        args.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    fn value<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
        flags.iter().find_map(|f| f.strip_prefix(name)?.strip_prefix('='))
    }

    #[test]
    fn each_combination_allows_exactly_its_tools() {
        const READ: &str = "Read,Glob,Grep";
        const IDE: &str = "mcp__featherite__ide_status,mcp__featherite__file_open";
        const REPLACE: &str = "mcp__featherite__editor_replace";
        const RUN: &str = "mcp__featherite__build_run";
        let cases = [
            ((false, false, false), READ.to_owned(), None, None),
            ((false, false, true), READ.to_owned(), None, None),
            ((false, true, false), format!("{READ},Edit,Write"), Some("Edit,Write".into()), None),
            (
                (false, true, true),
                format!("{READ},Edit,Write,Bash"),
                Some("Edit,Write,Bash".into()),
                None,
            ),
            ((true, false, false), READ.into(), Some(IDE.into()), Some(format!("{REPLACE},{RUN}"))),
            ((true, false, true), READ.into(), Some(format!("{IDE},{RUN}")), Some(REPLACE.into())),
            (
                (true, true, false),
                format!("{READ},Edit,Write"),
                Some(format!("Edit,Write,{IDE},{REPLACE}")),
                Some(RUN.into()),
            ),
            (
                (true, true, true),
                format!("{READ},Edit,Write,Bash"),
                Some(format!("Edit,Write,Bash,{IDE},{REPLACE},{RUN}")),
                None,
            ),
        ];
        for ((control, edit, run), tools, allowed, denied) in cases {
            let flags = flags(&options(control, edit, run));
            let case = format!("control {control}, edit {edit}, run {run}");
            assert_eq!(value(&flags, "--tools"), Some(tools.as_str()), "{case}");
            assert_eq!(value(&flags, "--allowedTools"), allowed.as_deref(), "{case}");
            assert_eq!(value(&flags, "--disallowedTools"), denied.as_deref(), "{case}");
            assert_eq!(value(&flags, "--mcp-config").is_some(), control, "{case}");
        }
    }

    #[test]
    fn permission_checks_are_never_skipped() {
        for bits in 0..8 {
            let flags = flags(&options(bits & 1 > 0, bits & 2 > 0, bits & 4 > 0));
            for needed in ["--restricted", "--permission-mode=dontAsk", "--strict-mcp-config"] {
                assert!(flags.iter().any(|f| f == needed), "{needed}");
            }
            assert!(!flags.iter().any(|f| f.contains("dangerously") || f.contains("bypass")));
        }
    }

    #[test]
    fn model_and_effort_are_passed_on() {
        let mut options = options(true, false, false);
        assert!(!flags(&options).iter().any(|f| f.starts_with("--model") || f.starts_with("--effort")));
        (options.model, options.effort) = (Some("claude-opus-5-6[1m]".into()), Some("high".into()));
        let all = flags(&options);
        assert_eq!((value(&all, "--model"), value(&all, "--effort")), (Some("claude-opus-5-6[1m]"), Some("high")));
        options.model = Some("opus --dangerously-skip-permissions".into());
        assert_eq!(value(&flags(&options), "--model"), None);
    }

    #[test]
    fn a_tool_name_cannot_allow_more_than_itself() {
        let mut options = options(true, false, false);
        options.ide_tools.read = ["*", "a,Bash", "", "Bash(ls)", "ok"].map(String::from).into();
        let flags = flags(&options);
        assert_eq!(value(&flags, "--allowedTools"), Some("mcp__featherite__ok"));
    }

    #[test]
    fn the_server_is_started_for_the_project() {
        let flags = flags(&options(true, false, false));
        let config: serde_json::Value =
            serde_json::from_str(value(&flags, "--mcp-config").unwrap()).unwrap();
        let server = &config["mcpServers"]["featherite"];
        assert_eq!(server["command"], "/opt/Feather \"ite\"/featherite");
        assert_eq!(server["args"], json!(["--mcp", "/work/app"]));
    }

    #[test]
    #[cfg(unix)]
    fn the_setup_line_survives_a_shell() {
        assert_eq!(
            setup_command(Path::new("/opt/featherite"), Path::new("/work/app")),
            "cd /work/app && claude mcp add featherite -- /opt/featherite --mcp /work/app"
        );
        assert_eq!(
            setup_command(Path::new("/opt/f"), Path::new("/work/it's $mine")),
            r"cd '/work/it'\''s $mine' && claude mcp add featherite -- /opt/f --mcp '/work/it'\''s $mine'"
        );
    }

    #[test]
    #[cfg(unix)]
    fn finds_only_programs_in_absolute_folders() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let found = find_in([fixtures.clone(), fixtures.join("bin")].into_iter());
        assert_eq!(found, Some(fixtures.join("bin/claude")));
        assert_eq!(find_in([PathBuf::from("tests/fixtures/bin")].into_iter()), None);
    }
}

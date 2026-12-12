//! Put the caller inside Claude Code, running in a tmux session dedicated to
//! the current directory: one session per directory, reused when it already
//! exists, with Remote Control enabled and history resumed when there is any.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Session name for `dir`: tmux treats dots and colons as target separators.
fn session_name(dir_name: &str) -> String {
    dir_name.replace(['.', ':'], "-")
}

/// Claude's per-directory history slug: every non-alphanumeric char becomes a dash.
fn history_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// True if Claude has stored history for this directory.
fn has_history(history_dir: &Path) -> bool {
    std::fs::read_dir(history_dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
    })
}

fn has_command(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| dir.join(cmd).is_file())
    })
}

/// Runs tmux with `args`, returning true on success and discarding its output.
fn tmux_quiet(args: &[&str]) -> bool {
    Command::new("tmux")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn main() {
    let cwd = std::env::current_dir().unwrap_or_default();
    let cwd_str = cwd.to_string_lossy().into_owned();
    let name = cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_string());
    let session = session_name(&name);
    let target = format!("={session}");

    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.claude")
    });
    let history_dir = Path::new(&config_dir)
        .join("projects")
        .join(history_slug(&cwd_str));

    let passthrough: Vec<String> = std::env::args().skip(1).collect();
    let mut claude_args: Vec<String> = Vec::new();
    if has_history(&history_dir) {
        claude_args.push("--continue".to_string());
    }
    claude_args.extend(["-n".to_string(), name.clone()]);
    claude_args.extend(["--remote-control".to_string(), name]);
    claude_args.extend(passthrough);

    // No tmux at all: the session is out of reach, so just run Claude here.
    if !has_command("tmux") {
        let err = Command::new("claude").args(&claude_args).exec();
        eprintln!("tcla: impossibile eseguire claude: {err}");
        std::process::exit(127);
    }

    if !tmux_quiet(&["has-session", "-t", &target]) {
        // Detached, so that attaching and switching below are a single path.
        let mut args = vec!["new-session", "-d", "-s", &session, "-c", &cwd_str, "claude"];
        let owned: Vec<&str> = claude_args.iter().map(String::as_str).collect();
        args.extend(&owned);
        tmux_quiet(&args);
    } else if let Some(pane) = idle_pane(&target) {
        // The session outlived its Claude process (or never ran one): restart
        // Claude in place rather than dropping the caller into a bare shell.
        let mut args = vec!["respawn-pane", "-k", "-t", &pane, "-c", &cwd_str, "claude"];
        let owned: Vec<&str> = claude_args.iter().map(String::as_str).collect();
        args.extend(&owned);
        tmux_quiet(&args);
    }

    // Already inside tmux: move the current client instead of nesting sessions.
    let action = if std::env::var_os("TMUX").is_some() {
        "switch-client"
    } else {
        "attach-session"
    };
    let err = Command::new("tmux").args([action, "-t", &target]).exec();
    eprintln!("tcla: impossibile eseguire tmux: {err}");
    std::process::exit(127);
}

/// First pane of `target` when it is **not** running Claude, else `None`.
fn idle_pane(target: &str) -> Option<String> {
    let out = Command::new("tmux")
        .args([
            "list-panes",
            "-t",
            target,
            "-F",
            "#{pane_id} #{pane_current_command}",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let first = String::from_utf8_lossy(&out.stdout).lines().next()?.to_string();
    let (id, cmd) = first.split_once(' ')?;
    (!cmd.contains("claude")).then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_name_replaces_tmux_separators() {
        assert_eq!(session_name("dawn"), "dawn");
        assert_eq!(session_name("my.proj"), "my-proj");
        assert_eq!(session_name("a:b.c"), "a-b-c");
    }

    #[test]
    fn history_slug_matches_claude_layout() {
        assert_eq!(
            history_slug("/home/davidelancini/0Projects/dawn"),
            "-home-davidelancini-0Projects-dawn"
        );
        assert_eq!(history_slug("/a/b-c.d"), "-a-b-c-d");
    }
}

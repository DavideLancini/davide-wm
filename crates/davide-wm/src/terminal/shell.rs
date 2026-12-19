//! Shell integration (the bash hook) and the command history behind the
//! suggestions: bash's own files, read once, and an own log that keeps
//! every command for good.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use term::history::{self, Counts, History};

const HOOK: &str = include_str!("integration.bash");

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `$XDG_DATA_HOME/davide-wm`, by default `~/.local/share/davide-wm`.
fn data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| home().map(|h| h.join(".local/share")))?;
    Some(base.join("davide-wm"))
}

fn log_path(data: &Path) -> PathBuf {
    data.join("history")
}

/// Whether `shell` is bash, the only shell the hook is written for.
pub fn is_bash(shell: &str) -> bool {
    Path::new(shell).file_name().is_some_and(|n| n == "bash")
}

/// The file bash is started with (`--rcfile`) in a new terminal, written
/// if it is not there or differs.
pub fn integration() -> Option<PathBuf> {
    install_hook(&data_dir()?).ok()
}

fn install_hook(data: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(data)?;
    let path = data.join("integration.bash");
    if std::fs::read_to_string(&path).is_ok_and(|s| s == HOOK) {
        return Ok(path);
    }
    let tmp = data.join(format!("integration.bash.{}", std::process::id()));
    std::fs::write(&tmp, HOOK)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// The index of every command known: each `~/.bash_history*` (bash leaves
/// copies behind) and the log.
pub fn load_history() -> History {
    match (home(), data_dir()) {
        (Some(h), Some(d)) => load_from(&h, &d),
        _ => History::default(),
    }
}

fn load_from(home: &Path, data: &Path) -> History {
    let mut sources: Vec<Counts> = Vec::new();
    for e in std::fs::read_dir(home).into_iter().flatten().flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().starts_with(".bash_history") || !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let mtime = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        if let Ok(b) = std::fs::read(e.path()) {
            sources.push(history::parse_bash(&String::from_utf8_lossy(&b), mtime));
        }
    }
    if let Ok(b) = std::fs::read(log_path(data)) {
        sources.push(history::parse_log(&String::from_utf8_lossy(&b)));
    }
    History::from_sources(sources)
}

/// Adds a run to the log (owner-only, never trimmed).
pub fn append_log(line: &str, when: i64) {
    if let Some(d) = data_dir() {
        let _ = append_to(&d, line, when);
    }
}

fn append_to(data: &Path, line: &str, when: i64) -> std::io::Result<()> {
    std::fs::create_dir_all(data)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(log_path(data))?;
    f.write_all(history::log_line(line, when).as_bytes())
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("davide-wm-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn history_is_every_bash_file_plus_the_log() {
        let dir = fixture("load");
        let (home, data) = (dir.join("home"), dir.join("data"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".bash_history"), "ls\nls -l\nls -l\n").unwrap();
        std::fs::write(home.join(".bash_history-123.tmp"), "make all\n").unwrap();
        std::fs::write(home.join(".bashrc"), "ls -never\n").unwrap();
        append_to(&data, "make test", 10).unwrap();
        append_to(&data, "make test", 11).unwrap();
        append_to(&data, " hidden", 12).ok();
        let h = load_from(&home, &data);
        assert_eq!(h.len(), 4);
        assert_eq!(h.suggest("ls"), Some(" -l"));
        assert_eq!(h.suggest("make "), Some("test"));
        let mode = std::fs::metadata(log_path(&data)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_found_is_an_empty_history() {
        let dir = fixture("empty");
        assert!(load_from(&dir.join("nohome"), &dir.join("nodata")).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_hook_is_installed_once_and_replaced_when_it_changes() {
        let dir = fixture("hook");
        let p = install_hook(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), HOOK);
        std::fs::write(&p, "old").unwrap();
        assert_eq!(install_hook(&dir).unwrap(), p);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), HOOK);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_bash_gets_the_hook() {
        assert!(is_bash("/usr/bin/bash"));
        assert!(is_bash("bash"));
        assert!(!is_bash("/usr/bin/fish"));
        assert!(!is_bash("/bin/zsh"));
    }
}

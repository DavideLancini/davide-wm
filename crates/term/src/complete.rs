//! What to show after the cursor at a prompt, from three sources in
//! priority order: what Tab would fill for files and directories, the most
//! used history line that starts with the text, and any command that can
//! be run (for the first word only).
//!
//! The one place in the engine that reads the file system: directories are
//! read once and kept (looked at again after `recheck`, and only re-read
//! when their mtime moved), `$PATH` is scanned once per value.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::history::History;

const MAX_ENTRIES: usize = 5000;
const MAX_CANDIDATES: usize = 64;
const MAX_CACHED: usize = 32;
/// Words that run what follows them.
const PREFIXES: [&str; 8] = ["sudo", "doas", "time", "env", "command", "exec", "nohup", "nice"];

/// What the shell of the terminal looks like.
pub struct Env<'a> {
    pub cwd: &'a Path,
    pub home: &'a Path,
    /// The shell's `$PATH`.
    pub path: &'a str,
    /// Aliases, functions, builtins and keywords of the shell, sorted.
    pub names: &'a [String],
}

struct Dir {
    mtime: Option<SystemTime>,
    checked: Instant,
    /// Sorted names, directories flagged.
    entries: Vec<(String, bool)>,
}

struct Bin {
    dir: PathBuf,
    mtime: Option<SystemTime>,
    names: Vec<String>,
}

struct Bins {
    checked: Instant,
    dirs: Vec<Bin>,
    names: Vec<String>,
}

pub struct Completer {
    dirs: HashMap<PathBuf, Dir>,
    bins: HashMap<String, Bins>,
    /// How long what was read counts as current without looking at the
    /// directory again.
    pub recheck: Duration,
}

impl Default for Completer {
    fn default() -> Completer {
        Completer { dirs: HashMap::new(), bins: HashMap::new(), recheck: Duration::from_secs(1) }
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

struct Parsed<'a> {
    /// Words of the last command, the one being typed included.
    words: Vec<&'a str>,
    /// The word being typed, as typed; empty after a space.
    word: &'a str,
    quoted: bool,
}

/// Splits the text into the words of its last command (after `|`, `&`,
/// `;` or `(`), honouring backslashes and quotes.
fn parse(text: &str) -> Parsed<'_> {
    let mut words = Vec::new();
    let mut start = None;
    let (mut quote, mut esc) = (None, false);
    for (i, c) in text.char_indices() {
        if std::mem::take(&mut esc) {
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if q == '"' && c == '\\' {
                esc = true;
            }
            continue;
        }
        match c {
            '\\' => {
                start.get_or_insert(i);
                esc = true;
            }
            '\'' | '"' => {
                start.get_or_insert(i);
                quote = Some(c);
            }
            c if c.is_whitespace() => {
                if let Some(s) = start.take() {
                    words.push(&text[s..i]);
                }
            }
            '|' | '&' | ';' | '(' => {
                start = None;
                words.clear();
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    let word = start.map_or("", |s| &text[s..]);
    if !word.is_empty() {
        words.push(word);
    }
    Parsed { words, word, quoted: quote.is_some() }
}

fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// Whether the word being typed is the command itself.
fn is_command_word(p: &Parsed) -> bool {
    let cur = if p.word.is_empty() { p.words.len() } else { p.words.len() - 1 };
    let mut cmd = 0;
    while cmd < cur && cmd < p.words.len() && (PREFIXES.contains(&p.words[cmd]) || is_assignment(p.words[cmd])) {
        cmd += 1;
    }
    cur == cmd
}

fn unescape(w: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = w.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            out.push(it.next()?);
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Backslashes in front of what bash would escape in a file name.
fn escape(s: &str, at_start: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        if " \t\n!\"#$&'()*;<>?[\\]^`{|}".contains(c) || (c == '~' && at_start && i == 0) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn common_prefix<'a>(names: &[&'a str]) -> &'a str {
    let Some(first) = names.first() else { return "" };
    let mut end = first.len();
    for n in &names[1..] {
        end = end.min(first.bytes().zip(n.bytes()).take_while(|(a, b)| a == b).count());
    }
    while !first.is_char_boundary(end) {
        end -= 1;
    }
    &first[..end]
}

impl Completer {
    /// The rest of the line to show after `text`, if anything.
    pub fn suggest(&mut self, text: &str, env: &Env, history: &History) -> Option<String> {
        if text.is_empty() {
            return None;
        }
        let hist = || history.suggest(text).map(str::to_string);
        let p = parse(text);
        if p.quoted {
            return hist();
        }
        let path_like = p.word.contains('/');
        if is_command_word(&p) {
            if path_like {
                self.files(p.word, env, history).or_else(hist)
            } else {
                hist().or_else(|| self.commands(p.word, env))
            }
        } else if p.word.is_empty() {
            hist().or_else(|| self.files(p.word, env, history))
        } else {
            self.files(p.word, env, history).or_else(hist)
        }
    }

    fn dir_entries(&mut self, dir: &Path) -> &[(String, bool)] {
        let now = Instant::now();
        let fresh = match self.dirs.get_mut(dir) {
            Some(d) if now.duration_since(d.checked) < self.recheck => true,
            Some(d) if d.mtime.is_some() && d.mtime == mtime(dir) => {
                d.checked = now;
                true
            }
            _ => false,
        };
        if !fresh {
            if self.dirs.len() >= MAX_CACHED {
                self.dirs.clear();
            }
            let mut entries: Vec<(String, bool)> = Vec::new();
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten().take(MAX_ENTRIES) {
                let Ok(name) = e.file_name().into_string() else { continue };
                let is_dir = match e.file_type() {
                    Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()),
                    Ok(t) => t.is_dir(),
                    Err(_) => false,
                };
                entries.push((name, is_dir));
            }
            entries.sort_unstable();
            self.dirs.insert(dir.to_path_buf(), Dir { mtime: mtime(dir), checked: now, entries });
        }
        &self.dirs[dir].entries
    }

    /// What Tab would add to the path being typed.
    fn files(&mut self, raw: &str, env: &Env, history: &History) -> Option<String> {
        if raw.contains(['\'', '"']) {
            return None;
        }
        let w = unescape(raw)?;
        let (dir_part, prefix) = match w.rfind('/') {
            Some(i) => (&w[..=i], &w[i + 1..]),
            None => ("", &w[..]),
        };
        if dir_part.is_empty() && w.starts_with(['~', '$']) {
            return None;
        }
        let dir = if dir_part.is_empty() {
            env.cwd.to_path_buf()
        } else if let Some(r) = dir_part.strip_prefix("~/") {
            env.home.join(r)
        } else if let Some(r) = dir_part.strip_prefix("$HOME/").or_else(|| dir_part.strip_prefix("${HOME}/")) {
            env.home.join(r)
        } else if dir_part.starts_with(['~', '$']) {
            return None;
        } else if dir_part.starts_with('/') {
            PathBuf::from(dir_part)
        } else {
            env.cwd.join(dir_part)
        };
        let hidden = prefix.starts_with('.');
        let cands: Vec<String> = self
            .dir_entries(&dir)
            .iter()
            .filter(|(n, _)| n.starts_with(prefix) && (hidden || !n.starts_with('.')))
            .map(|(n, d)| if *d { format!("{n}/") } else { n.clone() })
            .filter(|c| c.len() > prefix.len())
            .take(MAX_CANDIDATES)
            .collect();
        if cands.is_empty() {
            return None;
        }
        let refs: Vec<&str> = cands.iter().map(String::as_str).collect();
        let common = common_prefix(&refs);
        let rest = if common.len() > prefix.len() {
            &common[prefix.len()..]
        } else {
            let score = |c: &String| history.mentions(&format!("{dir_part}{}", escape(c.trim_end_matches('/'), false)));
            let best = cands.iter().enumerate().max_by_key(|(i, c)| (score(c), std::cmp::Reverse(*i))).map(|(_, c)| c)?;
            &best[prefix.len()..]
        };
        Some(escape(rest, raw.is_empty()))
    }

    fn bins(&mut self, path: &str) -> &[String] {
        let now = Instant::now();
        let recheck = self.recheck;
        if self.bins.len() >= 8 && !self.bins.contains_key(path) {
            self.bins.clear();
        }
        let b = self.bins.entry(path.to_string()).or_insert_with(|| Bins {
            checked: now - recheck - Duration::from_secs(1),
            dirs: path.split(':').filter(|d| !d.is_empty()).map(|d| Bin { dir: PathBuf::from(d), mtime: None, names: Vec::new() }).collect(),
            names: Vec::new(),
        });
        if now.duration_since(b.checked) >= recheck {
            b.checked = now;
            let mut changed = false;
            for d in &mut b.dirs {
                let m = mtime(&d.dir);
                if m.is_some() && m == d.mtime {
                    continue;
                }
                d.mtime = m;
                d.names = std::fs::read_dir(&d.dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_file() || t.is_symlink()))
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect();
                changed = true;
            }
            if changed {
                let mut all: Vec<String> = b.dirs.iter().flat_map(|d| d.names.iter().cloned()).collect();
                all.sort_unstable();
                all.dedup();
                b.names = all;
            }
        }
        &b.names
    }

    /// The shortest command (then alphabetically first) that starts with
    /// `word`: an executable in `$PATH`, or a name of the shell.
    fn commands(&mut self, word: &str, env: &Env) -> Option<String> {
        if word.is_empty() || word.contains(['\\', '\'', '"', '$']) {
            return None;
        }
        let plain = |n: &&String| !n.contains(|c: char| c.is_whitespace() || c.is_control() || "!\"#$&'()*;<>?[\\]^`{|}".contains(c));
        let bins = self.bins(env.path);
        let best = bins.iter().chain(env.names).filter(|n| n.starts_with(word) && n.len() > word.len()).filter(plain).min_by(|a, b| (a.len(), *a).cmp(&(b.len(), *b)))?;
        Some(best[word.len()..].to_string())
    }
}

/// What one press of Right takes of the suggestion: the rest of the
/// current word with the spaces after it, or one path component with its
/// slash.
pub fn next_chunk(rest: &str) -> &str {
    let mut it = rest.char_indices().peekable();
    while it.next_if(|(_, c)| *c == ' ' || *c == '/').is_some() {}
    while let Some((_, c)) = it.peek().copied() {
        if c == ' ' || c == '/' {
            break;
        }
        it.next();
        if c == '\\' {
            it.next();
        }
    }
    match it.peek().copied() {
        Some((_, '/')) => {
            it.next();
        }
        Some((_, ' ')) => while it.next_if(|(_, c)| *c == ' ').is_some() {},
        _ => {}
    }
    it.peek().map_or(rest, |(i, _)| &rest[..*i])
}

/// Names for the engine from the shell hook: space separated, anything
/// odd dropped, sorted and unique.
pub(crate) fn parse_names(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text.split(' ').filter(|n| n.starts_with(|c: char| c.is_alphanumeric()) && n.len() <= 128 && !n.contains(char::is_control)).map(str::to_string).collect();
    v.sort_unstable();
    v.dedup();
    v.truncate(20_000);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::parse_bash;
    use std::fs;

    struct Fx {
        root: PathBuf,
    }

    impl Fx {
        fn new(name: &str) -> Fx {
            let root = std::env::temp_dir().join(format!("davide-term-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("home")).unwrap();
            fs::create_dir_all(root.join("cwd")).unwrap();
            fs::create_dir_all(root.join("bin")).unwrap();
            Fx { root }
        }
        fn touch(&self, rel: &str) {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        fn mkdir(&self, rel: &str) {
            fs::create_dir_all(self.root.join(rel)).unwrap();
        }
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn run(fx: &Fx, c: &mut Completer, text: &str, hist: &str, names: &[&str]) -> Option<String> {
        let h = History::from_sources([parse_bash(hist, 1)]);
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let (cwd, home) = (fx.root.join("cwd"), fx.root.join("home"));
        let path = fx.root.join("bin").to_string_lossy().into_owned();
        c.recheck = Duration::ZERO;
        c.suggest(text, &Env { cwd: &cwd, home: &home, path: &path, names: &names }, &h)
    }

    #[test]
    fn files_complete_to_the_common_prefix() {
        let fx = Fx::new("lcp");
        fx.touch("cwd/report-2024.txt");
        fx.touch("cwd/report-2025.txt");
        fx.touch("cwd/other");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "cat rep", "", &[]).as_deref(), Some("ort-202"));
        assert_eq!(run(&fx, &mut c, "cat report-2025", "", &[]).as_deref(), Some(".txt"));
        assert_eq!(run(&fx, &mut c, "cat zzz", "", &[]), None);
        assert_eq!(run(&fx, &mut c, "cat other", "", &[]), None);
    }

    #[test]
    fn directories_get_a_slash_and_hidden_files_need_a_dot() {
        let fx = Fx::new("dirs");
        fx.mkdir("cwd/docs");
        fx.touch("cwd/.secret");
        fx.touch("cwd/.sh-rc");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "cd do", "", &[]).as_deref(), Some("cs/"));
        assert_eq!(run(&fx, &mut c, "cd docs", "", &[]).as_deref(), Some("/"));
        assert_eq!(run(&fx, &mut c, "ls s", "", &[]), None);
        assert_eq!(run(&fx, &mut c, "ls .se", "", &[]).as_deref(), Some("cret"));
        assert_eq!(run(&fx, &mut c, "ls .s", "", &[]).as_deref(), Some("ecret"), "first in sorted order");
    }

    #[test]
    fn names_are_escaped_like_bash_does() {
        let fx = Fx::new("esc");
        fx.touch("cwd/my file (1).txt");
        fx.touch("cwd/a&b");
        fx.touch("cwd/~tilde");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "open my", "", &[]).as_deref(), Some("\\ file\\ \\(1\\).txt"));
        assert_eq!(run(&fx, &mut c, "open my\\ f", "", &[]).as_deref(), Some("ile\\ \\(1\\).txt"));
        assert_eq!(run(&fx, &mut c, "open a", "", &[]).as_deref(), Some("\\&b"));
        assert_eq!(run(&fx, &mut c, "open ~t", "", &[]), None);
        assert_eq!(run(&fx, &mut c, "open \"my", "", &[]), None, "quotes are left to history");
    }

    #[test]
    fn home_absolute_and_relative_paths() {
        let fx = Fx::new("paths");
        fx.touch("home/notes/todo.txt");
        fx.touch("cwd/sub/deep/file.rs");
        let abs = fx.root.join("home/notes");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "vim ~/notes/to", "", &[]).as_deref(), Some("do.txt"));
        assert_eq!(run(&fx, &mut c, "vim $HOME/no", "", &[]).as_deref(), Some("tes/"));
        assert_eq!(run(&fx, &mut c, "vim sub/de", "", &[]).as_deref(), Some("ep/"));
        assert_eq!(run(&fx, &mut c, "vim ./sub/deep/f", "", &[]).as_deref(), Some("ile.rs"));
        assert_eq!(run(&fx, &mut c, &format!("vim {}/t", abs.display()), "", &[]).as_deref(), Some("odo.txt"));
        assert_eq!(run(&fx, &mut c, "vim $OTHER/x", "", &[]), None);
    }

    #[test]
    fn ambiguous_names_go_to_the_one_used_most_in_history() {
        let fx = Fx::new("amb");
        fx.mkdir("cwd/Documents");
        fx.mkdir("cwd/Downloads");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "cd Do", "", &[]).as_deref(), Some("cuments/"), "sorted order without history");
        let hist = "cd Downloads\nls Downloads\ncd Documents\n";
        assert_eq!(run(&fx, &mut c, "cd Do", hist, &[]).as_deref(), Some("wnloads/"));
    }

    #[test]
    fn sources_in_priority_order() {
        let fx = Fx::new("prio");
        fx.touch("cwd/readme.md");
        fx.touch("bin/rustc");
        fx.touch("bin/rg");
        let mut c = Completer::default();
        let hist = "cat notes.txt\ncat notes.txt\nrg foo\n";
        // argument: a file wins over history
        assert_eq!(run(&fx, &mut c, "cat r", hist, &[]).as_deref(), Some("eadme.md"));
        // argument without a file: history
        assert_eq!(run(&fx, &mut c, "cat n", hist, &[]).as_deref(), Some("otes.txt"));
        // empty argument: history first, then the first file
        assert_eq!(run(&fx, &mut c, "cat ", hist, &[]).as_deref(), Some("notes.txt"));
        assert_eq!(run(&fx, &mut c, "less ", hist, &[]).as_deref(), Some("readme.md"));
        // first word: history, then commands (shortest first)
        assert_eq!(run(&fx, &mut c, "rg", hist, &[]).as_deref(), Some(" foo"));
        assert_eq!(run(&fx, &mut c, "ru", "", &[]).as_deref(), Some("stc"));
        assert_eq!(run(&fx, &mut c, "r", "", &[]).as_deref(), Some("g"));
        assert_eq!(run(&fx, &mut c, "r", "", &["r2", "rx"]).as_deref(), Some("2"));
        assert_eq!(run(&fx, &mut c, "nothing", "", &[]), None);
        // a path as first word is a file
        assert_eq!(run(&fx, &mut c, "./re", hist, &[]).as_deref(), Some("adme.md"));
    }

    #[test]
    fn commands_after_operators_and_prefixes() {
        let fx = Fx::new("ops");
        fx.touch("bin/htop");
        let mut c = Completer::default();
        for t in ["ls | hto", "ls && hto", "make; hto", "sudo hto", "FOO=1 sudo env hto", "(hto"] {
            assert_eq!(run(&fx, &mut c, t, "", &[]).as_deref(), Some("p"), "{t}");
        }
        assert_eq!(run(&fx, &mut c, "echo hto", "", &[]), None, "an argument is not a command");
        assert_eq!(run(&fx, &mut c, "sudo ", "", &[]), None);
    }

    #[test]
    fn shell_names_count_as_commands() {
        let fx = Fx::new("names");
        let mut c = Completer::default();
        let names = ["ll", "la", "cd", "mkcd"];
        assert_eq!(run(&fx, &mut c, "m", "", &names).as_deref(), Some("kcd"));
        assert_eq!(run(&fx, &mut c, "l", "", &names).as_deref(), Some("a"));
    }

    #[test]
    fn path_is_read_again_when_a_directory_changes() {
        let fx = Fx::new("pathcache");
        fx.touch("bin/alpha");
        let mut c = Completer::default();
        assert_eq!(run(&fx, &mut c, "zeta", "", &[]), None);
        assert_eq!(run(&fx, &mut c, "alp", "", &[]).as_deref(), Some("ha"));
        std::thread::sleep(Duration::from_millis(20));
        fx.touch("bin/zetaprog");
        assert_eq!(run(&fx, &mut c, "zet", "", &[]).as_deref(), Some("aprog"));
        // within `recheck` nothing is looked at again
        fx.touch("bin/zzz-new");
        c.recheck = Duration::from_secs(60);
        let h = History::default();
        let (cwd, home) = (fx.root.join("cwd"), fx.root.join("home"));
        let path = fx.root.join("bin").to_string_lossy().into_owned();
        assert_eq!(c.suggest("zzz", &Env { cwd: &cwd, home: &home, path: &path, names: &[] }, &h), None);
    }

    #[test]
    fn directory_listing_is_cached_between_keys() {
        let fx = Fx::new("dircache");
        fx.touch("cwd/one");
        let mut c = Completer::default();
        c.recheck = Duration::from_secs(60);
        let h = History::default();
        let (cwd, home) = (fx.root.join("cwd"), fx.root.join("home"));
        let env = Env { cwd: &cwd, home: &home, path: "", names: &[] };
        assert_eq!(c.suggest("ls o", &env, &h).as_deref(), Some("ne"));
        fx.touch("cwd/other");
        fx.touch("cwd/other2");
        assert_eq!(c.suggest("ls ot", &env, &h), None, "not read again");
        c.recheck = Duration::ZERO;
        std::thread::sleep(Duration::from_millis(20));
        fx.touch("cwd/other3");
        assert_eq!(c.suggest("ls ot", &env, &h).as_deref(), Some("her"), "re-read when the mtime moved");
    }

    #[test]
    fn chunks_follow_words_and_path_components() {
        assert_eq!(next_chunk("s -la /tmp"), "s ");
        assert_eq!(next_chunk("-la /tmp"), "-la ");
        assert_eq!(next_chunk("/tmp"), "/tmp");
        assert_eq!(next_chunk(" -la /tmp"), " -la ");
        assert_eq!(next_chunk("/usr/local/bin"), "/usr/");
        assert_eq!(next_chunk("local/bin"), "local/");
        assert_eq!(next_chunk("bin"), "bin");
        assert_eq!(next_chunk("my\\ file x"), "my\\ file ");
        assert_eq!(next_chunk("a   b"), "a   ");
        assert_eq!(next_chunk(""), "");
        let mut rest = "s -la /tmp/x";
        let mut got = Vec::new();
        while !rest.is_empty() {
            let c = next_chunk(rest);
            got.push(c);
            rest = &rest[c.len()..];
        }
        assert_eq!(got, ["s ", "-la ", "/tmp/", "x"]);
    }

    #[test]
    fn names_from_the_hook() {
        assert_eq!(parse_names("b a  a c\u{7}x d _x [ ."), ["a", "b", "d"]);
        assert!(parse_names("").is_empty());
    }
}

//! Command history for suggestions: every distinct command line with how
//! often and when it ran, searched by exact prefix.
//!
//! The index merges sources (each bash history file, the terminal's own
//! log) by taking, per command, the largest count seen in any of them: bash
//! rewrites its file from a shorter memory and leaves copies, so adding the
//! sources up would count the same runs twice.

use std::collections::HashMap;

const MAX_LINE: usize = 1024;

/// Per distinct command: runs and the latest `(time, order)`.
pub type Counts = HashMap<String, (u32, (i64, u64))>;

struct Entry {
    line: Box<str>,
    count: u32,
    last: (i64, u64),
}

#[derive(Default)]
pub struct History {
    entries: Vec<Entry>,
    order: u64,
}

/// Whether a line may be indexed: one line of plain text that does not
/// start with a space (those are not recorded) and does not carry what
/// looks like a secret.
pub fn acceptable(line: &str) -> bool {
    !line.is_empty()
        && line.chars().count() <= MAX_LINE
        && !line.starts_with(char::is_whitespace)
        && !line.chars().any(char::is_control)
        && !sensitive(line)
}

fn sensitive(line: &str) -> bool {
    const KEYS: [&str; 10] =
        ["password=", "passwd=", "pwd=", "token=", "secret=", "api_key=", "apikey=", "authorization:", "bearer ", "aws_secret"];
    let lower = line.to_ascii_lowercase();
    if KEYS.iter().any(|k| lower.contains(k)) {
        return true;
    }
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).any(|w| {
        let n = w.len();
        (w.starts_with("sk-") && n >= 20)
            || ((w.starts_with("ghp_") || w.starts_with("gho_")) && n >= 30)
            || w.starts_with("github_pat_")
            || w.starts_with("xoxb-")
            || w.starts_with("xoxp-")
            || (w.starts_with("AKIA") && n == 20)
    })
}

fn bump(c: &mut Counts, line: &str, when: i64, order: u64) {
    let e = c.entry(line.to_string()).or_insert((0, (i64::MIN, 0)));
    e.0 += 1;
    e.1 = e.1.max((when, order));
}

/// Counts of a bash history file: `#<seconds>` lines (HISTTIMEFORMAT) give
/// the time of the command after them, otherwise `mtime` stands for all.
pub fn parse_bash(text: &str, mtime: i64) -> Counts {
    let mut c = Counts::new();
    let mut stamp = None;
    for (order, l) in text.lines().enumerate() {
        if let Some(t) = l.strip_prefix('#').and_then(|t| t.parse::<i64>().ok()) {
            stamp = Some(t);
            continue;
        }
        let when = stamp.take().unwrap_or(mtime);
        if acceptable(l) {
            bump(&mut c, l, when, order as u64);
        }
    }
    c
}

/// One log line per run: `<seconds>\t<command>`.
pub fn log_line(line: &str, when: i64) -> String {
    format!("{when}\t{line}\n")
}

pub fn parse_log(text: &str) -> Counts {
    let mut c = Counts::new();
    for (order, l) in text.lines().enumerate() {
        if let Some((t, line)) = l.split_once('\t') {
            if let (Ok(t), true) = (t.parse::<i64>(), acceptable(line)) {
                bump(&mut c, line, t, order as u64);
            }
        }
    }
    c
}

impl History {
    pub fn from_sources(sources: impl IntoIterator<Item = Counts>) -> History {
        let mut merged = Counts::new();
        for s in sources {
            for (line, (count, last)) in s {
                let e = merged.entry(line).or_insert((0, (i64::MIN, 0)));
                e.0 = e.0.max(count);
                e.1 = e.1.max(last);
            }
        }
        let mut entries: Vec<Entry> = merged.into_iter().map(|(l, (count, last))| Entry { line: l.into(), count, last }).collect();
        entries.sort_unstable_by(|a, b| a.line.cmp(&b.line));
        let order = entries.iter().map(|e| e.last.1).max().unwrap_or(0);
        History { entries, order }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Counts one more run of `line`; false when it is not indexable.
    pub fn record(&mut self, line: &str, when: i64) -> bool {
        if !acceptable(line) {
            return false;
        }
        self.order += 1;
        let last = (when, self.order);
        match self.entries.binary_search_by(|e| (*e.line).cmp(line)) {
            Ok(i) => {
                self.entries[i].count += 1;
                self.entries[i].last = last;
            }
            Err(i) => self.entries.insert(i, Entry { line: line.into(), count: 1, last }),
        }
        true
    }

    /// What to add after `typed`: the rest of the most used command that
    /// starts with it (ties: the latest), never the line itself.
    pub fn suggest(&self, typed: &str) -> Option<&str> {
        if typed.is_empty() {
            return None;
        }
        let lo = self.entries.partition_point(|e| &*e.line < typed);
        self.entries[lo..]
            .iter()
            .take_while(|e| e.line.starts_with(typed))
            .filter(|e| e.line.len() > typed.len())
            .max_by_key(|e| (e.count, e.last))
            .map(|e| &e.line[typed.len()..])
    }
}

/// The part of `rest` one word-wise accept takes: the spaces before the
/// next word and the word.
pub fn first_word(rest: &str) -> &str {
    let after = rest.trim_start();
    let word = after.find(char::is_whitespace).unwrap_or(after.len());
    &rest[..rest.len() - after.len() + word]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(text: &str) -> History {
        History::from_sources([parse_bash(text, 100)])
    }

    #[test]
    fn prefix_and_counts() {
        let h = hist("ls\nls -la\nls -la\nls /tmp\nwatch df\nwatch df -h\nwatch df -h\nwatch free\n");
        assert_eq!(h.suggest("l"), Some("s -la"));
        assert_eq!(h.suggest("ls "), Some("-la"));
        assert_eq!(h.suggest("watch"), Some(" df -h"));
        assert_eq!(h.suggest("watch f"), Some("ree"));
        assert_eq!(h.suggest("x"), None);
        assert_eq!(h.suggest(""), None);
        assert_eq!(h.suggest("LS"), None);
    }

    #[test]
    fn the_typed_line_itself_is_not_a_suggestion() {
        let h = hist("ls\nls\nls\nls -l\n");
        assert_eq!(h.suggest("ls"), Some(" -l"));
        assert_eq!(h.suggest("ls -l"), None);
    }

    #[test]
    fn ties_go_to_the_latest() {
        let h = hist("git status\ngit stash\n");
        assert_eq!(h.suggest("git st"), Some("ash"));
        let h = History::from_sources([parse_bash("#100\ngit status\n#200\ngit stash\n#300\ngit stash\n#400\ngit status\n", 1)]);
        assert_eq!(h.suggest("git st"), Some("atus"));
        let h = History::from_sources([parse_bash("git a\n", 500), parse_bash("git b\n", 100)]);
        assert_eq!(h.suggest("git "), Some("a"));
    }

    #[test]
    fn sources_merge_by_the_largest_count() {
        let old = parse_bash("make\nmake\nmake\nls -l\n", 10);
        let copy = parse_bash("make\nmake\nls -l\nls -a\nls -a\n", 20);
        let log = parse_log("30\tls -a\n31\tls -a\n32\tls -a\n");
        let h = History::from_sources([old, copy, log]);
        assert_eq!(h.suggest("m"), Some("ake"));
        assert_eq!(h.suggest("ls "), Some("-a"));
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn record_counts_and_reorders() {
        let mut h = hist("ls -a\nls -l\nls -l\n");
        assert_eq!(h.suggest("ls"), Some(" -l"));
        h.record("ls -a", 200);
        h.record("ls -a", 201);
        assert_eq!(h.suggest("ls"), Some(" -a"));
        assert!(h.record("brand new", 202));
        assert_eq!(h.suggest("br"), Some("and new"));
        assert!(!h.record(" hidden", 203));
        assert!(!h.record("echo token=abc", 203));
    }

    #[test]
    fn bash_file_quirks() {
        let h = hist("#1700000000\necho a\n#1700000001\necho b\n \nsecret\n curl x\nbad\tline\nexport PASSWORD=hunter2\n");
        assert_eq!(h.len(), 3);
        assert_eq!(h.suggest("echo "), Some("b"));
        assert_eq!(h.suggest("curl"), None);
        assert_eq!(h.suggest("export"), None);
    }

    #[test]
    fn secrets_are_left_out() {
        for l in [
            "curl -H 'Authorization: Bearer abc' x",
            "mysql --password=x",
            "export API_KEY=abc",
            "curl -u a:b https://x?token=1",
            "tool sk-abcdefghijklmnopqrstuvwx",
            "git push https://ghp_abcdefghijklmnopqrstuvwxyz0123456789@github.com",
        ] {
            assert!(!acceptable(l), "{l}");
        }
        for l in ["cd ~/disk-usage", "ls tasks-for-today", "grep -r token src", "echo sk-short"] {
            assert!(acceptable(l), "{l}");
        }
    }

    #[test]
    fn log_round_trip() {
        let l = log_line("ls -l", 5) + &log_line("ls -l", 6) + "garbage\nx\ty\n";
        let c = parse_log(&l);
        assert_eq!(c["ls -l"], (2, (6, 1)));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn words() {
        assert_eq!(first_word(" commit -m x"), " commit");
        assert_eq!(first_word("-la /tmp"), "-la");
        assert_eq!(first_word("a"), "a");
        assert_eq!(first_word("  "), "  ");
        assert_eq!(first_word(""), "");
    }

    #[test]
    fn big_index_stays_fast() {
        let text: String = (0..50_000).map(|i| format!("cmd{i} --flag {}\n", i % 7)).collect();
        let h = hist(&text);
        let t = std::time::Instant::now();
        for _ in 0..20 {
            assert!(h.suggest("c").is_some());
        }
        assert!(t.elapsed().as_millis() < 3000);
    }
}

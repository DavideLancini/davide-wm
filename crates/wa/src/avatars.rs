//! Profile pictures, kept in `avatars/<jid>.jpg` with an index of what was
//! asked and when. A picture is asked for one chat at a time, only for those
//! the window shows, and not again before its time is up: a day count for a
//! picture that was there, longer for a person who has none or hides it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What the server said last time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    /// No picture is set.
    None,
    /// Privacy hides it from us.
    Hidden,
    /// The request failed: asked again soon.
    Failed,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::None => "none",
            State::Hidden => "hidden",
            State::Failed => "failed",
        }
    }

    fn parse(s: &str) -> State {
        match s {
            "ok" => State::Ok,
            "none" => State::None,
            "hidden" => State::Hidden,
            _ => State::Failed,
        }
    }

    /// How long (seconds) the answer holds.
    fn ttl(self) -> i64 {
        match self {
            State::Ok => 3 * 86_400,
            State::None | State::Hidden => 7 * 86_400,
            State::Failed => 3_600,
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    id: String,
    checked: i64,
    state: State,
}

pub struct Cache {
    dir: PathBuf,
    entries: HashMap<String, Entry>,
}

fn clean(jid: &str) -> String {
    jid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '@' { c } else { '_' }).collect()
}

impl Cache {
    pub fn open(data: &Path) -> Cache {
        let dir = data.join("avatars");
        let text = std::fs::read_to_string(dir.join("index")).unwrap_or_default();
        let entries = text
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                let (jid, id, at, state) = (f.next()?, f.next()?, f.next()?, f.next()?);
                Some((jid.to_string(), Entry { id: id.to_string(), checked: at.parse().ok()?, state: State::parse(state) }))
            })
            .collect();
        Cache { dir, entries }
    }

    pub fn path(&self, jid: &str) -> PathBuf {
        self.dir.join(format!("{}.jpg", clean(jid)))
    }

    /// The picture on the disk, if there is one.
    pub fn file(&self, jid: &str) -> Option<PathBuf> {
        let p = self.path(jid);
        (self.entries.get(jid).is_some_and(|e| e.state == State::Ok) && p.exists()).then_some(p)
    }

    /// Whether what is known of `jid` is still good at `now`.
    pub fn fresh(&self, jid: &str, now: i64) -> bool {
        self.entries.get(jid).is_some_and(|e| now - e.checked < e.state.ttl())
    }

    /// The picture's id as last seen, to ask whether it changed.
    pub fn id(&self, jid: &str) -> Option<&str> {
        self.entries.get(jid).filter(|e| e.state == State::Ok && !e.id.is_empty()).map(|e| e.id.as_str())
    }

    /// Notes an answer; the index is written out.
    pub fn set(&mut self, jid: &str, id: &str, state: State, now: i64) {
        let id = if id.is_empty() { self.entries.get(jid).map(|e| e.id.clone()).unwrap_or_default() } else { id.to_string() };
        self.entries.insert(jid.to_string(), Entry { id, checked: now, state });
        let mut lines: Vec<String> = self.entries.iter().map(|(j, e)| format!("{j}\t{}\t{}\t{}\n", e.id, e.checked, e.state.word())).collect();
        lines.sort();
        let _ = self.write(&lines.concat());
    }

    /// A picture's bytes, in place (written to a temporary file first).
    pub fn put(&self, jid: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let path = self.path(jid);
        let tmp = path.with_extension("part");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    fn write(&self, text: &str) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let tmp = self.dir.join("index.part");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        std::fs::rename(&tmp, self.dir.join("index"))
    }

    /// For the log: pictures held, people without one or hiding it.
    pub fn counts(&self) -> (usize, usize, usize) {
        let n = |s: State| self.entries.values().filter(|e| e.state == s).count();
        (n(State::Ok), n(State::None), n(State::Hidden))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_last_their_time_and_survive_a_restart() {
        let d = std::env::temp_dir().join(format!("wa-avatars-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut c = Cache::open(&d);
        assert!(!c.fresh("39333@s.whatsapp.net", 1000));
        let path = c.put("39333@s.whatsapp.net", b"jpeg").unwrap();
        c.set("39333@s.whatsapp.net", "123", State::Ok, 1000);
        c.set("39444@s.whatsapp.net", "", State::Hidden, 1000);
        assert!(c.fresh("39333@s.whatsapp.net", 1000 + 86_400));
        assert!(!c.fresh("39333@s.whatsapp.net", 1000 + 4 * 86_400));
        assert!(c.fresh("39444@s.whatsapp.net", 1000 + 6 * 86_400));
        let again = Cache::open(&d);
        assert_eq!(again.file("39333@s.whatsapp.net"), Some(path));
        assert_eq!(again.id("39333@s.whatsapp.net"), Some("123"));
        assert_eq!(again.file("39444@s.whatsapp.net"), None);
        assert_eq!(again.counts(), (1, 0, 1));
        let _ = std::fs::remove_dir_all(d);
    }
}

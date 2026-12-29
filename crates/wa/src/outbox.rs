//! The messages the person wrote and that have not left yet. A text is
//! written here, and synced, before it joins the send queue, so a crash or a
//! restart does not lose it; after a restart, what was still waiting is sent
//! (once: it is marked when its send starts, and a send that was cut off is
//! reported, not repeated).

use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub chat: String,
    pub reply: String,
    pub text: String,
}

/// What a restart finds: still to send, and cut off mid-send (maybe sent).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Left {
    pub queued: Vec<Item>,
    pub cut: Vec<Item>,
}

pub struct Outbox {
    path: PathBuf,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t").replace('\r', "\\r")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

impl Outbox {
    pub fn open(dir: &Path) -> Outbox {
        Outbox { path: dir.join("outbox") }
    }

    fn append(&self, line: &str) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&self.path)?;
        f.write_all(format!("{line}\n").as_bytes())?;
        f.sync_all()
    }

    /// A text joins the queue (written and synced before it is acknowledged).
    pub fn add(&self, item: &Item) -> std::io::Result<()> {
        self.append(&format!("Q\t{}\t{}\t{}\t{}", item.id, escape(&item.chat), escape(&item.reply), escape(&item.text)))
    }

    /// Its send starts: after this it is not sent again by itself.
    pub fn sending(&self, id: &str) -> std::io::Result<()> {
        self.append(&format!("S\t{id}"))
    }

    /// It left, or failed for good and went back to the person.
    pub fn done(&self, id: &str) -> std::io::Result<()> {
        self.append(&format!("D\t{id}"))
    }

    /// The log replayed, then rewritten with nothing in it that is over.
    pub fn recover(&self) -> Left {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        let mut items: Vec<(Item, bool)> = Vec::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[..] {
                ["Q", id, chat, reply, text] => items.push((Item { id: id.into(), chat: unescape(chat), reply: unescape(reply), text: unescape(text) }, false)),
                ["S", id] => items.iter_mut().filter(|i| i.0.id == id).for_each(|i| i.1 = true),
                ["D", id] => items.retain(|i| i.0.id != id),
                _ => {}
            }
        }
        let left = Left { queued: items.iter().filter(|i| !i.1).map(|i| i.0.clone()).collect(), cut: items.iter().filter(|i| i.1).map(|i| i.0.clone()).collect() };
        if !text.is_empty() && (text.lines().count() > items.len() * 2 + 1 || items.is_empty()) {
            let tmp = self.path.with_extension("new");
            let body: String = items.iter().map(|(i, s)| format!("Q\t{}\t{}\t{}\t{}\n{}", i.id, escape(&i.chat), escape(&i.reply), escape(&i.text), if *s { format!("S\t{}\n", i.id) } else { String::new() })).collect();
            let ok = std::fs::write(&tmp, body).and_then(|()| std::fs::File::open(&tmp)?.sync_all()).and_then(|()| std::fs::rename(&tmp, &self.path));
            if let Err(e) = ok {
                crate::note_warn!("outbox: not compacted: {e}");
            }
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_waiting_comes_back_once() {
        let d = std::env::temp_dir().join(format!("wa-outbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let o = Outbox::open(&d);
        let item = |id: &str, text: &str| Item { id: id.into(), chat: "1@s.whatsapp.net".into(), reply: String::new(), text: text.into() };
        for (id, t) in [("a", "uno\ndue\ttre \\ fine"), ("b", "b"), ("c", "c"), ("d", "d")] {
            o.add(&item(id, t)).unwrap();
        }
        o.sending("b").unwrap();
        o.done("c").unwrap();
        // The program dies here; a new one opens the file.
        let left = Outbox::open(&d).recover();
        assert_eq!(left.queued, vec![item("a", "uno\ndue\ttre \\ fine"), item("d", "d")]);
        assert_eq!(left.cut, vec![item("b", "b")]);
        // Compacted, and the same again after a second restart.
        assert_eq!(Outbox::open(&d).recover(), left);
        o.done("a").unwrap();
        o.done("b").unwrap();
        o.done("d").unwrap();
        assert_eq!(Outbox::open(&d).recover(), Left::default());
        let _ = std::fs::remove_dir_all(&d);
    }
}

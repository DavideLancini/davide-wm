//! What wa keeps of the account on disk: the chat list, who is who, and each
//! chat's messages. WhatsApp's servers keep none of it for a linked device
//! (the phone sends the recent history once, when the device is paired), so
//! this is the only copy this device has.
//!
//! Plain text files, tab separated, readable by the owner only: `chats`
//! (one line per chat, rewritten whole), `names` (who is who, rewritten) and
//! `messages/<chat>` (appended). A chat's messages are read when it is
//! asked for and dropped from memory afterwards.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chat {
    /// The JID, as WhatsApp writes it.
    pub id: String,
    pub name: String,
    pub group: bool,
    /// Seconds, of the latest message.
    pub time: i64,
    pub last: String,
    pub unread: u32,
    pub pinned: bool,
    pub muted: bool,
    pub archived: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Msg {
    pub id: String,
    pub chat: String,
    /// The sender's JID (in a group, who wrote it).
    pub from: String,
    pub name: String,
    pub text: String,
    pub time: i64,
    pub mine: bool,
}

/// A JID's part before the `@`: the number, for a person.
pub fn user_of(jid: &str) -> &str {
    jid.split(['@', ':']).next().unwrap_or(jid)
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

impl Msg {
    fn line(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}\t{}\n", escape(&self.id), self.time, self.mine as u8, escape(&self.from), escape(&self.name), escape(&self.text))
    }

    fn parse(chat: &str, line: &str) -> Option<Msg> {
        let mut f = line.split('\t');
        let id = unescape(f.next()?);
        let time = f.next()?.parse().ok()?;
        let mine = f.next()? == "1";
        let from = unescape(f.next()?);
        let name = unescape(f.next()?);
        let text = unescape(f.next()?);
        Some(Msg { id, chat: chat.to_string(), from, name, text, time, mine })
    }
}

impl Chat {
    fn line(&self) -> String {
        let flags = (self.group as u8) | (self.pinned as u8) << 1 | (self.muted as u8) << 2 | (self.archived as u8) << 3;
        format!("{}\t{}\t{}\t{}\t{}\t{}\n", escape(&self.id), escape(&self.name), self.time, self.unread, flags, escape(&self.last))
    }

    fn parse(line: &str) -> Option<Chat> {
        let mut f = line.split('\t');
        let id = unescape(f.next()?);
        let name = unescape(f.next()?);
        let time = f.next()?.parse().ok()?;
        let unread = f.next()?.parse().ok()?;
        let flags: u8 = f.next()?.parse().ok()?;
        let last = unescape(f.next()?);
        Some(Chat { id, name, group: flags & 1 != 0, time, last, unread, pinned: flags & 2 != 0, muted: flags & 4 != 0, archived: flags & 8 != 0 })
    }
}

pub struct Store {
    dir: PathBuf,
    chats: HashMap<String, Chat>,
    names: HashMap<String, String>,
    /// Message ids seen, per chat whose file was read.
    seen: HashMap<String, HashSet<String>>,
    dirty: bool,
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

fn write_private(path: &Path, data: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data.as_bytes())?;
    std::fs::rename(&tmp, path)
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        private_dir(&dir.join("messages"))?;
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let chats = read("chats").lines().filter_map(Chat::parse).map(|c| (c.id.clone(), c)).collect();
        let names = read("names")
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('\t')?;
                Some((unescape(k), unescape(v)))
            })
            .collect();
        Ok(Store { dir: dir.to_path_buf(), chats, names, seen: HashMap::new(), dirty: false })
    }

    fn file(&self, chat: &str) -> PathBuf {
        // A JID has only characters a file name takes, but never `/`.
        self.dir.join("messages").join(chat.replace(['/', '\0'], "_"))
    }

    /// A name for a JID: what we were told, else the number.
    pub fn name_of(&self, jid: &str) -> String {
        self.names.get(jid).cloned().unwrap_or_else(|| user_of(jid).to_string())
    }

    pub fn set_name(&mut self, jid: &str, name: &str) {
        if name.is_empty() || self.names.get(jid).is_some_and(|n| n == name) {
            return;
        }
        self.names.insert(jid.to_string(), name.to_string());
        if let Some(c) = self.chats.get_mut(jid) {
            c.name = name.to_string();
        }
        self.dirty = true;
    }

    /// Names from the address book's export: `jid<TAB>name` lines, escaped as
    /// the store's own files.
    pub fn import_names(&mut self, text: &str) {
        for line in text.lines() {
            if let Some((jid, name)) = line.split_once('\t') {
                self.set_name(&unescape(jid), &unescape(name));
            }
        }
    }

    pub fn chat(&self, id: &str) -> Option<&Chat> {
        self.chats.get(id)
    }

    /// The chat, made if it is new.
    pub fn chat_mut(&mut self, id: &str) -> &mut Chat {
        self.dirty = true;
        let name = self.name_of(id);
        self.chats.entry(id.to_string()).or_insert_with(|| Chat { id: id.to_string(), name, group: id.ends_with("@g.us"), ..Default::default() })
    }

    /// The chats, the pinned first, then the latest.
    pub fn chats(&self) -> Vec<Chat> {
        let mut v: Vec<Chat> = self.chats.values().cloned().collect();
        v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.time.cmp(&a.time)).then(a.id.cmp(&b.id)));
        v
    }

    fn seen(&mut self, chat: &str) -> &mut HashSet<String> {
        if !self.seen.contains_key(chat) {
            let ids = std::fs::read_to_string(self.file(chat)).unwrap_or_default().lines().filter_map(|l| l.split('\t').next().map(unescape)).collect();
            self.seen.insert(chat.to_string(), ids);
        }
        self.seen.get_mut(chat).unwrap()
    }

    /// Keeps a message; false when it was already there. The chat's line
    /// follows if it is the latest.
    pub fn add(&mut self, m: &Msg, count_unread: bool) -> std::io::Result<bool> {
        if !self.seen(&m.chat).insert(m.id.clone()) {
            return Ok(false);
        }
        let path = self.file(&m.chat);
        let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
        f.write_all(m.line().as_bytes())?;
        let sender = if m.mine { String::new() } else { m.name.clone() };
        let c = self.chat_mut(&m.chat);
        if m.time >= c.time {
            c.time = m.time;
            c.last = if c.group && !sender.is_empty() { format!("{sender}: {}", m.text) } else { m.text.clone() };
        }
        if count_unread && !m.mine {
            c.unread += 1;
        }
        Ok(true)
    }

    /// The last `n` messages of a chat, oldest first.
    pub fn messages(&self, chat: &str, n: usize) -> Vec<Msg> {
        let text = std::fs::read_to_string(self.file(chat)).unwrap_or_default();
        let mut all: Vec<Msg> = text.lines().filter_map(|l| Msg::parse(chat, l)).collect();
        all.sort_by_key(|m| m.time);
        let from = all.len().saturating_sub(n);
        all.split_off(from)
    }

    /// Lets go of the ids kept for chats nobody asked about lately.
    pub fn trim(&mut self) {
        self.seen.clear();
    }

    /// Writes the chat list and the names if they changed.
    pub fn flush(&mut self) -> std::io::Result<()> {
        if !std::mem::take(&mut self.dirty) {
            return Ok(());
        }
        let mut chats: Vec<&Chat> = self.chats.values().collect();
        chats.sort_by(|a, b| a.id.cmp(&b.id));
        write_private(&self.dir.join("chats"), &chats.iter().map(|c| c.line()).collect::<String>())?;
        let mut names: Vec<(&String, &String)> = self.names.iter().collect();
        names.sort();
        write_private(&self.dir.join("names"), &names.iter().map(|(k, v)| format!("{}\t{}\n", escape(k), escape(v))).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wa-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn msg(id: &str, chat: &str, time: i64, text: &str, mine: bool) -> Msg {
        Msg { id: id.into(), chat: chat.into(), from: "39333@s.whatsapp.net".into(), name: "Anna".into(), text: text.into(), time, mine }
    }

    #[test]
    fn the_address_books_names_are_taken() {
        let d = dir("names");
        let mut s = Store::open(&d).unwrap();
        s.chat_mut("39333@s.whatsapp.net");
        s.import_names("39333@s.whatsapp.net\tAnna Rossi\n39444@s.whatsapp.net\tBruno\nnot a line\n");
        assert_eq!(s.chat("39333@s.whatsapp.net").unwrap().name, "Anna Rossi");
        assert_eq!(s.name_of("39444@s.whatsapp.net"), "Bruno");
    }

    #[test]
    fn messages_survive_a_restart_once() {
        let d = dir("restart");
        let chat = "39333@s.whatsapp.net";
        {
            let mut s = Store::open(&d).unwrap();
            assert!(s.add(&msg("a", chat, 10, "ciao\ttab\nriga \\ fine", false), true).unwrap());
            assert!(s.add(&msg("b", chat, 20, "risposta", true), true).unwrap());
            // The same message again (a history sync after a reconnect).
            assert!(!s.add(&msg("a", chat, 10, "ciao", false), true).unwrap());
            s.set_name(chat, "Anna Rossi");
            s.flush().unwrap();
        }
        let mut s = Store::open(&d).unwrap();
        let list = s.chats();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].name.as_str(), list[0].last.as_str(), list[0].unread, list[0].time), ("Anna Rossi", "risposta", 1, 20));
        let m = s.messages(chat, 50);
        assert_eq!(m.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["ciao\ttab\nriga \\ fine", "risposta"]);
        // Still no duplicates after the reopen.
        assert!(!s.add(&msg("b", chat, 20, "risposta", true), true).unwrap());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_list_is_pinned_then_latest() {
        let d = dir("order");
        let mut s = Store::open(&d).unwrap();
        for (id, t) in [("1@s.whatsapp.net", 5), ("2@s.whatsapp.net", 9), ("3@g.us", 7)] {
            s.add(&msg("m", id, t, "x", false), true).unwrap();
        }
        s.chat_mut("1@s.whatsapp.net").pinned = true;
        let ids: Vec<String> = s.chats().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["1@s.whatsapp.net", "2@s.whatsapp.net", "3@g.us"]);
        assert!(s.chat("3@g.us").unwrap().group);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_the_last_messages_are_asked_for() {
        let d = dir("last");
        let mut s = Store::open(&d).unwrap();
        for i in 0..30 {
            s.add(&msg(&format!("m{i}"), "x@g.us", i, &format!("t{i}"), false), false).unwrap();
        }
        let m = s.messages("x@g.us", 5);
        assert_eq!(m.len(), 5);
        assert_eq!(m[0].text, "t25");
        assert_eq!(s.chat("x@g.us").unwrap().unread, 0);
        let _ = std::fs::remove_dir_all(d);
    }
}

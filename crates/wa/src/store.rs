//! What wa keeps of the account on disk: the chat list, who is who, and each
//! chat's messages. WhatsApp's servers keep none of it for a linked device
//! (the phone sends the recent history once, when the device is paired), so
//! this is the only copy this device has.
//!
//! Plain text files, tab separated, readable by the owner only: `chats`
//! (one line per chat, rewritten whole), `names` (push names: what people call
//! themselves), `saved` (the names in the phone's address book), `titles`
//! (the chat's name from the sync, and the contacts app's), `lids` (which
//! `@lid` is which phone number) and `messages/<chat>` (appended). A chat's
//! messages are read when it is asked for and dropped from memory afterwards.
//!
//! Nothing is lost to a crash: message files are only appended to, each line
//! ends with a checksum (a torn last line is cut off at the next start and kept
//! aside in `<file>.torn`), `sync` makes what was added reach the disk (the
//! files, and the directory when one is new) and the other files are written
//! whole to a temporary one, synced, and renamed over the old.
//!
//! A name is, in order: saved, title, push name, the number. A person has
//! one chat, under the phone-number form of the JID once the `@lid` one is
//! known to be the same.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// CRC-32 (IEEE), for the check at the end of each message line.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in data {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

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
    /// A group's members, as last told (not kept in the `chats` file).
    pub members: u32,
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
    /// What the message carries besides text (see `media`), or empty.
    pub media: String,
    /// What it answers: `id`, the quoted message's sender and its text, joined
    /// by U+001F; or empty.
    pub reply: String,
}

/// Whether a message's text is the word for a picture, a video, a voice note,
/// a file or a sticker: what a message with media shows (the file itself is in
/// its descriptor, if it has one).
pub fn is_media_text(text: &str) -> bool {
    ["📷", "🎬", "🎤", "🎵", "📄", "Sticker"].iter().any(|p| text.starts_with(p))
}

/// Whether a message is a line of the app's own (see `Store::service`).
pub fn is_service(m: &Msg) -> bool {
    m.id.starts_with("svc-")
}

/// A JID's part before the `@`: the number, for a person.
pub fn user_of(jid: &str) -> &str {
    jid.split(['@', ':']).next().unwrap_or(jid)
}

pub(crate) fn escape(s: &str) -> String {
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

pub(crate) fn unescape(s: &str) -> String {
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
    pub(crate) fn line(&self) -> String {
        let mut body = format!("{}\t{}\t{}\t{}\t{}\t{}", escape(&self.id), self.time, self.mine as u8, escape(&self.from), escape(&self.name), escape(&self.text));
        if !self.media.is_empty() || !self.reply.is_empty() {
            body.push('\t');
            body.push_str(&self.media);
        }
        if !self.reply.is_empty() {
            body.push('\t');
            body.push_str(&escape(&self.reply));
        }
        format!("{body}\t{:08x}\n", crc32(body.as_bytes()))
    }

    /// The line's fields, or None if it is not a message line or its
    /// checksum does not match (older lines have none).
    pub(crate) fn parse(chat: &str, line: &str) -> Option<Msg> {
        let line = match line.rsplit_once('\t') {
            Some((body, crc)) if crc.len() == 8 && u32::from_str_radix(crc, 16).is_ok() && matches!(line.split('\t').count(), 7..=9) => {
                if u32::from_str_radix(crc, 16).ok()? != crc32(body.as_bytes()) {
                    return None;
                }
                body
            }
            _ => line,
        };
        let mut f = line.split('\t');
        let id = unescape(f.next()?);
        let time = f.next()?.parse().ok()?;
        let mine = f.next()? == "1";
        let from = unescape(f.next()?);
        let name = unescape(f.next()?);
        let text = unescape(f.next()?);
        let media = f.next().unwrap_or("").to_string();
        let reply = f.next().map(unescape).unwrap_or_default();
        Some(Msg { id, chat: chat.to_string(), from, name, text, time, mine, media, reply })
    }
}

impl Chat {
    pub(crate) fn line(&self) -> String {
        let flags = (self.group as u8) | (self.pinned as u8) << 1 | (self.muted as u8) << 2 | (self.archived as u8) << 3;
        format!("{}\t{}\t{}\t{}\t{}\t{}\n", escape(&self.id), escape(&self.name), self.time, self.unread, flags, escape(&self.last))
    }

    pub(crate) fn parse(line: &str) -> Option<Chat> {
        let mut f = line.split('\t');
        let id = unescape(f.next()?);
        let name = unescape(f.next()?);
        let time = f.next()?.parse().ok()?;
        let unread = f.next()?.parse().ok()?;
        let flags: u8 = f.next()?.parse().ok()?;
        let last = unescape(f.next()?);
        Some(Chat { id, name, group: flags & 1 != 0, time, last, unread, pinned: flags & 2 != 0, muted: flags & 4 != 0, archived: flags & 8 != 0, members: 0 })
    }
}

pub struct Store {
    dir: PathBuf,
    chats: HashMap<String, Chat>,
    /// Push names.
    names: HashMap<String, String>,
    saved: HashMap<String, String>,
    titles: HashMap<String, String>,
    /// `@lid` user to phone number, and back.
    lids: HashMap<String, String>,
    pns: HashMap<String, String>,
    /// What the phone said at the end of a chat's history: whether more of it
    /// remains there.
    ends: HashMap<String, String>,
    /// When a chat was pinned (its place among the pinned), seconds.
    pins: HashMap<String, String>,
    /// When a chat's silence ends, seconds (`MAX` for ever).
    mutes: HashMap<String, String>,
    /// How many members each group has.
    members: HashMap<String, String>,
    /// Message ids seen, per chat whose file was read.
    seen: HashMap<String, HashSet<String>>,
    /// The ids whose line carries media, per chat whose file was read.
    with_media: HashMap<String, HashSet<String>>,
    dirty: bool,
    /// How many known messages got their media added (see `add`).
    pub upgrades: usize,
    /// Message files appended to since the last `sync`, and whether one of
    /// them is new.
    unsynced: HashSet<PathBuf>,
    created: bool,
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

fn write_private(path: &Path, data: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    sync_dir(path.parent().unwrap_or(Path::new(".")))
}

/// Makes the names in a directory durable (a new file, a rename).
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// A message file that ends in the middle of a line (a crash while writing)
/// is cut back to its last whole line; what was cut is kept in `<file>.torn`.
fn repair(path: &Path) -> std::io::Result<bool> {
    let data = std::fs::read(path)?;
    if data.is_empty() || data.last() == Some(&b'\n') {
        return Ok(false);
    }
    let keep = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut torn = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path.with_extension("torn"))?;
    torn.write_all(&data[keep..])?;
    torn.write_all(b"\n")?;
    torn.sync_all()?;
    std::fs::OpenOptions::new().write(true).open(path)?.set_len(keep as u64)?;
    Ok(true)
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        private_dir(&dir.join("messages"))?;
        for e in std::fs::read_dir(dir.join("messages"))?.flatten() {
            if e.path().extension().is_none_or(|x| x != "torn") {
                if let Ok(true) = repair(&e.path()) {
                    crate::note!("store: the last line of a message file was torn, cut off");
                }
            }
        }
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let chats = read("chats").lines().filter_map(Chat::parse).map(|c| (c.id.clone(), c)).collect();
        let pairs = |name: &str| -> HashMap<String, String> {
            read(name)
                .lines()
                .filter_map(|l| {
                    let (k, v) = l.split_once('\t')?;
                    Some((unescape(k), unescape(v)))
                })
                .collect()
        };
        let (names, saved, titles, lids, ends, pins, mutes) = (pairs("names"), pairs("saved"), pairs("titles"), pairs("lids"), pairs("ends"), pairs("pins"), pairs("mutes"));
        let members = pairs("members");
        let pns = lids.iter().map(|(l, p)| (p.clone(), l.clone())).collect();
        Ok(Store { dir: dir.to_path_buf(), chats, names, saved, titles, lids, pns, ends, pins, mutes, members, seen: HashMap::new(), with_media: HashMap::new(), upgrades: 0, dirty: false, unsynced: HashSet::new(), created: false })
    }

    fn file(&self, chat: &str) -> PathBuf {
        // A JID has only characters a file name takes, but never `/`.
        self.dir.join("messages").join(chat.replace(['/', '\0'], "_"))
    }

    /// The JID as this store keeps it: no device part, and the phone-number
    /// form for an `@lid` whose number is known.
    pub fn canon(&self, jid: &str) -> String {
        let Some((user, server)) = jid.split_once('@') else { return jid.to_string() };
        let user = user.split(':').next().unwrap_or(user);
        match server {
            "lid" => self.lids.get(user).map_or_else(|| format!("{user}@lid"), |p| format!("{p}@s.whatsapp.net")),
            "s.whatsapp.net" => format!("{user}@s.whatsapp.net"),
            _ => jid.to_string(),
        }
    }

    /// Every form of a person's JID that is known.
    fn forms(&self, jid: &str) -> Vec<String> {
        let mut v = vec![jid.to_string()];
        let (user, server) = jid.split_once('@').map_or((jid, ""), |(u, s)| (u.split(':').next().unwrap_or(u), s));
        match server {
            "lid" => v.extend(self.lids.get(user).map(|p| format!("{p}@s.whatsapp.net"))),
            "s.whatsapp.net" => v.extend(self.pns.get(user).map(|l| format!("{l}@lid"))),
            _ => {}
        }
        v
    }

    /// The other forms the same person's JID is known by (the `@lid` of a
    /// number, the number of a `@lid`), without the JID itself.
    pub fn alias_forms(&self, jid: &str) -> Vec<String> {
        self.forms(jid).into_iter().skip(1).collect()
    }

    /// The best name known, if any: saved, title, push name.
    pub fn resolve(&self, jid: &str) -> Option<String> {
        let forms = self.forms(jid);
        [&self.saved, &self.titles, &self.names].into_iter().find_map(|m| forms.iter().find_map(|f| m.get(f))).cloned()
    }

    /// A name for a JID: the best known, else the number.
    pub fn name_of(&self, jid: &str) -> String {
        self.resolve(jid).unwrap_or_else(|| user_of(jid).to_string())
    }

    /// A name for who wrote a message: only the address book's and the
    /// sync's win over what the message carried.
    pub fn display(&self, jid: &str, pushed: &str) -> String {
        let forms = self.forms(jid);
        [&self.saved, &self.titles].into_iter().find_map(|m| forms.iter().find_map(|f| m.get(f))).cloned().unwrap_or_else(|| if pushed.is_empty() { self.name_of(jid) } else { pushed.to_string() })
    }

    fn refresh(&mut self, jid: &str) {
        for f in self.forms(jid) {
            if self.chats.contains_key(&f) {
                let name = self.name_of(&f);
                if let Some(c) = self.chats.get_mut(&f) {
                    c.name = name;
                }
            }
        }
        self.dirty = true;
    }

    fn put(&mut self, which: u8, jid: &str, name: &str) {
        let map = match which {
            0 => &mut self.names,
            1 => &mut self.saved,
            _ => &mut self.titles,
        };
        if name.is_empty() || map.get(jid).is_some_and(|n| n == name) {
            return;
        }
        map.insert(jid.to_string(), name.to_string());
        self.refresh(jid);
    }

    /// What the person calls themselves.
    pub fn set_name(&mut self, jid: &str, name: &str) {
        self.put(0, jid, name);
    }

    /// How many members a group has.
    pub fn set_members(&mut self, jid: &str, n: usize) {
        if self.members.get(jid).map(String::as_str) != Some(n.to_string().as_str()) {
            self.members.insert(jid.to_string(), n.to_string());
            self.dirty = true;
        }
    }

    /// How many members a group has, if told.
    pub fn members(&self, jid: &str) -> Option<usize> {
        self.members.get(jid).and_then(|n| n.parse().ok())
    }

    /// A line the app says (a group was created, someone was added or left):
    /// a message of no one, with an id that makes it the same line when the
    /// notification comes again. False if it was there already.
    pub fn service(&mut self, chat: &str, key: &str, text: &str, time: i64) -> std::io::Result<bool> {
        let m = Msg { id: format!("svc-{key}"), chat: chat.to_string(), from: String::new(), name: String::new(), text: text.to_string(), time, mine: false, media: String::new(), reply: String::new() };
        self.add(&m, false)
    }

    /// The phone's word on the end of a chat's history.
    pub fn set_end(&mut self, jid: &str, end: &str) {
        if self.ends.get(jid).map(String::as_str) != Some(end) {
            self.ends.insert(jid.to_string(), end.to_string());
            self.dirty = true;
        }
    }

    /// The name in the phone's address book.
    pub fn set_saved(&mut self, jid: &str, name: &str) {
        self.put(1, jid, name);
    }

    /// The chat's name from the sync (a group's subject), or the contacts
    /// app's.
    pub fn set_title(&mut self, jid: &str, name: &str) {
        self.put(2, jid, name);
    }

    /// Names from the address book's export: `jid<TAB>name` lines, escaped as
    /// the store's own files.
    pub fn import_names(&mut self, text: &str) {
        for line in text.lines() {
            if let Some((jid, name)) = line.split_once('\t') {
                self.set_title(&unescape(jid), &unescape(name));
            }
        }
    }

    /// `lid` and `pn` (JIDs or their user parts) are one person. Returns
    /// true if that was news.
    pub fn learn_lid(&mut self, lid: &str, pn: &str) -> bool {
        let user = |j: &str| j.split('@').next().unwrap_or(j).split(':').next().unwrap_or(j).to_string();
        let (lid, pn) = (user(lid), user(pn));
        if lid.is_empty() || pn.is_empty() || self.lids.get(&lid) == Some(&pn) {
            return false;
        }
        self.lids.insert(lid.clone(), pn.clone());
        self.pns.insert(pn.clone(), lid.clone());
        self.dirty = true;
        self.merge_lid(&lid, &pn);
        true
    }

    /// The chat that was kept under the `@lid` form is the phone-number one:
    /// its messages (by id) and its entry move there.
    fn merge_lid(&mut self, lid: &str, pn: &str) {
        let (from, to) = (format!("{lid}@lid"), format!("{pn}@s.whatsapp.net"));
        let src = self.file(&from);
        if let Ok(text) = std::fs::read_to_string(&src) {
            let mut moved = String::new();
            for line in text.lines() {
                let Some(id) = line.split('\t').next().map(unescape) else { continue };
                if self.seen(&to).insert(id) {
                    moved.push_str(line);
                    moved.push('\n');
                }
            }
            let dest = self.file(&to);
            self.created |= !dest.exists();
            let ok = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&dest).and_then(|mut f| f.write_all(moved.as_bytes())).is_ok();
            if ok {
                self.unsynced.insert(dest);
                // The copy is on the disk before the original goes.
                let _ = self.sync();
                let _ = std::fs::remove_file(&src);
                self.seen.remove(&from);
                self.with_media.remove(&from);
            }
        }
        if let Some(old) = self.chats.remove(&from) {
            let existed = self.chats.contains_key(&to);
            let new = self.chat_mut(&to);
            if old.time > new.time {
                new.time = old.time;
                new.last = old.last;
            }
            new.unread = new.unread.max(old.unread);
            new.pinned |= old.pinned;
            new.muted |= old.muted;
            new.archived = if existed { new.archived && old.archived } else { old.archived };
        }
        self.refresh(&to);
    }

    /// Counts for the log: chats, people among them with no name but a number,
    /// chats with messages on disk.
    pub fn counts(&self) -> (usize, usize, usize) {
        let numbers = self.chats.values().filter(|c| !c.group && !c.id.ends_with("@broadcast") && c.name == user_of(&c.id)).count();
        let with = std::fs::read_dir(self.dir.join("messages")).map_or(0, |d| d.filter_map(Result::ok).filter(|e| e.metadata().is_ok_and(|m| m.len() > 0)).count());
        (self.chats.len(), numbers, with)
    }

    /// The ids of the chats still in `@lid` form.
    pub fn lid_chats(&self) -> Vec<String> {
        self.chats.keys().filter(|k| k.ends_with("@lid")).cloned().collect()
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
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let pin = |id: &str| self.pins.get(id).and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
        let mut v: Vec<Chat> = self.chats.values().cloned().collect();
        for c in &mut v {
            c.members = self.members.get(&c.id).and_then(|n| n.parse().ok()).unwrap_or(0);
            // A silence that ran out is over.
            if c.muted {
                c.muted = self.mutes.get(&c.id).and_then(|t| t.parse::<i64>().ok()).is_none_or(|end| end > now);
            }
        }
        v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(pin(&b.id).cmp(&pin(&a.id))).then(b.time.cmp(&a.time)).then(a.id.cmp(&b.id)));
        v
    }

    /// Seconds, whether it was told in milliseconds or seconds.
    fn secs(t: i64) -> i64 {
        if t > 100_000_000_000 {
            t / 1000
        } else {
            t
        }
    }

    /// The chat is pinned (since `at`, any unit; 0 or less when not told) or not.
    pub fn set_pinned(&mut self, jid: &str, pinned: bool, at: i64) {
        let id = self.canon(jid);
        self.chat_mut(&id).pinned = pinned;
        if pinned {
            self.pins.insert(id, Store::secs(at).to_string());
        } else {
            self.pins.remove(&id);
        }
        self.dirty = true;
    }

    /// The chat is silenced until `end` (any unit; 0 or less: for ever), or not.
    pub fn set_muted(&mut self, jid: &str, muted: bool, end: i64) {
        let id = self.canon(jid);
        self.chat_mut(&id).muted = muted;
        if muted {
            self.mutes.insert(id, if end <= 0 { i64::MAX } else { Store::secs(end) }.to_string());
        } else {
            self.mutes.remove(&id);
        }
        self.dirty = true;
    }

    pub fn set_archived(&mut self, jid: &str, archived: bool) {
        let id = self.canon(jid);
        self.chat_mut(&id).archived = archived;
    }

    /// Read here or on the phone: the count goes; or marked as unread.
    pub fn set_read(&mut self, jid: &str, read: bool) {
        let id = self.canon(jid);
        let c = self.chat_mut(&id);
        c.unread = if read { 0 } else { c.unread.max(1) };
    }

    /// Chats pinned, archived, silenced, for the log.
    pub fn flags(&self) -> (usize, usize, usize) {
        let all = self.chats();
        (all.iter().filter(|c| c.pinned).count(), all.iter().filter(|c| c.archived).count(), all.iter().filter(|c| c.muted).count())
    }

    fn seen(&mut self, chat: &str) -> &mut HashSet<String> {
        if !self.seen.contains_key(chat) {
            let ids = std::fs::read_to_string(self.file(chat)).unwrap_or_default().lines().filter_map(|l| l.split('\t').next().map(unescape)).collect();
            self.seen.insert(chat.to_string(), ids);
        }
        self.seen.get_mut(chat).unwrap()
    }

    fn media_ids(&mut self, chat: &str) -> &mut HashSet<String> {
        if !self.with_media.contains_key(chat) {
            let ids = std::fs::read_to_string(self.file(chat)).unwrap_or_default().lines().filter(|l| l.matches('\t').count() >= 7).filter_map(|l| l.split('\t').next().map(unescape)).collect();
            self.with_media.insert(chat.to_string(), ids);
        }
        self.with_media.get_mut(chat).unwrap()
    }

    /// Keeps a message; false when it was already there. The chat's line
    /// follows if it is the latest. A message known without its media gets
    /// the media added (a second line: the later one of an id wins).
    pub fn add(&mut self, m: &Msg, count_unread: bool) -> std::io::Result<bool> {
        if !self.seen(&m.chat).insert(m.id.clone()) {
            if !m.media.is_empty() && self.media_ids(&m.chat).insert(m.id.clone()) {
                let path = self.file(&m.chat);
                let mut f = std::fs::OpenOptions::new().append(true).open(&path)?;
                f.write_all(m.line().as_bytes())?;
                self.unsynced.insert(path);
                self.upgrades += 1;
            }
            return Ok(false);
        }
        if !m.media.is_empty() {
            self.media_ids(&m.chat).insert(m.id.clone());
        }
        let path = self.file(&m.chat);
        self.created |= !path.exists();
        let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&path)?;
        f.write_all(m.line().as_bytes())?;
        self.unsynced.insert(path);
        let sender = if m.mine { String::new() } else { m.name.clone() };
        let c = self.chat_mut(&m.chat);
        if m.time >= c.time {
            c.time = m.time;
            c.last = if c.group && !sender.is_empty() { format!("{sender}: {}", m.text) } else { m.text.clone() };
        }
        if count_unread {
            // Writing in a chat, here or on the phone, is reading it.
            if m.mine {
                c.unread = 0;
            } else {
                c.unread += 1;
            }
        }
        Ok(true)
    }

    /// Changes a message: the changed copy is added as a new line (the later
    /// line of an id wins; the first stays in the file). None if not found.
    pub fn amend(&mut self, chat: &str, id: &str, f: impl FnOnce(&mut Msg)) -> std::io::Result<Option<Msg>> {
        let Some(mut m) = self.find(chat, id) else { return Ok(None) };
        f(&mut m);
        let path = self.file(chat);
        let mut file = std::fs::OpenOptions::new().append(true).open(&path)?;
        file.write_all(m.line().as_bytes())?;
        self.unsynced.insert(path);
        Ok(Some(m))
    }

    /// A reaction to a message: `who` reacts with `emoji` (empty: takes it back).
    pub fn react(&mut self, chat: &str, target: &str, who: &str, emoji: &str) -> std::io::Result<()> {
        let dir = self.dir.join("reactions");
        private_dir(&dir)?;
        let path = dir.join(chat.replace(['/', '\0'], "_"));
        let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
        f.write_all(format!("{}\t{}\t{}\n", escape(target), escape(who), escape(emoji)).as_bytes())?;
        f.sync_data()
    }

    /// The reactions of a chat: target, who, emoji; the latest of each person.
    pub fn reactions(&self, chat: &str) -> Vec<(String, String, String)> {
        let text = std::fs::read_to_string(self.dir.join("reactions").join(chat.replace(['/', '\0'], "_"))).unwrap_or_default();
        let mut latest: HashMap<(String, String), String> = HashMap::new();
        for l in text.lines() {
            let mut f = l.split('\t');
            if let (Some(t), Some(w), Some(e)) = (f.next(), f.next(), f.next()) {
                latest.insert((unescape(t), unescape(w)), unescape(e));
            }
        }
        let mut v: Vec<(String, String, String)> = latest.into_iter().filter(|(_, e)| !e.is_empty()).map(|((t, w), e)| (t, w, e)).collect();
        v.sort();
        v
    }

    /// Of a chat's last `n` messages, how many are media with no descriptor
    /// (stored before descriptors were kept): their files cannot be fetched.
    pub fn undescribed(&self, chat: &str, n: usize) -> usize {
        self.messages(chat, n).iter().filter(|m| m.media.is_empty() && is_media_text(&m.text) && !m.mine).count()
    }

    /// How many messages of a chat are stored.
    pub fn count(&self, chat: &str) -> usize {
        self.messages(chat, usize::MAX).len()
    }

    /// One message of a chat by its id.
    pub fn find(&self, chat: &str, id: &str) -> Option<Msg> {
        let text = std::fs::read_to_string(self.file(chat)).ok()?;
        text.lines().filter_map(|l| Msg::parse(chat, l)).rfind(|m| m.id == id)
    }

    /// The last `n` messages of a chat, oldest first.
    pub fn messages(&self, chat: &str, n: usize) -> Vec<Msg> {
        let text = std::fs::read_to_string(self.file(chat)).unwrap_or_default();
        // The later line of an id (the same message with its media) wins.
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut all: Vec<Msg> = Vec::new();
        for m in text.lines().filter_map(|l| Msg::parse(chat, l)) {
            match by_id.get(&m.id) {
                Some(k) => all[*k] = m,
                None => {
                    by_id.insert(m.id.clone(), all.len());
                    all.push(m);
                }
            }
        }
        all.sort_by_key(|m| m.time);
        let from = all.len().saturating_sub(n);
        all.split_off(from)
    }

    /// Makes what `add` appended durable: the message files, and the
    /// directory if one is new. Call before telling anyone it was kept.
    pub fn sync(&mut self) -> std::io::Result<()> {
        let files = std::mem::take(&mut self.unsynced);
        for p in files {
            std::fs::OpenOptions::new().append(true).open(p)?.sync_data()?;
        }
        if std::mem::take(&mut self.created) {
            sync_dir(&self.dir.join("messages"))?;
        }
        Ok(())
    }

    /// Lets go of the ids kept for chats nobody asked about lately.
    pub fn trim(&mut self) {
        self.seen.clear();
        self.with_media.clear();
    }

    /// Writes the chat list and the names if they changed.
    pub fn flush(&mut self) -> std::io::Result<()> {
        if !std::mem::take(&mut self.dirty) {
            return Ok(());
        }
        let mut chats: Vec<&Chat> = self.chats.values().collect();
        chats.sort_by(|a, b| a.id.cmp(&b.id));
        write_private(&self.dir.join("chats"), &chats.iter().map(|c| c.line()).collect::<String>())?;
        let pairs = |m: &HashMap<String, String>| {
            let mut v: Vec<(&String, &String)> = m.iter().collect();
            v.sort();
            v.iter().map(|(k, v)| format!("{}\t{}\n", escape(k), escape(v))).collect::<String>()
        };
        write_private(&self.dir.join("names"), &pairs(&self.names))?;
        write_private(&self.dir.join("saved"), &pairs(&self.saved))?;
        write_private(&self.dir.join("titles"), &pairs(&self.titles))?;
        write_private(&self.dir.join("lids"), &pairs(&self.lids))?;
        write_private(&self.dir.join("ends"), &pairs(&self.ends))?;
        write_private(&self.dir.join("pins"), &pairs(&self.pins))?;
        write_private(&self.dir.join("mutes"), &pairs(&self.mutes))?;
        write_private(&self.dir.join("members"), &pairs(&self.members))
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
        Msg { id: id.into(), chat: chat.into(), from: "39333@s.whatsapp.net".into(), name: "Anna".into(), text: text.into(), time, mine, media: String::new(), reply: String::new() }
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
    fn a_saved_name_wins_over_the_title_and_the_push_name() {
        let d = dir("priority");
        let mut s = Store::open(&d).unwrap();
        let jid = "39333@s.whatsapp.net";
        s.chat_mut(jid);
        assert_eq!(s.chat(jid).unwrap().name, "39333");
        s.set_name(jid, "Anny");
        assert_eq!(s.chat(jid).unwrap().name, "Anny");
        s.set_title(jid, "Anna R.");
        s.set_name(jid, "Anny 2");
        assert_eq!(s.chat(jid).unwrap().name, "Anna R.");
        s.set_saved(jid, "Anna Rossi");
        assert_eq!(s.chat(jid).unwrap().name, "Anna Rossi");
        assert_eq!(s.display(jid, "Anny 2"), "Anna Rossi");
        s.flush().unwrap();
        assert_eq!(Store::open(&d).unwrap().name_of(jid), "Anna Rossi");
    }

    #[test]
    fn the_lid_chat_joins_the_number_chat_without_losing_messages() {
        let d = dir("lid");
        let mut s = Store::open(&d).unwrap();
        let (lid, pn) = ("555@lid", "39333@s.whatsapp.net");
        assert!(s.add(&msg("a", lid, 10, "dal lid", false), true).unwrap());
        assert!(s.add(&msg("b", lid, 30, "ultimo", true), true).unwrap());
        assert!(s.add(&msg("a", pn, 10, "dal numero", false), true).unwrap());
        assert!(s.add(&msg("c", pn, 20, "solo qui", false), true).unwrap());
        s.set_saved(pn, "Anna Rossi");
        assert_eq!(s.canon(lid), lid);
        assert!(s.learn_lid("555@lid", "39333@s.whatsapp.net"));
        assert!(!s.learn_lid("555", "39333"));
        assert_eq!(s.canon("555:7@lid"), pn);
        assert!(s.chat(lid).is_none());
        let c = s.chat(pn).unwrap();
        assert_eq!((c.name.as_str(), c.last.as_str(), c.unread), ("Anna Rossi", "ultimo", 2));
        let ids: Vec<String> = s.messages(pn, 10).into_iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), 3);
        assert!(s.messages(lid, 10).is_empty());
        // The lid's name is the number's.
        assert_eq!(s.name_of(lid), "Anna Rossi");
        s.flush().unwrap();
        assert_eq!(Store::open(&d).unwrap().canon(lid), pn);
    }

    #[test]
    fn pinned_chats_lead_in_the_order_they_were_pinned_and_a_silence_ends() {
        let d = dir("pins");
        let mut s = Store::open(&d).unwrap();
        let (a, b, c) = ("1@s.whatsapp.net", "2@s.whatsapp.net", "3@s.whatsapp.net");
        for (id, t) in [(a, 30), (b, 20), (c, 10)] {
            s.chat_mut(id).time = t;
        }
        s.set_pinned(c, true, 1_700_000_000);
        s.set_pinned(b, true, 1_700_000_500_000);
        let order: Vec<String> = s.chats().into_iter().map(|c| c.id).collect();
        assert_eq!(order, [b, c, a]);
        s.set_muted(a, true, 1_000);
        assert!(!s.chats().iter().find(|x| x.id == a).unwrap().muted, "a silence in the past is over");
        s.set_muted(a, true, 0);
        assert!(s.chats().iter().find(|x| x.id == a).unwrap().muted);
        s.set_archived(c, true);
        s.set_read(c, false);
        assert_eq!(s.flags(), (2, 1, 1));
        s.flush().unwrap();
        let t = Store::open(&d).unwrap();
        assert_eq!(t.chats().into_iter().map(|c| c.id).collect::<Vec<_>>(), [b, c, a]);
        assert_eq!(t.chat(c).unwrap().unread, 1);
    }

    #[test]
    fn a_message_of_ours_reads_the_chat() {
        let d = dir("mine");
        let chat = "39333@s.whatsapp.net";
        let mut s = Store::open(&d).unwrap();
        s.add(&msg("a", chat, 10, "ciao", false), true).unwrap();
        s.add(&msg("b", chat, 11, "ancora", false), true).unwrap();
        assert_eq!(s.chat(chat).unwrap().unread, 2);
        s.add(&msg("c", chat, 12, "risposto dal telefono", true), true).unwrap();
        assert_eq!(s.chat(chat).unwrap().unread, 0);
        // History does not change the count by itself.
        s.add(&msg("d", chat, 5, "vecchio", false), false).unwrap();
        assert_eq!(s.chat(chat).unwrap().unread, 0);
    }

    #[test]
    fn a_known_message_gets_its_media_later_without_a_duplicate() {
        let d = dir("upgrade");
        let chat = "39333@s.whatsapp.net";
        let mut s = Store::open(&d).unwrap();
        s.add(&msg("a", chat, 10, "📷", false), false).unwrap();
        let mut again = msg("a", chat, 10, "📷", false);
        again.media = "AAAA".into();
        assert!(!s.add(&again, false).unwrap());
        assert!(!s.add(&again, false).unwrap());
        s.sync().unwrap();
        let m = s.messages(chat, 10);
        assert_eq!((m.len(), m[0].media.as_str()), (1, "AAAA"));
        assert_eq!(std::fs::read_to_string(d.join("messages").join(chat)).unwrap().lines().count(), 2);
        assert_eq!(Store::open(&d).unwrap().find(chat, "a").unwrap().media, "AAAA");
    }

    #[test]
    fn a_torn_last_line_is_cut_and_a_bad_checksum_is_refused() {
        let d = dir("torn");
        let chat = "39333@s.whatsapp.net";
        {
            let mut s = Store::open(&d).unwrap();
            s.add(&msg("a", chat, 10, "uno", false), false).unwrap();
            s.add(&msg("b", chat, 20, "due", false), false).unwrap();
            s.sync().unwrap();
        }
        let path = d.join("messages").join(chat);
        let mut text = std::fs::read_to_string(&path).unwrap();
        // The second line loses its end, as in a crash; a third is altered.
        text.truncate(text.len() - 6);
        std::fs::write(&path, &text).unwrap();
        let mut s = Store::open(&d).unwrap();
        assert_eq!(s.messages(chat, 10).len(), 1);
        assert!(path.with_extension("torn").exists());
        // The cut line can be added again, whole.
        assert!(s.add(&msg("b", chat, 20, "due", false), false).unwrap());
        s.sync().unwrap();
        assert_eq!(s.messages(chat, 10).len(), 2);
        let altered = std::fs::read_to_string(&path).unwrap().replace("due", "tre");
        std::fs::write(&path, altered).unwrap();
        assert_eq!(Store::open(&d).unwrap().messages(chat, 10).len(), 1);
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
        assert_eq!((list[0].name.as_str(), list[0].last.as_str(), list[0].unread, list[0].time), ("Anna Rossi", "risposta", 0, 20));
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

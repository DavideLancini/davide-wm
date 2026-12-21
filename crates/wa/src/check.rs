//! Is the store whole? Counts only (no names, no texts): what is kept, what is
//! missing and what the phone said about it; and the daily copy of the store.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::store::{unescape, Chat, Msg};

/// The state of the store in `dir`, read without changing anything (the back
/// end may be writing meanwhile).
pub fn report(dir: &Path) -> String {
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap_or_default();
    let chats: Vec<Chat> = read("chats").lines().filter_map(Chat::parse).collect();
    let ends: BTreeMap<String, String> = read("ends").lines().filter_map(|l| l.split_once('\t').map(|(k, v)| (unescape(k), unescape(v)))).collect();
    let (mut total, mut corrupt, mut duplicate, mut torn, mut with, mut orphan) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut oldest, mut newest) = (i64::MAX, 0i64);
    let (mut bare, mut bare_chats, mut described) = (0usize, 0usize, 0usize);
    let (mut empty_known, mut stale, mut more_on_phone, mut done_on_phone) = (0usize, 0usize, 0usize, 0usize);
    let ids: HashSet<&str> = chats.iter().map(|c| c.id.as_str()).collect();
    let mut files = std::collections::HashMap::new();
    if let Ok(d) = std::fs::read_dir(dir.join("messages")) {
        for e in d.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.ends_with(".torn") {
                torn += 1;
            } else {
                files.insert(name, e.path());
            }
        }
    }
    for (name, path) in &files {
        if !ids.contains(name.as_str()) {
            orphan += 1;
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut seen: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
        let (mut n, mut last) = (0usize, 0i64);
        let before = bare;
        for l in text.lines().filter(|l| !l.is_empty()) {
            match Msg::parse(name, l) {
                Some(m) => {
                    // The same message again with its media is not a duplicate.
                    if let Some(had) = seen.insert(m.id.clone(), !m.media.is_empty()) {
                        if had || m.media.is_empty() {
                            duplicate += 1;
                        }
                    }
                    n += 1;
                    if crate::store::is_media_text(&m.text) {
                        if m.media.is_empty() {
                            bare += 1;
                        } else {
                            described += 1;
                        }
                    }
                    last = last.max(m.time);
                    oldest = oldest.min(m.time);
                    newest = newest.max(m.time);
                }
                None => corrupt += 1,
            }
        }
        total += n;
        bare_chats += (bare > before) as usize;
        with += (n > 0) as usize;
        if let Some(c) = chats.iter().find(|c| &c.id == name) {
            stale += (n > 0 && c.time > last + 86400) as usize;
        }
    }
    for c in &chats {
        let stored = files.contains_key(&c.id);
        empty_known += (!stored && c.time > 0) as usize;
        match ends.get(&c.id).map(String::as_str) {
            Some(e) if e.contains("MORE") => more_on_phone += 1,
            Some(_) => done_on_phone += 1,
            None => {}
        }
    }
    let day = |t: i64| if t == i64::MAX || t == 0 { "-".to_string() } else { let (y, m, d, _, _) = crate::check::local(t); format!("{y}-{m:02}-{d:02}") };
    let mut out = String::new();
    let _ = writeln!(out, "chats {} ({} groups), with messages stored {}, without {} (of those {} had a message at the phone)", chats.len(), chats.iter().filter(|c| c.group).count(), with, chats.len().saturating_sub(with), empty_known);
    let _ = writeln!(out, "messages {total}, from {} to {}", day(oldest), day(newest));
    let _ = writeln!(out, "media messages: {described} with a descriptor, {bare} without (in {bare_chats} chats): their pictures and files cannot be fetched until the phone sends them again");
    let _ = writeln!(out, "damaged lines {corrupt}, duplicate ids {duplicate}, torn endings cut {torn}, message files without a chat {orphan}");
    let _ = writeln!(out, "chats whose newest stored message is over a day older than the chat's {stale}");
    let _ = writeln!(out, "the phone said about the end of a chat's history: more remains on it {more_on_phone}, complete {done_on_phone}, nothing said {}", chats.len().saturating_sub(more_on_phone + done_on_phone));
    let mut syncs: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
    for l in read("syncs.log").lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() >= 6 {
            let e = syncs.entry(f[1].to_string()).or_default();
            e.0 += 1;
            e.1 += f[3].parse().unwrap_or(0);
            e.2 += f[4].parse().unwrap_or(0);
            e.3 += f[5].parse().unwrap_or(0);
        }
    }
    for (t, (chunks, conv, msgs, kept)) in &syncs {
        let _ = writeln!(out, "sync {t}: {chunks} chunks, {conv} conversations, {msgs} messages, {kept} new");
    }
    let (mut chunks, mut undone) = (0, 0);
    if let Ok(d) = std::fs::read_dir(dir.join("history")) {
        for e in d.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "zlib") {
                chunks += 1;
                undone += !p.with_extension("done").exists() as usize;
            }
        }
    }
    let _ = writeln!(out, "history chunks kept raw {chunks}, not yet kept in the store {undone}");
    let backups: Vec<String> = std::fs::read_dir(dir.join("backup")).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect()).unwrap_or_default();
    let _ = writeln!(out, "backups {} (latest {})", backups.len(), backups.iter().max().map_or("none", String::as_str));
    out
}

pub(crate) fn local(t: i64) -> (i32, u32, u32, u32, u32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32)
}

/// Copies the store to `backup/<day>` if today's is not there, and keeps the
/// last seven. Plain copies of the text files; not the session's keys.
pub fn backup(dir: &Path) -> std::io::Result<bool> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let (y, m, d, _, _) = local(now);
    let root = dir.join("backup");
    let today = root.join(format!("{y}-{m:02}-{d:02}"));
    if today.exists() {
        return Ok(false);
    }
    use std::os::unix::fs::DirBuilderExt;
    let part = root.join(".part");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(part.join("messages"))?;
    for f in ["chats", "names", "saved", "titles", "lids", "ends", "syncs.log"] {
        if dir.join(f).exists() {
            std::fs::copy(dir.join(f), part.join(f))?;
        }
    }
    for e in std::fs::read_dir(dir.join("messages"))?.flatten() {
        std::fs::copy(e.path(), part.join("messages").join(e.file_name()))?;
    }
    std::fs::File::open(&part)?.sync_all()?;
    std::fs::rename(&part, &today)?;
    let mut days: Vec<String> = std::fs::read_dir(&root)?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect();
    days.sort();
    while days.len() > 7 {
        let _ = std::fs::remove_dir_all(root.join(days.remove(0)));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn the_report_counts_and_the_backup_is_a_copy() {
        let d = std::env::temp_dir().join(format!("wa-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = Store::open(&d).unwrap();
        let chat = "39333@s.whatsapp.net";
        for (i, id) in ["a", "b", "b"].iter().enumerate() {
            let m = Msg { id: id.to_string(), chat: chat.into(), from: chat.into(), name: "A".into(), text: format!("t{i}"), time: 1_700_000_000 + i as i64, mine: false, media: String::new(), reply: String::new() };
            s.add(&m, false).unwrap();
        }
        s.chat_mut("39444@s.whatsapp.net").time = 5;
        s.flush().unwrap();
        s.sync().unwrap();
        let r = report(&d);
        assert!(r.contains("chats 2 (0 groups), with messages stored 1"), "{r}");
        assert!(r.contains("messages 2,"), "{r}");
        assert!(backup(&d).unwrap());
        assert!(!backup(&d).unwrap());
        let day = std::fs::read_dir(d.join("backup")).unwrap().flatten().next().unwrap().path();
        assert_eq!(std::fs::read(day.join("messages").join(chat)).unwrap(), std::fs::read(d.join("messages").join(chat)).unwrap());
        let _ = std::fs::remove_dir_all(d);
    }
}

//! The cache on disk, plain files readable by the owner only:
//!
//! ```text
//! <data>/<account>/folders            one line per folder: name, role, unread, total
//! <data>/<account>/<folder>/index     UIDVALIDITY, UIDNEXT, then one line per header
//! <data>/<account>/<folder>/{cur,new,tmp}   a Maildir: one file per message
//!                                     whose body was fetched, `<uid>:2,<flags>`
//! ```
//!
//! The folder's directory name is its name with everything but letters,
//! digits and `-_.` percent-encoded. Values in the text files are tab
//! separated, tabs and newlines escaped.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::model::{Flags, Folder, Header, Role};
use crate::util::pct_encode;

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "")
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
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data)?;
    std::fs::rename(&tmp, path)
}

/// What a folder's index says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderCache {
    pub uidvalidity: u32,
    pub uidnext: u32,
    /// By UID, oldest first.
    pub headers: Vec<Header>,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(root: &Path, account: &str) -> std::io::Result<Store> {
        let dir = root.join(account);
        private_dir(&dir)?;
        Ok(Store { dir })
    }

    fn folder_dir(&self, folder: &str) -> PathBuf {
        self.dir.join(pct_encode(folder))
    }

    fn make(&self, folder: &str) -> std::io::Result<PathBuf> {
        let d = self.folder_dir(folder);
        for sub in ["cur", "new", "tmp"] {
            private_dir(&d.join(sub))?;
        }
        Ok(d)
    }

    pub fn load_folders(&self) -> Vec<Folder> {
        let text = std::fs::read_to_string(self.dir.join("folders")).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                Some(Folder { name: unescape(f.first()?), role: Role::parse(f.get(1)?), unread: f.get(2)?.parse().ok()?, total: f.get(3)?.parse().ok()? })
            })
            .collect()
    }

    pub fn save_folders(&self, folders: &[Folder]) -> std::io::Result<()> {
        let text: String = folders.iter().map(|f| format!("{}\t{}\t{}\t{}\n", escape(&f.name), f.role.as_str(), f.unread, f.total)).collect();
        write_private(&self.dir.join("folders"), text.as_bytes())
    }

    /// The uids whose bodies are in the Maildir, with the flags in their names.
    fn files(&self, folder: &str) -> HashMap<u32, (PathBuf, Flags)> {
        let mut m = HashMap::new();
        for sub in ["cur", "new"] {
            let Ok(rd) = std::fs::read_dir(self.folder_dir(folder).join(sub)) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let (uid, info) = name.split_once(':').unwrap_or((&name, ""));
                if let Ok(uid) = uid.parse() {
                    m.insert(uid, (e.path(), Flags::from_maildir(info.strip_prefix("2,").unwrap_or(""))));
                }
            }
        }
        m
    }

    pub fn load(&self, folder: &str) -> FolderCache {
        let text = std::fs::read_to_string(self.folder_dir(folder).join("index")).unwrap_or_default();
        let files = self.files(folder);
        let mut c = FolderCache::default();
        for line in text.lines() {
            let f: Vec<String> = line.split('\t').map(unescape).collect();
            if let Some(v) = line.strip_prefix("uidvalidity ") {
                c.uidvalidity = v.parse().unwrap_or(0);
            } else if let Some(v) = line.strip_prefix("uidnext ") {
                c.uidnext = v.parse().unwrap_or(0);
            } else if f.len() >= 12 {
                let Ok(uid) = f[0].parse() else { continue };
                c.headers.push(Header {
                    uid,
                    flags: Flags::from_maildir(&f[1]),
                    date: f[2].parse().unwrap_or(0),
                    size: f[3].parse().unwrap_or(0),
                    attach: f[4] == "1",
                    message_id: f[5].clone(),
                    in_reply_to: f[6].clone(),
                    references: f[7].split_whitespace().map(str::to_string).collect(),
                    from: f[8].clone(),
                    to: f[9].clone(),
                    cc: f[10].clone(),
                    subject: f[11].clone(),
                    cached: files.contains_key(&uid),
                });
            }
        }
        c.headers.sort_by_key(|h| h.uid);
        c
    }

    pub fn save(&self, folder: &str, c: &FolderCache) -> std::io::Result<()> {
        let d = self.make(folder)?;
        let mut text = format!("uidvalidity {}\nuidnext {}\n", c.uidvalidity, c.uidnext);
        for h in &c.headers {
            let f = [
                h.uid.to_string(),
                h.flags.maildir(),
                h.date.to_string(),
                h.size.to_string(),
                (h.attach as u8).to_string(),
                h.message_id.clone(),
                h.in_reply_to.clone(),
                h.references.join(" "),
                h.from.clone(),
                h.to.clone(),
                h.cc.clone(),
                h.subject.clone(),
            ];
            text.push_str(&f.iter().map(|s| escape(s)).collect::<Vec<_>>().join("\t"));
            text.push('\n');
        }
        write_private(&d.join("index"), text.as_bytes())
    }

    pub fn body(&self, folder: &str, uid: u32) -> Option<Vec<u8>> {
        std::fs::read(self.files(folder).get(&uid)?.0.clone()).ok()
    }

    /// Files a fetched message in the Maildir, through `tmp`.
    pub fn put_body(&self, folder: &str, uid: u32, flags: Flags, raw: &[u8]) -> std::io::Result<()> {
        let d = self.make(folder)?;
        let tmp = d.join("tmp").join(format!("{uid}.{}", std::process::id()));
        write_private(&tmp, raw)?;
        let _ = self.drop_file(folder, uid);
        std::fs::rename(&tmp, d.join("cur").join(format!("{uid}:2,{}", flags.maildir())))
    }

    /// Renames the message's file to carry `flags`, if it has one.
    pub fn set_flags(&self, folder: &str, uid: u32, flags: Flags) {
        if let Some((path, old)) = self.files(folder).get(&uid) {
            if *old != flags {
                if let Err(e) = std::fs::rename(path, self.folder_dir(folder).join("cur").join(format!("{uid}:2,{}", flags.maildir()))) {
                    log::warn!(target: "mail", "store: renaming the flags of uid {uid} in {folder} failed: {e} ({e:?})");
                }
            }
        }
    }

    fn drop_file(&self, folder: &str, uid: u32) -> std::io::Result<()> {
        match self.files(folder).get(&uid) {
            Some((p, _)) => std::fs::remove_file(p),
            None => Ok(()),
        }
    }

    pub fn remove(&self, folder: &str, uid: u32) {
        if let Err(e) = self.drop_file(folder, uid) {
            log::warn!(target: "mail", "store: removing uid {uid} of {folder} failed: {e} ({e:?})");
        }
    }

    /// Forgets everything of a folder (its UIDVALIDITY changed, or it is gone).
    pub fn clear(&self, folder: &str) {
        if let Err(e) = std::fs::remove_dir_all(self.folder_dir(folder)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(target: "mail", "store: clearing {folder} failed: {e} ({e:?})");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mail-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn header(uid: u32) -> Header {
        Header { uid, flags: Flags(Flags::SEEN | Flags::FLAGGED), date: 1_797_498_000, size: 1234, message_id: "<a@x>".into(), references: vec!["<r1@x>".into(), "<r2@x>".into()], from: "Anna \"R\" <a@x.it>".into(), subject: "Tab\there\nand line".into(), attach: true, ..Default::default() }
    }

    #[test]
    fn the_cache_survives_a_restart_and_is_private() {
        let root = temp("roundtrip");
        let s = Store::open(&root, "casa").unwrap();
        let folders = vec![Folder { name: "INBOX".into(), role: Role::Inbox, unread: 3, total: 10 }, Folder { name: "Lavoro/Citt\u{e0}".into(), role: Role::Other, unread: 0, total: 1 }];
        s.save_folders(&folders).unwrap();
        assert_eq!(s.load_folders(), folders);
        let mut c = FolderCache { uidvalidity: 7, uidnext: 12, headers: vec![header(5), header(11)] };
        s.save("Lavoro/Citt\u{e0}", &c).unwrap();
        s.put_body("Lavoro/Citt\u{e0}", 11, Flags(Flags::SEEN), b"Subject: x\r\n\r\nbody").unwrap();
        c.headers[1].cached = true;
        assert_eq!(s.load("Lavoro/Citt\u{e0}"), c);
        assert_eq!(s.body("Lavoro/Citt\u{e0}", 11).as_deref(), Some(&b"Subject: x\r\n\r\nbody"[..]));
        assert_eq!(s.body("Lavoro/Citt\u{e0}", 5), None);
        s.set_flags("Lavoro/Citt\u{e0}", 11, Flags(Flags::SEEN | Flags::ANSWERED));
        let name = std::fs::read_dir(root.join("casa/Lavoro%2FCitt%C3%A0/cur")).unwrap().next().unwrap().unwrap().file_name();
        assert_eq!(name.to_string_lossy(), "11:2,RS");
        assert_eq!(std::fs::metadata(root.join("casa/Lavoro%2FCitt%C3%A0/index")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(root.join("casa")).unwrap().permissions().mode() & 0o777, 0o700);
        s.remove("Lavoro/Citt\u{e0}", 11);
        assert!(!s.load("Lavoro/Citt\u{e0}").headers[1].cached);
        s.clear("Lavoro/Citt\u{e0}");
        assert_eq!(s.load("Lavoro/Citt\u{e0}"), FolderCache::default());
        let _ = std::fs::remove_dir_all(root);
    }
}

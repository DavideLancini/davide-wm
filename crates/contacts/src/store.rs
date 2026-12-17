//! The book on disk, in plain text files readable by the owner only: one
//! file per source in `sources/` (what it said last, replaced whole at each
//! sync), `local` (what the user did by hand) and `synced` (when each source
//! last gave its list). A file is blocks of `key: value` lines, one block
//! per person, a blank line between them; a newline in a value is `\n`.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::model::{Book, Local, Record};

type Block = Vec<(String, String)>;

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "")
}

pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (c, c == '\\') {
            (_, false) => out.push(c),
            _ => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            },
        }
    }
    out
}

fn write_blocks(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        for (k, v) in b {
            out.push_str(&format!("{k}: {}\n", escape(v)));
        }
        out.push('\n');
    }
    out
}

fn read_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut cur: Block = Vec::new();
    for line in text.lines() {
        match line.split_once(": ").or_else(|| line.strip_suffix(':').map(|k| (k, ""))) {
            Some((k, v)) => cur.push((k.to_string(), unescape(v))),
            None if line.trim().is_empty() && !cur.is_empty() => blocks.push(std::mem::take(&mut cur)),
            None => {}
        }
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }
    blocks
}

fn all<'a>(b: &'a Block, key: &'a str) -> impl Iterator<Item = &'a str> {
    b.iter().filter(move |(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn one<'a>(b: &'a Block, key: &str) -> Option<&'a str> {
    b.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn record_block(r: &Record) -> Block {
    let mut b: Block = vec![("key".into(), r.key.clone()), ("name".into(), r.name.clone())];
    b.extend(r.phones.iter().map(|p| ("phone".into(), p.clone())));
    b.extend(r.emails.iter().map(|e| ("email".into(), e.clone())));
    if !r.notes.is_empty() {
        b.push(("note".into(), r.notes.clone()));
    }
    b.push(("seen".into(), r.seen.to_string()));
    if !r.meta.is_empty() {
        b.push(("meta".into(), r.meta.clone()));
    }
    b
}

fn record_of(b: &Block) -> Option<Record> {
    Some(Record {
        key: one(b, "key")?.to_string(),
        name: one(b, "name").unwrap_or("").to_string(),
        phones: all(b, "phone").map(str::to_string).collect(),
        emails: all(b, "email").map(str::to_string).collect(),
        notes: one(b, "note").unwrap_or("").to_string(),
        seen: one(b, "seen").and_then(|s| s.parse().ok()).unwrap_or(0),
        meta: one(b, "meta").unwrap_or("").to_string(),
    })
}

fn local_block(l: &Local) -> Block {
    let mut b: Block = vec![("id".into(), l.id.clone())];
    let mut set = Vec::new();
    if let Some(n) = &l.name {
        set.push("name");
        b.push(("name".into(), n.clone()));
    }
    if let Some(p) = &l.phones {
        set.push("phones");
        b.extend(p.iter().map(|p| ("phone".into(), p.clone())));
    }
    if let Some(e) = &l.emails {
        set.push("emails");
        b.extend(e.iter().map(|e| ("email".into(), e.clone())));
    }
    if let Some(n) = &l.notes {
        set.push("notes");
        b.push(("note".into(), n.clone()));
    }
    if !set.is_empty() {
        b.push(("set".into(), set.join(" ")));
    }
    b.extend(l.links.iter().map(|k| ("link".into(), k.clone())));
    if l.deleted {
        b.push(("deleted".into(), "1".into()));
    }
    b.push(("edited".into(), l.edited.to_string()));
    b
}

fn local_of(b: &Block) -> Option<Local> {
    let set: Vec<&str> = one(b, "set").unwrap_or("").split(' ').collect();
    Some(Local {
        id: one(b, "id")?.to_string(),
        name: set.contains(&"name").then(|| one(b, "name").unwrap_or("").to_string()),
        phones: set.contains(&"phones").then(|| all(b, "phone").map(str::to_string).collect()),
        emails: set.contains(&"emails").then(|| all(b, "email").map(str::to_string).collect()),
        notes: set.contains(&"notes").then(|| one(b, "note").unwrap_or("").to_string()),
        links: all(b, "link").map(str::to_string).collect(),
        deleted: one(b, "deleted") == Some("1"),
        edited: one(b, "edited").and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

pub struct Store {
    dir: PathBuf,
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

pub fn write_private(path: &Path, data: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data.as_bytes())?;
    std::fs::rename(&tmp, path)
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<(Store, Book)> {
        private_dir(&dir.join("sources"))?;
        let mut book = Book::new();
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        for e in std::fs::read_dir(dir.join("sources"))?.flatten() {
            if e.path().extension().is_none() {
                book.records.extend(read_blocks(&read(e.path())).iter().filter_map(record_of));
            }
        }
        book.records.sort_by(|a, b| a.key.cmp(&b.key));
        book.local = read_blocks(&read(dir.join("local"))).iter().filter_map(local_of).collect();
        for l in read(dir.join("synced")).lines() {
            if let Some((s, t)) = l.split_once('\t') {
                book.synced.insert(s.to_string(), t.parse().unwrap_or(0));
            }
        }
        Ok((Store { dir: dir.to_path_buf() }, book))
    }

    pub fn save_source(&self, book: &Book, source: &str) -> std::io::Result<()> {
        let blocks: Vec<Block> = book.source(source).into_iter().map(record_block).collect();
        write_private(&self.dir.join("sources").join(source), &write_blocks(&blocks))?;
        self.save_synced(book)
    }

    pub fn save_local(&self, book: &Book) -> std::io::Result<()> {
        write_private(&self.dir.join("local"), &write_blocks(&book.local.iter().map(local_block).collect::<Vec<_>>()))
    }

    fn save_synced(&self, book: &Book) -> std::io::Result<()> {
        write_private(&self.dir.join("synced"), &book.synced.iter().map(|(s, t)| format!("{s}\t{t}\n")).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Fields;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("contacts-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_book_survives_a_restart() {
        let dir = temp("roundtrip");
        let (store, mut book) = Store::open(&dir).unwrap();
        let mut r = Record::new("google:people/c1");
        (r.name, r.phones, r.emails, r.notes, r.meta) = ("Anna\tRossi".into(), vec!["333 111 2222".into()], vec!["a@x.it".into()], "line one\nline \\two".into(), "etag1".into());
        book.replace_source("google", vec![r], 100);
        book.replace_source("wa", vec![Record { key: "wa:393331112222@s.whatsapp.net".into(), name: "Anna".into(), phones: vec!["+393331112222".into()], ..Default::default() }], 150);
        let id = book.merged()[0].id.clone();
        book.edit(Some(&id), Fields { name: "Anna R.".into(), phones: vec!["+393331112222".into()], emails: vec![], notes: String::new() }, 200);
        let gone = book.edit(None, Fields { name: "Dino".into(), ..Default::default() }, 210).unwrap();
        book.delete(&gone, 220);
        store.save_source(&book, "google").unwrap();
        store.save_source(&book, "wa").unwrap();
        store.save_local(&book).unwrap();
        let (_, again) = Store::open(&dir).unwrap();
        assert_eq!(again.merged(), book.merged());
        assert_eq!(again.local, book.local);
        assert_eq!(again.synced, book.synced);
        assert_eq!(again.source("google")[0].notes, "line one\nline \\two");
        let mode = std::fs::metadata(dir.join("local")).unwrap();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_can_be_edited_by_hand() {
        let blocks = read_blocks("key: tg:5\nname: Eva\nphone: +393331110000\n\n\nkey: tg:6\nname:\nseen: 9\n");
        let recs: Vec<Record> = blocks.iter().filter_map(record_of).collect();
        assert_eq!((recs.len(), recs[0].name.as_str(), recs[1].name.as_str(), recs[1].seen), (2, "Eva", "", 9));
    }
}

//! The names the book gives back to the other apps, as files they read:
//! `export/wa` (`jid<TAB>name`, for the people wa has a chat with, whose
//! name is not already what wa has) and `export/tg` (`user id<TAB>name`).
//! Strings escaped as wa's files (`\t`, `\n`, `\\`).

use std::collections::HashSet;
use std::path::Path;

use crate::model::Book;
use crate::phone;
use crate::store::write_private;

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

/// Names for wa's JIDs: for each merged contact with a name, each of its
/// numbers wa has a chat with, unless wa's own record already says so.
pub fn wa(book: &Book, chats: &HashSet<String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in book.merged().iter().filter(|c| !c.name.is_empty()) {
        for p in &c.phones {
            let jid = phone::to_jid(p);
            let own = book.records.iter().find(|r| r.key == format!("wa:{jid}")).map(|r| r.name.as_str());
            if (chats.contains(&jid) || own.is_some()) && own != Some(c.name.as_str()) {
                out.push((jid, c.name.clone()));
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// Names for Telegram users: the contacts with a tg record, under a
/// name tg does not have.
pub fn tg(book: &Book) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in book.merged().iter().filter(|c| !c.name.is_empty()) {
        for (key, _) in &c.links {
            let Some(id) = key.strip_prefix("tg:") else { continue };
            if book.records.iter().find(|r| r.key == *key).is_some_and(|r| r.name != c.name) {
                out.push((id.to_string(), c.name.clone()));
            }
        }
    }
    out.sort();
    out
}

/// Writes `export/<service>` if its content changed; whether it did.
pub fn write(dir: &Path, service: &str, rows: &[(String, String)]) -> std::io::Result<bool> {
    let text: String = rows.iter().map(|(k, v)| format!("{}\t{}\n", escape(k), escape(v))).collect();
    let path = dir.join("export").join(service);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    std::fs::create_dir_all(dir.join("export"))?;
    write_private(&path, &text)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Record;

    fn rec(key: &str, name: &str, phone: &str) -> Record {
        Record { key: key.into(), name: name.into(), phones: vec![phone.into()], ..Default::default() }
    }

    #[test]
    fn wa_gets_the_names_it_lacks() {
        let mut b = Book::new();
        b.replace_source("google", vec![rec("google:people/1", "Anna Rossi", "+393331112222"), rec("google:people/2", "Bruno", "+393334445555"), rec("google:people/3", "Carla", "+393336667777")], 1);
        b.replace_source("wa", vec![rec("wa:393331112222@s.whatsapp.net", "Anna", "+393331112222"), rec("wa:393334445555@s.whatsapp.net", "Bruno", "+393334445555")], 1);
        let chats: HashSet<String> = ["393331112222@s.whatsapp.net", "393334445555@s.whatsapp.net", "393999000111@s.whatsapp.net"].iter().map(|s| s.to_string()).collect();
        assert_eq!(wa(&b, &chats), vec![("393331112222@s.whatsapp.net".to_string(), "Anna Rossi".to_string())], "Bruno is already Bruno there; Carla has no chat");
    }

    #[test]
    fn tg_gets_names_for_its_users() {
        let mut b = Book::new();
        b.replace_source("google", vec![rec("google:people/1", "Eva Verdi", "+393331110000")], 1);
        b.replace_source("tg", vec![rec("tg:777", "Eva", "+393331110000")], 1);
        assert_eq!(tg(&b), vec![("777".to_string(), "Eva Verdi".to_string())]);
    }

    #[test]
    fn a_file_is_rewritten_only_when_it_changes() {
        let d = std::env::temp_dir().join(format!("contacts-export-{}", std::process::id()));
        let rows = vec![("j".to_string(), "A\tB".to_string())];
        assert!(write(&d, "wa", &rows).unwrap());
        assert!(!write(&d, "wa", &rows).unwrap());
        assert_eq!(std::fs::read_to_string(d.join("export/wa")).unwrap(), "j\tA\\tB\n");
        let _ = std::fs::remove_dir_all(d);
    }
}

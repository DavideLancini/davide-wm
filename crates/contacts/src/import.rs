//! What the other apps already know: wa's names and chats, tg's contacts.
//! Their files are read, never written. wa's are its `names` file (JID, name)
//! and `chats`; tg is asked to write `contacts` (see `tg`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::model::Record;
use crate::phone;
use crate::store::unescape;

/// wa's data directory, beside ours.
pub fn wa_dir(ours: &Path) -> PathBuf {
    ours.with_file_name("wa")
}

/// tg's data directory, beside ours.
pub fn tg_dir(ours: &Path) -> PathBuf {
    ours.with_file_name("tg")
}

fn lines(path: &Path) -> Option<Vec<Vec<String>>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(target: "contacts", "{} not read: {e} ({e:?})", path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()));
            }
            return None;
        }
    };
    Some(text.lines().map(|l| l.split('\t').map(unescape).collect()).collect())
}

/// The people wa has a name for, by their phone number; `None` when wa has
/// no names file (it was never opened): the book keeps what it had.
pub fn wa(dir: &Path) -> Option<Vec<Record>> {
    let names = lines(&dir.join("names"))?;
    Some(
        names
            .into_iter()
            .filter_map(|f| {
                let (jid, name) = (f.first()?, f.get(1)?.trim());
                let number = phone::from_jid(jid)?;
                (!name.is_empty() && name != number.trim_start_matches('+')).then(|| Record { key: format!("wa:{jid}"), name: name.into(), phones: vec![number], ..Default::default() })
            })
            .collect(),
    )
}

/// The JIDs of wa's chats with a person, named or not: what its names can be given to.
pub fn wa_people(dir: &Path) -> HashSet<String> {
    let chats = lines(&dir.join("chats")).unwrap_or_default();
    chats.into_iter().filter_map(|f| f.into_iter().next()).filter(|j| phone::from_jid(j).is_some()).collect()
}

/// tg's contacts, from the file tg writes: one per line, tab separated:
/// user id, name, phone (digits, as Telegram gives it), username; the
/// strings escaped as wa's files (`\t`, `\n`, `\\`).
pub fn tg(dir: &Path) -> Option<Vec<Record>> {
    let rows = lines(&dir.join("contacts"))?;
    Some(
        rows.into_iter()
            .filter_map(|f| {
                let id = f.first().filter(|i| !i.is_empty())?;
                let digits = f.get(2).map(|p| p.trim().trim_start_matches('+').to_string()).filter(|p| !p.is_empty());
                Some(Record { key: format!("tg:{id}"), name: f.get(1).cloned().unwrap_or_default(), phones: digits.map(|d| vec![format!("+{d}")]).unwrap_or_default(), ..Default::default() })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("contacts-import-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn wa_names_become_records_for_people_with_a_number() {
        let d = dir("wa");
        std::fs::write(d.join("names"), "393331112222@s.whatsapp.net\tAnna\n108366907089011:21@lid\tGray\n393334445555@s.whatsapp.net\t393334445555\n393336667777@s.whatsapp.net\tBar\\tno\n").unwrap();
        std::fs::write(d.join("chats"), "393331112222@s.whatsapp.net\tAnna\t1\t0\t0\t\n393339990000@s.whatsapp.net\t393339990000\t1\t0\t0\t\n1203@g.us\tFamiglia\t1\t0\t1\t\n").unwrap();
        let r = wa(&d).unwrap();
        assert_eq!(r.iter().map(|r| (r.key.as_str(), r.name.as_str(), r.phones[0].as_str())).collect::<Vec<_>>(), vec![("wa:393331112222@s.whatsapp.net", "Anna", "+393331112222"), ("wa:393336667777@s.whatsapp.net", "Bar\tno", "+393336667777")]);
        assert_eq!(wa_people(&d).len(), 2);
        assert_eq!(wa(&d.join("nowhere")), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn tg_contacts_come_from_the_file_tg_writes() {
        let d = dir("tg");
        std::fs::write(d.join("contacts"), "777\tEva Verdi\t393331110000\teva\n778\tSenza numero\t\t\n\n").unwrap();
        let r = tg(&d).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].key.as_str(), r[0].phones.clone()), ("tg:777", vec!["+393331110000".to_string()]));
        assert!(r[1].phones.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }
}

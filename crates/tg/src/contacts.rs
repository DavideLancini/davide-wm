//! The address book's side of tg: the account's Telegram contacts written
//! for the contacts app (`contacts`, in the data directory), and the names
//! that app has for people tg has none for (`../contacts/export/tg`).

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;

/// How old the written file may get before the next start asks again.
const REFRESH: Duration = Duration::from_secs(24 * 3600);

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            },
            _ => out.push(c),
        }
    }
    out
}

/// A line per contact: user id, name, phone (digits), username.
fn lines(users: &[tl::enums::User]) -> String {
    let mut text = String::new();
    for u in users {
        let tl::enums::User::User(u) = u else { continue };
        let name = [u.first_name.as_deref(), u.last_name.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let phone: String = u.phone.as_deref().unwrap_or("").chars().filter(char::is_ascii_digit).collect();
        text.push_str(&format!("{}\t{}\t{phone}\t{}\n", u.id, escape(&name), escape(u.username.as_deref().unwrap_or(""))));
    }
    text
}

/// `user_id<TAB>name` lines.
fn parse_names(text: &str) -> HashMap<i64, String> {
    text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(id, name)| Some((id.parse().ok()?, unescape(name)))).filter(|(_, n)| !n.is_empty()).collect()
}

/// The names the contacts app gives, by user id.
pub(super) fn names(data: &Path) -> HashMap<i64, String> {
    let path = data.parent().map(|d| d.join("contacts/export/tg"));
    path.and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(HashMap::new, |t| parse_names(&t))
}

impl Link {
    /// Writes the contacts file, when it is missing or a day old.
    pub(super) async fn share_contacts(&self) {
        let path = self.dir.join("contacts");
        let fresh = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < REFRESH);
        if fresh {
            return;
        }
        let c = match self.client.invoke(&tl::functions::contacts::GetContacts { hash: 0 }).await {
            Ok(tl::enums::contacts::Contacts::Contacts(c)) => c,
            Ok(_) => return,
            Err(e) => return log::warn!(target: "tg", "contacts: request failed: {e} ({e:?})"),
        };
        if let Err(e) = write_private(&path, &lines(&c.users)) {
            log::warn!(target: "tg", "contacts: the shared list was not written: {e} ({e:?})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_round_trip() {
        let s = "a\tb\nc\\d";
        assert_eq!(unescape(&escape(s)), s);
        assert!(!escape(s).contains(['\t', '\n']));
    }

    #[test]
    fn names_are_read_by_id() {
        let n = parse_names("12\tAnna Rossi\n7\t\n9\tZ\\tZ\nbad\tx\n");
        assert_eq!((n.len(), n[&12].as_str(), n[&9].as_str()), (2, "Anna Rossi", "Z\tZ"));
    }
}

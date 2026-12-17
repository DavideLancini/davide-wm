//! What the window shows and the cache keeps: folders (with their role),
//! message headers with their flags, addresses, and the threads computed from
//! them.

use std::collections::HashMap;

use crate::mime;

/// The flags we care about; any other IMAP keyword is dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags(pub u8);

impl Flags {
    pub const SEEN: u8 = 1;
    pub const ANSWERED: u8 = 2;
    pub const FLAGGED: u8 = 4;
    pub const DRAFT: u8 = 8;
    pub const DELETED: u8 = 16;

    const NAMES: [(u8, &'static str, char); 5] = [(Flags::SEEN, "\\Seen", 'S'), (Flags::ANSWERED, "\\Answered", 'R'), (Flags::FLAGGED, "\\Flagged", 'F'), (Flags::DRAFT, "\\Draft", 'D'), (Flags::DELETED, "\\Deleted", 'T')];

    pub fn has(self, f: u8) -> bool {
        self.0 & f != 0
    }

    pub fn with(self, f: u8, on: bool) -> Flags {
        Flags(if on { self.0 | f } else { self.0 & !f })
    }

    pub fn from_imap<S: AsRef<str>>(list: &[S]) -> Flags {
        Flags(Flags::NAMES.iter().filter(|(_, n, _)| list.iter().any(|f| f.as_ref().eq_ignore_ascii_case(n))).fold(0, |a, (b, _, _)| a | b))
    }

    /// The IMAP name of a flag bit.
    pub fn imap_name(f: u8) -> &'static str {
        Flags::NAMES.iter().find(|(b, _, _)| *b == f).map_or("", |(_, n, _)| n)
    }

    /// `(\Seen \Flagged)`, as STORE and APPEND take it.
    pub fn imap_list(self) -> String {
        format!("({})", Flags::NAMES.iter().filter(|(b, _, _)| self.has(*b)).map(|(_, n, _)| *n).collect::<Vec<_>>().join(" "))
    }

    /// The Maildir letters, in the order Maildir wants (alphabetical).
    pub fn maildir(self) -> String {
        let mut l: Vec<char> = Flags::NAMES.iter().filter(|(b, _, _)| self.has(*b)).map(|(_, _, c)| *c).collect();
        l.sort();
        l.into_iter().collect()
    }

    pub fn from_maildir(s: &str) -> Flags {
        Flags(Flags::NAMES.iter().filter(|(_, _, c)| s.contains(*c)).fold(0, |a, (b, _, _)| a | b))
    }
}

/// What a folder is for, from SPECIAL-USE (or its name when the server says
/// nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Trash,
    Junk,
    Other,
}

impl Role {
    pub fn from_attrs(name: &str, attrs: &[String]) -> Role {
        let has = |a: &str| attrs.iter().any(|x| x.eq_ignore_ascii_case(a));
        if name.eq_ignore_ascii_case("INBOX") {
            Role::Inbox
        } else if has("\\Drafts") {
            Role::Drafts
        } else if has("\\Sent") {
            Role::Sent
        } else if has("\\Archive") || has("\\All") {
            Role::Archive
        } else if has("\\Trash") {
            Role::Trash
        } else if has("\\Junk") {
            Role::Junk
        } else {
            let last = name.rsplit(['/', '.']).next().unwrap_or(name).to_ascii_lowercase();
            match last.as_str() {
                "drafts" | "draft" | "bozze" => Role::Drafts,
                "sent" | "sent items" | "sent messages" | "inviata" | "posta inviata" | "elementi inviati" => Role::Sent,
                "archive" | "archivio" => Role::Archive,
                "trash" | "deleted items" | "deleted messages" | "cestino" | "posta eliminata" | "elementi eliminati" => Role::Trash,
                "junk" | "spam" | "junk email" | "posta indesiderata" => Role::Junk,
                _ => Role::Other,
            }
        }
    }

    pub fn label(self) -> Option<&'static str> {
        Some(match self {
            Role::Inbox => "Posta in arrivo",
            Role::Drafts => "Bozze",
            Role::Sent => "Inviata",
            Role::Archive => "Archivio",
            Role::Trash => "Cestino",
            Role::Junk => "Spam",
            Role::Other => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Inbox => "inbox",
            Role::Drafts => "drafts",
            Role::Sent => "sent",
            Role::Archive => "archive",
            Role::Trash => "trash",
            Role::Junk => "junk",
            Role::Other => "",
        }
    }

    pub fn parse(s: &str) -> Role {
        [Role::Inbox, Role::Drafts, Role::Sent, Role::Archive, Role::Trash, Role::Junk].into_iter().find(|r| r.as_str() == s).unwrap_or(Role::Other)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    /// The server's name, as SELECT takes it.
    pub name: String,
    pub role: Role,
    pub unread: u32,
    pub total: u32,
}

impl Folder {
    /// The name shown: the role's, else the last part of the path.
    pub fn title(&self) -> String {
        self.role.label().map_or_else(|| self.name.rsplit(['/', '.']).next().unwrap_or(&self.name).to_string(), str::to_string)
    }
}

/// Inbox, drafts, sent, archive, trash, junk, then the others by name.
pub fn sort_folders(f: &mut [Folder]) {
    f.sort_by(|a, b| a.role.cmp(&b.role).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub uid: u32,
    pub flags: Flags,
    pub date: i64,
    pub size: u32,
    pub message_id: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub attach: bool,
    /// The message itself is in the cache.
    pub cached: bool,
}

impl Header {
    pub fn unread(&self) -> bool {
        !self.flags.has(Flags::SEEN)
    }

    /// Who the list shows: the sender's name, or address.
    pub fn sender(&self) -> String {
        mime::parse_addrs(&self.from).first().map_or_else(String::new, |a| a.shown())
    }

    /// Who a message in Sent or Drafts is to.
    pub fn recipient(&self) -> String {
        let to = mime::parse_addrs(&self.to);
        let mut s: Vec<String> = to.iter().map(|a| a.shown()).collect();
        if s.is_empty() {
            s.push(String::new());
        }
        s.join(", ")
    }
}

/// A name and an address.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Addr {
    pub name: String,
    pub email: String,
}

impl Addr {
    pub fn shown(&self) -> String {
        if self.name.is_empty() {
            self.email.clone()
        } else {
            self.name.clone()
        }
    }

    /// `Name <a@b>`, the name quoted when it needs it.
    pub fn full(&self) -> String {
        if self.name.is_empty() {
            self.email.clone()
        } else if self.name.chars().all(|c| c.is_alphanumeric() || c == ' ' || c == '\'' || c == '-') {
            format!("{} <{}>", self.name, self.email)
        } else {
            format!("\"{}\" <{}>", self.name.replace('\\', "\\\\").replace('"', "\\\""), self.email)
        }
    }
}

/// The subject without `Re:`, `Fwd:`, `R:`, `I:`, `AW:`, `WG:` prefixes, lowercase.
pub fn base_subject(s: &str) -> String {
    let mut s = s.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        let cut = ["re:", "fwd:", "fw:", "r:", "i:", "aw:", "wg:", "sv:", "res:"].iter().find(|p| lower.starts_with(**p)).map(|p| p.len());
        match cut {
            Some(n) => s = s[n..].trim_start(),
            None => return s.to_lowercase(),
        }
    }
}

/// Two messages of the same subject join a thread only if this close in time.
const SAME_SUBJECT_DAYS: i64 = 30;

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// Index in the headers given.
    pub at: usize,
    /// 0 for the first message of a thread, 1 for the replies.
    pub depth: u8,
    /// Messages in the thread (on its first row).
    pub count: u32,
}

fn find(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// The thread of each header: messages are joined when one's Message-ID is
/// among the other's References or In-Reply-To, or when both have the same
/// reply-stripped subject, at least one is a reply and their dates are close.
pub fn threads(h: &[Header]) -> Vec<usize> {
    let mut p: Vec<usize> = (0..h.len()).collect();
    let by_id: HashMap<&str, usize> = h.iter().enumerate().filter(|(_, m)| !m.message_id.is_empty()).map(|(i, m)| (m.message_id.as_str(), i)).collect();
    for (i, m) in h.iter().enumerate() {
        for r in m.references.iter().map(String::as_str).chain(Some(m.in_reply_to.as_str())) {
            if let Some(&j) = by_id.get(r) {
                let (a, b) = (find(&mut p, i), find(&mut p, j));
                p[a] = b;
            }
        }
    }
    let mut by_subject: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, m) in h.iter().enumerate() {
        let base = base_subject(&m.subject);
        if !base.is_empty() {
            by_subject.entry(base).or_default().push(i);
        }
    }
    for group in by_subject.values_mut() {
        group.sort_by_key(|&i| h[i].date);
        for w in group.windows(2) {
            let (a, b) = (w[0], w[1]);
            let reply = |i: usize| h[i].subject.trim().len() != base_subject(&h[i].subject).len() || !h[i].in_reply_to.is_empty();
            if (reply(a) || reply(b)) && (h[b].date - h[a].date).abs() <= SAME_SUBJECT_DAYS * 86400 {
                let (x, y) = (find(&mut p, a), find(&mut p, b));
                p[x] = y;
            }
        }
    }
    (0..h.len()).map(|i| find(&mut p, i)).collect()
}

/// The list's rows for the headers at `shown` (indices), newest first: flat,
/// or with each thread together (threads by their latest message, a thread's
/// messages oldest first, the replies indented).
pub fn rows(h: &[Header], shown: &[usize], threaded: bool) -> Vec<Row> {
    if !threaded {
        let mut v: Vec<usize> = shown.to_vec();
        v.sort_by(|&a, &b| h[b].date.cmp(&h[a].date).then(h[b].uid.cmp(&h[a].uid)));
        return v.into_iter().map(|at| Row { at, depth: 0, count: 1 }).collect();
    }
    let all = threads(h);
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for &i in shown {
        groups.entry(all[i]).or_default().push(i);
    }
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    for g in &mut groups {
        g.sort_by_key(|&i| (h[i].date, h[i].uid));
    }
    groups.sort_by(|a, b| {
        let last = |g: &Vec<usize>| g.last().map_or((0, 0), |&i| (h[i].date, h[i].uid));
        last(b).cmp(&last(a))
    });
    let mut out = Vec::new();
    for g in groups {
        for (k, &at) in g.iter().enumerate() {
            out.push(Row { at, depth: (k > 0) as u8, count: if k == 0 { g.len() as u32 } else { 1 } });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(uid: u32, id: &str, reply_to: &str, subject: &str, date: i64) -> Header {
        Header { uid, message_id: id.into(), in_reply_to: reply_to.into(), references: if reply_to.is_empty() { vec![] } else { vec![reply_to.into()] }, subject: subject.into(), date, ..Default::default() }
    }

    #[test]
    fn flags_go_to_imap_and_maildir_and_back() {
        let f = Flags::from_imap(&["\\Seen", "\\Flagged", "$Junk"]);
        assert_eq!((f.maildir().as_str(), f.imap_list().as_str()), ("FS", "(\\Seen \\Flagged)"));
        assert_eq!(Flags::from_maildir("FS"), f);
        assert!(!f.with(Flags::SEEN, false).has(Flags::SEEN));
    }

    #[test]
    fn roles_come_from_special_use_or_the_name() {
        assert_eq!(Role::from_attrs("[Gmail]/Sent Mail", &["\\HasNoChildren".into(), "\\Sent".into()]), Role::Sent);
        assert_eq!(Role::from_attrs("INBOX", &[]), Role::Inbox);
        assert_eq!(Role::from_attrs("Deleted Items", &[]), Role::Trash);
        assert_eq!(Role::from_attrs("Lavoro", &[]), Role::Other);
        assert_eq!(Role::parse(Role::Junk.as_str()), Role::Junk);
    }

    #[test]
    fn replies_and_same_subject_make_threads() {
        let h = vec![
            msg(1, "<a@x>", "", "Pranzo", 1000),
            msg(2, "<b@x>", "<a@x>", "Re: Pranzo", 2000),
            msg(3, "<c@x>", "", "Altro", 3000),
            msg(4, "<d@x>", "", "RE: pranzo", 4000),
            msg(5, "<e@x>", "", "Pranzo", 1000 + 90 * 86400),
        ];
        let t = threads(&h);
        assert_eq!((t[0] == t[1], t[1] == t[3], t[0] == t[2], t[0] == t[4]), (true, true, false, false));
        let r = rows(&h, &[0, 1, 2, 3, 4], true);
        assert_eq!(r.iter().map(|r| (r.at, r.depth, r.count)).collect::<Vec<_>>(), vec![(4, 0, 1), (0, 0, 3), (1, 1, 1), (3, 1, 1), (2, 0, 1)], "{r:?}");
        assert_eq!(rows(&h, &[0, 1], false).iter().map(|r| r.at).collect::<Vec<_>>(), vec![1, 0]);
    }

    #[test]
    fn subjects_lose_their_prefixes() {
        assert_eq!(base_subject("Re: RE: Fwd: Ciao"), "ciao");
        assert_eq!(base_subject("Rete"), "rete");
    }
}

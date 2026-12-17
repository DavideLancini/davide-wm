//! Writing mail: a `Draft` (what the editor holds) becomes an RFC 5322
//! message; a reply or a forward starts from the message it answers.

use crate::mime::{self, parse_addrs, Message};
use crate::model::Addr;
use crate::util::{b64_encode, format_date, qp_encode, random};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// Comma separated addresses, as typed.
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub reply_to: String,
    /// The Drafts folder's message this one continues, to delete once saved or sent.
    pub resume: Option<u32>,
}

/// A header value as an encoded word where it needs one.
pub fn encode_words(s: &str) -> String {
    if s.is_ascii() && !s.contains("=?") {
        return s.to_string();
    }
    let mut words = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if cur.len() + c.len_utf8() > 42 {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    words.push(cur);
    words.iter().map(|w| format!("=?UTF-8?B?{}?=", b64_encode(w.as_bytes()))).collect::<Vec<_>>().join(" ")
}

fn address(a: &Addr) -> String {
    if a.name.is_empty() {
        a.email.clone()
    } else if a.name.is_ascii() {
        a.full()
    } else {
        format!("{} <{}>", encode_words(&a.name), a.email)
    }
}

fn list(addrs: &[Addr]) -> String {
    addrs.iter().map(address).collect::<Vec<_>>().join(", ")
}

/// The addresses of a typed field.
pub fn addresses(s: &str) -> Vec<Addr> {
    parse_addrs(s)
}

/// Every envelope recipient of a draft.
pub fn recipients(d: &Draft) -> Vec<String> {
    let mut v: Vec<String> = [&d.to, &d.cc, &d.bcc].iter().flat_map(|f| parse_addrs(f)).map(|a| a.email).collect();
    let mut seen = std::collections::HashSet::new();
    v.retain(|e| seen.insert(e.to_lowercase()));
    v
}

/// The message to send (CRLF line ends). `now` is Unix seconds.
pub fn build(from: &Addr, d: &Draft, now: i64) -> Vec<u8> {
    let domain = from.email.rsplit('@').next().unwrap_or("localhost");
    let id = format!("<{}@{domain}>", random(12).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect::<String>());
    let mut h = vec![format!("Date: {}", format_date(now)), format!("From: {}", address(from))];
    let (to, cc) = (parse_addrs(&d.to), parse_addrs(&d.cc));
    if !to.is_empty() {
        h.push(format!("To: {}", list(&to)));
    }
    if !cc.is_empty() {
        h.push(format!("Cc: {}", list(&cc)));
    }
    if !d.reply_to.trim().is_empty() {
        h.push(format!("Reply-To: {}", list(&parse_addrs(&d.reply_to))));
    }
    h.push(format!("Subject: {}", encode_words(&d.subject)));
    h.push(format!("Message-ID: {id}"));
    if !d.in_reply_to.is_empty() {
        h.push(format!("In-Reply-To: {}", d.in_reply_to));
    }
    if !d.references.is_empty() {
        h.push(format!("References: {}", d.references.join(" ")));
    }
    h.push("MIME-Version: 1.0".into());
    h.push("Content-Type: text/plain; charset=utf-8".into());
    let body = d.body.replace("\r\n", "\n");
    let plain = body.is_ascii() && body.split('\n').all(|l| l.len() <= 900);
    let mut out = String::new();
    if plain {
        h.push("Content-Transfer-Encoding: 7bit".into());
        out.push_str(&h.join("\r\n"));
        out.push_str("\r\n\r\n");
        out.push_str(&body.replace('\n', "\r\n"));
        out.push_str("\r\n");
    } else {
        h.push("Content-Transfer-Encoding: quoted-printable".into());
        out.push_str(&h.join("\r\n"));
        out.push_str("\r\n\r\n");
        out.push_str(&qp_encode(&body));
    }
    out.into_bytes()
}

fn re(subject: &str, prefix: &str) -> String {
    let t = subject.trim();
    if t.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()) {
        t.to_string()
    } else {
        format!("{prefix} {t}")
    }
}

fn quoted(m: &Message, header: &str) -> String {
    let who = parse_addrs(&m.headers.text("from")).first().map_or_else(String::new, Addr::shown);
    let when = crate::util::parse_date(&m.headers.text("date"));
    let intro = if when > 0 { format!("Il {}, {who} ha scritto:\n", format_date(when)) } else { format!("{who} ha scritto:\n") };
    let _ = header;
    let q: String = m.text.trim_end().lines().map(|l| if l.starts_with('>') { format!(">{l}\n") } else { format!("> {l}\n") }).collect();
    format!("\n\n{intro}{q}")
}

fn without(addrs: Vec<Addr>, me: &str) -> Vec<Addr> {
    let mut seen = std::collections::HashSet::new();
    addrs.into_iter().filter(|a| !a.email.eq_ignore_ascii_case(me) && seen.insert(a.email.to_lowercase())).collect()
}

/// A reply to `m`, to the sender (or Reply-To), and with `all` to the others too.
pub fn reply(m: &Message, me: &str, all: bool) -> Draft {
    let h = &m.headers;
    let mut to = parse_addrs(&h.text("reply-to"));
    if to.is_empty() {
        to = parse_addrs(&h.text("from"));
    }
    // A reply to our own message goes to its recipients.
    if to.iter().all(|a| a.email.eq_ignore_ascii_case(me)) {
        to = parse_addrs(&h.text("to"));
    }
    let mut cc = Vec::new();
    if all {
        let mut others = parse_addrs(&h.text("to"));
        others.extend(parse_addrs(&h.text("cc")));
        cc = without(others, me);
        cc.retain(|c| !to.iter().any(|t| t.email.eq_ignore_ascii_case(&c.email)));
    }
    let id = h.get("message-id").unwrap_or("").trim().to_string();
    let mut references: Vec<String> = h.get("references").unwrap_or("").split_whitespace().map(str::to_string).collect();
    if !id.is_empty() {
        references.push(id.clone());
    }
    let plain = |a: &[Addr]| a.iter().map(Addr::full).collect::<Vec<_>>().join(", ");
    Draft { to: plain(&without(to, me)), cc: plain(&cc), subject: re(&h.text("subject"), "Re:"), body: quoted(m, "reply"), in_reply_to: id, references, ..Default::default() }
}

/// The message forwarded inline.
pub fn forward(m: &Message) -> Draft {
    let h = &m.headers;
    let mut body = String::from("\n\n---------- Messaggio inoltrato ----------\n");
    for (k, name) in [("from", "Da"), ("date", "Data"), ("subject", "Oggetto"), ("to", "A"), ("cc", "Cc")] {
        let v = h.text(k);
        if !v.is_empty() {
            body.push_str(&format!("{name}: {v}\n"));
        }
    }
    body.push('\n');
    body.push_str(m.text.trim_end());
    body.push('\n');
    Draft { subject: re(&h.text("subject"), "Fwd:"), body, ..Default::default() }
}

/// A draft read back from the Drafts folder.
pub fn from_message(m: &Message) -> Draft {
    let h = &m.headers;
    Draft {
        to: h.text("to"),
        cc: h.text("cc"),
        subject: h.text("subject"),
        body: m.text.clone(),
        in_reply_to: h.get("in-reply-to").unwrap_or("").trim().to_string(),
        references: h.get("references").unwrap_or("").split_whitespace().map(str::to_string).collect(),
        ..Default::default()
    }
}

/// Where the typed field mentions an address the book may complete: the
/// text after the last comma.
pub fn last_token(field: &str) -> &str {
    field.rsplit(',').next().unwrap_or("").trim_start()
}

/// The field with its last token replaced by a full address.
pub fn complete(field: &str, addr: &Addr) -> String {
    let head = match field.rfind(',') {
        Some(i) => format!("{}, ", field[..i].trim_end()),
        None => String::new(),
    };
    format!("{head}{}, ", addr.full())
}

pub fn subject_of(raw: &[u8]) -> String {
    mime::parse_headers(raw).0.text("subject")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &str = "From: =?UTF-8?Q?Anna_Perch=C3=A9?= <anna@example.com>\r\nTo: me@example.org, Bruno <bruno@example.com>\r\nCc: carla@example.com\r\nSubject: Pranzo?\r\nDate: Thu, 17 Dec 2026 10:00:00 +0100\r\nMessage-ID: <m1@example.com>\r\nReferences: <m0@example.com>\r\n\r\nCi vediamo?\r\n> prima\r\n";

    #[test]
    fn a_message_is_built_with_encoded_headers_and_a_quoted_printable_body() {
        let me = Addr { name: "Davide Lancini".into(), email: "me@example.org".into() };
        let d = Draft { to: "Anna <anna@example.com>, b@example.com".into(), cc: "c@example.com".into(), bcc: "secret@example.com".into(), subject: "Caff\u{e8} domani".into(), body: "Ciao\nPerch\u{e9}?".into(), in_reply_to: "<m1@x>".into(), references: vec!["<m0@x>".into(), "<m1@x>".into()], ..Default::default() };
        let raw = build(&me, &d, 1_797_498_000);
        let text = String::from_utf8(raw.clone()).unwrap();
        assert!(text.contains("From: Davide Lancini <me@example.org>\r\nTo: Anna <anna@example.com>, b@example.com\r\nCc: c@example.com\r\nSubject: =?UTF-8?B?Q2FmZsOoIGRvbWFuaQ==?=\r\n"), "{text}");
        assert!(!text.contains("secret@") && text.contains("References: <m0@x> <m1@x>") && text.contains("quoted-printable"), "{text}");
        let m = mime::parse(&raw);
        assert_eq!((m.headers.text("subject").as_str(), m.text.trim_end()), ("Caff\u{e8} domani", "Ciao\nPerch\u{e9}?"));
        assert_eq!(recipients(&d), vec!["anna@example.com", "b@example.com", "c@example.com", "secret@example.com"]);
        let plain = String::from_utf8(build(&me, &Draft { to: "a@x.it".into(), subject: "hi".into(), body: "one\ntwo".into(), ..Default::default() }, 0)).unwrap();
        assert!(plain.ends_with("\r\n\r\none\r\ntwo\r\n") && plain.contains("7bit"));
    }

    #[test]
    fn replies_go_to_the_sender_and_reply_all_to_the_others_but_not_to_me() {
        let m = mime::parse(ORIGINAL.as_bytes());
        let r = reply(&m, "me@example.org", false);
        assert_eq!((r.to.as_str(), r.cc.as_str(), r.subject.as_str(), r.in_reply_to.as_str()), ("Anna Perch\u{e9} <anna@example.com>", "", "Re: Pranzo?", "<m1@example.com>"));
        assert_eq!(r.references, vec!["<m0@example.com>", "<m1@example.com>"]);
        assert!(r.body.starts_with("\n\nIl ") && r.body.contains("> Ci vediamo?\n>> prima\n"), "{}", r.body);
        let all = reply(&m, "me@example.org", true);
        assert_eq!(all.cc, "Bruno <bruno@example.com>, carla@example.com");
        assert_eq!(reply(&mime::parse(b"Subject: Re: x\r\nFrom: a@x.it\r\n\r\nhi"), "me@example.org", false).subject, "Re: x");
    }

    #[test]
    fn a_forward_carries_the_headers_and_the_text() {
        let f = forward(&mime::parse(ORIGINAL.as_bytes()));
        assert_eq!(f.subject, "Fwd: Pranzo?");
        assert!(f.body.contains("Da: Anna Perch\u{e9} <anna@example.com>") && f.body.contains("Oggetto: Pranzo?") && f.body.ends_with("Ci vediamo?\n> prima\n"), "{}", f.body);
        assert!(f.to.is_empty() && f.in_reply_to.is_empty());
    }

    #[test]
    fn completing_the_last_address_of_a_field() {
        assert_eq!(last_token("a@x.it, Ann"), "Ann");
        assert_eq!(last_token("Ann"), "Ann");
        let a = Addr { name: "Anna Rossi".into(), email: "anna@example.com".into() };
        assert_eq!(complete("a@x.it, Ann", &a), "a@x.it, Anna Rossi <anna@example.com>, ");
        assert_eq!(complete("Ann", &a), "Anna Rossi <anna@example.com>, ");
    }
}

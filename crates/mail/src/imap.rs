//! An IMAP4rev1 client for what a mail window needs: LOGIN, PLAIN and
//! XOAUTH2, LIST (SPECIAL-USE), STATUS, SELECT, UID FETCH, UID STORE, COPY or
//! MOVE, EXPUNGE, APPEND and IDLE. Responses are parsed as they are read
//! (literals included) into `Tok` trees. The log gets the commands (never
//! what LOGIN and AUTHENTICATE carry) and the tagged answers, never message
//! data.

use std::fmt;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::config::Server;
use crate::model::{Flags, Header};
use crate::net::{Conn, IO_TIMEOUT};
use crate::note;
use crate::util::{b64_decode, b64_encode, parse_date};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The server said NO.
    No(String),
    /// The server said BAD, or something this client did not understand.
    Bad(String),
    /// The server refused the credentials.
    Auth(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::No(t) | Error::Bad(t) | Error::Auth(t) => write!(f, "{t}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Nil,
    Atom(String),
    Str(Vec<u8>),
    List(Vec<Tok>),
}

impl Tok {
    /// An atom or a string as text.
    pub fn text(&self) -> Option<String> {
        match self {
            Tok::Atom(a) => Some(a.clone()),
            Tok::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
            _ => None,
        }
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Tok::Str(s) => Some(s),
            Tok::Atom(a) => Some(a.as_bytes()),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<u32> {
        match self {
            Tok::Atom(a) => a.parse().ok(),
            _ => None,
        }
    }

    pub fn is(&self, word: &str) -> bool {
        matches!(self, Tok::Atom(a) if a.eq_ignore_ascii_case(word))
    }

    pub fn list(&self) -> &[Tok] {
        match self {
            Tok::List(l) => l,
            _ => &[],
        }
    }
}

enum Line {
    Tagged { tag: String, status: String, text: String },
    Untagged(Vec<Tok>),
    Plus,
}

/// What a command gave: the untagged responses and the tagged text.
#[derive(Debug, Default)]
pub struct Resp {
    pub untagged: Vec<Vec<Tok>>,
    pub text: String,
}

/// A `[CODE value]` of a status text.
pub fn code(text: &str, name: &str) -> Option<u32> {
    let t = text.trim_start().strip_prefix('[')?;
    let (inner, _) = t.split_once(']')?;
    let mut it = inner.split_whitespace();
    (it.next()?.eq_ignore_ascii_case(name)).then(|| it.next()?.parse().ok())?
}

pub struct Imap {
    conn: Conn,
    buf: Vec<u8>,
    pos: usize,
    tag: u32,
    pub caps: Vec<String>,
}

pub struct Selected {
    pub exists: u32,
    pub uidvalidity: u32,
    pub uidnext: u32,
}

#[derive(Debug, Default)]
pub struct Fetch {
    pub seq: u32,
    pub uid: u32,
    pub flags: Option<Vec<String>>,
    pub size: u32,
    pub date: String,
    /// `BODY[<section>]` values, by section (`HEADER.FIELDS (...)`, ``).
    pub parts: Vec<(String, Vec<u8>)>,
}

pub struct Listed {
    pub name: String,
    pub attrs: Vec<String>,
}

/// The headers a list needs.
pub const HEADER_FIELDS: &str = "DATE FROM TO CC SUBJECT MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE";

impl Imap {
    pub fn connect(server: &Server) -> Result<Imap> {
        note!("imap: connecting to {}:{}", server.host, server.port);
        let t = Instant::now();
        let conn = Conn::connect(server)?;
        let mut c = Imap { conn, buf: Vec::new(), pos: 0, tag: 0, caps: Vec::new() };
        match c.read_line()? {
            Line::Untagged(t) if t.first().is_some_and(|k| k.is("OK") || k.is("PREAUTH")) => {}
            Line::Untagged(t) if t.first().is_some_and(|k| k.is("BYE")) => return Err(Error::Bad("the server refused the connection".into())),
            _ => return Err(Error::Bad("no greeting from the server".into())),
        }
        note!("imap: connected in {} ms", t.elapsed().as_millis());
        c.capability()?;
        Ok(c)
    }

    /// A handle another thread can use to cut the connection.
    pub fn cutter(&self) -> io::Result<std::net::TcpStream> {
        self.conn.cutter()
    }

    pub fn has(&self, cap: &str) -> bool {
        self.caps.iter().any(|c| c.eq_ignore_ascii_case(cap))
    }

    fn fill(&mut self) -> io::Result<()> {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let mut chunk = [0u8; 16384];
        let n = self.conn.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the server closed the connection"));
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    fn peek(&mut self) -> io::Result<u8> {
        while self.pos >= self.buf.len() {
            self.fill()?;
        }
        Ok(self.buf[self.pos])
    }

    fn byte(&mut self) -> io::Result<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() - self.pos < n {
            self.fill()?;
        }
        let v = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        Ok(v)
    }

    fn skip_spaces(&mut self) -> io::Result<()> {
        while self.peek()? == b' ' {
            self.pos += 1;
        }
        Ok(())
    }

    /// The rest of the line, without its end.
    fn rest(&mut self) -> io::Result<String> {
        let mut v = Vec::new();
        loop {
            match self.byte()? {
                b'\n' => break,
                b'\r' => {}
                b => v.push(b),
            }
        }
        Ok(String::from_utf8_lossy(&v).into_owned())
    }

    fn tok(&mut self) -> Result<Tok> {
        self.skip_spaces()?;
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_spaces()?;
                    if self.peek()? == b')' {
                        self.pos += 1;
                        return Ok(Tok::List(items));
                    }
                    if matches!(self.peek()?, b'\r' | b'\n') {
                        return Err(Error::Bad("an unfinished list in a response".into()));
                    }
                    items.push(self.tok()?);
                }
            }
            b'"' => {
                self.pos += 1;
                let mut v = Vec::new();
                loop {
                    match self.byte()? {
                        b'"' => return Ok(Tok::Str(v)),
                        b'\\' => v.push(self.byte()?),
                        b => v.push(b),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut n = 0usize;
                loop {
                    match self.byte()? {
                        b'}' => break,
                        d @ b'0'..=b'9' => n = n.saturating_mul(10).saturating_add((d - b'0') as usize),
                        _ => {}
                    }
                }
                self.rest()?;
                if n > 256 << 20 {
                    return Err(Error::Bad("a literal too large".into()));
                }
                Ok(Tok::Str(self.take(n)?))
            }
            _ => {
                let mut v = Vec::new();
                let mut depth = 0;
                loop {
                    let b = self.peek()?;
                    if depth == 0 && matches!(b, b' ' | b'(' | b')' | b'\r' | b'\n') {
                        break;
                    }
                    self.pos += 1;
                    match b {
                        b'[' => depth += 1,
                        b']' if depth > 0 => depth -= 1,
                        _ => {}
                    }
                    v.push(b);
                }
                let a = String::from_utf8_lossy(&v).into_owned();
                Ok(if a.eq_ignore_ascii_case("NIL") { Tok::Nil } else { Tok::Atom(a) })
            }
        }
    }

    fn read_line(&mut self) -> Result<Line> {
        match self.peek()? {
            b'+' => {
                self.rest()?;
                Ok(Line::Plus)
            }
            b'*' => {
                self.pos += 1;
                let first = self.tok()?;
                if ["OK", "NO", "BAD", "BYE", "PREAUTH"].iter().any(|k| first.is(k)) {
                    let text = self.rest()?;
                    return Ok(Line::Untagged(vec![first, Tok::Atom(text.trim().to_string())]));
                }
                let mut toks = vec![first];
                loop {
                    self.skip_spaces()?;
                    if matches!(self.peek()?, b'\r' | b'\n') {
                        self.rest()?;
                        return Ok(Line::Untagged(toks));
                    }
                    toks.push(self.tok()?);
                }
            }
            _ => {
                let line = self.rest()?;
                let mut it = line.splitn(3, ' ');
                Ok(Line::Tagged { tag: it.next().unwrap_or("").to_string(), status: it.next().unwrap_or("").to_ascii_uppercase(), text: it.next().unwrap_or("").to_string() })
            }
        }
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.conn.write_all(data)?;
        self.conn.flush()
    }

    /// Runs a command. `shown` is what the log gets; each `conts` entry is
    /// what to send when the server asks for a continuation.
    fn exchange(&mut self, cmd: &str, shown: &str, conts: Vec<Vec<u8>>) -> Result<Resp> {
        self.tag += 1;
        let tag = format!("A{:03}", self.tag);
        note!("imap C: {tag} {shown}");
        let t = Instant::now();
        self.send(format!("{tag} {cmd}\r\n").as_bytes())?;
        let mut conts = conts.into_iter();
        let mut resp = Resp::default();
        loop {
            match self.read_line()? {
                Line::Untagged(t) => resp.untagged.push(t),
                Line::Plus => {
                    let mut data = conts.next().unwrap_or_default();
                    data.extend_from_slice(b"\r\n");
                    self.send(&data)?;
                }
                Line::Tagged { tag: got, status, text } => {
                    if got != tag {
                        continue;
                    }
                    let ms = t.elapsed().as_millis();
                    let shown_text: String = text.split_whitespace().map(|w| if w.contains('@') { "<address>" } else { w }).collect::<Vec<_>>().join(" ");
                    note!("imap S: {tag} {status} {shown_text} ({} untagged, {ms} ms)", resp.untagged.len());
                    resp.text = text;
                    return match status.as_str() {
                        "OK" => Ok(resp),
                        "NO" => Err(Error::No(resp.text)),
                        _ => Err(Error::Bad(resp.text)),
                    };
                }
            }
        }
    }

    fn run(&mut self, cmd: &str) -> Result<Resp> {
        self.exchange(cmd, cmd, Vec::new())
    }

    pub fn capability(&mut self) -> Result<()> {
        let r = self.run("CAPABILITY")?;
        self.caps = r.untagged.iter().filter(|t| t.first().is_some_and(|k| k.is("CAPABILITY"))).flat_map(|t| t[1..].iter().filter_map(Tok::text)).collect();
        Ok(())
    }

    pub fn login(&mut self, user: &str, password: &str) -> Result<()> {
        if self.has("LOGINDISABLED") {
            return Err(Error::Auth("the server does not take passwords on this connection".into()));
        }
        let result = if self.has("AUTH=PLAIN") {
            let ir = b64_encode(format!("\0{user}\0{password}").as_bytes());
            self.exchange(&format!("AUTHENTICATE PLAIN {ir}"), "AUTHENTICATE PLAIN", Vec::new())
        } else if user.bytes().chain(password.bytes()).all(|b| (32..127).contains(&b)) {
            self.exchange(&format!("LOGIN {} {}", quote(user), quote(password)), "LOGIN", Vec::new())
        } else {
            return Err(Error::Auth("this password has characters LOGIN cannot carry and the server has no PLAIN".into()));
        };
        self.authenticated(result)
    }

    /// SASL XOAUTH2 with an access token (Gmail, Outlook).
    pub fn login_xoauth2(&mut self, user: &str, token: &str) -> Result<()> {
        let ir = b64_encode(xoauth2(user, token).as_bytes());
        let r = if self.has("SASL-IR") { self.exchange(&format!("AUTHENTICATE XOAUTH2 {ir}"), "AUTHENTICATE XOAUTH2", Vec::new()) } else { self.exchange("AUTHENTICATE XOAUTH2", "AUTHENTICATE XOAUTH2", vec![ir.into_bytes(), Vec::new()]) };
        self.authenticated(r)
    }

    fn authenticated(&mut self, r: Result<Resp>) -> Result<()> {
        match r {
            Ok(_) => self.capability(),
            Err(Error::No(t)) | Err(Error::Bad(t)) => Err(Error::Auth(t)),
            Err(e) => Err(e),
        }
    }

    pub fn list(&mut self) -> Result<Vec<Listed>> {
        let r = if self.has("SPECIAL-USE") { self.run("LIST \"\" \"*\" RETURN (SPECIAL-USE)")? } else { self.run("LIST \"\" \"*\"")? };
        Ok(r.untagged
            .iter()
            .filter(|t| t.first().is_some_and(|k| k.is("LIST") || k.is("XLIST")))
            .filter_map(|t| {
                let attrs: Vec<String> = t.get(1)?.list().iter().filter_map(Tok::text).collect();
                Some(Listed { name: utf7_decode(&t.get(3)?.text()?), attrs })
            })
            .collect())
    }

    /// (messages, unseen)
    pub fn status(&mut self, folder: &str) -> Result<(u32, u32)> {
        let r = self.run(&format!("STATUS {} (MESSAGES UNSEEN)", mailbox(folder)))?;
        let items = r.untagged.iter().find(|t| t.first().is_some_and(|k| k.is("STATUS"))).and_then(|t| t.get(2)).map(|l| l.list().to_vec()).unwrap_or_default();
        let get = |k: &str| items.chunks(2).find(|c| c[0].is(k)).and_then(|c| c.get(1)?.num()).unwrap_or(0);
        Ok((get("MESSAGES"), get("UNSEEN")))
    }

    pub fn select(&mut self, folder: &str) -> Result<Selected> {
        let r = self.run(&format!("SELECT {}", mailbox(folder)))?;
        let mut s = Selected { exists: 0, uidvalidity: 0, uidnext: 0 };
        for t in &r.untagged {
            if t.len() >= 2 && t[1].is("EXISTS") {
                s.exists = t[0].num().unwrap_or(0);
            } else if t.first().is_some_and(|k| k.is("OK")) {
                let text = t.get(1).and_then(Tok::text).unwrap_or_default();
                s.uidvalidity = code(&text, "UIDVALIDITY").unwrap_or(s.uidvalidity);
                s.uidnext = code(&text, "UIDNEXT").unwrap_or(s.uidnext);
            }
        }
        Ok(s)
    }

    fn fetch_cmd(&mut self, cmd: &str) -> Result<Vec<Fetch>> {
        let r = self.run(cmd)?;
        Ok(r.untagged.iter().filter(|t| t.len() >= 3 && t[1].is("FETCH")).filter_map(|t| parse_fetch(t)).collect())
    }

    /// `UID FETCH set items`.
    pub fn uid_fetch(&mut self, set: &str, items: &str) -> Result<Vec<Fetch>> {
        self.fetch_cmd(&format!("UID FETCH {set} ({items})"))
    }

    /// `FETCH seq-set items` (by sequence number).
    pub fn seq_fetch(&mut self, set: &str, items: &str) -> Result<Vec<Fetch>> {
        self.fetch_cmd(&format!("FETCH {set} ({items})"))
    }

    pub fn header_items() -> String {
        format!("UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER.FIELDS ({HEADER_FIELDS})]")
    }

    pub fn body(&mut self, uid: u32) -> Result<Option<Vec<u8>>> {
        let f = self.uid_fetch(&uid.to_string(), "UID BODY.PEEK[]")?;
        Ok(f.into_iter().find(|f| f.uid == uid).and_then(|f| f.parts.into_iter().find(|(s, _)| s.is_empty()).map(|(_, d)| d)))
    }

    pub fn set_flag(&mut self, uid: u32, flag: u8, on: bool) -> Result<()> {
        self.run(&format!("UID STORE {uid} {}FLAGS.SILENT ({})", if on { '+' } else { '-' }, Flags::imap_name(flag)))?;
        Ok(())
    }

    /// Moves a message of the selected folder to `to`.
    pub fn move_to(&mut self, uid: u32, to: &str) -> Result<()> {
        if self.has("MOVE") {
            self.run(&format!("UID MOVE {uid} {}", mailbox(to)))?;
        } else {
            self.run(&format!("UID COPY {uid} {}", mailbox(to)))?;
            self.expunge_uid(uid)?;
        }
        Ok(())
    }

    /// Deletes a message of the selected folder for good.
    pub fn expunge_uid(&mut self, uid: u32) -> Result<()> {
        self.run(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))?;
        if self.has("UIDPLUS") {
            self.run(&format!("UID EXPUNGE {uid}"))?;
        } else {
            self.run("EXPUNGE")?;
        }
        Ok(())
    }

    /// Files a message in `folder`; the UID it got, if the server says.
    pub fn append(&mut self, folder: &str, flags: Flags, data: &[u8]) -> Result<Option<u32>> {
        let cmd = format!("APPEND {} {} {{{}}}", mailbox(folder), flags.imap_list(), data.len());
        let r = self.exchange(&cmd, &format!("APPEND {} ({} bytes)", mailbox(folder), data.len()), vec![data.to_vec()])?;
        Ok(appenduid(&r.text))
    }

    pub fn noop(&mut self) -> Result<()> {
        self.run("NOOP").map(|_| ())
    }

    pub fn logout(&mut self) {
        let _ = self.run("LOGOUT");
    }

    /// Waits in IDLE for a change of the selected folder, or until `wait`
    /// has passed; whether something changed.
    pub fn idle(&mut self, wait: Duration) -> Result<bool> {
        self.tag += 1;
        let tag = format!("A{:03}", self.tag);
        note!("imap C: {tag} IDLE ({} s)", wait.as_secs());
        self.send(format!("{tag} IDLE\r\n").as_bytes())?;
        loop {
            match self.read_line()? {
                Line::Plus => break,
                Line::Tagged { status, text, .. } => return Err(Error::No(format!("IDLE refused: {status} {text}"))),
                Line::Untagged(_) => {}
            }
        }
        self.conn.set_timeout(Some(wait))?;
        let mut changed = false;
        let outcome = loop {
            match self.read_line() {
                Ok(Line::Untagged(t)) if t.len() >= 2 && (t[1].is("EXISTS") || t[1].is("EXPUNGE") || t[1].is("FETCH")) => {
                    changed = true;
                    break Ok(());
                }
                Ok(Line::Untagged(t)) if t.first().is_some_and(|k| k.is("BYE")) => break Err(Error::Bad("the server closed the connection".into())),
                Ok(Line::Tagged { text, .. }) => break Err(Error::No(format!("IDLE ended by the server: {text}"))),
                Ok(_) => {}
                Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        self.conn.set_timeout(Some(IO_TIMEOUT))?;
        outcome?;
        self.send(b"DONE\r\n")?;
        loop {
            if let Line::Tagged { tag: got, .. } = self.read_line()? {
                if got == tag {
                    break;
                }
            }
        }
        note!("imap S: {tag} IDLE ended ({})", if changed { "changed" } else { "quiet" });
        Ok(changed)
    }
}

fn appenduid(text: &str) -> Option<u32> {
    let t = text.trim_start().strip_prefix('[')?;
    let inner = t.split_once(']')?.0;
    let mut it = inner.split_whitespace();
    (it.next()?.eq_ignore_ascii_case("APPENDUID")).then(|| it.nth(1)?.parse().ok())?
}

/// The SASL XOAUTH2 initial response.
pub fn xoauth2(user: &str, token: &str) -> String {
    format!("user={user}\u{1}auth=Bearer {token}\u{1}\u{1}")
}

/// What an XOAUTH2 failure challenge says, decoded (for the log's sake: no
/// secrets in it).
pub fn xoauth2_error(challenge: &str) -> String {
    String::from_utf8_lossy(&b64_decode(challenge.as_bytes())).into_owned()
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn mailbox(name: &str) -> String {
    quote(&utf7_encode(name))
}

fn parse_fetch(t: &[Tok]) -> Option<Fetch> {
    let mut f = Fetch { seq: t.first()?.num()?, ..Default::default() };
    for kv in t.get(2)?.list().chunks(2) {
        let (k, v) = (kv[0].text()?.to_ascii_uppercase(), kv.get(1)?);
        match k.as_str() {
            "UID" => f.uid = v.num()?,
            "FLAGS" => f.flags = Some(v.list().iter().filter_map(Tok::text).collect()),
            "RFC822.SIZE" => f.size = v.num().unwrap_or(0),
            "INTERNALDATE" => f.date = v.text().unwrap_or_default(),
            "RFC822" => f.parts.push((String::new(), v.bytes()?.to_vec())),
            _ => {
                if let Some(section) = k.strip_prefix("BODY[") {
                    let section = section.split(']').next().unwrap_or("").to_string();
                    f.parts.push((section, v.bytes().unwrap_or_default().to_vec()));
                }
            }
        }
    }
    Some(f)
}

/// The list entry of a header fetch (`HEADER.FIELDS`).
pub fn header_of(f: &Fetch) -> Header {
    let raw = f.parts.iter().find(|(s, _)| s.starts_with("HEADER")).map(|(_, d)| d.as_slice()).unwrap_or_default();
    let (h, _) = crate::mime::parse_headers(raw);
    let date = Some(h.text("date")).map(|d| parse_date(&d)).filter(|d| *d > 0).unwrap_or_else(|| parse_date(&f.date));
    let id = |k: &str| h.get(k).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let ids = |v: &str| v.split(|c: char| c.is_whitespace() || c == ',').filter(|s| s.starts_with('<') && s.ends_with('>')).map(str::to_string).collect::<Vec<_>>();
    let in_reply_to = ids(&id("in-reply-to")).into_iter().next().unwrap_or_default();
    Header {
        uid: f.uid,
        flags: Flags::from_imap(f.flags.as_deref().unwrap_or(&[])),
        date,
        size: f.size,
        message_id: id("message-id"),
        in_reply_to,
        references: ids(&id("references")),
        from: h.text("from"),
        to: h.text("to"),
        cc: h.text("cc"),
        subject: h.text("subject"),
        attach: crate::mime::looks_attached(h.get("content-type").unwrap_or("")),
        cached: false,
    }
}

/// Modified UTF-7 (RFC 3501 section 5.1.3), for the names of folders.
pub fn utf7_encode(s: &str) -> String {
    let mut out = String::new();
    let mut run: Vec<u16> = Vec::new();
    let flush = |out: &mut String, run: &mut Vec<u16>| {
        if run.is_empty() {
            return;
        }
        let bytes: Vec<u8> = run.iter().flat_map(|u| u.to_be_bytes()).collect();
        out.push('&');
        out.push_str(&b64_encode(&bytes).trim_end_matches('=').replace('/', ","));
        out.push('-');
        run.clear();
    };
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut out, &mut run);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut b = [0u16; 2];
            run.extend_from_slice(c.encode_utf16(&mut b));
        }
    }
    flush(&mut out, &mut run);
    out
}

pub fn utf7_decode(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        let Some(end) = tail.find('-') else {
            out.push('&');
            rest = tail;
            continue;
        };
        if end == 0 {
            out.push('&');
        } else {
            let bytes = b64_decode(tail[..end].replace(',', "/").as_bytes());
            let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
            out.push_str(&String::from_utf16_lossy(&units));
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_in_modified_utf7() {
        assert_eq!(utf7_encode("Citt\u{e0} & Posta"), "Citt&AOA- &- Posta");
        assert_eq!(utf7_decode("Citt&AOA- &- Posta"), "Citt\u{e0} & Posta");
        assert_eq!(utf7_decode(&utf7_encode("\u{65e5}\u{672c}\u{8a9e}/\u{1f600}")), "\u{65e5}\u{672c}\u{8a9e}/\u{1f600}");
        assert_eq!(utf7_encode("INBOX/Sent"), "INBOX/Sent");
    }


    use crate::mock::{message, ImapMock};

    fn mock() -> ImapMock {
        ImapMock::start(vec![("INBOX", &[]), ("[Gmail]/Sent Mail", &["\\Sent", "\\HasNoChildren"]), ("Citt\u{e0}", &[]), ("Drafts", &["\\Drafts"])])
    }

    #[test]
    fn passwords_and_tokens_log_in_and_wrong_ones_are_refused() {
        let m = mock();
        let mut c = Imap::connect(&m.server).unwrap();
        assert!(c.has("IDLE") && c.has("MOVE"));
        assert!(matches!(c.login("me", "wrong"), Err(Error::Auth(_))));
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        let mut c = Imap::connect(&m.server).unwrap();
        c.login_xoauth2("me", "tok").unwrap();
        let mut c = Imap::connect(&m.server).unwrap();
        assert!(matches!(c.login_xoauth2("me", "stale"), Err(Error::Auth(_))));
        // No SASL-IR and no PLAIN: the other paths.
        m.state.lock().unwrap().caps = "IMAP4rev1 IDLE".into();
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        let mut c = Imap::connect(&m.server).unwrap();
        c.login_xoauth2("me", "tok").unwrap();
        assert!(m.commands().iter().all(|c| !c.contains("secret") && !c.contains("tok")), "nothing secret reaches the record of commands");
    }

    #[test]
    fn folders_status_select_and_fetch() {
        let m = mock();
        m.deliver("INBOX", &["\\Seen"], message("Anna <anna@example.com>", "Uno", "<1@x>", "", "primo"));
        m.deliver("INBOX", &[], message("Bruno <b@example.com>", "=?UTF-8?B?Q2Fmw6g=?=", "<2@x>", "<1@x>", "secondo"));
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        let l = c.list().unwrap();
        assert_eq!(l.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["INBOX", "[Gmail]/Sent Mail", "Citt\u{e0}", "Drafts"]);
        assert!(l[1].attrs.iter().any(|a| a == "\\Sent"));
        assert_eq!(c.status("INBOX").unwrap(), (2, 1));
        let s = c.select("INBOX").unwrap();
        assert_eq!((s.exists, s.uidvalidity, s.uidnext), (2, 100, 3));
        let f = c.seq_fetch("1:*", &Imap::header_items()).unwrap();
        let h: Vec<Header> = f.iter().map(header_of).collect();
        assert_eq!((h[0].uid, h[0].flags, h[0].from.as_str(), h[0].subject.as_str()), (1, Flags(Flags::SEEN), "Anna <anna@example.com>", "Uno"));
        assert_eq!((h[1].subject.as_str(), h[1].in_reply_to.as_str(), h[1].references.clone(), h[1].date), ("Caf\u{e8}", "<1@x>", vec!["<1@x>".to_string()], 1_797_498_000));
        let fl = c.uid_fetch("1:*", "UID FLAGS").unwrap();
        assert_eq!(fl.iter().map(|f| (f.uid, f.flags.clone().unwrap().len())).collect::<Vec<_>>(), vec![(1, 1), (2, 0)]);
        let body = c.body(2).unwrap().unwrap();
        assert!(String::from_utf8_lossy(&body).ends_with("secondo\r\n"));
        assert!(c.select("Nope").is_err());
        assert_eq!(c.status("Citt\u{e0}").unwrap(), (0, 0));
    }

    #[test]
    fn flags_moves_deletes_and_appends() {
        let m = mock();
        let u = m.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        m.deliver("INBOX", &[], message("b@x.it", "Due", "<2@x>", "", "y"));
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        c.select("INBOX").unwrap();
        c.set_flag(u, Flags::SEEN, true).unwrap();
        c.set_flag(u, Flags::FLAGGED, true).unwrap();
        c.set_flag(u, Flags::FLAGGED, false).unwrap();
        assert_eq!(m.flags("INBOX", u).unwrap(), vec!["\\Seen"]);
        c.move_to(u, "Citt\u{e0}").unwrap();
        assert_eq!((m.count("INBOX"), m.count("Citt\u{e0}")), (1, 1));
        c.expunge_uid(2).unwrap();
        assert_eq!(m.count("INBOX"), 0);
        let uid = c.append("Drafts", Flags(Flags::DRAFT), b"Subject: d\r\n\r\nbody\r\n").unwrap();
        assert_eq!(uid, Some(1));
        assert_eq!(m.flags("Drafts", 1).unwrap(), vec!["\\Draft"]);
        // Without MOVE and UIDPLUS: copy, flag, plain EXPUNGE.
        m.state.lock().unwrap().caps = "IMAP4rev1 AUTH=PLAIN".into();
        let v = m.deliver("INBOX", &[], message("c@x.it", "Tre", "<3@x>", "", "z"));
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        c.select("INBOX").unwrap();
        c.move_to(v, "Drafts").unwrap();
        assert_eq!((m.count("INBOX"), m.count("Drafts")), (0, 2));
    }

    #[test]
    fn idle_wakes_on_a_new_message_and_ends_quietly_on_timeout() {
        let m = mock();
        let mut c = Imap::connect(&m.server).unwrap();
        c.login("me", "secret").unwrap();
        c.select("INBOX").unwrap();
        assert!(!c.idle(Duration::from_millis(150)).unwrap(), "nothing happened");
        let t = std::thread::scope(|s| {
            let h = s.spawn(|| c.idle(Duration::from_secs(5)));
            std::thread::sleep(Duration::from_millis(200));
            m.deliver("INBOX", &[], message("a@x.it", "n", "<n@x>", "", "n"));
            h.join().unwrap()
        });
        assert!(t.unwrap(), "the new message woke it");
        c.noop().unwrap();
    }


    /// A server that sends canned bytes after each command line it reads.
    fn scripted(replies: Vec<&'static [u8]>) -> Server {
        use std::io::BufRead;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            s.write_all(b"* OK [CAPABILITY IMAP4rev1] hi\r\n").unwrap();
            for reply in replies {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let tag = line.split(' ').next().unwrap().to_string();
                s.write_all(&reply.iter().flat_map(|&b| if b == b'#' { tag.bytes().collect::<Vec<_>>() } else { vec![b] }).collect::<Vec<u8>>()).unwrap();
            }
        });
        Server { host: "127.0.0.1".into(), port, security: crate::config::Security::None }
    }

    #[test]
    fn real_servers_phrasings_are_read() {
        let server = scripted(vec![
            b"* CAPABILITY IMAP4rev1 IDLE\r\n# OK done\r\n",
            b"* LIST (\\HasNoChildren) NIL INBOX\r\n* LIST (\\Noselect \\HasChildren) \"/\" \"[Gmail]\"\r\n* LIST (\\HasNoChildren \\Sent) \"/\" {17}\r\n[Gmail]/Sent Mail\r\n# OK Success\r\n",
            b"* 3 EXISTS\r\n* 0 RECENT\r\n* OK [UNSEEN 2] first unseen\r\n* FLAGS (\\Answered \\Flagged \\Seen)\r\n* OK [PERMANENTFLAGS (\\Answered \\* )] ok\r\n* OK [UIDVALIDITY 7] v\r\n* OK [UIDNEXT 40] n\r\n# OK [READ-WRITE] selected\r\n",
            b"* 2 FETCH (UID 38 FLAGS (\\Seen $Forwarded))\r\n* 3 EXISTS\r\n* 3 FETCH (UID 39 FLAGS () BODY[] {11}\r\n)\r\n(x) \"y\" )\r\n# OK Fetch completed (0.001 + 0.000 secs).\r\n",
        ]);
        let mut c = Imap::connect(&server).unwrap();
        let l = c.list().unwrap();
        assert_eq!(l.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["INBOX", "[Gmail]", "[Gmail]/Sent Mail"]);
        assert_eq!(l[2].attrs, vec!["\\HasNoChildren", "\\Sent"]);
        let s = c.select("INBOX").unwrap();
        assert_eq!((s.exists, s.uidvalidity, s.uidnext), (3, 7, 40));
        let f = c.uid_fetch("38:*", "UID FLAGS BODY.PEEK[]").unwrap();
        assert_eq!(f.iter().map(|f| f.uid).collect::<Vec<_>>(), vec![38, 39]);
        assert_eq!(f[0].flags.clone().unwrap(), vec!["\\Seen", "$Forwarded"]);
        assert_eq!(f[1].parts[0].1, b")\r\n(x) \"y\" ", "a literal is taken by its length, whatever it holds");
    }

    #[test]
    fn status_codes() {
        assert_eq!(code("[UIDVALIDITY 3857529045] UIDs valid", "UIDVALIDITY"), Some(3857529045));
        assert_eq!(code("[UIDNEXT 4392] ok", "UIDVALIDITY"), None);
        assert_eq!(appenduid("[APPENDUID 38505 3955] APPEND completed"), Some(3955));
        assert_eq!(xoauth2("a@b", "tok"), "user=a@b\u{1}auth=Bearer tok\u{1}\u{1}");
    }
}

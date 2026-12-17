//! Mock IMAP and SMTP servers on local ports, for the tests: the subset of
//! the protocols the client uses, kept in memory.

use std::io::{BufRead, BufReader, Read, Write};

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::{Security, Server};
use crate::util::{b64_decode, b64_encode};

pub struct Msg {
    pub uid: u32,
    pub flags: Vec<String>,
    pub raw: Vec<u8>,
}

pub struct Mailbox {
    pub name: String,
    pub attrs: Vec<String>,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub msgs: Vec<Msg>,
}

pub struct ImapState {
    pub boxes: Vec<Mailbox>,
    pub user: String,
    pub password: String,
    pub token: String,
    pub caps: String,
    /// Every command received, as the log would show it.
    pub commands: Vec<String>,
    pub logins: usize,
}

pub struct ImapMock {
    pub server: Server,
    pub state: Arc<Mutex<ImapState>>,
    version: Arc<AtomicUsize>,
}

pub fn message(from: &str, subject: &str, id: &str, reply_to: &str, body: &str) -> Vec<u8> {
    let irt = if reply_to.is_empty() { String::new() } else { format!("In-Reply-To: {reply_to}\r\nReferences: {reply_to}\r\n") };
    format!("From: {from}\r\nTo: me@example.org\r\nSubject: {subject}\r\nDate: Thu, 17 Dec 2026 10:00:00 +0100\r\nMessage-ID: {id}\r\n{irt}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n").into_bytes()
}

impl ImapMock {
    pub fn start(boxes: Vec<(&str, &[&str])>) -> ImapMock {
        let boxes = boxes.into_iter().map(|(n, a)| Mailbox { name: n.into(), attrs: a.iter().map(|s| s.to_string()).collect(), uidvalidity: 100, uidnext: 1, msgs: Vec::new() }).collect();
        let state = Arc::new(Mutex::new(ImapState {
            boxes,
            user: "me".into(),
            password: "secret".into(),
            token: "tok".into(),
            caps: "IMAP4rev1 AUTH=PLAIN AUTH=XOAUTH2 SASL-IR IDLE UIDPLUS MOVE SPECIAL-USE".into(),
            commands: Vec::new(),
            logins: 0,
        }));
        let version = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (st, ver) = (state.clone(), version.clone());
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let (st, ver) = (st.clone(), ver.clone());
                std::thread::spawn(move || imap_session(s, st, ver));
            }
        });
        ImapMock { server: Server { host: "127.0.0.1".into(), port, security: Security::None }, state, version }
    }

    /// Files a message, as if it had arrived.
    pub fn deliver(&self, folder: &str, flags: &[&str], raw: Vec<u8>) -> u32 {
        let mut s = self.state.lock().unwrap();
        let b = s.boxes.iter_mut().find(|b| b.name == folder).unwrap();
        let uid = b.uidnext;
        b.uidnext += 1;
        b.msgs.push(Msg { uid, flags: flags.iter().map(|f| f.to_string()).collect(), raw });
        self.version.fetch_add(1, Ordering::SeqCst);
        uid
    }

    pub fn flags(&self, folder: &str, uid: u32) -> Option<Vec<String>> {
        let s = self.state.lock().unwrap();
        s.boxes.iter().find(|b| b.name == folder)?.msgs.iter().find(|m| m.uid == uid).map(|m| m.flags.clone())
    }

    pub fn count(&self, folder: &str) -> usize {
        self.state.lock().unwrap().boxes.iter().find(|b| b.name == folder).map_or(0, |b| b.msgs.len())
    }

    pub fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }
}

fn args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quote, mut depth) = (false, 0);
    for c in s.chars() {
        match c {
            '"' => quote = !quote,
            '(' | '[' if !quote => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' if !quote => {
                depth -= 1;
                cur.push(c);
            }
            ' ' if !quote && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn in_set(set: &str, n: u32, max: u32) -> bool {
    set.split(',').any(|r| match r.split_once(':') {
        Some((a, b)) => {
            let a = if a == "*" { max } else { a.parse().unwrap_or(0) };
            let b = if b == "*" { max } else { b.parse().unwrap_or(0) };
            n >= a.min(b) && n <= a.max(b)
        }
        None => n == if r == "*" { max } else { r.parse().unwrap_or(0) },
    })
}

fn imap_session(stream: TcpStream, st: Arc<Mutex<ImapState>>, ver: Arc<AtomicUsize>) {
    let mut w = stream.try_clone().unwrap();
    let mut r = BufReader::new(stream.try_clone().unwrap());
    let say = |w: &mut TcpStream, s: &str| {
        let _ = w.write_all(format!("{s}\r\n").as_bytes());
    };
    say(&mut w, "* OK mock ready");
    let (mut authed, mut selected): (bool, Option<usize>) = (false, None);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_string();
        let (tag, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let (verb, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        let verb = verb.to_ascii_uppercase();
        let shown = if matches!(verb.as_str(), "LOGIN" | "AUTHENTICATE") { verb.clone() } else { rest.to_string() };
        st.lock().unwrap().commands.push(shown);
        let ok = |w: &mut TcpStream, t: &str| say(w, &format!("{tag} OK {t}"));
        let no = |w: &mut TcpStream, t: &str| say(w, &format!("{tag} NO {t}"));
        match verb.as_str() {
            "CAPABILITY" => {
                let caps = st.lock().unwrap().caps.clone();
                say(&mut w, &format!("* CAPABILITY {caps}"));
                ok(&mut w, "done");
            }
            "LOGIN" => {
                let a = args(tail);
                let mut s = st.lock().unwrap();
                if a.len() == 2 && a[0] == s.user && a[1] == s.password {
                    authed = true;
                    s.logins += 1;
                    drop(s);
                    ok(&mut w, "logged in");
                } else {
                    drop(s);
                    no(&mut w, "[AUTHENTICATIONFAILED] Invalid credentials");
                }
            }
            "AUTHENTICATE" => {
                let a = args(tail);
                let mut ir = a.get(1).cloned();
                if ir.is_none() {
                    say(&mut w, "+ ");
                    let mut l = String::new();
                    let _ = r.read_line(&mut l);
                    ir = Some(l.trim().to_string());
                }
                let data = String::from_utf8_lossy(&b64_decode(ir.unwrap().as_bytes())).into_owned();
                let mut s = st.lock().unwrap();
                let good = match a[0].to_ascii_uppercase().as_str() {
                    "PLAIN" => data == format!("\0{}\0{}", s.user, s.password),
                    "XOAUTH2" => data == format!("user={}\u{1}auth=Bearer {}\u{1}\u{1}", s.user, s.token),
                    _ => false,
                };
                if good {
                    authed = true;
                    s.logins += 1;
                    drop(s);
                    ok(&mut w, "authenticated");
                } else {
                    drop(s);
                    say(&mut w, &format!("+ {}", b64_encode(br#"{"status":"401","schemes":"Bearer","scope":"x"}"#)));
                    let mut l = String::new();
                    let _ = r.read_line(&mut l);
                    no(&mut w, "[AUTHENTICATIONFAILED] Invalid credentials");
                }
            }
            "LOGOUT" => {
                say(&mut w, "* BYE bye");
                ok(&mut w, "done");
                return;
            }
            _ if !authed => say(&mut w, &format!("{tag} BAD login first")),
            "NOOP" => ok(&mut w, "done"),
            "LIST" => {
                let s = st.lock().unwrap();
                for b in &s.boxes {
                    say(&mut w, &format!("* LIST ({}) \"/\" \"{}\"", b.attrs.join(" "), crate::imap::utf7_encode(&b.name)));
                }
                drop(s);
                ok(&mut w, "done");
            }
            "STATUS" => {
                let a = args(tail);
                let s = st.lock().unwrap();
                match s.boxes.iter().find(|b| crate::imap::utf7_encode(&b.name) == a[0]) {
                    Some(b) => {
                        let unseen = b.msgs.iter().filter(|m| !m.flags.iter().any(|f| f == "\\Seen")).count();
                        say(&mut w, &format!("* STATUS \"{}\" (MESSAGES {} UNSEEN {unseen})", a[0], b.msgs.len()));
                        drop(s);
                        ok(&mut w, "done");
                    }
                    None => {
                        drop(s);
                        no(&mut w, "no such mailbox");
                    }
                }
            }
            "SELECT" => {
                let a = args(tail);
                let s = st.lock().unwrap();
                match s.boxes.iter().position(|b| crate::imap::utf7_encode(&b.name) == a[0]) {
                    Some(i) => {
                        let b = &s.boxes[i];
                        say(&mut w, &format!("* {} EXISTS\r\n* OK [UIDVALIDITY {}] valid\r\n* OK [UIDNEXT {}] next", b.msgs.len(), b.uidvalidity, b.uidnext));
                        selected = Some(i);
                        drop(s);
                        ok(&mut w, "[READ-WRITE] selected");
                    }
                    None => {
                        drop(s);
                        no(&mut w, "no such mailbox");
                    }
                }
            }
            "FETCH" | "UID" | "STORE" | "COPY" | "EXPUNGE" => {
                let Some(si) = selected else {
                    no(&mut w, "no mailbox selected");
                    continue;
                };
                let (by_uid, verb, tail) = if verb == "UID" {
                    let (v, t) = tail.split_once(' ').unwrap_or((tail, ""));
                    (true, v.to_ascii_uppercase(), t.to_string())
                } else {
                    (false, verb.clone(), tail.to_string())
                };
                let a = args(&tail);
                let mut s = st.lock().unwrap();
                let max_uid = s.boxes[si].msgs.last().map_or(0, |m| m.uid);
                let max_seq = s.boxes[si].msgs.len() as u32;
                let hit = |m: &Msg, seq: u32, set: &str| if by_uid { in_set(set, m.uid, max_uid) } else { in_set(set, seq, max_seq) };
                match verb.as_str() {
                    "FETCH" => {
                        let items = a[1].to_ascii_uppercase();
                        let fields: Vec<String> = items.split("HEADER.FIELDS (").nth(1).map(|f| f.split(')').next().unwrap_or("").split_whitespace().map(str::to_string).collect()).unwrap_or_default();
                        for (k, m) in s.boxes[si].msgs.iter().enumerate() {
                            let seq = k as u32 + 1;
                            if !hit(m, seq, &a[0]) {
                                continue;
                            }
                            let mut out: Vec<u8> = format!("* {seq} FETCH (UID {}", m.uid).into_bytes();
                            if items.contains("FLAGS") {
                                out.extend(format!(" FLAGS ({})", m.flags.join(" ")).bytes());
                            }
                            if items.contains("RFC822.SIZE") {
                                out.extend(format!(" RFC822.SIZE {}", m.raw.len()).bytes());
                            }
                            if items.contains("INTERNALDATE") {
                                out.extend(b" INTERNALDATE \"17-Dec-2026 10:00:00 +0100\"");
                            }
                            if items.contains("HEADER.FIELDS") {
                                let text = String::from_utf8_lossy(&m.raw).into_owned();
                                let head = text.split("\r\n\r\n").next().unwrap_or("");
                                let mut keep = String::new();
                                for l in head.split("\r\n") {
                                    if fields.iter().any(|f| l.to_ascii_uppercase().starts_with(&format!("{f}:"))) {
                                        keep.push_str(l);
                                        keep.push_str("\r\n");
                                    }
                                }
                                keep.push_str("\r\n");
                                out.extend(format!(" BODY[HEADER.FIELDS ({})] {{{}}}\r\n", fields.join(" "), keep.len()).bytes());
                                out.extend(keep.bytes());
                            } else if items.contains("BODY.PEEK[]") || items.contains("BODY[]") {
                                out.extend(format!(" BODY[] {{{}}}\r\n", m.raw.len()).bytes());
                                out.extend(&m.raw);
                            }
                            out.extend(b")\r\n");
                            let _ = w.write_all(&out);
                        }
                        drop(s);
                        ok(&mut w, "fetch completed");
                    }
                    "STORE" => {
                        let add = a[1].starts_with('+');
                        let flags: Vec<String> = a[2].trim_matches(['(', ')']).split_whitespace().map(str::to_string).collect();
                        for (k, m) in s.boxes[si].msgs.iter_mut().enumerate() {
                            if in_set(&a[0], if by_uid { m.uid } else { k as u32 + 1 }, if by_uid { max_uid } else { max_seq }) {
                                for f in &flags {
                                    m.flags.retain(|x| x != f);
                                    if add {
                                        m.flags.push(f.clone());
                                    }
                                }
                            }
                        }
                        drop(s);
                        ok(&mut w, "store completed");
                    }
                    "COPY" | "MOVE" => {
                        let dest = s.boxes.iter().position(|b| crate::imap::utf7_encode(&b.name) == a[1]);
                        let Some(dest) = dest else {
                            drop(s);
                            no(&mut w, "[TRYCREATE] no such mailbox");
                            continue;
                        };
                        let picked: Vec<usize> = s.boxes[si].msgs.iter().enumerate().filter(|(k, m)| hit(m, *k as u32 + 1, &a[0])).map(|(k, _)| k).collect();
                        for &k in &picked {
                            let (flags, raw) = (s.boxes[si].msgs[k].flags.clone(), s.boxes[si].msgs[k].raw.clone());
                            let uid = s.boxes[dest].uidnext;
                            s.boxes[dest].uidnext += 1;
                            s.boxes[dest].msgs.push(Msg { uid, flags, raw });
                        }
                        if verb == "MOVE" {
                            for &k in picked.iter().rev() {
                                s.boxes[si].msgs.remove(k);
                            }
                        }
                        drop(s);
                        ok(&mut w, "done");
                    }
                    "EXPUNGE" => {
                        let set = a.first().cloned();
                        s.boxes[si].msgs.retain(|m| !(m.flags.iter().any(|f| f == "\\Deleted") && set.as_ref().is_none_or(|x| in_set(x, m.uid, max_uid))));
                        drop(s);
                        ok(&mut w, "expunged");
                    }
                    _ => {
                        drop(s);
                        say(&mut w, &format!("{tag} BAD unknown"));
                    }
                }
            }
            "APPEND" => {
                let a = args(tail);
                let n: usize = a.last().and_then(|l| l.trim_matches(['{', '}', '+']).parse().ok()).unwrap_or(0);
                say(&mut w, "+ go ahead");
                let mut data = vec![0u8; n];
                let _ = r.read_exact(&mut data);
                let mut crlf = String::new();
                let _ = r.read_line(&mut crlf);
                let flags: Vec<String> = a.get(1).filter(|f| f.starts_with('(')).map(|f| f.trim_matches(['(', ')']).split_whitespace().map(str::to_string).collect()).unwrap_or_default();
                let mut s = st.lock().unwrap();
                match s.boxes.iter().position(|b| crate::imap::utf7_encode(&b.name) == a[0]) {
                    Some(i) => {
                        let uid = s.boxes[i].uidnext;
                        s.boxes[i].uidnext += 1;
                        let v = s.boxes[i].uidvalidity;
                        s.boxes[i].msgs.push(Msg { uid, flags, raw: data });
                        drop(s);
                        ver.fetch_add(1, Ordering::SeqCst);
                        ok(&mut w, &format!("[APPENDUID {v} {uid}] APPEND completed"));
                    }
                    None => {
                        drop(s);
                        no(&mut w, "[TRYCREATE] no such mailbox");
                    }
                }
            }
            "IDLE" => {
                say(&mut w, "+ idling");
                let before = ver.load(Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(30)));
                let mut told = false;
                loop {
                    let mut l = String::new();
                    match r.read_line(&mut l) {
                        Ok(0) => return,
                        Ok(_) if l.trim().eq_ignore_ascii_case("DONE") => break,
                        Ok(_) => {}
                        Err(_) => {
                            if !told && ver.load(Ordering::SeqCst) != before {
                                let n = selected.map_or(0, |i| st.lock().unwrap().boxes[i].msgs.len());
                                say(&mut w, &format!("* {n} EXISTS"));
                                told = true;
                            }
                        }
                    }
                }
                let _ = stream.set_read_timeout(None);
                ok(&mut w, "idle terminated");
            }
            _ => say(&mut w, &format!("{tag} BAD unknown command")),
        }
    }
}

pub struct Sent {
    pub from: String,
    pub to: Vec<String>,
    pub data: String,
}

pub struct SmtpMock {
    pub server: Server,
    pub sent: Arc<Mutex<Vec<Sent>>>,
    pub token: Arc<Mutex<String>>,
    pub log: Arc<Mutex<Vec<String>>>,
}

impl SmtpMock {
    pub fn start() -> SmtpMock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let m = SmtpMock { server: Server { host: "127.0.0.1".into(), port, security: Security::None }, sent: Arc::default(), token: Arc::new(Mutex::new("tok".into())), log: Arc::default() };
        let (sent, token, log) = (m.sent.clone(), m.token.clone(), m.log.clone());
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let (sent, token, log) = (sent.clone(), token.clone(), log.clone());
                std::thread::spawn(move || smtp_session(s, sent, token, log));
            }
        });
        m
    }
}

fn smtp_session(stream: TcpStream, sent: Arc<Mutex<Vec<Sent>>>, token: Arc<Mutex<String>>, log: Arc<Mutex<Vec<String>>>) {
    let mut w = stream.try_clone().unwrap();
    let mut r = BufReader::new(stream);
    let say = |w: &mut TcpStream, s: &str| {
        let _ = w.write_all(format!("{s}\r\n").as_bytes());
    };
    say(&mut w, "220 mock ESMTP");
    let (mut authed, mut from, mut to) = (false, String::new(), Vec::<String>::new());
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_string();
        let upper = line.to_ascii_uppercase();
        log.lock().unwrap().push(if upper.starts_with("AUTH") { "AUTH".into() } else { line.clone() });
        if upper.starts_with("EHLO") {
            say(&mut w, "250-mock\r\n250-AUTH PLAIN XOAUTH2 LOGIN\r\n250 8BITMIME");
        } else if upper.starts_with("AUTH XOAUTH2") || upper.starts_with("AUTH PLAIN") {
            let ir = line.split_whitespace().nth(2).unwrap_or("").to_string();
            let data = String::from_utf8_lossy(&b64_decode(ir.as_bytes())).into_owned();
            let good = if upper.starts_with("AUTH XOAUTH2") { data == format!("user=me@example.org\u{1}auth=Bearer {}\u{1}\u{1}", token.lock().unwrap()) } else { data == "\0me\0secret" };
            if good {
                authed = true;
                say(&mut w, "235 2.7.0 Authentication successful");
            } else {
                say(&mut w, "535 5.7.8 Authentication failed");
            }
        } else if upper.starts_with("MAIL FROM:") {
            if !authed {
                say(&mut w, "530 5.7.0 Authentication required");
                continue;
            }
            from = line[10..].trim().trim_matches(['<', '>']).split('>').next().unwrap_or("").to_string();
            to.clear();
            say(&mut w, "250 2.1.0 OK");
        } else if upper.starts_with("RCPT TO:") {
            to.push(line[8..].trim().trim_matches(['<', '>']).to_string());
            say(&mut w, "250 2.1.5 OK");
        } else if upper == "DATA" {
            say(&mut w, "354 go ahead");
            let mut data = String::new();
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).unwrap_or(0) == 0 {
                    return;
                }
                if l == ".\r\n" {
                    break;
                }
                data.push_str(l.strip_prefix('.').filter(|_| l.starts_with("..")).unwrap_or(&l));
            }
            sent.lock().unwrap().push(Sent { from: from.clone(), to: to.clone(), data });
            say(&mut w, "250 2.0.0 OK queued");
        } else if upper == "QUIT" {
            say(&mut w, "221 bye");
            return;
        } else if upper == "RSET" || upper == "NOOP" {
            say(&mut w, "250 OK");
        } else {
            say(&mut w, "500 unknown");
        }
    }
}

/// A token endpoint on a local port; the form bodies it got.
pub fn token_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/token", l.local_addr().unwrap().port());
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let lg = log.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let mut req = Vec::new();
            let mut buf = [0u8; 2048];
            let body = loop {
                let n = s.read(&mut buf).unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                    if body.len() >= len || n == 0 {
                        break body.to_string();
                    }
                } else if n == 0 {
                    break String::new();
                }
            };
            let reply = if body.contains("grant_type=authorization_code") { r#"{"access_token":"at1","refresh_token":"rt1","expires_in":3600}"# } else if body.contains("refresh_token=bad") { "" } else { r#"{"access_token":"at2","expires_in":3599}"# };
            lg.lock().unwrap().push(body);
            let (status, reply) = if reply.is_empty() { ("400 Bad Request", r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#) } else { ("200 OK", reply) };
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
        }
    });
    (url, log)
}


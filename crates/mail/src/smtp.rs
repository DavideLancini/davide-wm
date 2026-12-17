//! SMTP submission: EHLO, STARTTLS when the server is on port 587 style,
//! AUTH (XOAUTH2, PLAIN or LOGIN), MAIL FROM, RCPT TO, DATA. The log gets the
//! verbs and the replies' codes, never the addresses or the message.

use std::io::{self, Read, Write};
use std::time::Instant;

use crate::config::{Security, Server};
use crate::net::Conn;
use crate::note;
use crate::util::b64_encode;

pub enum Cred {
    Password { user: String, password: String },
    Token { user: String, token: String },
}

struct Smtp {
    conn: Conn,
    buf: Vec<u8>,
}

type Result<T> = std::result::Result<T, String>;

fn io_err(e: io::Error) -> String {
    e.to_string()
}

impl Smtp {
    fn line(&mut self) -> Result<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let l: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(String::from_utf8_lossy(&l).trim_end().to_string());
            }
            let mut chunk = [0u8; 4096];
            let n = self.conn.read(&mut chunk).map_err(io_err)?;
            if n == 0 {
                return Err("the server closed the connection".into());
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// A reply: its code and its lines' text.
    fn reply(&mut self) -> Result<(u32, Vec<String>)> {
        let mut lines = Vec::new();
        loop {
            let l = self.line()?;
            let code: u32 = l.get(..3).and_then(|c| c.parse().ok()).ok_or_else(|| "a reply that is not SMTP".to_string())?;
            lines.push(l.get(4..).unwrap_or("").to_string());
            if l.as_bytes().get(3) != Some(&b'-') {
                return Ok((code, lines));
            }
        }
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.conn.write_all(data).and_then(|_| self.conn.flush()).map_err(io_err)
    }

    /// Sends a command, gives the reply; `shown` is what the log gets.
    fn cmd(&mut self, text: &str, shown: &str) -> Result<(u32, Vec<String>)> {
        note!("smtp C: {shown}");
        self.send(format!("{text}\r\n").as_bytes())?;
        self.read_reply(shown)
    }

    fn read_reply(&mut self, after: &str) -> Result<(u32, Vec<String>)> {
        let (code, lines) = self.reply()?;
        let text: String = lines.first().map(|l| l.split_whitespace().map(|w| if w.contains('@') { "<address>" } else { w }).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        note!("smtp S: {code} {text} (after {after})");
        Ok((code, lines))
    }

    fn expect(&mut self, text: &str, shown: &str, ok: &[u32]) -> Result<Vec<String>> {
        let (code, lines) = self.cmd(text, shown)?;
        if ok.contains(&code) {
            Ok(lines)
        } else {
            Err(format!("{code} {}", lines.first().cloned().unwrap_or_default()))
        }
    }
}

/// Dot-stuffs `data` and gives it CRLF line ends, ending with `.`.
fn stuffed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut at_line_start = true;
    let mut prev = 0u8;
    for &b in data {
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        at_line_start = b == b'\n';
        prev = b;
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

/// Submits one message: `data` is the whole RFC 5322 text, `rcpts` the
/// envelope's recipients (To, Cc and Bcc alike).
pub fn send(server: &Server, helo: &str, cred: &Cred, from: &str, rcpts: &[String], data: &[u8]) -> Result<()> {
    let t = Instant::now();
    note!("smtp: connecting to {}:{}", server.host, server.port);
    let conn = Conn::connect(server).map_err(io_err)?;
    let mut s = Smtp { conn, buf: Vec::new() };
    let (code, _) = s.read_reply("connect")?;
    if code != 220 {
        return Err(format!("the server said {code} at the start"));
    }
    let mut caps = s.expect(&format!("EHLO {helo}"), "EHLO", &[250])?;
    if server.security == Security::Starttls {
        if !caps.iter().any(|c| c.eq_ignore_ascii_case("STARTTLS")) {
            return Err("the server offers no STARTTLS: not sending the password in clear".into());
        }
        s.expect("STARTTLS", "STARTTLS", &[220])?;
        s.conn.upgrade(&server.host).map_err(io_err)?;
        caps = s.expect(&format!("EHLO {helo}"), "EHLO", &[250])?;
    }
    let mechs: Vec<String> = caps.iter().filter_map(|c| c.strip_prefix("AUTH ").or_else(|| c.strip_prefix("AUTH="))).flat_map(|l| l.split_whitespace().map(|m| m.to_ascii_uppercase()).collect::<Vec<_>>()).collect();
    match cred {
        Cred::Token { user, token } => {
            let ir = b64_encode(crate::imap::xoauth2(user, token).as_bytes());
            let (code, lines) = s.cmd(&format!("AUTH XOAUTH2 {ir}"), "AUTH XOAUTH2")?;
            match code {
                235 => {}
                334 => {
                    // The server explains the refusal; an empty line ends it.
                    let _ = s.cmd("", "(empty)");
                    return Err(format!("sign-in refused: {}", crate::imap::xoauth2_error(lines.first().map_or("", String::as_str))));
                }
                c => return Err(format!("sign-in refused: {c} {}", lines.first().cloned().unwrap_or_default())),
            }
        }
        Cred::Password { user, password } => {
            let ok = if mechs.iter().any(|m| m == "PLAIN") || mechs.is_empty() {
                let ir = b64_encode(format!("\0{user}\0{password}").as_bytes());
                s.cmd(&format!("AUTH PLAIN {ir}"), "AUTH PLAIN")?.0 == 235
            } else if mechs.iter().any(|m| m == "LOGIN") {
                let (c, _) = s.cmd("AUTH LOGIN", "AUTH LOGIN")?;
                c == 334 && s.cmd(&b64_encode(user.as_bytes()), "(user)")?.0 == 334 && s.cmd(&b64_encode(password.as_bytes()), "(password)")?.0 == 235
            } else {
                return Err("the server has no password sign-in this client knows".into());
            };
            if !ok {
                return Err("sign-in refused: wrong user or password".into());
            }
        }
    }
    s.expect(&format!("MAIL FROM:<{from}>"), "MAIL FROM", &[250])?;
    for r in rcpts {
        s.expect(&format!("RCPT TO:<{r}>"), "RCPT TO", &[250, 251]).map_err(|e| format!("a recipient was refused: {e}"))?;
    }
    s.expect("DATA", "DATA", &[354])?;
    note!("smtp C: message ({} bytes, {} recipients)", data.len(), rcpts.len());
    s.send(&stuffed(data))?;
    let (code, lines) = s.read_reply("message")?;
    if code != 250 {
        return Err(format!("the message was refused: {code} {}", lines.first().cloned().unwrap_or_default()));
    }
    let _ = s.cmd("QUIT", "QUIT");
    note!("smtp: sent in {} ms", t.elapsed().as_millis());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::SmtpMock;

    #[test]
    fn dots_and_line_ends_are_stuffed() {
        assert_eq!(stuffed(b"a\n.b\n..\nc"), b"a\r\n..b\r\n...\r\nc\r\n.\r\n");
        assert_eq!(stuffed(b"x\r\n"), b"x\r\n.\r\n");
    }

    #[test]
    fn a_message_is_submitted_with_a_token_or_a_password() {
        let m = SmtpMock::start();
        let tok = Cred::Token { user: "me@example.org".into(), token: "tok".into() };
        send(&m.server, "host", &tok, "me@example.org", &["a@x.it".into(), "b@x.it".into()], b"Subject: hi\n\n.dot\nend\n").unwrap();
        let pw = Cred::Password { user: "me@example.org".into(), password: "secret".into() };
        send(&m.server, "host", &pw, "me@example.org", &["c@x.it".into()], b"Subject: again\r\n\r\nx\r\n").unwrap();
        let sent = m.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!((sent[0].from.as_str(), sent[0].to.clone()), ("me@example.org", vec!["a@x.it".to_string(), "b@x.it".to_string()]));
        assert_eq!(sent[0].data, "Subject: hi\r\n\r\n.dot\r\nend\r\n");
    }

    #[test]
    fn a_stale_token_or_password_is_refused_with_a_reason() {
        let m = SmtpMock::start();
        let e = send(&m.server, "h", &Cred::Token { user: "me@example.org".into(), token: "old".into() }, "me@example.org", &["a@x.it".into()], b"x").unwrap_err();
        assert!(e.contains("sign-in refused"), "{e}");
        let e = send(&m.server, "h", &Cred::Password { user: "me@example.org".into(), password: "nope".into() }, "me@example.org", &["a@x.it".into()], b"x").unwrap_err();
        assert!(e.contains("wrong user or password"), "{e}");
        assert!(m.sent.lock().unwrap().is_empty());
        assert!(m.log.lock().unwrap().iter().all(|l| !l.contains("secret") && !l.contains("old")));
    }
}

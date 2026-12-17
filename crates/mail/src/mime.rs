//! MIME: headers (unfolded, RFC 2047 words decoded), addresses, multipart
//! messages with their transfer encodings and charsets, down to the text to
//! show and the attachments to list.

use crate::html;
use crate::model::Addr;
use crate::util::{b64_decode, qp_decode};

/// Raw bytes as text: UTF-8, else Latin-1/Windows-1252.
pub fn lossy(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(b).0.into_owned(),
    }
}

/// `b` in the charset the label names.
pub fn decode_charset(b: &[u8], label: &str) -> String {
    match encoding_rs::Encoding::for_label(label.trim().trim_matches('"').as_bytes()) {
        Some(e) => e.decode(b).0.into_owned(),
        None => lossy(b),
    }
}

/// A header value with its `=?charset?B|Q?...?=` words decoded.
pub fn decode_words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        let (before, tail) = rest.split_at(start);
        let parsed = (|| {
            let t = &tail[2..];
            let (charset, t) = t.split_once('?')?;
            let (enc, t) = t.split_once('?')?;
            let end = t.find("?=")?;
            let text = &t[..end];
            let bytes = match enc {
                "B" | "b" => b64_decode(text.as_bytes()),
                "Q" | "q" => qp_decode(text.as_bytes(), true),
                _ => return None,
            };
            let charset = charset.split('*').next().unwrap_or(charset);
            Some((decode_charset(&bytes, charset), 2 + charset.len() + 1 + enc.len() + 1 + end + 2))
        })();
        match parsed {
            Some((text, used)) => {
                if !(after_word && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &tail[used..];
                after_word = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &tail[2..];
                after_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

#[derive(Clone, Debug, Default)]
pub struct Headers(pub Vec<(String, String)>);

impl Headers {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The value, words decoded and whitespace folded to single spaces.
    pub fn text(&self, name: &str) -> String {
        decode_words(&self.get(name).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

/// The header block of `raw` and where the body starts.
pub fn parse_headers(raw: &[u8]) -> (Headers, usize) {
    let mut h: Vec<(String, String)> = Vec::new();
    let mut pos = 0;
    while pos < raw.len() {
        let end = raw[pos..].iter().position(|&b| b == b'\n').map_or(raw.len(), |i| pos + i);
        let line = lossy(&raw[pos..end]);
        let line = line.trim_end_matches('\r');
        pos = (end + 1).min(raw.len());
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(last) = h.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((k, v)) = line.split_once(':') {
            h.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    (Headers(h), pos)
}

/// `a@b` addresses with their names, from an address header (already decoded).
pub fn parse_addrs(s: &str) -> Vec<Addr> {
    let mut parts = Vec::new();
    let (mut cur, mut quote, mut angle, mut paren) = (String::new(), false, false, 0);
    let mut prev = ' ';
    for c in s.chars() {
        match c {
            '"' if prev != '\\' && paren == 0 => quote = !quote,
            '<' if !quote => angle = true,
            '>' if !quote => angle = false,
            '(' if !quote => paren += 1,
            ')' if !quote && paren > 0 => paren -= 1,
            ',' | ';' if !quote && !angle && paren == 0 => {
                parts.push(std::mem::take(&mut cur));
                prev = c;
                continue;
            }
            _ => {}
        }
        cur.push(c);
        prev = c;
    }
    parts.push(cur);
    parts
        .into_iter()
        .filter_map(|p| {
            let p = p.trim();
            if let (Some(a), Some(b)) = (p.rfind('<'), p.rfind('>')) {
                if a < b {
                    let email = p[a + 1..b].trim().to_string();
                    let name = unquote(p[..a].trim());
                    return email.contains('@').then_some(Addr { name, email });
                }
            }
            let (mut email, mut name) = (p.to_string(), String::new());
            if let (Some(a), Some(b)) = (p.find('('), p.rfind(')')) {
                if a < b {
                    name = p[a + 1..b].trim().to_string();
                    email = format!("{}{}", &p[..a], &p[b + 1..]).trim().to_string();
                }
            }
            let email = email.rsplit(':').next().unwrap_or("").trim().to_string();
            email.contains('@').then_some(Addr { name, email })
        })
        .collect()
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let mut out = String::new();
        let mut esc = false;
        for c in s[1..s.len() - 1].chars() {
            if c == '\\' && !esc {
                esc = true;
            } else {
                esc = false;
                out.push(c);
            }
        }
        out
    } else {
        s.to_string()
    }
}

/// `type/subtype` lowercase and a parameter of a Content-Type or
/// Content-Disposition value (RFC 2231 continuations and `*=` forms included).
pub fn param(value: &str, name: &str) -> Option<String> {
    let mut plain = None;
    let mut pieces: Vec<(usize, bool, String)> = Vec::new();
    let mut charset = String::new();
    // Parameters follow the first semicolon outside quotes.
    let mut parts = Vec::new();
    let (mut start, mut quote) = (0, false);
    for (i, c) in value.char_indices() {
        match c {
            '"' => quote = !quote,
            ';' if !quote => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    for p in parts.into_iter().skip(1) {
        let Some((k, v)) = p.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), unquote(v.trim()));
        if k == name {
            plain = Some(v);
        } else if let Some(r) = k.strip_prefix(name).filter(|r| r.starts_with('*')) {
            let ext = r.ends_with('*') && (r.len() == 1 || r.len() >= 3);
            let n = r.trim_matches('*').parse().unwrap_or(0);
            let v = if ext && pieces.is_empty() && v.contains('\'') {
                let mut it = v.splitn(3, '\'');
                charset = it.next().unwrap_or("").to_string();
                it.nth(1).map_or(String::new(), str::to_string)
            } else {
                v
            };
            pieces.push((n, ext, v));
        }
    }
    if !pieces.is_empty() {
        pieces.sort_by_key(|p| p.0);
        let mut bytes = Vec::new();
        for (_, ext, v) in pieces {
            if ext {
                bytes.extend(crate::util::pct_decode(&v.replace('+', "%2B")).into_bytes());
            } else {
                bytes.extend(v.into_bytes());
            }
        }
        return Some(if charset.is_empty() { lossy(&bytes) } else { decode_charset(&bytes, &charset) });
    }
    plain.map(|p| decode_words(&p))
}

pub fn media_type(value: &str) -> String {
    value.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// A message read for display.
#[derive(Clone, Debug, Default)]
pub struct Message {
    pub headers: Headers,
    pub text: String,
    /// The text came from an HTML part.
    pub from_html: bool,
    pub attachments: Vec<Attachment>,
}

struct Walk {
    text: String,
    from_html: bool,
    attachments: Vec<Attachment>,
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delim = format!("--{boundary}");
    let d = delim.as_bytes();
    let mut starts = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let end = body[pos..].iter().position(|&b| b == b'\n').map_or(body.len(), |i| pos + i + 1);
        let line = &body[pos..end];
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(d) && line[d.len()..].iter().all(|b| b" \t-".contains(b)) {
            starts.push((pos, end, line.ends_with(b"--") && line.len() >= d.len() + 2));
        }
        pos = end;
    }
    let mut parts = Vec::new();
    for w in 0..starts.len() {
        let (_, content, last) = starts[w];
        if last {
            break;
        }
        let stop = starts.get(w + 1).map_or(body.len(), |s| s.0);
        let mut part = &body[content..stop];
        part = part.strip_suffix(b"\n").unwrap_or(part);
        part = part.strip_suffix(b"\r").unwrap_or(part);
        parts.push(part);
    }
    parts
}

fn decode_body(body: &[u8], cte: &str) -> Vec<u8> {
    match cte.trim().to_ascii_lowercase().as_str() {
        "base64" => b64_decode(body),
        "quoted-printable" => qp_decode(body, false),
        _ => body.to_vec(),
    }
}

fn walk(raw: &[u8], depth: u32) -> Walk {
    let (h, off) = parse_headers(raw);
    let body = &raw[off.min(raw.len())..];
    let ctype = h.get("content-type").unwrap_or("text/plain");
    let kind = media_type(ctype);
    let disposition = h.get("content-disposition").unwrap_or("");
    let filename = param(disposition, "filename").or_else(|| param(ctype, "name"));
    let attached = media_type(disposition) == "attachment" || (filename.is_some() && !kind.starts_with("multipart/"));
    if let Some(boundary) = param(ctype, "boundary").filter(|_| kind.starts_with("multipart/") && depth < 12) {
        let kids: Vec<Walk> = split_multipart(body, &boundary).into_iter().map(|p| walk(p, depth + 1)).collect();
        let mut out = Walk { text: String::new(), from_html: false, attachments: Vec::new() };
        if kind == "multipart/alternative" {
            let best = kids.iter().position(|k| !k.from_html && !k.text.trim().is_empty()).or_else(|| kids.iter().position(|k| !k.text.trim().is_empty()));
            for (i, k) in kids.into_iter().enumerate() {
                if Some(i) == best {
                    out.text = k.text;
                    out.from_html = k.from_html;
                }
                out.attachments.extend(k.attachments);
            }
        } else {
            for k in kids {
                if !k.text.trim().is_empty() {
                    if !out.text.is_empty() {
                        out.text.push_str("\n\n");
                    }
                    out.text.push_str(k.text.trim_end());
                    out.from_html |= k.from_html;
                }
                out.attachments.extend(k.attachments);
            }
        }
        return out;
    }
    let data = decode_body(body, h.get("content-transfer-encoding").unwrap_or(""));
    if kind == "message/rfc822" && !attached {
        let inner = walk(&data, depth + 1);
        let mut text = String::from("--- messaggio inoltrato ---\n");
        let (ih, _) = parse_headers(&data);
        for k in ["From", "Date", "Subject"] {
            let v = ih.text(k);
            if !v.is_empty() {
                text.push_str(&format!("{k}: {v}\n"));
            }
        }
        text.push('\n');
        text.push_str(&inner.text);
        return Walk { text, from_html: inner.from_html, attachments: inner.attachments };
    }
    if (kind.starts_with("text/") || kind.is_empty()) && !attached {
        let charset = param(ctype, "charset").unwrap_or_default();
        let s = if charset.is_empty() { lossy(&data) } else { decode_charset(&data, &charset) };
        return if kind == "text/html" {
            Walk { text: html::to_text(&s), from_html: true, attachments: Vec::new() }
        } else {
            let s = if param(ctype, "format").is_some_and(|f| f.eq_ignore_ascii_case("flowed")) { unflow(&s, param(ctype, "delsp").is_some_and(|d| d.eq_ignore_ascii_case("yes"))) } else { s };
            Walk { text: s.replace("\r\n", "\n").replace('\r', "\n"), from_html: false, attachments: Vec::new() }
        };
    }
    let name = filename.unwrap_or_else(|| match kind.as_str() {
        "message/rfc822" => "messaggio.eml".to_string(),
        k => format!("allegato.{}", k.split('/').nth(1).unwrap_or("bin")),
    });
    Walk { text: String::new(), from_html: false, attachments: vec![Attachment { name: name.replace('/', "_"), content_type: kind, data }] }
}

/// format=flowed: a line ending in a space continues on the next.
fn unflow(s: &str, delsp: bool) -> String {
    let mut out = String::new();
    for line in s.replace("\r\n", "\n").split('\n') {
        let soft = line.ends_with(' ') && !line.starts_with("> ") && line != "-- ";
        if soft && delsp {
            out.push_str(&line[..line.len() - 1]);
        } else {
            out.push_str(line);
        }
        if !soft {
            out.push('\n');
        }
    }
    out.trim_end_matches('\n').to_string()
}

pub fn parse(raw: &[u8]) -> Message {
    let (headers, _) = parse_headers(raw);
    let w = walk(raw, 0);
    Message { headers, text: w.text, from_html: w.from_html, attachments: w.attachments }
}

/// Whether the top-level type suggests an attachment, from a header fetch.
pub fn looks_attached(content_type: &str) -> bool {
    let k = media_type(content_type);
    k == "multipart/mixed" || k == "multipart/signed" || k.starts_with("application/") || k.starts_with("image/") || k.starts_with("audio/") || k.starts_with("video/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_words_in_headers() {
        assert_eq!(decode_words("=?UTF-8?B?Q2Fmw6g=?= =?utf-8?Q?al_latte?= fine"), "Caf\u{e8}al latte fine");
        assert_eq!(decode_words("=?iso-8859-1?Q?Perch=E9?= no"), "Perch\u{e9} no");
        assert_eq!(decode_words("plain =? not"), "plain =? not");
    }

    #[test]
    fn addresses_with_names_quotes_and_comments() {
        let a = parse_addrs(r#""Rossi, Anna" <anna@example.com>, bruno@example.com, Carla (the boss) <c@x.it>, undisclosed-recipients:;"#);
        assert_eq!(a.iter().map(|a| (a.name.as_str(), a.email.as_str())).collect::<Vec<_>>(), vec![("Rossi, Anna", "anna@example.com"), ("", "bruno@example.com"), ("Carla (the boss)", "c@x.it")]);
        assert_eq!(a[0].full(), "\"Rossi, Anna\" <anna@example.com>");
    }

    #[test]
    fn parameters_with_continuations() {
        assert_eq!(param(r#"attachment; filename="a b.pdf""#, "filename").as_deref(), Some("a b.pdf"));
        assert_eq!(param("attachment; filename*=UTF-8''caff%C3%A8.txt", "filename").as_deref(), Some("caff\u{e8}.txt"));
        assert_eq!(param("attachment; filename*0=\"lon\"; filename*1=\"g.txt\"", "filename").as_deref(), Some("long.txt"));
        assert_eq!(media_type("Text/HTML; charset=utf-8"), "text/html");
    }

    const MULTI: &str = "From: =?UTF-8?Q?Anna_Perch=C3=A9?= <anna@example.com>\r\nSubject: Foto\r\n  del giorno\r\nContent-Type: multipart/mixed; boundary=\"B1\"\r\n\r\npreamble\r\n--B1\r\nContent-Type: multipart/alternative; boundary=B2\r\n\r\n--B2\r\nContent-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nCaff=E8 caldo\r\n--B2\r\nContent-Type: text/html\r\n\r\n<p>html <b>only</b></p>\r\n--B2--\r\n--B1\r\nContent-Type: image/png; name=\"foto.png\"\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"foto.png\"\r\n\r\niVBORw0K\r\n--B1--\r\n";

    #[test]
    fn a_multipart_message_gives_text_and_attachments() {
        let m = parse(MULTI.as_bytes());
        assert_eq!(m.headers.text("subject"), "Foto del giorno");
        assert_eq!(m.headers.text("from"), "Anna Perch\u{e9} <anna@example.com>");
        assert_eq!(m.text, "Caff\u{e8} caldo");
        assert!(!m.from_html);
        assert_eq!(m.attachments.len(), 1);
        assert_eq!((m.attachments[0].name.as_str(), m.attachments[0].content_type.as_str(), m.attachments[0].data.len()), ("foto.png", "image/png", 6));
    }

    #[test]
    fn html_only_mail_is_converted() {
        let raw = "Content-Type: text/html; charset=utf-8\r\n\r\n<html><body><p>Ciao <a href=\"https://x.it\">qui</a></p><script>evil()</script></body></html>";
        let m = parse(raw.as_bytes());
        assert!(m.from_html);
        assert!(m.text.contains("Ciao") && m.text.contains("https://x.it") && !m.text.contains("evil"), "{}", m.text);
    }

    #[test]
    fn a_message_with_no_content_type_is_plain_text() {
        let m = parse(b"Subject: x\n\nline one\nline two\n");
        assert_eq!(m.text, "line one\nline two\n");
    }
}

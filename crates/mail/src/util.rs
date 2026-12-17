//! Small things the protocols need: base64, quoted-printable, percent
//! encoding, dates, random bytes.

use std::io::Read;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Base64 with either alphabet, ignoring whitespace and what is not in it.
pub fn b64_decode(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// Base64 URL alphabet, no padding (PKCE).
pub fn b64url(b: &[u8]) -> String {
    b64_encode(b).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

/// Quoted-printable; in a header (`header`) an underscore is a space.
pub fn qp_decode(s: &[u8], header: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    while i < s.len() {
        match s[i] {
            b'=' if i + 2 < s.len() && hex(s[i + 1]).is_some() && hex(s[i + 2]).is_some() => {
                out.push(hex(s[i + 1]).unwrap() << 4 | hex(s[i + 2]).unwrap());
                i += 2;
            }
            b'=' if s[i + 1..].starts_with(b"\r\n") => i += 2,
            b'=' if s[i + 1..].starts_with(b"\n") => i += 1,
            b'=' if i + 1 == s.len() => {}
            b'_' if header => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// Quoted-printable for a body: lines of at most 76 characters, CRLF.
pub fn qp_encode(text: &str) -> String {
    let mut out = String::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        let mut width = 0;
        let bytes = line.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let last_space = (b == b' ' || b == b'\t') && i + 1 == bytes.len();
            let piece = if (b == b'=' || b >= 127 || (b < 32 && b != b'\t')) || last_space { format!("={b:02X}") } else { (b as char).to_string() };
            if width + piece.len() > 75 {
                out.push_str("=\r\n");
                width = 0;
            }
            width += piece.len();
            out.push_str(&piece);
        }
        out.push_str("\r\n");
    }
    out
}

pub fn pct_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).is_some() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap());
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn random(n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("no randomness: {e}"))?;
    Ok(b)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Days since 1970-01-01 of a civil date.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// An RFC 5322 date (`Tue, 15 Nov 2026 12:00:00 +0100`, the weekday and the
/// seconds optional, comments ignored) or an IMAP INTERNALDATE
/// (`17-Dec-2026 10:00:00 +0100`) as Unix seconds; 0 if it cannot be read.
pub fn parse_date(s: &str) -> i64 {
    let s = match s.find('(') {
        Some(i) => &s[..i],
        None => s,
    };
    let s = s.replace('-', " ");
    let mut t: Vec<&str> = s.split_whitespace().collect();
    if t.first().is_some_and(|w| w.ends_with(',') || w.chars().all(|c| c.is_ascii_alphabetic()) && t.len() > 4) {
        t.remove(0);
    }
    if t.len() < 4 {
        return 0;
    }
    let Ok(d) = t[0].parse::<i64>() else { return 0 };
    let Some(m) = MONTHS.iter().position(|m| t[1].to_ascii_lowercase().starts_with(m)) else { return 0 };
    let Ok(mut y) = t[2].parse::<i64>() else { return 0 };
    if y < 50 {
        y += 2000;
    } else if y < 100 {
        y += 1900;
    }
    let hms: Vec<i64> = t[3].split(':').filter_map(|x| x.parse().ok()).collect();
    let (h, mi, sec) = (*hms.first().unwrap_or(&0), *hms.get(1).unwrap_or(&0), *hms.get(2).unwrap_or(&0));
    let zone = t.get(4).copied().unwrap_or("+0000");
    let off = match zone {
        "GMT" | "UT" | "UTC" | "Z" => 0,
        "EST" => -5 * 60,
        "EDT" => -4 * 60,
        "CST" => -6 * 60,
        "CDT" => -5 * 60,
        "MST" => -7 * 60,
        "MDT" => -6 * 60,
        "PST" => -8 * 60,
        "PDT" => -7 * 60,
        z if z.len() == 5 && (z.starts_with('+') || z.starts_with('-')) => {
            let n: i64 = z[1..].parse().unwrap_or(0);
            let v = n / 100 * 60 + n % 100;
            if z.starts_with('-') {
                -v
            } else {
                v
            }
        }
        _ => 0,
    };
    days(y, m as i64 + 1, d) * 86400 + h * 3600 + mi * 60 + sec - off * 60
}

/// `Thu, 17 Dec 2026 10:00:00 +0100`, in local time.
pub fn format_date(t: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    unsafe { libc::localtime_r(&tt, &mut tm) };
    let off = tm.tm_gmtoff / 60;
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const NAMES: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {} {} {} {:02}:{:02}:{:02} {}{:02}{:02}",
        DAYS[tm.tm_wday as usize % 7],
        tm.tm_mday,
        NAMES[tm.tm_mon as usize % 12],
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        if off < 0 { '-' } else { '+' },
        off.abs() / 60,
        off.abs() % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrips_and_reads_both_alphabets() {
        for s in ["", "a", "ab", "abc", "abcd", "\u{e8}\u{ff}\u{1}\u{0}x"] {
            assert_eq!(b64_decode(b64_encode(s.as_bytes()).as_bytes()), s.as_bytes());
        }
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_decode(b"TWF\r\nu"), b"Man");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn quoted_printable_decodes_and_encodes() {
        assert_eq!(qp_decode(b"caff=C3=A8 =\r\nlatte", false), "caff\u{e8} latte".as_bytes());
        assert_eq!(qp_decode(b"a_b=20c", true), b"a b c");
        let e = qp_encode("caff\u{e8} = ok\n");
        assert_eq!(e, "caff=C3=A8 =3D ok\r\n\r\n");
        assert_eq!(qp_decode(e.as_bytes(), false), "caff\u{e8} = ok\r\n\r\n".as_bytes());
        assert!(qp_encode(&"x".repeat(200)).lines().all(|l| l.len() <= 76));
    }

    #[test]
    fn dates_in_both_formats() {
        assert_eq!(parse_date("Thu, 17 Dec 2026 10:00:00 +0100"), 1_797_498_000);
        assert_eq!(parse_date("17-Dec-2026 10:00:00 +0100"), 1_797_498_000);
        assert_eq!(parse_date("17 Dec 26 09:00 GMT (comment)"), 1_797_498_000);
        assert_eq!(parse_date("rubbish"), 0);
        assert_eq!(parse_date("1 Jan 1970 00:00:00 +0000"), 0);
        assert!(format_date(1_797_498_000).contains("Dec 2026"));
        assert_eq!(parse_date(&format_date(1_797_498_000)), 1_797_498_000);
    }
}

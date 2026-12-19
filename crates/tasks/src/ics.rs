//! A task as an iCalendar VTODO (RFC 5545), one per file: what a CalDAV
//! server stores, and what `cat` shows. What the app does not know stays in
//! `Task::extra` and is written back as it was.
//!
//! Due dates are floating local time (`DUE:20261220T180000`) or a day
//! (`DUE;VALUE=DATE:20261220`); a due time in UTC (`Z`) is read as local time.
//! The app's own properties (`X-DAVIDE-*`) hold the manual order, the sync
//! links and the trash; `export` leaves them out.

use crate::date::{self, Date, Due};
use crate::model::{Link, Priority, Repeat, Task};

const PRODID: &str = "-//davide-wm//tasks//EN";

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            ';' => o.push_str("\\;"),
            ',' => o.push_str("\\,"),
            '\n' => o.push_str("\\n"),
            '\r' => {}
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'N') => o.push('\n'),
            Some(c) => o.push(c),
            None => o.push('\\'),
        }
    }
    o
}

/// Splits a text value at its unescaped commas.
fn split_list(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut esc) = (Vec::new(), String::new(), false);
    for c in s.chars() {
        match (esc, c) {
            (false, '\\') => {
                esc = true;
                cur.push(c);
            }
            (false, ',') => out.push(unescape(&std::mem::take(&mut cur))),
            _ => {
                esc = false;
                cur.push(c);
            }
        }
    }
    out.push(unescape(&cur));
    out
}

fn fold(line: &str, out: &mut String) {
    let mut n = 0;
    for c in line.chars() {
        let l = c.len_utf8();
        if n + l > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(c);
        n += l;
    }
    out.push_str("\r\n");
}

fn utc_stamp(t: i64) -> String {
    let (d, s) = date::utc(t);
    let (y, m, day) = d.parts();
    format!("{y:04}{m:02}{day:02}T{:02}{:02}{:02}Z", s / 3600, s % 3600 / 60, s % 60)
}

fn due_value(d: Due) -> String {
    let (y, m, day) = d.date.parts();
    match d.time {
        Some(t) => format!(";VALUE=DATE-TIME:{y:04}{m:02}{day:02}T{:02}{:02}00", t / 60, t % 60),
        None => format!(";VALUE=DATE:{y:04}{m:02}{day:02}"),
    }
}

fn write_with(t: &Task, own: bool) -> String {
    let mut o = String::new();
    let mut p = |l: String| fold(&l, &mut o);
    p("BEGIN:VCALENDAR".into());
    p("VERSION:2.0".into());
    p(format!("PRODID:{PRODID}"));
    p("BEGIN:VTODO".into());
    p(format!("UID:{}", escape(&t.uid)));
    p(format!("DTSTAMP:{}", utc_stamp(t.modified)));
    p(format!("CREATED:{}", utc_stamp(t.created)));
    p(format!("LAST-MODIFIED:{}", utc_stamp(t.modified)));
    p(format!("SUMMARY:{}", escape(&t.title)));
    if !t.notes.is_empty() {
        p(format!("DESCRIPTION:{}", escape(&t.notes)));
    }
    if let Some(d) = t.due {
        p(format!("DUE{}", due_value(d)));
        if t.repeat.is_some() {
            p(format!("DTSTART{}", due_value(d)));
        }
    }
    match t.done {
        Some(at) => {
            p("STATUS:COMPLETED".into());
            p(format!("COMPLETED:{}", utc_stamp(at)));
            p("PERCENT-COMPLETE:100".into());
        }
        None => p("STATUS:NEEDS-ACTION".into()),
    }
    if t.priority != Priority::None {
        p(format!("PRIORITY:{}", t.priority.ics()));
    }
    if !t.tags.is_empty() {
        p(format!("CATEGORIES:{}", t.tags.iter().map(|c| escape(c)).collect::<Vec<_>>().join(",")));
    }
    if let Some(r) = &t.repeat {
        p(format!("RRULE:{}", r.rrule()));
    }
    if let Some(parent) = &t.parent {
        p(format!("RELATED-TO;RELTYPE=PARENT:{}", escape(parent)));
    }
    if let Some(m) = t.remind {
        p("BEGIN:VALARM".into());
        p("ACTION:DISPLAY".into());
        p(format!("DESCRIPTION:{}", escape(&t.title)));
        p(format!("TRIGGER;RELATED=END:-PT{m}M"));
        p("END:VALARM".into());
    }
    if own {
        p(format!("X-DAVIDE-ORDER:{}", t.order));
        for l in &t.links {
            p(format!("X-DAVIDE-SYNC:{}|{}|{}", escape(&l.source), escape(&l.id), escape(&l.etag)));
        }
        if let Some(at) = t.deleted {
            p(format!("X-DAVIDE-DELETED:{}", utc_stamp(at)));
            p(format!("X-DAVIDE-LIST:{}", escape(&t.list)));
        }
    }
    for l in &t.extra {
        let name = l.split([':', ';']).next().unwrap_or("").to_ascii_uppercase();
        let clash = (name == "RRULE" && t.repeat.is_some()) || (name == "DTSTART" && t.repeat.is_some() && t.due.is_some());
        if !clash {
            p(l.clone());
        }
    }
    p("END:VTODO".into());
    p("END:VCALENDAR".into());
    o
}

/// The file the store keeps.
pub fn write(t: &Task) -> String {
    write_with(t, true)
}

/// What a CalDAV server gets: the same, without the app's own properties.
pub fn export(t: &Task) -> String {
    write_with(t, false)
}

struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
    raw: String,
}

fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for l in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        match (l.strip_prefix(' ').or_else(|| l.strip_prefix('\t')), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ if l.is_empty() => {}
            _ => lines.push(l.to_string()),
        }
    }
    lines
}

fn prop(raw: &str) -> Option<Prop> {
    let mut chars = raw.char_indices();
    let end = chars.find(|(_, c)| *c == ':' || *c == ';')?.0;
    let name = raw[..end].to_ascii_uppercase();
    let mut rest = &raw[end..];
    let mut params = Vec::new();
    while let Some(r) = rest.strip_prefix(';') {
        let eq = r.find('=')?;
        let key = r[..eq].to_ascii_uppercase();
        let v = &r[eq + 1..];
        let (value, after) = if let Some(q) = v.strip_prefix('"') {
            let close = q.find('"')?;
            (q[..close].to_string(), &q[close + 1..])
        } else {
            let stop = v.find([';', ':'])?;
            (v[..stop].to_string(), &v[stop..])
        };
        params.push((key, value));
        rest = after;
    }
    let value = rest.strip_prefix(':')?.to_string();
    Some(Prop { name, params, value, raw: raw.to_string() })
}

impl Prop {
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
}

/// A time of the file as a Unix time.
fn stamp(v: &str) -> Option<i64> {
    let (d, t) = date_time(v)?;
    let utc = v.ends_with('Z');
    let (h, m, s) = t.unwrap_or((0, 0, 0));
    if utc {
        Some(d.0 as i64 * 86400 + (h * 3600 + m * 60 + s) as i64)
    } else {
        Some(date::unix_of(d, (h * 60 + m) as u16) + s as i64)
    }
}

type Hms = (u32, u32, u32);

/// `YYYYMMDD` or `YYYYMMDDTHHMMSS[Z]`.
fn date_time(v: &str) -> Option<(Date, Option<Hms>)> {
    let v = v.trim();
    let num = |a: usize, b: usize| v.get(a..b)?.parse::<u32>().ok();
    let d = Date::ymd(num(0, 4)? as i32, num(4, 6)?, num(6, 8)?)?;
    if v.len() >= 15 && v.as_bytes()[8] == b'T' {
        Some((d, Some((num(9, 11)?, num(11, 13)?, num(13, 15)?))))
    } else {
        Some((d, None))
    }
}

fn due_of(p: &Prop) -> Option<Due> {
    let (d, t) = date_time(&p.value)?;
    match t {
        None => Some(Due { date: d, time: None }),
        Some(_) if p.value.trim().ends_with('Z') => {
            let (date, min) = date::local(stamp(&p.value)?);
            Some(Due { date, time: Some(min) })
        }
        Some((h, m, _)) => Some(Due { date: d, time: Some((h * 60 + m) as u16) }),
    }
}

/// `-PT15M`, `-P1D`, `PT1H30M`: seconds, negative before.
fn duration(v: &str) -> Option<i64> {
    let (sign, v) = match v.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, v.strip_prefix('+').unwrap_or(v)),
    };
    let mut rest = v.strip_prefix('P')?;
    let (mut total, mut time) = (0i64, false);
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('T') {
            (rest, time) = (r, true);
            continue;
        }
        let at = rest.find(|c: char| !c.is_ascii_digit())?;
        let n: i64 = rest[..at].parse().ok()?;
        total += n * match (rest.as_bytes()[at], time) {
            (b'W', false) => 604800,
            (b'D', false) => 86400,
            (b'H', true) => 3600,
            (b'M', true) => 60,
            (b'S', true) => 1,
            _ => return None,
        };
        rest = &rest[at + 1..];
    }
    Some(sign * total)
}

/// The minutes before the due time of a VALARM, if it is one the app
/// represents: a trigger before the due time.
fn alarm_minutes(block: &[Prop]) -> Option<u32> {
    let t = block.iter().find(|p| p.name == "TRIGGER")?;
    if t.param("VALUE").is_some_and(|v| v != "DURATION") || t.param("RELATED").is_some_and(|r| !r.eq_ignore_ascii_case("END")) {
        return None;
    }
    let s = duration(&t.value)?;
    (s <= 0).then_some((-s / 60) as u32)
}

/// The first VTODO of a file.
pub fn parse(text: &str) -> Result<Task, String> {
    let lines = unfold(text);
    let start = lines.iter().position(|l| l.eq_ignore_ascii_case("BEGIN:VTODO")).ok_or("no VTODO")?;
    let end = lines[start..].iter().position(|l| l.eq_ignore_ascii_case("END:VTODO")).ok_or("VTODO not closed")? + start;
    let mut t = Task::default();
    let (mut dtstart, mut rrule, mut status, mut completed, mut alarmed) = (None, None, String::new(), None, false);
    let mut i = start + 1;
    while i < end {
        let raw = &lines[i];
        i += 1;
        if let Some(kind) = raw.strip_prefix("BEGIN:").or_else(|| raw.strip_prefix("begin:")) {
            let close = lines[i..end].iter().position(|l| l.eq_ignore_ascii_case(&format!("END:{kind}"))).map_or(end, |n| i + n);
            let block: Vec<Prop> = lines[i..close].iter().filter_map(|l| prop(l)).collect();
            match alarm_minutes(&block).filter(|_| kind.eq_ignore_ascii_case("VALARM") && !alarmed) {
                Some(m) => (t.remind, alarmed) = (Some(m), true),
                None => t.extra.extend(lines[i - 1..(close + 1).min(end)].iter().cloned()),
            }
            i = close + 1;
            continue;
        }
        let Some(p) = prop(raw) else { continue };
        match p.name.as_str() {
            "UID" => t.uid = unescape(&p.value),
            "SUMMARY" => t.title = unescape(&p.value),
            "DESCRIPTION" => t.notes = unescape(&p.value),
            "CREATED" => t.created = stamp(&p.value).unwrap_or(0),
            "LAST-MODIFIED" => t.modified = stamp(&p.value).unwrap_or(0),
            "DTSTAMP" => {
                if t.modified == 0 {
                    t.modified = stamp(&p.value).unwrap_or(0);
                }
            }
            "DUE" => t.due = due_of(&p),
            "DTSTART" => dtstart = Some(p),
            "STATUS" => status = p.value.to_ascii_uppercase(),
            "COMPLETED" => completed = stamp(&p.value),
            "PERCENT-COMPLETE" => {}
            "PRIORITY" => t.priority = Priority::from_ics(p.value.trim().parse().unwrap_or(0)),
            "CATEGORIES" => t.tags.extend(split_list(&p.value).into_iter().filter(|c| !c.is_empty())),
            "RRULE" => rrule = Some(p),
            "RELATED-TO" if p.param("RELTYPE").is_none_or(|r| r.eq_ignore_ascii_case("PARENT")) => t.parent = Some(unescape(&p.value)),
            "X-DAVIDE-ORDER" => t.order = p.value.trim().parse().unwrap_or(0),
            "X-DAVIDE-SYNC" => {
                let f: Vec<String> = p.value.splitn(3, '|').map(unescape).collect();
                if let [source, id, etag] = &f[..] {
                    t.links.push(Link { source: source.clone(), id: id.clone(), etag: etag.clone() });
                }
            }
            "X-DAVIDE-DELETED" => t.deleted = stamp(&p.value),
            "X-DAVIDE-LIST" => t.list = unescape(&p.value),
            _ => t.extra.push(p.raw.clone()),
        }
    }
    if t.uid.is_empty() {
        return Err("no UID".into());
    }
    if status == "COMPLETED" || status == "CANCELLED" || completed.is_some() {
        t.done = Some(completed.unwrap_or(t.modified));
    }
    if let Some(r) = rrule {
        match Repeat::from_rrule(&r.value, t.due.map(|d| d.date)) {
            Some(rule) => t.repeat = Some(rule),
            None => t.extra.push(r.raw),
        }
    }
    if let Some(p) = dtstart {
        if t.repeat.is_none() || t.due.is_none() {
            t.extra.push(p.raw);
        }
    }
    if t.created == 0 {
        t.created = t.modified;
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Freq, Repeat};

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date::ymd(y, m, day).unwrap()
    }

    /// What a Nextcloud or Apple client might have stored.
    const FOREIGN: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//iOS 17//EN\r\nBEGIN:VTODO\r\nUID:6F1B2C3D-0001\r\nDTSTAMP:20261201T080000Z\r\nCREATED:20261130T090000Z\r\nLAST-MODIFIED:20261201T080000Z\r\nSUMMARY:Comprare il pane\\, il latte\r\nDESCRIPTION:Dal fornaio\\nin via Roma;\r\n  non il supermercato\r\nDUE;TZID=Europe/Rome:20261220T180000\r\nPRIORITY:1\r\nCATEGORIES:casa,spesa\r\nCATEGORIES:urgente\r\nRELATED-TO;RELTYPE=PARENT:PARENT-0\r\nRELATED-TO;RELTYPE=SIBLING:SIB-1\r\nURL:https://example.com/a\r\nX-APPLE-SORT-ORDER:12345\r\nSTATUS:IN-PROCESS\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER;RELATED=END:-PT1H\r\nEND:VALARM\r\nBEGIN:VALARM\r\nACTION:AUDIO\r\nTRIGGER;VALUE=DATE-TIME:20261220T170000Z\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    #[test]
    fn a_foreign_vtodo_is_read() {
        let t = parse(FOREIGN).unwrap();
        assert_eq!(t.uid, "6F1B2C3D-0001");
        assert_eq!(t.title, "Comprare il pane, il latte");
        assert_eq!(t.notes, "Dal fornaio\nin via Roma; non il supermercato");
        assert_eq!(t.due, Some(Due { date: d(2026, 12, 20), time: Some(18 * 60) }));
        assert_eq!((t.priority, t.remind, t.done), (Priority::High, Some(60), None));
        assert_eq!(t.tags, vec!["casa", "spesa", "urgente"]);
        assert_eq!(t.parent.as_deref(), Some("PARENT-0"));
        assert_eq!(stamp("20261130T090000Z"), Some(t.created));
        assert!(t.extra.iter().any(|l| l.starts_with("URL:")) && t.extra.iter().any(|l| l.starts_with("X-APPLE-SORT-ORDER")));
        assert!(t.extra.iter().any(|l| l.starts_with("RELATED-TO;RELTYPE=SIBLING")));
        assert_eq!(t.extra.iter().filter(|l| l.starts_with("BEGIN:VALARM")).count(), 1, "the alarm the app cannot say is kept");
    }

    #[test]
    fn what_is_written_reads_back_and_keeps_the_unknown() {
        let t = parse(FOREIGN).unwrap();
        let again = parse(&write(&t)).unwrap();
        assert_eq!(again, t);
        let out = write(&t);
        assert!(out.contains("URL:https://example.com/a\r\n") && out.contains("TRIGGER;VALUE=DATE-TIME:20261220T170000Z"));
        assert!(out.lines().all(|l| l.len() <= 75), "folded");
        assert_eq!(parse(&export(&t)).unwrap().links, vec![], "export has no app properties");
        assert!(!export(&t).contains("X-DAVIDE"));
    }

    #[test]
    fn the_apps_own_task_round_trips() {
        let t = Task {
            uid: "abc@davide".into(),
            list: "casa".into(),
            title: "Città; \\ è così".into(),
            notes: "una riga\nun'altra, con virgola".into(),
            done: Some(1_790_000_000),
            due: Some(Due { date: d(2027, 1, 3), time: None }),
            priority: Priority::Low,
            tags: vec!["a,b".into(), "c".into()],
            parent: Some("p1".into()),
            repeat: Some(Repeat { days: 0b0000101, ..Repeat::every(Freq::Week, 2) }),
            remind: Some(15),
            order: 4000,
            created: 1_789_000_000,
            modified: 1_790_000_100,
            deleted: Some(1_790_000_200),
            links: vec![Link { source: "google".into(), id: "Xy_1".into(), etag: "\"e;1\"".into() }],
            extra: vec![],
        };
        let text = write(&t);
        assert!(text.contains("DUE;VALUE=DATE:20270103") && text.contains("DTSTART;VALUE=DATE:20270103") && text.contains("RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE"));
        assert!(text.contains("STATUS:COMPLETED") && text.contains("TRIGGER;RELATED=END:-PT15M"));
        assert_eq!(parse(&text).unwrap(), t);
    }

    #[test]
    fn utc_dues_are_local_and_bad_files_are_refused() {
        let t = parse("BEGIN:VTODO\nUID:u\nDUE:20261220T100000Z\nEND:VTODO\n").unwrap();
        let due = t.due.unwrap();
        assert_eq!(date::unix_of(due.date, due.time.unwrap()), stamp("20261220T100000Z").unwrap());
        assert!(parse("BEGIN:VTODO\nSUMMARY:x\nEND:VTODO").unwrap_err().contains("UID"));
        assert!(parse("nonsense").is_err());
        assert!(parse("BEGIN:VTODO\nUID:u\n").is_err());
    }

    #[test]
    fn durations() {
        assert_eq!(duration("-PT15M"), Some(-900));
        assert_eq!(duration("-P1DT2H"), Some(-93600));
        assert_eq!(duration("P1W"), Some(604800));
        assert_eq!(duration("PT"), Some(0));
        assert_eq!(duration("15M"), None);
    }

    #[test]
    fn an_unreadable_rule_stays_as_it_was() {
        let t = parse("BEGIN:VTODO\nUID:u\nDUE;VALUE=DATE:20261220\nRRULE:FREQ=DAILY;COUNT=3\nDTSTART;VALUE=DATE:20261218\nEND:VTODO\n").unwrap();
        assert_eq!(t.repeat, None);
        let out = write(&t);
        assert!(out.contains("RRULE:FREQ=DAILY;COUNT=3") && out.contains("DTSTART;VALUE=DATE:20261218"));
    }
}

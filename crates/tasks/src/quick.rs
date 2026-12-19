//! What the person types: the quick-add line (`chiama Anna domani alle 18
//! #casa !!`) and the details' fields (`ogni 2 settimane`, `10 min prima`),
//! in Italian and in English. Dates are relative to the `today` and `now`
//! given, so that tests do not depend on the clock.

use crate::date::{self, Date, Due};
use crate::model::{Freq, Priority, Repeat, WEEKDAYS_MASK};

/// A field's text that says nothing the app understands.
#[derive(Debug, PartialEq)]
pub struct Bad;

/// What a quick-add line says.
#[derive(Debug, PartialEq, Default)]
pub struct Quick {
    pub title: String,
    pub due: Option<Due>,
    pub repeat: Option<Repeat>,
    pub priority: Option<Priority>,
    pub tags: Vec<String>,
    /// The `@list` it names.
    pub list: Option<String>,
}

/// A word as typed and as matched: lowercase, without accents or the
/// punctuation after it.
struct Toks(Vec<(String, String)>);

fn norm(w: &str) -> String {
    w.trim_end_matches([',', ';', '.']).to_lowercase().chars().map(|c| match c {
        'à' => 'a',
        'è' | 'é' => 'e',
        'ì' | 'í' => 'i',
        'ò' | 'ó' => 'o',
        'ù' | 'ú' => 'u',
        c => c,
    }).collect()
}

impl Toks {
    fn new(text: &str) -> Toks {
        Toks(text.split_whitespace().map(|w| (w.to_string(), norm(w))).collect())
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn w(&self, i: usize) -> &str {
        self.0.get(i).map_or("", |t| t.1.as_str())
    }

    fn cut(&mut self, i: usize, n: usize) {
        self.0.drain(i..i + n);
    }

    fn title(&self) -> String {
        self.0.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(" ")
    }
}

fn number(w: &str) -> Option<u32> {
    if let Ok(n) = w.parse() {
        return Some(n);
    }
    const WORDS: [(&str, u32); 17] = [("un", 1), ("uno", 1), ("una", 1), ("one", 1), ("a", 1), ("an", 1), ("due", 2), ("two", 2), ("tre", 3), ("three", 3), ("quattro", 4), ("four", 4), ("cinque", 5), ("five", 5), ("sei", 6), ("sette", 7), ("dieci", 10)];
    WORDS.iter().find(|(k, _)| *k == w).map(|(_, n)| *n)
}

fn weekday(w: &str, abbr: bool) -> Option<u32> {
    const DAYS: [(&str, &str); 7] = [("lunedi", "monday"), ("martedi", "tuesday"), ("mercoledi", "wednesday"), ("giovedi", "thursday"), ("venerdi", "friday"), ("sabato", "saturday"), ("domenica", "sunday")];
    DAYS.iter().position(|(it, en)| w == *it || w == *en || (abbr && w.len() == 3 && (it.starts_with(w) || en.starts_with(w)))).map(|d| d as u32)
}

fn month(w: &str) -> Option<u32> {
    const IT: [&str; 12] = ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];
    const EN: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    (0..12).find(|&i| w == IT[i] || w == EN[i] || w == &IT[i][..3] || w == &EN[i][..3] || (w == "sett" || w == "sept") && i == 8).map(|i| i as u32 + 1)
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

fn unit(w: &str) -> Option<Unit> {
    Some(match w {
        "min" | "mins" | "minuto" | "minuti" | "minute" | "minutes" => Unit::Minute,
        "ora" | "ore" | "hour" | "hours" | "h" => Unit::Hour,
        "giorno" | "giorni" | "day" | "days" | "gg" => Unit::Day,
        "settimana" | "settimane" | "week" | "weeks" => Unit::Week,
        "mese" | "mesi" | "month" | "months" => Unit::Month,
        "anno" | "anni" | "year" | "years" => Unit::Year,
        _ => return None,
    })
}

/// A day of the month and a month, this year or the next, or the year given.
fn pick(today: Date, m: u32, d: u32, year: Option<i32>) -> Option<Date> {
    match year {
        Some(y) => Date::ymd(y, m, d),
        None => {
            let ty = today.parts().0;
            let c = Date::ymd(ty, m, d)?;
            if c >= today {
                Some(c)
            } else {
                Date::ymd(ty + 1, m, d)
            }
        }
    }
}

fn year_at(t: &Toks, i: usize) -> Option<i32> {
    t.w(i).parse().ok().filter(|y| (2000..2200).contains(y) && t.w(i).len() == 4)
}

fn day_at(w: &str) -> Option<u32> {
    w.trim_end_matches(['°', 'o']).trim_end_matches("st").trim_end_matches("nd").trim_end_matches("rd").trim_end_matches("th").parse().ok().filter(|d| (1..=31).contains(d))
}

/// A date phrase at `i`: how many words it takes, the day, a time it implies.
fn date_at(t: &Toks, i: usize, today: Date, now_min: u16, abbr: bool) -> Option<(usize, Date, Option<u16>)> {
    let w = t.w(i);
    match w {
        "oggi" | "today" => return Some((1, today, None)),
        "domani" | "tomorrow" | "tmrw" => return Some((1, today.add_days(1), None)),
        "dopodomani" => return Some((1, today.add_days(2), None)),
        "stasera" | "tonight" => return Some((1, today, Some(20 * 60))),
        "prossima" | "next" if matches!(t.w(i + 1), "settimana" | "week") => return Some((2, today.add_days(7 - today.weekday() as i32), None)),
        "settimana" if t.w(i + 1) == "prossima" => return Some((2, today.add_days(7 - today.weekday() as i32), None)),
        _ => {}
    }
    let after_weekday = |wd: u32| today.add_days((wd as i32 - today.weekday() as i32 - 1).rem_euclid(7) + 1);
    if let Some(wd) = weekday(w, abbr) {
        let more = matches!(t.w(i + 1), "prossimo" | "prossima" | "next") as usize;
        return Some((1 + more, after_weekday(wd), None));
    }
    if matches!(w, "prossimo" | "prossima" | "next" | "questo" | "this") {
        if let Some(wd) = weekday(t.w(i + 1), abbr) {
            return Some((2, after_weekday(wd), None));
        }
    }
    if matches!(w, "tra" | "fra" | "in") {
        if t.w(i + 1) == "un'ora" {
            let total = now_min as i32 + 60;
            return Some((2, today.add_days(total / 1440), Some((total % 1440) as u16)));
        }
        if let (Some(n), Some(u)) = (number(t.w(i + 1)), unit(t.w(i + 2))) {
            let n = n as i32;
            let day = |d: Date| Some((3, d, None));
            return match u {
                Unit::Minute | Unit::Hour => {
                    let total = now_min as i32 + n * if u == Unit::Hour { 60 } else { 1 };
                    Some((3, today.add_days(total.div_euclid(1440)), Some(total.rem_euclid(1440) as u16)))
                }
                Unit::Day => day(today.add_days(n)),
                Unit::Week => day(today.add_days(7 * n)),
                Unit::Month => day(today.add_months(n, today.parts().2)),
                Unit::Year => day(today.add_months(12 * n, today.parts().2)),
            };
        }
    }
    let lead = (w == "il" || w == "on") as usize;
    let (dw, mw) = (t.w(i + lead), t.w(i + lead + 1));
    if let (Some(d), Some(m)) = (day_at(dw), month(mw)) {
        let year = year_at(t, i + lead + 2);
        return pick(today, m, d, year).map(|date| (lead + 2 + year.is_some() as usize, date, None));
    }
    if let (Some(m), Some(d)) = (month(dw), day_at(mw)) {
        let year = year_at(t, i + lead + 2);
        return pick(today, m, d, year).map(|date| (lead + 2 + year.is_some() as usize, date, None));
    }
    let parts: Vec<&str> = w.split(['/', '-']).collect();
    let n = |k: usize| parts.get(k).and_then(|p| p.parse::<u32>().ok());
    match (parts.len(), w.contains('/')) {
        (3, false) if parts[0].len() == 4 => Date::ymd(n(0)? as i32, n(1)?, n(2)?).map(|d| (1, d, None)),
        (2, true) => pick(today, n(1)?, n(0)?, None).map(|d| (1, d, None)),
        (3, true) => {
            let y = n(2)? as i32;
            Date::ymd(if y < 100 { 2000 + y } else { y }, n(1)?, n(0)?).map(|d| (1, d, None))
        }
        _ => None,
    }
}

/// `18:00`, `6:30pm`, `6pm`, and with `dot`, `18.30`.
fn clock(w: &str, dot: bool) -> Option<u16> {
    let (body, pm) = match (w.strip_suffix("pm"), w.strip_suffix("am")) {
        (Some(b), _) => (b, Some(true)),
        (_, Some(b)) => (b, Some(false)),
        _ => (w, None),
    };
    let (h, m) = match body.split_once(|c| c == ':' || (dot && c == '.')) {
        Some((h, m)) if m.len() == 2 => (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?),
        Some(_) => return None,
        None if pm.is_some() => (body.parse().ok()?, 0),
        None => return None,
    };
    let h = match pm {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => h,
    };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn time_at(t: &Toks, i: usize) -> Option<(usize, u16)> {
    let w = t.w(i);
    if matches!(w, "alle" | "ore" | "at" | "@") {
        let next = t.w(i + 1);
        let hour_only = (next.len() <= 2).then(|| next.parse::<u16>().ok()).flatten().filter(|h| *h < 24).map(|h| h * 60);
        let m = clock(next, true).or(hour_only)?;
        let suffix = matches!(t.w(i + 2), "pm" | "am") && !next.ends_with("pm") && !next.ends_with("am");
        let m = if suffix { clock(&format!("{next}{}", t.w(i + 2)), false).unwrap_or(m) } else { m };
        return Some((2 + suffix as usize, m));
    }
    match w {
        "mezzogiorno" | "noon" => Some((1, 12 * 60)),
        _ => clock(w, false).map(|m| (1, m)),
    }
}

fn repeat_at(t: &Toks, i: usize, abbr: bool) -> Option<(usize, Repeat)> {
    let w = t.w(i);
    let simple = |f| Some((1, Repeat::every(f, 1)));
    match w {
        "quotidiano" | "giornaliero" | "daily" => return simple(Freq::Day),
        "settimanale" | "weekly" => return simple(Freq::Week),
        "mensile" | "monthly" => return simple(Freq::Month),
        "annuale" | "yearly" | "annually" => return simple(Freq::Year),
        "tutti" if t.w(i + 1) == "i" && t.w(i + 2) == "giorni" => return Some((3, Repeat::every(Freq::Day, 1))),
        _ => {}
    }
    if w != "ogni" && w != "every" {
        return None;
    }
    let weekdays = Repeat { days: WEEKDAYS_MASK, ..Repeat::every(Freq::Week, 1) };
    let mut n = 1;
    let mut k = i + 1;
    if matches!(t.w(k), "altro" | "altra" | "other") {
        (n, k) = (2, k + 1);
    } else if let Some(c) = number(t.w(k)).filter(|_| unit(t.w(k + 1)).is_some()) {
        (n, k) = (c, k + 1);
    }
    if let Some(u) = unit(t.w(k)) {
        let f = match u {
            Unit::Day => Freq::Day,
            Unit::Week => Freq::Week,
            Unit::Month => Freq::Month,
            Unit::Year => Freq::Year,
            _ => return None,
        };
        if f == Freq::Day && matches!(t.w(k + 1), "lavorativo" | "lavorativi") {
            return Some((k + 2 - i, weekdays));
        }
        let mut r = Repeat::every(f, n);
        k += 1;
        if f == Freq::Week {
            (r.days, k) = weekdays_at(t, k, abbr);
        }
        return Some((k - i, r));
    }
    if matches!(t.w(k), "weekday" | "weekdays" | "feriale" | "feriali") {
        return Some((k + 1 - i, weekdays));
    }
    let (days, k) = weekdays_at(t, k, abbr);
    (days != 0).then_some((k - i, Repeat { days, ..Repeat::every(Freq::Week, n) }))
}

/// The weekdays from word `k` on, as a mask, and where they end.
fn weekdays_at(t: &Toks, mut k: usize, abbr: bool) -> (u8, usize) {
    let mut days = 0u8;
    while let Some(d) = weekday(t.w(k), abbr) {
        days |= 1 << d;
        k += 1;
        if matches!(t.w(k), "e" | "and") && weekday(t.w(k + 1), abbr).is_some() {
            k += 1;
        }
    }
    (days, k)
}

fn priority_word(w: &str) -> Option<Priority> {
    Some(match w {
        "!" => Priority::Low,
        "!!" => Priority::Medium,
        "!!!" | "!alta" | "!high" => Priority::High,
        "!media" | "!medium" => Priority::Medium,
        "!bassa" | "!low" => Priority::Low,
        _ => return None,
    })
}

/// Takes the first thing of a kind out of the words.
fn take<T>(t: &mut Toks, find: impl Fn(&Toks, usize) -> Option<(usize, T)>) -> Option<T> {
    for i in 0..t.len() {
        if let Some((n, v)) = find(t, i) {
            t.cut(i, n);
            return Some(v);
        }
    }
    None
}

/// A monthly rule keeps to a day of the month, the due day's.
fn settle(r: &mut Repeat, day: u32) {
    if r.freq == Freq::Month && r.month_day == 0 {
        r.month_day = day as u8;
    }
}

/// The due a date and a time make, and the rule's first day if it has one.
fn combine(date: Option<(Date, Option<u16>)>, time: Option<u16>, repeat: Option<&mut Repeat>, today: Date, now_min: u16) -> Option<Due> {
    let time = time.or(date.and_then(|d| d.1));
    match (date, repeat) {
        (Some((d, _)), r) => {
            if let Some(r) = r {
                settle(r, d.parts().2);
            }
            Some(Due { date: d, time })
        }
        (None, Some(r)) => {
            settle(r, today.parts().2);
            let mut d = r.first(today);
            if let (Some(t), true) = (time, d == today) {
                if t <= now_min {
                    d = r.next(d);
                }
            }
            Some(Due { date: d, time })
        }
        (None, None) => time.map(|t| Due { date: if t > now_min { today } else { today.add_days(1) }, time }),
    }
}

pub fn parse(input: &str, today: Date, now_min: u16) -> Quick {
    let mut t = Toks::new(input);
    let mut q = Quick::default();
    let mut i = 0;
    while i < t.len() {
        let (orig, low) = t.0[i].clone();
        let word = orig.trim_end_matches([',', ';', '.']);
        let name = |p: char| word.strip_prefix(p).filter(|r| !r.is_empty() && r.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')).map(str::to_string);
        if let Some(tag) = name('#') {
            q.tags.push(tag);
        } else if let Some(list) = name('@') {
            q.list = Some(list);
        } else if let Some(p) = priority_word(&low) {
            q.priority = Some(p);
        } else {
            i += 1;
            continue;
        }
        t.cut(i, 1);
    }
    let mut repeat = take(&mut t, |t, i| repeat_at(t, i, false));
    let when = take(&mut t, |t, i| date_at(t, i, today, now_min, false).map(|(n, d, tm)| (n, (d, tm))));
    let time = take(&mut t, time_at);
    q.due = combine(when, time, repeat.as_mut(), today, now_min);
    q.repeat = repeat;
    q.title = t.title();
    if q.title.is_empty() {
        return Quick { title: input.trim().to_string(), ..Quick::default() };
    }
    q
}

/// A due field: a date, a time or both; nothing else.
pub fn parse_due(text: &str, today: Date, now_min: u16) -> Result<Option<Due>, Bad> {
    let mut t = Toks::new(text);
    if t.len() == 0 {
        return Ok(None);
    }
    let when = take(&mut t, |t, i| date_at(t, i, today, now_min, true).map(|(n, d, tm)| (n, (d, tm))));
    let time = take(&mut t, time_at);
    if t.len() > 0 {
        return Err(Bad);
    }
    Ok(combine(when, time, None, today, now_min))
}

/// A repeat field: `ogni settimana`, `nessuna`, nothing.
pub fn parse_repeat(text: &str, due: Option<Date>, today: Date) -> Result<Option<Repeat>, Bad> {
    let mut t = Toks::new(text);
    if t.len() == 0 || matches!(t.w(0), "nessuna" | "no" | "mai" | "none") && t.len() == 1 {
        return Ok(None);
    }
    let mut r = take(&mut t, |t, i| repeat_at(t, i, true)).ok_or(Bad)?;
    if t.len() > 0 {
        return Err(Bad);
    }
    settle(&mut r, due.unwrap_or(today).parts().2);
    Ok(Some(r))
}

pub fn parse_priority(text: &str) -> Result<Priority, Bad> {
    let w = norm(text.trim());
    Ok(match w.as_str() {
        "" | "nessuna" | "no" | "none" | "0" => Priority::None,
        "bassa" | "low" | "1" | "!" => Priority::Low,
        "media" | "medium" | "2" | "!!" => Priority::Medium,
        "alta" | "high" | "3" | "!!!" => Priority::High,
        _ => return Err(Bad),
    })
}

/// A reminder field: minutes before the due time, `alla scadenza` for none.
pub fn parse_remind(text: &str) -> Result<Option<u32>, Bad> {
    let mut t = Toks::new(text);
    if t.len() == 0 || matches!(t.w(0), "nessuno" | "nessuna" | "no" | "none") {
        return Ok(None);
    }
    if matches!(t.w(0), "alla" | "at") && matches!(t.w(1), "scadenza" | "due") {
        return Ok(Some(0));
    }
    let (n, u) = {
        let w = t.w(0).to_string();
        let digits = w.trim_end_matches(|c: char| c.is_alphabetic());
        match digits.parse::<u32>() {
            Ok(n) if digits.len() < w.len() => (n, unit(&w[digits.len()..]).or(match &w[digits.len()..] {
                "m" => Some(Unit::Minute),
                "d" => Some(Unit::Day),
                _ => None,
            })),
            _ => (number(t.w(0)).ok_or(Bad)?, unit(t.w(1))),
        }
    };
    let used = if t.w(0).parse::<u32>().is_ok() || number(t.w(0)).is_some() { 2 } else { 1 };
    t.cut(0, used.min(t.len()));
    if t.len() > 1 || (t.len() == 1 && !matches!(t.w(0), "prima" | "before")) {
        return Err(Bad);
    }
    Ok(Some(n * match u.ok_or(Bad)? {
        Unit::Minute => 1,
        Unit::Hour => 60,
        Unit::Day => 1440,
        Unit::Week => 10080,
        _ => return Err(Bad),
    }))
}

pub fn format_remind(minutes: u32) -> String {
    match minutes {
        0 => "alla scadenza".into(),
        m if m % 1440 == 0 => format!("{} {} prima", m / 1440, if m == 1440 { "giorno" } else { "giorni" }),
        m if m % 60 == 0 => format!("{} {} prima", m / 60, if m == 60 { "ora" } else { "ore" }),
        m => format!("{m} min prima"),
    }
}

/// A due as the field shows it, which `parse_due` reads back.
pub fn format_due(d: Due) -> String {
    let (y, m, day) = d.date.parts();
    let date = format!("{day} {} {y}", date::MONTHS_SHORT[m as usize - 1]);
    match d.time {
        Some(t) => format!("{date} {}", date::hm(t)),
        None => date,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saturday 19 December 2026, 10:30.
    fn today() -> Date {
        Date::ymd(2026, 12, 19).unwrap()
    }
    const NOW: u16 = 10 * 60 + 30;

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date::ymd(y, m, day).unwrap()
    }

    fn q(s: &str) -> Quick {
        parse(s, today(), NOW)
    }

    fn due(date: Date, time: Option<u16>) -> Option<Due> {
        Some(Due { date, time })
    }

    #[test]
    fn plain_words_are_a_title() {
        let r = q("comprare il pane");
        assert_eq!((r.title.as_str(), r.due, r.repeat), ("comprare il pane", None, None));
        assert_eq!(q("Chiama Mario!").title, "Chiama Mario!");
        assert_eq!(q("domani").title, "domani", "a line that is only a date is the title");
    }

    #[test]
    fn days_in_italian_and_english() {
        assert_eq!(q("pane domani").due, due(d(2026, 12, 20), None));
        assert_eq!(q("pane tomorrow").due, due(d(2026, 12, 20), None));
        assert_eq!(q("pane oggi").due, due(today(), None));
        assert_eq!(q("pane dopodomani").due, due(d(2026, 12, 21), None));
        assert_eq!(q("pane lunedì").due, due(d(2026, 12, 21), None));
        assert_eq!(q("pane lunedi").due, due(d(2026, 12, 21), None));
        assert_eq!(q("pane next monday").due, due(d(2026, 12, 21), None));
        assert_eq!(q("pane sabato").due, due(d(2026, 12, 26), None), "the same weekday is a week on");
        assert_eq!(q("pane venerdì prossimo").due, due(d(2026, 12, 25), None));
        assert_eq!(q("pane prossima settimana").due, due(d(2026, 12, 21), None));
        assert_eq!(q("pane lunedì").title, "pane");
    }

    #[test]
    fn days_by_number() {
        assert_eq!(q("pane 12 gen").due, due(d(2027, 1, 12), None), "next year when this one is past");
        assert_eq!(q("pane 25 dicembre").due, due(d(2026, 12, 25), None));
        assert_eq!(q("pane il 3 marzo 2028").due, due(d(2028, 3, 3), None));
        assert_eq!(q("pane january 5").due, due(d(2027, 1, 5), None));
        assert_eq!(q("pane 5/1").due, due(d(2027, 1, 5), None));
        assert_eq!(q("pane 24/12/2026").due, due(d(2026, 12, 24), None));
        assert_eq!(q("pane 2027-02-03").due, due(d(2027, 2, 3), None));
        assert_eq!(q("pane 12 gen").title, "pane");
        assert_eq!(q("comprare 3 mele").due, None, "a number alone is not a date");
        assert_eq!(q("pane 31 feb").due, None);
    }

    #[test]
    fn days_from_now() {
        assert_eq!(q("pane tra 3 giorni").due, due(d(2026, 12, 22), None));
        assert_eq!(q("pane fra due settimane").due, due(d(2027, 1, 2), None));
        assert_eq!(q("pane in 2 months").due, due(d(2027, 2, 19), None));
        assert_eq!(q("pane tra un mese").due, due(d(2027, 1, 19), None));
        assert_eq!(q("pane tra 2 ore").due, due(today(), Some(12 * 60 + 30)));
        assert_eq!(q("pane tra 15 minuti").due, due(today(), Some(10 * 60 + 45)));
        assert_eq!(q("pane tra 15 ore").due, due(d(2026, 12, 20), Some(60 + 30)));
        assert_eq!(q("pane tra un'ora").due, due(today(), Some(11 * 60 + 30)));
        assert_eq!(q("put it in 2 boxes").due, None);
    }

    #[test]
    fn times() {
        assert_eq!(q("pane oggi 18:00").due, due(today(), Some(18 * 60)));
        assert_eq!(q("pane domani alle 18").due, due(d(2026, 12, 20), Some(18 * 60)));
        assert_eq!(q("pane domani alle 18.30").due, due(d(2026, 12, 20), Some(18 * 60 + 30)));
        assert_eq!(q("pane domani at 6pm").due, due(d(2026, 12, 20), Some(18 * 60)));
        assert_eq!(q("pane domani 6:30pm").due, due(d(2026, 12, 20), Some(18 * 60 + 30)));
        assert_eq!(q("pane alle 9 pm").due, due(today(), Some(21 * 60)));
        assert_eq!(q("pane alle 18").due, due(today(), Some(18 * 60)), "a time still ahead is today");
        assert_eq!(q("pane alle 9").due, due(d(2026, 12, 20), Some(9 * 60)), "a time past is tomorrow");
        assert_eq!(q("pane stasera").due, due(today(), Some(20 * 60)));
        assert_eq!(q("pane a 3.50 euro").due, None, "3.50 is not a time");
        assert_eq!(q("pane domani alle 18").title, "pane");
        assert_eq!(q("pane 12:00 domani").due, due(d(2026, 12, 20), Some(12 * 60)));
    }

    #[test]
    fn repetitions() {
        let r = q("palestra ogni settimana");
        assert_eq!((r.title.as_str(), r.repeat), ("palestra", Some(Repeat::every(Freq::Week, 1))));
        assert_eq!(r.due, due(today(), None), "it starts today");
        assert_eq!(q("x ogni giorno").repeat, Some(Repeat::every(Freq::Day, 1)));
        assert_eq!(q("x every day").repeat, Some(Repeat::every(Freq::Day, 1)));
        assert_eq!(q("x ogni 3 giorni").repeat, Some(Repeat::every(Freq::Day, 3)));
        assert_eq!(q("x ogni 2 settimane").repeat, Some(Repeat::every(Freq::Week, 2)));
        assert_eq!(q("x ogni altro giorno").repeat, Some(Repeat::every(Freq::Day, 2)));
        assert_eq!(q("x ogni anno").repeat, Some(Repeat::every(Freq::Year, 1)));
        assert_eq!(q("x ogni giorno lavorativo").repeat, Some(Repeat { days: WEEKDAYS_MASK, ..Repeat::every(Freq::Week, 1) }));
        let m = q("affitto ogni mese 3 gen");
        assert_eq!(m.repeat, Some(Repeat { month_day: 3, ..Repeat::every(Freq::Month, 1) }));
        assert_eq!(m.due, due(d(2027, 1, 3), None));
        let w = q("riunione ogni lunedì e giovedì alle 9");
        assert_eq!(w.repeat, Some(Repeat { days: 0b0001001, ..Repeat::every(Freq::Week, 1) }));
        assert_eq!(w.due, due(d(2026, 12, 21), Some(9 * 60)));
        assert_eq!(w.title, "riunione");
        let daily = q("pillola ogni giorno alle 9");
        assert_eq!(daily.due, due(d(2026, 12, 20), Some(9 * 60)), "today's time is past: it starts tomorrow");
        assert_eq!(q("pillola ogni giorno alle 21").due, due(today(), Some(21 * 60)));
        assert_eq!(q("x ogni mese").repeat.unwrap().month_day, 19);
    }

    #[test]
    fn tags_lists_and_priority() {
        let r = q("chiama Anna #casa #famiglia @spesa !!! domani");
        assert_eq!((r.title.as_str(), r.tags.clone(), r.list.as_deref(), r.priority), ("chiama Anna", vec!["casa".to_string(), "famiglia".to_string()], Some("spesa"), Some(Priority::High)));
        assert_eq!(q("x !alta").priority, Some(Priority::High));
        assert_eq!(q("x !").priority, Some(Priority::Low));
        assert_eq!(q("mail anna@example.com").list, None);
        assert_eq!(q("x #").tags, Vec::<String>::new());
    }

    #[test]
    fn fields() {
        assert_eq!(parse_due("", today(), NOW), Ok(None));
        assert_eq!(parse_due("domani 18:00", today(), NOW), Ok(due(d(2026, 12, 20), Some(18 * 60))));
        assert_eq!(parse_due("lun", today(), NOW), Ok(due(d(2026, 12, 21), None)));
        assert_eq!(parse_due("20 dic 2026 18:00", today(), NOW), Ok(due(d(2026, 12, 20), Some(18 * 60))));
        assert_eq!(parse_due("domani boh", today(), NOW), Err(Bad));
        let f = Due { date: d(2027, 3, 9), time: Some(7 * 60 + 5) };
        assert_eq!(parse_due(&format_due(f), today(), NOW), Ok(Some(f)));
        let f = Due { date: d(2026, 12, 19), time: None };
        assert_eq!(parse_due(&format_due(f), today(), NOW), Ok(Some(f)));

        assert_eq!(parse_repeat("", None, today()), Ok(None));
        assert_eq!(parse_repeat("nessuna", None, today()), Ok(None));
        assert_eq!(parse_repeat("ogni 2 settimane", None, today()), Ok(Some(Repeat::every(Freq::Week, 2))));
        assert_eq!(parse_repeat("ogni mese", Some(d(2027, 1, 7)), today()).unwrap().unwrap().month_day, 7);
        assert_eq!(parse_repeat("ogni lun", None, today()).unwrap().unwrap().days, 1);
        assert_eq!(parse_repeat("sempre", None, today()), Err(Bad));
        for r in [Repeat::every(Freq::Day, 1), Repeat::every(Freq::Day, 4), Repeat { days: 0b0001001, ..Repeat::every(Freq::Week, 1) }, Repeat { days: 0b0000100, ..Repeat::every(Freq::Week, 3) }, Repeat { days: WEEKDAYS_MASK, ..Repeat::every(Freq::Week, 1) }, Repeat::every(Freq::Year, 2), Repeat { month_day: 5, ..Repeat::every(Freq::Month, 2) }] {
            assert_eq!(parse_repeat(&r.describe(), Some(d(2026, 12, 5)), today()), Ok(Some(r)), "{}", r.describe());
        }

        assert_eq!(parse_priority("alta"), Ok(Priority::High));
        assert_eq!(parse_priority("2"), Ok(Priority::Medium));
        assert_eq!(parse_priority(""), Ok(Priority::None));
        assert_eq!(parse_priority("urgentissima"), Err(Bad));
        for p in [Priority::None, Priority::Low, Priority::Medium, Priority::High] {
            assert_eq!(parse_priority(p.name()), Ok(p));
        }
    }

    #[test]
    fn reminders() {
        assert_eq!(parse_remind(""), Ok(None));
        assert_eq!(parse_remind("alla scadenza"), Ok(Some(0)));
        assert_eq!(parse_remind("10 min prima"), Ok(Some(10)));
        assert_eq!(parse_remind("10 minuti"), Ok(Some(10)));
        assert_eq!(parse_remind("1 ora prima"), Ok(Some(60)));
        assert_eq!(parse_remind("2h"), Ok(Some(120)));
        assert_eq!(parse_remind("1 giorno prima"), Ok(Some(1440)));
        assert_eq!(parse_remind("15m"), Ok(Some(15)));
        assert_eq!(parse_remind("tra poco"), Err(Bad));
        assert_eq!(parse_remind("10 anni"), Err(Bad));
        for m in [0, 5, 45, 60, 180, 1440, 4320] {
            assert_eq!(parse_remind(&format_remind(m)), Ok(Some(m)), "{}", format_remind(m));
        }
    }
}

//! A task, as the window and the files see it. It maps to a CalDAV VTODO
//! (`ics`) and to a Google Task; what each leaves out is in the README.

use crate::date::{self, Date, Due};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Priority {
    #[default]
    None,
    Low,
    Medium,
    High,
}

impl Priority {
    /// RFC 5545's PRIORITY: 1 (highest) to 9, 0 for none.
    pub fn ics(self) -> u8 {
        [0, 9, 5, 1][self as usize]
    }

    pub fn from_ics(n: u8) -> Priority {
        match n {
            1..=4 => Priority::High,
            5 => Priority::Medium,
            6..=9 => Priority::Low,
            _ => Priority::None,
        }
    }

    pub fn name(self) -> &'static str {
        ["nessuna", "bassa", "media", "alta"][self as usize]
    }

    /// The marks after the title: `!`, `!!`, `!!!`.
    pub fn marks(self) -> &'static str {
        ["", "!", "!!", "!!!"][self as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Freq {
    Day,
    Week,
    Month,
    Year,
}

/// What iCalendar's RRULE says, as far as the window can say it: every
/// `interval` days, weeks (on the weekdays of the `days` mask, Monday being
/// bit 0), months (on `month_day`) or years.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Repeat {
    pub freq: Freq,
    pub interval: u32,
    pub days: u8,
    pub month_day: u8,
}

const DAY_CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
pub const WEEKDAYS_MASK: u8 = 0b0011111;

impl Repeat {
    pub fn every(freq: Freq, interval: u32) -> Repeat {
        Repeat { freq, interval: interval.max(1), days: 0, month_day: 0 }
    }

    pub fn rrule(&self) -> String {
        let f = ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"][self.freq as usize];
        let mut s = format!("FREQ={f}");
        if self.interval > 1 {
            s += &format!(";INTERVAL={}", self.interval);
        }
        if self.freq == Freq::Week && self.days != 0 {
            let days: Vec<&str> = (0..7).filter(|d| self.days >> d & 1 == 1).map(|d| DAY_CODES[d]).collect();
            s += &format!(";BYDAY={}", days.join(","));
        }
        if self.freq == Freq::Month && self.month_day != 0 {
            s += &format!(";BYMONTHDAY={}", self.month_day);
        }
        s
    }

    /// The rule of an RRULE value; `None` for what it cannot say (COUNT,
    /// UNTIL, BYSETPOS, "the second Tuesday"...), which the caller keeps as it
    /// was. `due` gives a monthly rule its day.
    pub fn from_rrule(rule: &str, due: Option<Date>) -> Option<Repeat> {
        let mut r = Repeat::every(Freq::Day, 1);
        let mut freq = false;
        for part in rule.split(';') {
            let (k, v) = part.split_once('=')?;
            match k.to_ascii_uppercase().as_str() {
                "FREQ" => {
                    r.freq = match v.to_ascii_uppercase().as_str() {
                        "DAILY" => Freq::Day,
                        "WEEKLY" => Freq::Week,
                        "MONTHLY" => Freq::Month,
                        "YEARLY" => Freq::Year,
                        _ => return None,
                    };
                    freq = true;
                }
                "INTERVAL" => r.interval = v.parse().ok().filter(|n| *n >= 1)?,
                "BYDAY" if r.freq == Freq::Week || !freq => {
                    for d in v.split(',') {
                        r.days |= 1 << DAY_CODES.iter().position(|c| c.eq_ignore_ascii_case(d))?;
                    }
                }
                "BYMONTHDAY" => r.month_day = v.parse().ok().filter(|n| (1..=31).contains(n))?,
                "WKST" => {}
                _ => return None,
            }
        }
        if !freq || (r.freq != Freq::Week && r.days != 0) || (r.freq != Freq::Month && r.month_day != 0) {
            return None;
        }
        if r.freq == Freq::Month && r.month_day == 0 {
            r.month_day = due?.parts().2 as u8;
        }
        Some(r)
    }

    /// The first day of the rule from `from` on.
    pub fn first(&self, from: Date) -> Date {
        match self.freq {
            Freq::Week if self.days != 0 => (0..7).map(|n| from.add_days(n)).find(|d| self.days >> d.weekday() & 1 == 1).unwrap_or(from),
            Freq::Month if self.month_day != 0 => {
                let (_, _, d) = from.parts();
                from.add_months((d > self.month_day as u32) as i32, self.month_day as u32)
            }
            _ => from,
        }
    }

    /// The day after `after` that the rule gives.
    pub fn next(&self, after: Date) -> Date {
        let n = self.interval.max(1) as i32;
        match self.freq {
            Freq::Day => after.add_days(n),
            Freq::Week if self.days == 0 => after.add_days(7 * n),
            Freq::Week => {
                let monday = after.add_days(-(after.weekday() as i32));
                match (after.weekday() + 1..7).find(|d| self.days >> d & 1 == 1) {
                    Some(d) => monday.add_days(d as i32),
                    None => monday.add_days(7 * n + (0..7).find(|d| self.days >> d & 1 == 1).unwrap_or(0)),
                }
            }
            Freq::Month => {
                let (_, _, d) = after.parts();
                after.add_months(n, if self.month_day != 0 { self.month_day as u32 } else { d })
            }
            Freq::Year => {
                let (_, _, d) = after.parts();
                after.add_months(12 * n, d)
            }
        }
    }

    /// In Italian, as the quick-add and the details field read it back.
    pub fn describe(&self) -> String {
        let n = self.interval;
        match self.freq {
            Freq::Day if n == 1 => "ogni giorno".into(),
            Freq::Day => format!("ogni {n} giorni"),
            Freq::Week if self.days == WEEKDAYS_MASK && n == 1 => "ogni giorno lavorativo".into(),
            Freq::Week if self.days != 0 => {
                let days: Vec<&str> = (0..7).filter(|d| self.days >> d & 1 == 1).map(|d| date::WEEKDAYS[d]).collect();
                let every = if n == 1 { "ogni".to_string() } else { format!("ogni {n} settimane") };
                format!("{every} {}", days.join(" e "))
            }
            Freq::Week if n == 1 => "ogni settimana".into(),
            Freq::Week => format!("ogni {n} settimane"),
            Freq::Month if n == 1 => "ogni mese".into(),
            Freq::Month => format!("ogni {n} mesi"),
            Freq::Year if n == 1 => "ogni anno".into(),
            Freq::Year => format!("ogni {n} anni"),
        }
    }
}

/// Where a task is on a sync source: its id there and the version (etag or
/// updated time) it had when last synced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Link {
    pub source: String,
    pub id: String,
    pub etag: String,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Task {
    pub uid: String,
    /// The list's id; the folder the file is in.
    pub list: String,
    pub title: String,
    pub notes: String,
    /// When it was completed.
    pub done: Option<i64>,
    pub due: Option<Due>,
    pub priority: Priority,
    pub tags: Vec<String>,
    /// The task it is a subtask of; one level only.
    pub parent: Option<String>,
    pub repeat: Option<Repeat>,
    /// Minutes before the due time (9:00 for a day without a time).
    pub remind: Option<u32>,
    /// The manual order, ascending.
    pub order: i64,
    pub created: i64,
    pub modified: i64,
    /// When it went to the trash.
    pub deleted: Option<i64>,
    pub links: Vec<Link>,
    /// Properties of the file the app does not know, kept as they were.
    pub extra: Vec<String>,
}

/// The minute a reminder for a day without a time is sent.
const DAY_REMINDER: u16 = 9 * 60;

impl Task {
    pub fn link(&self, source: &str) -> Option<&Link> {
        self.links.iter().find(|l| l.source == source)
    }

    pub fn matches(&self, needle: &str) -> bool {
        let n = needle.to_lowercase();
        n.split_whitespace().all(|w| self.title.to_lowercase().contains(w) || self.notes.to_lowercase().contains(w) || self.tags.iter().any(|t| t.to_lowercase().contains(w.trim_start_matches('#'))))
    }

    /// When the reminder goes off, if it has one.
    pub fn remind_at(&self) -> Option<i64> {
        let (due, before) = (self.due?, self.remind?);
        Some(date::unix_of(due.date, due.time.unwrap_or(DAY_REMINDER)) - before as i64 * 60)
    }

    /// Marks it done at `now`. A repeating task gives the next one, which
    /// has the next day of the rule that is not before today; the done one
    /// keeps no rule, so that a sync source does not repeat it too.
    pub fn complete(&mut self, now: i64, today: Date) -> Option<Task> {
        self.done = Some(now);
        self.modified = now;
        let rule = self.repeat.take()?;
        let mut next = rule.next(self.due.map_or(today, |d| d.date));
        for _ in 0..5000 {
            if next >= today {
                break;
            }
            next = rule.next(next);
        }
        Some(Task { uid: String::new(), done: None, due: Some(Due { date: next, time: self.due.and_then(|d| d.time) }), repeat: Some(rule), created: now, modified: now, links: Vec::new(), ..self.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date::ymd(y, m, day).unwrap()
    }

    #[test]
    fn rules_read_and_write_rrule() {
        let r = Repeat::from_rrule("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH", None).unwrap();
        assert_eq!((r.freq, r.interval, r.days), (Freq::Week, 2, 0b0001001));
        assert_eq!(r.rrule(), "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH");
        assert_eq!(Repeat::from_rrule("FREQ=MONTHLY", Some(d(2026, 3, 15))).unwrap().month_day, 15);
        assert_eq!(Repeat::from_rrule("FREQ=DAILY", None).unwrap().rrule(), "FREQ=DAILY");
        for no in ["FREQ=DAILY;COUNT=3", "FREQ=YEARLY;BYDAY=MO", "FREQ=MONTHLY;BYDAY=2TU", "INTERVAL=2", "FREQ=HOURLY", "FREQ=MONTHLY"] {
            assert_eq!(Repeat::from_rrule(no, None), None, "{no}");
        }
    }

    #[test]
    fn the_next_day_of_a_rule() {
        let sat = d(2026, 12, 19);
        assert_eq!(Repeat::every(Freq::Day, 3).next(sat), d(2026, 12, 22));
        assert_eq!(Repeat::every(Freq::Week, 1).next(sat), d(2026, 12, 26));
        let mon_thu = Repeat { days: 0b0001001, ..Repeat::every(Freq::Week, 1) };
        assert_eq!(mon_thu.next(d(2026, 12, 21)), d(2026, 12, 24), "Monday to Thursday");
        assert_eq!(mon_thu.next(d(2026, 12, 24)), d(2026, 12, 28), "Thursday to the next Monday");
        let biweekly = Repeat { days: 0b0000001, ..Repeat::every(Freq::Week, 2) };
        assert_eq!(biweekly.next(d(2026, 12, 21)), d(2027, 1, 4));
        let m = Repeat { month_day: 31, ..Repeat::every(Freq::Month, 1) };
        assert_eq!(m.next(d(2026, 1, 31)), d(2026, 2, 28));
        assert_eq!(m.next(d(2026, 2, 28)), d(2026, 3, 31), "the day does not drift");
        assert_eq!(Repeat::every(Freq::Year, 1).next(d(2024, 2, 29)), d(2025, 2, 28));
    }

    #[test]
    fn the_first_day_of_a_rule() {
        let sat = d(2026, 12, 19);
        let mon = Repeat { days: 1, ..Repeat::every(Freq::Week, 1) };
        assert_eq!(mon.first(sat), d(2026, 12, 21));
        assert_eq!(mon.first(d(2026, 12, 21)), d(2026, 12, 21), "today counts");
        assert_eq!(Repeat { month_day: 5, ..Repeat::every(Freq::Month, 1) }.first(sat), d(2027, 1, 5));
        assert_eq!(Repeat::every(Freq::Day, 1).first(sat), sat);
    }

    #[test]
    fn a_done_repeating_task_gives_the_next_one() {
        let today = d(2026, 12, 19);
        let mut t = Task { uid: "a".into(), title: "Pagare".into(), due: Some(Due { date: d(2026, 12, 10), time: Some(600) }), repeat: Some(Repeat::every(Freq::Week, 1)), tags: vec!["casa".into()], ..Default::default() };
        let next = t.complete(1000, today).unwrap();
        assert_eq!((t.done, t.repeat), (Some(1000), None));
        assert_eq!(next.due, Some(Due { date: d(2026, 12, 24), time: Some(600) }), "an overdue task skips to a day that is not past");
        assert_eq!((next.done, next.tags.clone(), next.uid.as_str()), (None, vec!["casa".to_string()], ""));
        assert!(next.repeat.is_some());
        let mut once = Task { title: "x".into(), ..Default::default() };
        assert!(once.complete(5, today).is_none() && once.done == Some(5));
    }

    #[test]
    fn reminders_go_off_before_the_due_time() {
        let t = Task { due: Some(Due { date: d(2026, 12, 19), time: Some(18 * 60) }), remind: Some(30), ..Default::default() };
        let all_day = Task { due: Some(Due { date: d(2026, 12, 19), time: None }), remind: Some(0), ..Default::default() };
        assert_eq!(t.remind_at().unwrap(), date::unix_of(d(2026, 12, 19), 17 * 60 + 30));
        assert_eq!(all_day.remind_at().unwrap(), date::unix_of(d(2026, 12, 19), 9 * 60));
        assert_eq!(Task::default().remind_at(), None);
    }

    #[test]
    fn a_rule_is_told_in_words() {
        assert_eq!(Repeat::every(Freq::Day, 1).describe(), "ogni giorno");
        assert_eq!(Repeat { days: 0b0001001, ..Repeat::every(Freq::Week, 1) }.describe(), "ogni lunedì e giovedì");
        assert_eq!(Repeat { days: WEEKDAYS_MASK, ..Repeat::every(Freq::Week, 1) }.describe(), "ogni giorno lavorativo");
        assert_eq!(Repeat::every(Freq::Month, 3).describe(), "ogni 3 mesi");
    }
}

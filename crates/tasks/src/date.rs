//! Calendar dates and times without a library: days since 1970-01-01 in the
//! civil (proleptic Gregorian) calendar, and the local clock through libc.
//! A due date is "floating" local time, as iCalendar has it without a zone.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Date(pub i32);

fn days_from_civil(y: i32, m: u32, d: u32) -> i32 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i32 + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i32) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i32, m, d)
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    pub fn ymd(y: i32, m: u32, d: u32) -> Option<Date> {
        ((1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)).then(|| Date(days_from_civil(y, m, d)))
    }

    pub fn parts(self) -> (i32, u32, u32) {
        civil_from_days(self.0)
    }

    /// Monday is 0.
    pub fn weekday(self) -> u32 {
        (self.0 + 3).rem_euclid(7) as u32
    }

    pub fn add_days(self, n: i32) -> Date {
        Date(self.0 + n)
    }

    /// `n` months later, on `day` of that month or its last day.
    pub fn add_months(self, n: i32, day: u32) -> Date {
        let (y, m, _) = self.parts();
        let t = y * 12 + (m as i32 - 1) + n;
        let (y, m) = (t.div_euclid(12), t.rem_euclid(12) as u32 + 1);
        Date(days_from_civil(y, m, day.min(days_in_month(y, m))))
    }
}

/// A due date, with the time of day (minutes after midnight) if it has one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Due {
    pub date: Date,
    pub time: Option<u16>,
}

impl Due {
    pub fn is_overdue(&self, today: Date, now_min: u16) -> bool {
        self.date < today || (self.date == today && self.time.is_some_and(|t| t < now_min))
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Local date and minute of the day of a Unix time.
pub fn local(t: i64) -> (Date, u16) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    (Date::ymd(tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32).unwrap_or(Date(0)), (tm.tm_hour * 60 + tm.tm_min) as u16)
}

pub fn local_now() -> (Date, u16) {
    local(now())
}

/// The Unix time of a local date and minute.
pub fn unix_of(date: Date, minute: u16) -> i64 {
    let (y, m, d) = date.parts();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_isdst) = (y - 1900, m as i32 - 1, d as i32, (minute / 60) as i32, (minute % 60) as i32, -1);
    unsafe { libc::mktime(&mut tm) as i64 }
}

/// UTC date and second of the day of a Unix time.
pub fn utc(t: i64) -> (Date, u32) {
    (Date(t.div_euclid(86400) as i32), t.rem_euclid(86400) as u32)
}

pub const MONTHS_SHORT: [&str; 12] = ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"];
pub const WEEKDAYS: [&str; 7] = ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica"];

pub fn hm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// "oggi", "domani", "lun", "12 gen", "12 gen 2027", then the time.
pub fn describe(due: Due, today: Date) -> String {
    let (y, m, d) = due.date.parts();
    let diff = due.date.0 - today.0;
    let day = match diff {
        0 => "oggi".to_string(),
        1 => "domani".to_string(),
        -1 => "ieri".to_string(),
        2..=6 => WEEKDAYS[due.date.weekday() as usize][..3].to_string(),
        _ if y == today.parts().0 => format!("{d} {}", MONTHS_SHORT[m as usize - 1]),
        _ => format!("{d} {} {y}", MONTHS_SHORT[m as usize - 1]),
    };
    match due.time {
        Some(t) => format!("{day} {}", hm(t)),
        None => day,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_days_round_trip_and_weekdays() {
        assert_eq!(Date::ymd(1970, 1, 1), Some(Date(0)));
        assert_eq!(Date(0).weekday(), 3, "a Thursday");
        let d = Date::ymd(2026, 12, 19).unwrap();
        assert_eq!(d.parts(), (2026, 12, 19));
        assert_eq!(d.weekday(), 5, "a Saturday");
        assert_eq!(Date::ymd(2024, 2, 29).unwrap().add_days(1).parts(), (2024, 3, 1));
        assert!(Date::ymd(2025, 2, 29).is_none());
        for z in [-800_000, -1, 0, 19_000, 2_000_000] {
            let (y, m, dd) = Date(z).parts();
            assert_eq!(Date::ymd(y, m, dd), Some(Date(z)));
        }
    }

    #[test]
    fn months_clamp_to_their_last_day() {
        let jan31 = Date::ymd(2026, 1, 31).unwrap();
        assert_eq!(jan31.add_months(1, 31).parts(), (2026, 2, 28));
        assert_eq!(jan31.add_months(2, 31).parts(), (2026, 3, 31));
        assert_eq!(jan31.add_months(13, 31).parts(), (2027, 2, 28));
        assert_eq!(jan31.add_months(-2, 31).parts(), (2025, 11, 30));
    }

    #[test]
    fn dues_are_told_in_words() {
        let today = Date::ymd(2026, 12, 19).unwrap();
        let due = |d: i32, t| Due { date: today.add_days(d), time: t };
        assert_eq!(describe(due(0, None), today), "oggi");
        assert_eq!(describe(due(1, Some(18 * 60 + 5)), today), "domani 18:05");
        assert_eq!(describe(due(-1, None), today), "ieri");
        assert_eq!(describe(due(3, None), today), "mar");
        assert_eq!(describe(due(30, None), today), "18 gen 2027");
        assert_eq!(describe(due(-10, None), today), "9 dic");
    }
}

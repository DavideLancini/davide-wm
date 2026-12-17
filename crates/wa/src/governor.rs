//! What this client does to WhatsApp's servers, and how often. WhatsApp bans
//! numbers that act like a program: bursts, bulk lookups, constant presence.
//! Everything the account sends goes through a `Governor`, which says when it
//! may happen: what the person does is let through at a human pace, what the
//! program would do on its own (profile pictures, group details, receipts for
//! messages nobody looked at) is spaced out and capped, and a burst is
//! refused rather than queued.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Kinds of calls, each with its own budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A message the person wrote.
    Message,
    /// "typing…", while the person types.
    Typing,
    /// Read receipts, for a chat the person has open.
    Receipt,
    /// Going online or offline.
    Presence,
    /// A profile picture, a status, a group's details: the program's own
    /// curiosity.
    Lookup,
    /// A file transfer.
    Media,
    /// A change to a chat's flags (pin, silence, archive), which the phone
    /// follows.
    Action,
}

/// At most `max` calls in `per`, and `gap` between two.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub max: usize,
    pub per: Duration,
    pub gap: Duration,
}

impl Kind {
    /// What the window calls it.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Message => "messaggi",
            Kind::Typing => "scrittura",
            Kind::Receipt => "conferme di lettura",
            Kind::Presence => "presenza",
            Kind::Lookup => "ricerche",
            Kind::Media => "file",
            Kind::Action => "azioni",
        }
    }

    pub fn budget(self) -> Budget {
        let (max, per, gap) = match self {
            // A fast typist sends a message every few seconds; a burst of
            // pasted lines is a person too, up to a point.
            Kind::Message => (20, 60, 700),
            Kind::Typing => (6, 10, 1500),
            Kind::Receipt => (30, 60, 200),
            Kind::Presence => (4, 60, 5000),
            Kind::Lookup => (12, 60, 2500),
            Kind::Media => (6, 60, 2000),
            Kind::Action => (20, 60, 1000),
        };
        Budget { max, per: Duration::from_secs(per), gap: Duration::from_millis(gap) }
    }
}

/// The answer for one call.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Go ahead (it is counted).
    Now,
    /// Not before this long: try again then, or give up.
    After(Duration),
    /// The budget for the minute is spent: refused, until this long.
    Refused(Duration),
    /// WhatsApp banned the number: nothing goes out for this long.
    Banned(Duration),
}

#[derive(Default)]
pub struct Governor {
    kinds: Vec<(Kind, VecDeque<Instant>)>,
    banned: Option<Instant>,
}

impl Governor {
    pub fn new() -> Governor {
        Governor::default()
    }

    /// WhatsApp banned the number until `until`: every call is refused.
    pub fn ban(&mut self, until: Instant) {
        self.banned = Some(until);
    }

    /// The connection is back without a ban.
    pub fn unban(&mut self) {
        self.banned = None;
    }

    /// May a call of `kind` happen at `now`? `Now` counts it.
    pub fn ask(&mut self, kind: Kind, now: Instant) -> Verdict {
        match self.banned {
            Some(until) if until > now => return Verdict::Banned(until - now),
            Some(_) => self.banned = None,
            None => {}
        }
        let b = kind.budget();
        let i = match self.kinds.iter().position(|(k, _)| *k == kind) {
            Some(i) => i,
            None => {
                self.kinds.push((kind, VecDeque::new()));
                self.kinds.len() - 1
            }
        };
        let log = &mut self.kinds[i].1;
        while log.front().is_some_and(|t| now.duration_since(*t) >= b.per) {
            log.pop_front();
        }
        if log.len() >= b.max {
            let until = log.front().map_or(b.per, |t| b.per.saturating_sub(now.duration_since(*t)));
            return Verdict::Refused(until);
        }
        if let Some(last) = log.back() {
            let since = now.duration_since(*last);
            if since < b.gap {
                return Verdict::After(b.gap - since);
            }
        }
        log.push_back(now);
        Verdict::Now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_goes_through_a_program_waits() {
        let mut g = Governor::new();
        let t = Instant::now();
        assert_eq!(g.ask(Kind::Message, t), Verdict::Now);
        // The next one too soon.
        assert!(matches!(g.ask(Kind::Message, t + Duration::from_millis(100)), Verdict::After(d) if d <= Duration::from_millis(600)));
        // After the gap, fine.
        assert_eq!(g.ask(Kind::Message, t + Duration::from_secs(1)), Verdict::Now);
    }

    #[test]
    fn a_burst_is_refused_not_queued() {
        let mut g = Governor::new();
        let t = Instant::now();
        let mut sent = 0;
        for i in 0..100 {
            if g.ask(Kind::Message, t + Duration::from_millis(800 * i)) == Verdict::Now {
                sent += 1;
            }
        }
        // 100 messages in 80 s: no more than the minute's budget, twice.
        assert!(sent <= 2 * Kind::Message.budget().max, "{sent} messages let through");
        assert!(sent >= Kind::Message.budget().max);
        // The minute passes, the budget is back.
        assert_eq!(g.ask(Kind::Message, t + Duration::from_secs(400)), Verdict::Now);
    }

    #[test]
    fn lookups_are_slow_and_few() {
        let mut g = Governor::new();
        let t = Instant::now();
        assert_eq!(g.ask(Kind::Lookup, t), Verdict::Now);
        assert!(matches!(g.ask(Kind::Lookup, t + Duration::from_secs(1)), Verdict::After(_)));
        let mut n = 0;
        for i in 0..40 {
            if g.ask(Kind::Lookup, t + Duration::from_millis(2600 * i)) == Verdict::Now {
                n += 1;
            }
        }
        assert!(n <= 2 * Kind::Lookup.budget().max, "{n} lookups in 104 s");
    }

    #[test]
    fn kinds_do_not_share_a_budget() {
        let mut g = Governor::new();
        let t = Instant::now();
        assert_eq!(g.ask(Kind::Message, t), Verdict::Now);
        assert_eq!(g.ask(Kind::Typing, t), Verdict::Now);
        assert_eq!(g.ask(Kind::Presence, t), Verdict::Now);
    }

    #[test]
    fn a_refusal_says_how_long() {
        let mut g = Governor::new();
        let t = Instant::now();
        let b = Kind::Message.budget();
        for i in 0..b.max {
            assert_eq!(g.ask(Kind::Message, t + b.gap * i as u32), Verdict::Now);
        }
        let at = t + b.gap * b.max as u32;
        let Verdict::Refused(wait) = g.ask(Kind::Message, at) else { panic!("not refused") };
        assert_eq!(wait, b.per - (at - t));
        assert_eq!(g.ask(Kind::Message, t + b.per), Verdict::Now);
    }

    #[test]
    fn a_ban_stops_everything_until_it_ends() {
        let mut g = Governor::new();
        let t = Instant::now();
        g.ban(t + Duration::from_secs(600));
        assert_eq!(g.ask(Kind::Message, t + Duration::from_secs(100)), Verdict::Banned(Duration::from_secs(500)));
        assert!(matches!(g.ask(Kind::Typing, t), Verdict::Banned(_)));
        assert_eq!(g.ask(Kind::Message, t + Duration::from_secs(601)), Verdict::Now);
    }
}

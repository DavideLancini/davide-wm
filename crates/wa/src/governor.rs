//! What this client does to WhatsApp's servers, and how often. WhatsApp bans
//! numbers that act like a program: bursts, bulk lookups, constant presence.
//! Everything the account sends goes through a `Governor`, which says when it
//! may happen: what the person does is let through at a human pace, what the
//! program would do on its own (profile pictures, group details, receipts for
//! messages nobody looked at) is spaced out and capped. What the person asked
//! for, or must happen in the end (sends, files, pictures, history), is not
//! refused when it comes in a burst: the `Scheduler` queues it per kind and
//! releases it at the kind's budget, nothing lost; what goes stale (typing,
//! presence) is still dropped when late.

use std::collections::{HashMap, VecDeque};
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

    /// How many calls of `kind` the budget still allows in the minute.
    pub fn free(&self, kind: Kind, now: Instant) -> usize {
        let b = kind.budget();
        let used = self.kinds.iter().find(|(k, _)| *k == kind).map_or(0, |(_, l)| l.iter().filter(|t| now.duration_since(**t) < b.per).count());
        b.max.saturating_sub(used)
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

/// How much a queued request matters, inside its kind: what the person
/// just asked for goes before what is on screen, which goes before what the
/// program wants to know for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prio {
    Background,
    Visible,
    Explicit,
}

/// A place in a kind's queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

/// Where a ticket stands.
#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    /// Go ahead (it is counted and the ticket is spent).
    Go,
    /// Not yet: look again after this long.
    Wait(Duration),
    /// It was cancelled; the ticket is spent.
    Cancelled,
}

struct Entry {
    ticket: Ticket,
    key: String,
    prio: Prio,
    since: Instant,
    /// Whether the window is told of it (a quiet one is the program's own).
    loud: bool,
}

/// The governor with a queue per kind: requests wait their turn (highest
/// priority first, then in order of arrival) and are released one at a time
/// at the kind's rate.
#[derive(Default)]
pub struct Scheduler {
    gov: Governor,
    queues: HashMap<Kind, Vec<Entry>>,
    next: u64,
}

impl Scheduler {
    pub fn new() -> Scheduler {
        Scheduler::default()
    }

    pub fn ban(&mut self, until: Instant) {
        self.gov.ban(until);
    }

    pub fn unban(&mut self) {
        self.gov.unban();
    }

    /// For what is dropped when late rather than queued (typing, presence):
    /// the governor's verdict, but never ahead of what is already waiting.
    pub fn ask(&mut self, kind: Kind, now: Instant) -> Verdict {
        if self.depth(kind) > 0 {
            return Verdict::After(Duration::from_millis(250));
        }
        self.gov.ask(kind, now)
    }

    /// Joins `kind`'s queue under `key`. A key already waiting is not queued
    /// twice: its priority is raised if this one matters more, and `None`
    /// says so.
    pub fn enqueue(&mut self, kind: Kind, key: &str, prio: Prio, loud: bool, now: Instant) -> Option<Ticket> {
        let q = self.queues.entry(kind).or_default();
        if let Some(e) = q.iter_mut().find(|e| e.key == key) {
            e.prio = e.prio.max(prio);
            e.loud |= loud;
            return None;
        }
        self.next += 1;
        let ticket = Ticket(self.next);
        q.push(Entry { ticket, key: key.to_string(), prio, since: now, loud });
        Some(ticket)
    }

    /// Takes a waiting request out. Whether there was one.
    pub fn cancel(&mut self, kind: Kind, key: &str) -> bool {
        let Some(q) = self.queues.get_mut(&kind) else { return false };
        let n = q.len();
        q.retain(|e| e.key != key);
        q.len() != n
    }

    /// The request's turn: it goes when it is the first of its queue (by
    /// priority, then arrival) and the budget allows.
    pub fn poll(&mut self, ticket: Ticket, kind: Kind, now: Instant) -> Turn {
        let Some(q) = self.queues.get(&kind) else { return Turn::Cancelled };
        if !q.iter().any(|e| e.ticket == ticket) {
            return Turn::Cancelled;
        }
        let head = q.iter().max_by_key(|e| (e.prio, std::cmp::Reverse(e.ticket.0))).map(|e| e.ticket);
        if head != Some(ticket) {
            return Turn::Wait(Duration::from_millis(200));
        }
        let wait = match self.gov.ask(kind, now) {
            Verdict::Now => {
                if let Some(q) = self.queues.get_mut(&kind) {
                    q.retain(|e| e.ticket != ticket);
                }
                return Turn::Go;
            }
            Verdict::After(d) | Verdict::Refused(d) => d,
            Verdict::Banned(d) => d.min(Duration::from_secs(30)),
        };
        Turn::Wait(wait.max(Duration::from_millis(20)))
    }

    /// How many wait in `kind`'s queue, and how many of those the window is
    /// told about.
    pub fn depth(&self, kind: Kind) -> usize {
        self.queues.get(&kind).map_or(0, Vec::len)
    }

    pub fn loud_depth(&self, kind: Kind) -> usize {
        self.queues.get(&kind).map_or(0, |q| q.iter().filter(|e| e.loud).count())
    }

    /// Roughly how long until the queue is empty: the calls the minute still
    /// allows at the kind's gap, the rest at its sustained rate.
    pub fn eta(&self, kind: Kind, now: Instant) -> Duration {
        let n = self.depth(kind);
        let b = kind.budget();
        let free = self.gov.free(kind, now).min(n);
        b.gap * free as u32 + (b.per / b.max as u32) * (n - free) as u32
    }

    /// How long the ticket's request has waited.
    pub fn waited(&self, kind: Kind, ticket: Ticket, now: Instant) -> Option<Duration> {
        self.queues.get(&kind)?.iter().find(|e| e.ticket == ticket).map(|e| now.duration_since(e.since))
    }

    pub fn banned(&self, now: Instant) -> Option<Duration> {
        self.gov.banned.filter(|u| *u > now).map(|u| u - now)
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

    /// Runs the scheduler on a fake clock: every request polls each 100 ms.
    fn drain(s: &mut Scheduler, kind: Kind, tickets: &[(Ticket, &'static str)], t0: Instant) -> Vec<(&'static str, Duration)> {
        let mut now = t0;
        let mut waiting: Vec<_> = tickets.to_vec();
        let mut out = Vec::new();
        while !waiting.is_empty() {
            waiting.retain(|(t, name)| match s.poll(*t, kind, now) {
                Turn::Go => {
                    out.push((*name, now - t0));
                    false
                }
                Turn::Wait(_) => true,
                Turn::Cancelled => false,
            });
            now += Duration::from_millis(100);
            assert!(now - t0 < Duration::from_secs(3600), "never drained");
        }
        out
    }

    const NAMES: [&str; 20] = ["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14", "f15", "f16", "f17", "f18", "f19"];

    #[test]
    fn a_burst_of_downloads_waits_in_order_at_the_budget() {
        let mut s = Scheduler::new();
        let t = Instant::now();
        let tickets: Vec<_> = NAMES.iter().map(|n| (s.enqueue(Kind::Media, n, Prio::Explicit, true, t).unwrap(), *n)).collect();
        assert_eq!(s.depth(Kind::Media), 20);
        let done = drain(&mut s, Kind::Media, &tickets, t);
        assert_eq!(done.iter().map(|d| d.0).collect::<Vec<_>>(), NAMES);
        // None refused, none lost; 6 a minute: the 20th goes in the fourth minute, and no minute holds more than 6.
        assert_eq!(done.len(), 20);
        assert!(done[19].1 >= Duration::from_secs(180) && done[19].1 < Duration::from_secs(240), "{:?}", done[19].1);
        for w in done.windows(7) {
            assert!(w[6].1 - w[0].1 >= Duration::from_secs(60), "7 in under a minute");
        }
        assert_eq!(s.depth(Kind::Media), 0);
    }

    #[test]
    fn a_waiting_request_can_be_cancelled_and_a_duplicate_is_one() {
        let mut s = Scheduler::new();
        let t = Instant::now();
        let a = s.enqueue(Kind::Media, "a", Prio::Visible, false, t).unwrap();
        let b = s.enqueue(Kind::Media, "b", Prio::Visible, false, t).unwrap();
        let c = s.enqueue(Kind::Media, "c", Prio::Visible, false, t).unwrap();
        assert!(s.enqueue(Kind::Media, "b", Prio::Explicit, true, t).is_none(), "the same key is one request");
        assert_eq!(s.depth(Kind::Media), 3);
        assert!(s.cancel(Kind::Media, "a"));
        assert!(!s.cancel(Kind::Media, "a"));
        assert_eq!(s.poll(a, Kind::Media, t), Turn::Cancelled);
        // b was raised to Explicit by its duplicate: it goes before c.
        assert_eq!(s.poll(c, Kind::Media, t), Turn::Wait(Duration::from_millis(200)));
        assert_eq!(s.poll(b, Kind::Media, t), Turn::Go);
        let done = drain(&mut s, Kind::Media, &[(c, "c")], t);
        assert_eq!(done[0].0, "c");
    }

    #[test]
    fn what_the_person_asked_goes_before_what_is_in_view_before_the_background() {
        let mut s = Scheduler::new();
        let t = Instant::now();
        let bg = s.enqueue(Kind::Lookup, "bg", Prio::Background, false, t).unwrap();
        let view = s.enqueue(Kind::Lookup, "view", Prio::Visible, false, t).unwrap();
        let asked = s.enqueue(Kind::Lookup, "asked", Prio::Explicit, true, t).unwrap();
        let done = drain(&mut s, Kind::Lookup, &[(bg, "bg"), (view, "view"), (asked, "asked")], t);
        assert_eq!(done.iter().map(|d| d.0).collect::<Vec<_>>(), ["asked", "view", "bg"]);
    }

    #[test]
    fn thirty_sends_keep_their_order_and_none_is_refused() {
        let mut s = Scheduler::new();
        let t = Instant::now();
        let names: Vec<&'static str> = (0..30).map(|i| &*Box::leak(format!("m{i}").into_boxed_str())).collect();
        let tickets: Vec<_> = names.iter().map(|n| (s.enqueue(Kind::Message, n, Prio::Explicit, true, t).unwrap(), *n)).collect();
        let done = drain(&mut s, Kind::Message, &tickets, t);
        assert_eq!(done.iter().map(|d| d.0).collect::<Vec<_>>(), names);
        // 20 a minute: the 30th is out in the second minute.
        assert!(done[29].1 >= Duration::from_secs(60) && done[29].1 < Duration::from_secs(120), "{:?}", done[29].1);
        assert!(s.eta(Kind::Message, t) == Duration::ZERO);
    }

    #[test]
    fn what_is_dropped_when_late_does_not_jump_the_queue() {
        let mut s = Scheduler::new();
        let t = Instant::now();
        let a = s.enqueue(Kind::Lookup, "a", Prio::Explicit, true, t).unwrap();
        assert!(matches!(s.ask(Kind::Lookup, t), Verdict::After(_)));
        assert_eq!(s.poll(a, Kind::Lookup, t), Turn::Go);
        assert_eq!(s.ask(Kind::Typing, t), Verdict::Now);
        assert!(s.eta(Kind::Media, t).is_zero());
    }
}

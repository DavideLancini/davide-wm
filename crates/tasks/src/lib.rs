//! tasks' back end: the to-do lists (`model`, kept as iCalendar files by
//! `store`, read and written as VTODO by `ics`), what the person types
//! (`quick`), the sync interface (`sync`), and a thread of its own that keeps
//! them. The window sends `Cmd`s and reads `Event`s, woken by a byte on a
//! pipe, as with contacts, tg and wa.
//!
//! The thread also sends the reminders, as notifications, while it lives
//! (that is, while the app has a window); there is no daemon.
//!
//! Files, in `$XDG_DATA_HOME/davide-apps/tasks` (readable by the owner
//! only): see `store`.

pub mod date;
pub mod ics;
pub mod model;
pub mod quick;
pub mod store;
pub mod sync;

use std::collections::HashSet;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

pub use date::{local_now, now, Date, Due};
pub use model::{Freq, Link, Priority, Repeat, Task};
pub use store::List;
use store::Store;
use sync::{Data, Remote};

/// The data directory, `$XDG_DATA_HOME/davide-apps/tasks`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/tasks")
}

/// Deleted tasks are kept this long in the trash.
const TRASH_DAYS: i64 = 30;
/// How often the thread looks at the reminders.
const TICK: Duration = Duration::from_secs(20);
/// A reminder missed by more than this (the app was closed) is not sent.
const LATE: i64 = 600;

/// What the window asks for.
#[derive(Debug)]
pub enum Cmd {
    /// A new task: its fields; the uid, times and order are made here.
    Add(Task),
    /// A task changed, as a whole.
    Update(Task),
    /// Done, or not done again; a done repeating task makes the next one.
    Toggle(String),
    /// To the trash, with its subtasks.
    Delete(String),
    Restore(String),
    Purge(String),
    /// Two tasks change places in the manual order.
    Swap(String, String),
    AddList(String),
    RenameList { id: String, name: String },
    DeleteList(String),
    Sync,
}

/// Everything, as it is now.
#[derive(Debug, PartialEq, Default, Clone)]
pub struct Snapshot {
    pub lists: Vec<List>,
    pub tasks: Vec<Task>,
    pub trash: Vec<Task>,
}

/// What the window is told.
#[derive(Debug, PartialEq)]
pub enum Event {
    State(Snapshot),
    /// The uid an `Add` or a repeating `Toggle` gave its task.
    Saved(String),
    /// The id of a list just made.
    ListSaved(String),
    Notice(String),
    Busy(bool),
}

struct Out {
    tx: Sender<Event>,
    wake: Arc<OwnedFd>,
}

impl Out {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        unsafe { libc::write(self.wake.as_raw_fd(), b"x".as_ptr().cast(), 1) };
    }
}

pub struct Tasks {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl Tasks {
    /// Starts the back end; `dir` keeps the lists.
    pub fn start(dir: PathBuf) -> std::io::Result<Tasks> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        std::thread::Builder::new().name("tasks".into()).spawn(move || run(dir, cmds, out))?;
        Ok(Tasks { tx, rx, wake })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// Events arrived so far.
    pub fn take(&self) -> Vec<Event> {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.wake.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
        self.rx.try_iter().collect()
    }
}

/// Where reminders go.
pub trait Notifier: Send {
    fn notify(&mut self, title: &str, body: &str);
}

/// The session's notifications (`org.freedesktop.Notifications`): the call
/// is sent and not waited for.
#[derive(Default)]
pub struct Notifications {
    bus: Option<dbus::Bus>,
}

impl Notifier for Notifications {
    fn notify(&mut self, title: &str, body: &str) {
        use dbus::{Message, Value};
        if self.bus.is_none() {
            self.bus = match dbus::Bus::session() {
                Ok(b) => Some(b),
                Err(e) => {
                    log::warn!(target: "tasks", "no session bus for the reminder: {e} ({e:?})");
                    None
                }
            };
        }
        let Some(bus) = self.bus.as_mut() else { return };
        const NAME: &str = "org.freedesktop.Notifications";
        let call = Message::call(
            NAME,
            "/org/freedesktop/Notifications",
            NAME,
            "Notify",
            vec![Value::Str("Attività".into()), Value::U32(0), Value::Str(String::new()), Value::Str(title.into()), Value::Str(body.into()), Value::Array("s".into(), Vec::new()), Value::dict(vec![("desktop-entry", Value::Str("davide-tasks".into()))]), Value::I32(-1)],
        );
        bus.send(&call);
        if let Err(e) = bus.flush() {
            log::warn!(target: "tasks", "reminder not sent, bus dropped: {e} ({e:?})");
            self.bus = None;
        }
    }
}

fn new_uid() -> String {
    let mut b = [0u8; 12];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        b = (now() as u128 * 6364136223846793005).to_le_bytes()[..12].try_into().unwrap_or([7; 12]);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The lists and what keeps them: the thread's state.
pub struct Backend {
    store: Store,
    pub data: Data,
    notifier: Box<dyn Notifier>,
    fired: HashSet<(String, i64)>,
    remote: Option<Box<dyn Remote>>,
    last_sync: i64,
}

impl Backend {
    pub fn open(dir: &Path, notifier: Box<dyn Notifier>, out: &mut dyn FnMut(Event)) -> std::io::Result<Backend> {
        let store = Store::open(dir)?;
        let loaded = store.load()?;
        for b in &loaded.bad {
            out(Event::Notice(format!("un file non si legge, messo da parte: {b}")));
        }
        let mut b = Backend { store, data: Data { lists: loaded.lists, tasks: loaded.tasks, trash: loaded.trash }, notifier, fired: HashSet::new(), remote: None, last_sync: 0 };
        b.store.log(&format!("started: {} lists, {} tasks, {} in the trash", b.data.lists.len(), b.data.tasks.len(), b.data.trash.len()));
        b.empty_old_trash(now());
        Ok(b)
    }

    /// Where the sync goes; none yet (see the README).
    pub fn set_remote(&mut self, remote: Option<Box<dyn Remote>>) {
        self.remote = remote;
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut tasks = self.data.tasks.clone();
        tasks.sort_by_key(|t| (t.order, t.created));
        let mut trash = self.data.trash.clone();
        trash.sort_by_key(|t| std::cmp::Reverse(t.deleted));
        Snapshot { lists: self.data.lists.clone(), tasks, trash }
    }

    fn empty_old_trash(&mut self, now: i64) {
        let old: Vec<String> = self.data.trash.iter().filter(|t| t.deleted.is_some_and(|d| now - d > TRASH_DAYS * 86400)).map(|t| t.uid.clone()).collect();
        for uid in old {
            match self.store.purge_task(&uid) {
                Ok(()) => {
                    self.data.trash.retain(|t| t.uid != uid);
                    self.store.change("expire", &uid, "");
                }
                Err(e) => log::warn!(target: "tasks", "expired task {uid} not purged from the trash: {e} ({e:?})"),
            }
        }
    }

    fn saved(&self, r: std::io::Result<()>, out: &mut dyn FnMut(Event)) {
        if let Err(e) = r {
            log::error!(target: "tasks", "write failed: {e} ({e:?})");
            out(Event::Notice(format!("non salvato: {e}")));
        }
    }

    fn default_list(&self) -> String {
        self.data.lists.first().map(|l| l.id.clone()).unwrap_or_default()
    }

    fn next_order(&self) -> i64 {
        self.data.tasks.iter().map(|t| t.order).max().unwrap_or(0) + 1000
    }

    fn add(&mut self, mut t: Task, now: i64, out: &mut dyn FnMut(Event)) {
        if t.title.trim().is_empty() {
            return;
        }
        if !self.data.lists.iter().any(|l| l.id == t.list) {
            t.list = self.default_list();
        }
        if t.uid.is_empty() {
            t.uid = new_uid();
        }
        (t.created, t.modified, t.deleted) = (now, now, None);
        if t.order == 0 {
            t.order = self.next_order();
        }
        let r = self.store.save_task(&t);
        self.saved(r, out);
        self.store.change("add", &t.uid, &t.list);
        out(Event::Saved(t.uid.clone()));
        self.data.tasks.push(t);
    }

    fn update(&mut self, mut t: Task, now: i64, out: &mut dyn FnMut(Event)) {
        let Some(old) = self.data.tasks.iter_mut().find(|x| x.uid == t.uid) else { return };
        if !self.data.lists.iter().any(|l| l.id == t.list) {
            t.list = old.list.clone();
        }
        let from = old.list.clone();
        (t.created, t.links, t.extra, t.deleted, t.modified) = (old.created, old.links.clone(), old.extra.clone(), None, now);
        if t.parent.as_ref() == Some(&t.uid) {
            t.parent = None;
        }
        *old = t.clone();
        let r = self.store.move_task(&t, &from);
        self.saved(r, out);
        self.store.change("edit", &t.uid, &t.list);
        let children: Vec<String> = self.data.tasks.iter().filter(|c| c.parent.as_deref() == Some(t.uid.as_str()) && c.list != t.list).map(|c| c.uid.clone()).collect();
        for c in children {
            if let Some(i) = self.data.tasks.iter().position(|x| x.uid == c) {
                let from = std::mem::replace(&mut self.data.tasks[i].list, t.list.clone());
                self.data.tasks[i].modified = now;
                let r = self.store.move_task(&self.data.tasks[i], &from);
                self.saved(r, out);
            }
        }
    }

    fn toggle(&mut self, uid: &str, now: i64, out: &mut dyn FnMut(Event)) {
        let Some(i) = self.data.tasks.iter().position(|t| t.uid == uid) else { return };
        let today = date::local(now).0;
        let next = if self.data.tasks[i].done.is_some() {
            let t = &mut self.data.tasks[i];
            (t.done, t.modified) = (None, now);
            None
        } else {
            self.data.tasks[i].complete(now, today)
        };
        let t = self.data.tasks[i].clone();
        let r = self.store.save_task(&t);
        self.saved(r, out);
        self.store.change(if t.done.is_some() { "done" } else { "undone" }, uid, &t.list);
        if let Some(mut n) = next {
            n.uid = new_uid();
            n.parent = t.parent.clone();
            let r = self.store.save_task(&n);
            self.saved(r, out);
            self.store.change("repeat", &n.uid, &n.list);
            out(Event::Saved(n.uid.clone()));
            self.data.tasks.push(n);
        }
    }

    fn delete(&mut self, uid: &str, now: i64, out: &mut dyn FnMut(Event)) {
        let ids: Vec<String> = self.data.tasks.iter().filter(|t| t.uid == uid || t.parent.as_deref() == Some(uid)).map(|t| t.uid.clone()).collect();
        for id in ids {
            let Some(i) = self.data.tasks.iter().position(|t| t.uid == id) else { continue };
            let mut t = self.data.tasks.remove(i);
            (t.deleted, t.modified) = (Some(now), now);
            let r = self.store.trash_task(&t);
            self.saved(r, out);
            self.store.change("delete", &t.uid, &t.list);
            self.data.trash.push(t);
        }
    }

    fn restore(&mut self, uid: &str, now: i64, out: &mut dyn FnMut(Event)) {
        let Some(stamp) = self.data.trash.iter().find(|t| t.uid == uid).map(|t| t.deleted) else { return };
        let ids: Vec<String> = self.data.trash.iter().filter(|t| t.uid == uid || (t.parent.as_deref() == Some(uid) && t.deleted == stamp)).map(|t| t.uid.clone()).collect();
        for id in ids {
            let Some(i) = self.data.trash.iter().position(|t| t.uid == id) else { continue };
            let mut t = self.data.trash.remove(i);
            (t.deleted, t.modified) = (None, now);
            if !self.data.lists.iter().any(|l| l.id == t.list) {
                t.list = self.default_list();
            }
            if t.parent.as_ref().is_some_and(|p| !self.data.tasks.iter().any(|x| &x.uid == p) && id != uid) {
                t.parent = None;
            }
            let r = self.store.restore_task(&t);
            self.saved(r, out);
            self.store.change("restore", &t.uid, &t.list);
            self.data.tasks.push(t);
        }
    }

    fn swap(&mut self, a: &str, b: &str, now: i64, out: &mut dyn FnMut(Event)) {
        let (Some(ia), Some(ib)) = (self.data.tasks.iter().position(|t| t.uid == a), self.data.tasks.iter().position(|t| t.uid == b)) else { return };
        if self.data.tasks[ia].order == self.data.tasks[ib].order {
            let mut ranked: Vec<usize> = (0..self.data.tasks.len()).collect();
            ranked.sort_by_key(|&i| (self.data.tasks[i].order, self.data.tasks[i].created, i));
            for (n, i) in ranked.into_iter().enumerate() {
                self.data.tasks[i].order = 1000 * (n as i64 + 1);
            }
        }
        let (oa, ob) = (self.data.tasks[ia].order, self.data.tasks[ib].order);
        (self.data.tasks[ia].order, self.data.tasks[ib].order) = (ob, oa);
        for i in [ia, ib] {
            self.data.tasks[i].modified = now;
            let r = self.store.save_task(&self.data.tasks[i]);
            self.saved(r, out);
        }
        self.store.change("move", a, "");
    }

    fn list_cmd(&mut self, cmd: Cmd, out: &mut dyn FnMut(Event)) {
        match cmd {
            Cmd::AddList(name) => {
                let name = name.trim().to_string();
                if name.is_empty() || self.data.lists.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
                    return out(Event::Notice("c'è già una lista con questo nome".into()));
                }
                let id = store::slug(&name, &self.data.lists);
                self.data.lists.push(List { id: id.clone(), name });
                out(Event::ListSaved(id));
            }
            Cmd::RenameList { id, name } => {
                let name = name.trim().to_string();
                if name.is_empty() || self.data.lists.iter().any(|l| l.id != id && l.name.eq_ignore_ascii_case(&name)) {
                    return out(Event::Notice("nome non valido o già usato".into()));
                }
                if let Some(l) = self.data.lists.iter_mut().find(|l| l.id == id) {
                    l.name = name;
                }
            }
            Cmd::DeleteList(id) => {
                if self.data.tasks.iter().chain(&self.data.trash).any(|t| t.list == id) || self.data.lists.len() < 2 {
                    return out(Event::Notice("la lista non è vuota (o è l'ultima)".into()));
                }
                self.data.lists.retain(|l| l.id != id);
                self.store.remove_list(&id);
            }
            _ => return,
        }
        let r = self.store.save_lists(&self.data.lists);
        self.saved(r, out);
    }

    fn sync(&mut self, now: i64, out: &mut dyn FnMut(Event)) {
        let Some(remote) = self.remote.as_mut() else {
            return out(Event::Notice("nessuna sincronizzazione configurata".into()));
        };
        out(Event::Busy(true));
        let source = remote.source().to_string();
        let began = std::time::Instant::now();
        match sync::run(remote.as_mut(), &mut self.data, self.last_sync, now) {
            Ok(rep) => {
                self.last_sync = now;
                for uid in &rep.touched {
                    if let Some(t) = self.data.tasks.iter().find(|t| &t.uid == uid) {
                        let r = self.store.save_task(t);
                        self.saved(r, out);
                    }
                }
                for uid in &rep.trashed {
                    if let Some(t) = self.data.trash.iter().find(|t| &t.uid == uid) {
                        let r = self.store.trash_task(t);
                        self.saved(r, out);
                    }
                }
                for uid in &rep.touched_trash {
                    if let Some(t) = self.data.trash.iter().find(|t| &t.uid == uid) {
                        let r = self.store.trash_task(t);
                        self.saved(r, out);
                    }
                }
                if rep.lists_changed {
                    let r = self.store.save_lists(&self.data.lists);
                    self.saved(r, out);
                }
                let ms = began.elapsed().as_millis();
                if rep.conflicts > 0 {
                    log::warn!(target: "tasks", "sync {source}: {} in, {} out, {} conflicts, {ms} ms", rep.pulled, rep.pushed, rep.conflicts);
                } else {
                    self.store.log(&format!("sync {source}: {} in, {} out, {} conflicts, {ms} ms", rep.pulled, rep.pushed, rep.conflicts));
                }
            }
            Err(e) => {
                log::warn!(target: "tasks", "sync {source} failed after {} ms: {e}", began.elapsed().as_millis());
                out(Event::Notice(format!("sincronizzazione: {e}")));
            }
        }
        out(Event::Busy(false));
    }

    pub fn handle(&mut self, cmd: Cmd, now: i64, out: &mut dyn FnMut(Event)) {
        match cmd {
            Cmd::Add(t) => self.add(t, now, out),
            Cmd::Update(t) => self.update(t, now, out),
            Cmd::Toggle(uid) => self.toggle(&uid, now, out),
            Cmd::Delete(uid) => self.delete(&uid, now, out),
            Cmd::Restore(uid) => self.restore(&uid, now, out),
            Cmd::Purge(uid) => {
                let r = self.store.purge_task(&uid);
                self.saved(r, out);
                self.data.trash.retain(|t| t.uid != uid);
                self.store.change("purge", &uid, "");
            }
            Cmd::Swap(a, b) => self.swap(&a, &b, now, out),
            Cmd::Sync => self.sync(now, out),
            c => self.list_cmd(c, out),
        }
        out(Event::State(self.snapshot()));
    }

    /// Sends the reminders that are due; the notification names the task, the
    /// log does not.
    pub fn remind(&mut self, now: i64) {
        let today = date::local(now).0;
        for t in self.data.tasks.iter().filter(|t| t.done.is_none()) {
            let Some(at) = t.remind_at() else { continue };
            if at <= now && now - at < LATE && self.fired.insert((t.uid.clone(), at)) {
                let body = t.due.map(|d| format!("scade {}", date::describe(d, today))).unwrap_or_default();
                self.notifier.notify(&t.title, &body);
                self.store.log("reminder sent");
            }
        }
    }
}

fn run(dir: PathBuf, cmds: Receiver<Cmd>, out: Out) {
    let mut emit = |e: Event| out.send(e);
    let mut b = match Backend::open(&dir, Box::new(Notifications::default()), &mut emit) {
        Ok(b) => b,
        Err(e) => {
            log::error!(target: "tasks", "the lists do not open: {e} ({e:?})");
            return out.send(Event::Notice(format!("le attività non si aprono: {e}")));
        }
    };
    emit(Event::State(b.snapshot()));
    loop {
        match cmds.recv_timeout(TICK) {
            Ok(cmd) => b.handle(cmd, now(), &mut emit),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        b.remind(now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Spy(Arc<Mutex<Vec<(String, String)>>>);

    impl Notifier for Spy {
        fn notify(&mut self, title: &str, body: &str) {
            self.0.lock().unwrap().push((title.into(), body.into()));
        }
    }

    struct Rig {
        b: Backend,
        dir: PathBuf,
        spy: Spy,
        events: Vec<Event>,
    }

    impl Rig {
        fn new(name: &str) -> Rig {
            let dir = temp(&format!("backend-{name}"));
            let spy = Spy::default();
            let mut events = Vec::new();
            let b = Backend::open(&dir, Box::new(spy.clone()), &mut |e| events.push(e)).unwrap();
            Rig { b, dir, spy, events }
        }

        fn run(&mut self, cmd: Cmd, now: i64) {
            let mut ev = Vec::new();
            self.b.handle(cmd, now, &mut |e| ev.push(e));
            self.events.extend(ev);
        }

        fn saved(&self) -> String {
            self.events.iter().rev().find_map(|e| if let Event::Saved(u) = e { Some(u.clone()) } else { None }).unwrap()
        }

        fn titles(&self) -> Vec<String> {
            self.b.snapshot().tasks.iter().map(|t| t.title.clone()).collect()
        }

        /// What a new start of the app finds on disk.
        fn reopened(&self) -> Snapshot {
            Backend::open(&self.dir, Box::new(Spy::default()), &mut |_| {}).unwrap().snapshot()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn new(title: &str) -> Task {
        Task { title: title.into(), ..Default::default() }
    }

    /// 2026-12-19 10:30 UTC-ish; only the day matters to the tests.
    const T0: i64 = 1_797_676_200;

    #[test]
    fn tasks_are_added_edited_ordered_and_kept_on_disk() {
        let mut r = Rig::new("basic");
        r.run(Cmd::Add(new("Pane")), T0);
        let a = r.saved();
        r.run(Cmd::Add(new("Latte")), T0 + 1);
        let b = r.saved();
        r.run(Cmd::Add(new("   ")), T0 + 2);
        assert_eq!(r.titles(), vec!["Pane", "Latte"], "an empty title adds nothing");
        r.run(Cmd::Swap(a.clone(), b.clone()), T0 + 3);
        assert_eq!(r.titles(), vec!["Latte", "Pane"]);
        let mut t = r.b.snapshot().tasks.into_iter().find(|t| t.uid == a).unwrap();
        t.title = "Pane integrale".into();
        t.priority = Priority::High;
        r.run(Cmd::Update(t), T0 + 4);
        let disk = r.reopened();
        assert_eq!(disk.tasks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["Latte", "Pane integrale"]);
        assert_eq!(disk.tasks[1].priority, Priority::High);
        assert_eq!(disk.tasks[1].modified, T0 + 4);
        assert_eq!(disk.lists.len(), 1);
    }

    #[test]
    fn two_tasks_with_the_same_order_still_swap() {
        let mut r = Rig::new("same-order");
        for n in ["a", "b", "c"] {
            r.run(Cmd::Add(Task { order: 5, ..new(n) }), T0);
        }
        let ids: Vec<String> = r.b.snapshot().tasks.iter().map(|t| t.uid.clone()).collect();
        r.run(Cmd::Swap(ids[0].clone(), ids[1].clone()), T0);
        assert_eq!(r.titles(), vec!["b", "a", "c"]);
    }

    #[test]
    fn done_a_repeating_task_makes_the_next_and_undone_restores() {
        let mut r = Rig::new("repeat");
        let today = date::local(T0).0;
        r.run(Cmd::Add(Task { due: Some(Due { date: today, time: None }), repeat: Some(Repeat::every(Freq::Day, 1)), ..new("Pillola") }), T0);
        let a = r.saved();
        r.run(Cmd::Toggle(a.clone()), T0);
        let b = r.saved();
        assert_ne!(a, b);
        let snap = r.b.snapshot();
        let (done, next) = (snap.tasks.iter().find(|t| t.uid == a).unwrap(), snap.tasks.iter().find(|t| t.uid == b).unwrap());
        assert_eq!((done.done, done.repeat), (Some(T0), None));
        assert_eq!((next.done, next.due.map(|d| d.date)), (None, Some(today.add_days(1))));
        assert_eq!(r.reopened().tasks.len(), 2);
        let mut plain = Rig::new("plain");
        plain.run(Cmd::Add(new("x")), T0);
        let u = plain.saved();
        plain.run(Cmd::Toggle(u.clone()), T0);
        assert_eq!(plain.b.snapshot().tasks[0].done, Some(T0));
        plain.run(Cmd::Toggle(u), T0 + 5);
        assert_eq!(plain.b.snapshot().tasks[0].done, None);
    }

    #[test]
    fn deleting_goes_to_the_trash_with_the_subtasks_and_comes_back() {
        let mut r = Rig::new("trash");
        r.run(Cmd::Add(new("Padre")), T0);
        let p = r.saved();
        r.run(Cmd::Add(Task { parent: Some(p.clone()), ..new("Figlio") }), T0);
        r.run(Cmd::Add(new("Altro")), T0);
        r.run(Cmd::Delete(p.clone()), T0 + 10);
        assert_eq!(r.titles(), vec!["Altro"]);
        let disk = r.reopened();
        assert_eq!((disk.tasks.len(), disk.trash.len()), (1, 2));
        r.run(Cmd::Restore(p.clone()), T0 + 20);
        assert_eq!(r.titles().len(), 3);
        assert!(r.b.snapshot().trash.is_empty());
        let child = r.b.snapshot().tasks.into_iter().find(|t| t.title == "Figlio").unwrap();
        assert_eq!(child.parent.as_deref(), Some(p.as_str()));
        r.run(Cmd::Delete(p.clone()), T0 + 30);
        r.run(Cmd::Purge(p), T0 + 31);
        assert_eq!(r.reopened().trash.len(), 1, "only the subtask is left in the trash");
    }

    #[test]
    fn the_trash_empties_after_thirty_days() {
        let mut r = Rig::new("expire");
        r.run(Cmd::Add(new("Vecchio")), T0);
        let u = r.saved();
        r.run(Cmd::Delete(u), T0);
        let mut b = Backend::open(&r.dir, Box::new(Spy::default()), &mut |_| {}).unwrap();
        assert_eq!(b.data.trash.len(), 1);
        b.empty_old_trash(T0 + 31 * 86400);
        assert!(b.data.trash.is_empty());
        assert!(Backend::open(&r.dir, Box::new(Spy::default()), &mut |_| {}).unwrap().data.trash.is_empty());
    }

    #[test]
    fn lists_are_made_renamed_and_deleted_only_when_empty() {
        let mut r = Rig::new("lists");
        r.run(Cmd::AddList("Casa & giardino".into()), T0);
        assert!(r.events.iter().any(|e| matches!(e, Event::ListSaved(id) if id == "casa-giardino")));
        r.run(Cmd::AddList("casa & GIARDINO".into()), T0);
        assert!(matches!(r.events.iter().rev().nth(1), Some(Event::Notice(_))), "the same name twice is refused");
        r.run(Cmd::Add(Task { list: "casa-giardino".into(), ..new("Rastrello") }), T0);
        r.run(Cmd::DeleteList("casa-giardino".into()), T0);
        assert_eq!(r.b.snapshot().lists.len(), 2, "a list with tasks stays");
        r.run(Cmd::RenameList { id: "casa-giardino".into(), name: "Giardino".into() }, T0);
        assert_eq!(r.reopened().lists[1].name, "Giardino");
        let t = r.b.snapshot().tasks[0].clone();
        r.run(Cmd::Add(Task { list: "nonexistent".into(), ..new("Altrove") }), T0);
        assert_eq!(r.b.snapshot().tasks.iter().find(|t| t.title == "Altrove").unwrap().list, "attivita", "an unknown list is the first one");
        let mut moved = t;
        moved.list = "attivita".into();
        r.run(Cmd::Update(moved.clone()), T0);
        r.run(Cmd::DeleteList("casa-giardino".into()), T0);
        assert_eq!(r.reopened().lists.len(), 1);
        assert!(!r.dir.join("casa-giardino").exists());
        assert_eq!(r.reopened().tasks.len(), 2, "the moved task is in the other folder");
    }

    #[test]
    fn reminders_go_off_once_and_not_when_long_past() {
        jlog::memory();
        let mut r = Rig::new("remind");
        let (today, _) = date::local(T0);
        let due_min = 18 * 60;
        let at = date::unix_of(today, due_min);
        r.run(Cmd::Add(Task { due: Some(Due { date: today, time: Some(due_min) }), remind: Some(30), ..new("Chiamare") }), T0);
        r.run(Cmd::Add(Task { due: Some(Due { date: today, time: Some(due_min) }), remind: Some(30), done: Some(1), ..new("Fatto") }), T0);
        r.b.remind(at - 31 * 60);
        assert!(r.spy.0.lock().unwrap().is_empty());
        r.b.remind(at - 29 * 60);
        r.b.remind(at - 28 * 60);
        assert_eq!(r.spy.0.lock().unwrap().len(), 1, "once");
        assert_eq!(r.spy.0.lock().unwrap()[0].0, "Chiamare");
        let log: Vec<String> = jlog::memory().into_iter().filter(|(t, _)| t == "tasks").map(|(_, m)| m).collect();
        assert!(log.iter().all(|m| !m.contains("Chiamare")) && log.iter().any(|m| m == "reminder sent"), "no texts in the log: {log:?}");
        let mut late = Rig::new("remind-late");
        late.run(Cmd::Add(Task { due: Some(Due { date: today, time: Some(due_min) }), remind: Some(0), ..new("Perso") }), T0);
        late.b.remind(at + 3600);
        assert!(late.spy.0.lock().unwrap().is_empty(), "the app was closed: no stale reminders");
    }

    #[test]
    fn the_thread_answers_over_the_pipe() {
        let dir = temp("backend-thread");
        let t = Tasks::start(dir.clone()).unwrap();
        t.send(Cmd::Add(new("Dal thread")));
        let mut seen = Vec::new();
        for _ in 0..200 {
            let mut fd = libc::pollfd { fd: t.fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut fd, 1, 50) };
            seen.extend(t.take());
            if seen.iter().any(|e| matches!(e, Event::State(s) if s.tasks.len() == 1)) {
                break;
            }
        }
        assert!(seen.iter().any(|e| matches!(e, Event::Saved(_))));
        assert!(seen.iter().any(|e| matches!(e, Event::State(s) if s.tasks.len() == 1 && s.tasks[0].title == "Dal thread")));
        drop(t);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_to_sync_is_said() {
        let mut r = Rig::new("nosync");
        r.run(Cmd::Sync, T0);
        assert!(r.events.iter().any(|e| matches!(e, Event::Notice(n) if n.contains("sincronizzazione"))));
    }

    #[test]
    fn the_change_log_keeps_no_titles() {
        let mut r = Rig::new("changes");
        r.run(Cmd::Add(new("Segreto")), T0);
        let u = r.saved();
        r.run(Cmd::Toggle(u.clone()), T0);
        r.run(Cmd::Delete(u), T0);
        let text = std::fs::read_to_string(r.dir.join("changes")).unwrap();
        assert!(!text.contains("Segreto"));
        assert_eq!(text.lines().map(|l| l.split('\t').nth(1).unwrap()).collect::<Vec<_>>(), vec!["add", "done", "delete"]);
    }
}

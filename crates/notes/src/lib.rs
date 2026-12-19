//! notes' back end: a folder of Markdown files (`model`, `store`), a search
//! over them (`search`), a light Markdown layout for reading (`markdown`),
//! and a thread of its own that keeps the folder: the window sends `Cmd`s and
//! reads `Event`s, woken by a byte on a pipe, as with contacts, tg and wa.
//!
//! The folder is the source of truth, `~/Notes` (see `folder`): a note is a
//! `.md` file, a notebook a subfolder, the trash `.trash/`. The thread looks
//! at the folder every couple of seconds while the window is open, so that
//! what other programs (or a sync client) change shows up. How the folder
//! travels between machines is behind `sync::Remote`.
//!
//! A small log of what it does, with no note texts, is `log` in the data
//! directory, `$XDG_DATA_HOME/davide-apps/notes`.

pub mod markdown;
pub mod model;
pub mod search;
pub mod store;
pub mod sync;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

pub use model::Note;
pub use store::{Saved, Scan};
use store::Store;

/// How often the folder is looked at while the window is open.
const POLL: Duration = Duration::from_secs(2);
const LOG_MAX: u64 = 256 << 10;

/// The notes folder: `$DAVIDE_NOTES_DIR`, else `~/Notes`.
pub fn folder() -> PathBuf {
    std::env::var_os("DAVIDE_NOTES_DIR").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Notes"))).unwrap_or_else(|| PathBuf::from("/tmp/Notes"))
}

/// The app's own files (the log), `$XDG_DATA_HOME/davide-apps/notes`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))).unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/notes")
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// What the window asks for.
pub enum Cmd {
    /// Write a note's text (the whole file): `path` is `None` for a new one,
    /// which goes in `notebook`. `base` is the hash of the file it was read
    /// from (see `store::save`).
    Save { id: u64, path: Option<String>, notebook: String, text: String, base: Option<u64> },
    Trash(String),
    /// A path in the trash.
    Restore(String),
    Purge(String),
    Move { path: String, notebook: String },
    /// Look at the folder now, and let the remote (if any) bring its changes.
    Sync,
}

/// What the window is told.
#[derive(Debug)]
pub enum Event {
    /// The folder as it is now.
    Notes { notes: Vec<Arc<Note>>, trash: Vec<Arc<Note>>, books: Vec<String> },
    /// The `Save` with this `id` is done.
    Saved { id: u64, result: Result<Saved, String> },
    /// Where a note moved to (or `None` if it could not).
    Moved { from: String, to: Option<String> },
    /// Something the person should know.
    Notice(String),
}

struct Out {
    tx: Sender<Event>,
    wake: OwnedFd,
}

impl Out {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        unsafe { libc::write(self.wake.as_raw_fd(), b"x".as_ptr().cast(), 1) };
    }
}

pub struct Notes {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl Notes {
    /// Starts the back end on the folder `root`; `data` keeps the log. The
    /// thread ends when this is dropped.
    pub fn start(root: PathBuf, data: PathBuf) -> std::io::Result<Notes> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: wake_tx };
        std::thread::Builder::new().name("notes".into()).spawn(move || run(root, data, cmds, out))?;
        Ok(Notes { tx, rx, wake })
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

/// The log: a line a thing done, no texts. Failing to write it is not worth
/// telling anyone.
struct Log(Option<std::fs::File>);

impl Log {
    fn open(dir: &Path) -> Log {
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join("log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX) {
            let _ = std::fs::rename(&path, dir.join("log.old"));
        }
        Log(std::fs::OpenOptions::new().create(true).append(true).open(path).ok())
    }

    fn line(&mut self, what: &str) {
        use std::io::Write;
        if let Some(f) = &mut self.0 {
            let _ = writeln!(f, "{} {what}", now());
        }
    }
}

/// Short and not reversible to a title: which note a log line is about.
fn tag(path: &str) -> String {
    format!("{:08x}", model::hash(path.as_bytes()) as u32)
}

struct Backend {
    store: Store,
    remote: Box<dyn sync::Remote>,
    log: Log,
    /// What was last told: paths, hashes, times and folders.
    told: Vec<(String, u64, i64)>,
}

impl Backend {
    fn root(&self) -> &Path {
        self.store.root()
    }

    fn scan(&mut self, force: bool, out: &Out) {
        let scan = self.store.scan();
        let sig: Vec<(String, u64, i64)> = scan.notes.iter().map(|n| (n.path.clone(), n.hash, n.modified)).chain(scan.trash.iter().map(|n| (format!("{}/{}", store::TRASH, n.path), n.hash, 0))).chain(scan.books.iter().map(|b| (format!("{b}/"), 0, 0))).collect();
        if force || sig != self.told {
            if !force {
                self.log.line(&format!("folder changed: {} notes, {} in the trash", scan.notes.len(), scan.trash.len()));
            }
            self.told = sig;
            out.send(Event::Notes { notes: scan.notes, trash: scan.trash, books: scan.books });
        }
    }

    fn handle(&mut self, cmd: Cmd, out: &Out) {
        let root = self.root().to_path_buf();
        match cmd {
            Cmd::Save { id, path, notebook, text, base } => {
                let result = store::save(&root, path.as_deref(), &notebook, &text, base);
                match &result {
                    Ok(s) => self.log.line(&format!("saved {}{}", tag(&s.path), if s.conflict { " (conflict, both versions kept)" } else { "" })),
                    Err(e) => self.log.line(&format!("save failed: {e}")),
                }
                out.send(Event::Saved { id, result: result.map_err(|e| e.to_string()) });
            }
            Cmd::Trash(path) => {
                let r = store::trash(&root, &path);
                self.log.line(&format!("trash {}: {}", tag(&path), r.as_ref().map_or_else(|e| e.to_string(), |_| "ok".into())));
                out.send(Event::Moved { from: path, to: r.ok() });
            }
            Cmd::Restore(path) => {
                let r = store::restore(&root, &path);
                self.log.line(&format!("restore {}: {}", tag(&path), r.as_ref().map_or_else(|e| e.to_string(), |_| "ok".into())));
                out.send(Event::Moved { from: path, to: r.ok() });
            }
            Cmd::Purge(path) => {
                let r = store::purge(&root, &path);
                self.log.line(&format!("purge {}: {}", tag(&path), r.as_ref().map_or_else(|e| e.to_string(), |_| "ok".into())));
                if let Err(e) = r {
                    out.send(Event::Notice(format!("not deleted: {e}")));
                }
            }
            Cmd::Move { path, notebook } => {
                let r = store::relocate(&root, &path, &notebook);
                self.log.line(&format!("move {}: {}", tag(&path), r.as_ref().map_or_else(|e| e.to_string(), |_| "ok".into())));
                if let Err(e) = &r {
                    out.send(Event::Notice(format!("not moved: {e}")));
                }
                out.send(Event::Moved { from: path, to: r.ok() });
            }
            Cmd::Sync => match self.remote.sync(&root) {
                Ok(report) => {
                    self.log.line(&format!("sync with {}: {}", self.remote.name(), if report.is_empty() { "nothing to say" } else { "done" }));
                    if !report.is_empty() {
                        out.send(Event::Notice(report));
                    }
                }
                Err(e) => {
                    self.log.line(&format!("sync with {} failed", self.remote.name()));
                    out.send(Event::Notice(e));
                }
            },
        }
        self.scan(true, out);
    }
}

fn run(root: PathBuf, data: PathBuf, cmds: Receiver<Cmd>, out: Out) {
    let mut log = Log::open(&data);
    let store = match Store::open(root) {
        Ok(s) => s,
        Err(e) => {
            log.line(&format!("the folder does not open: {e}"));
            return out.send(Event::Notice(format!("the notes folder does not open: {e}")));
        }
    };
    log.line("start");
    let mut b = Backend { store, remote: Box::new(sync::External), log, told: Vec::new() };
    b.scan(true, &out);
    loop {
        match cmds.recv_timeout(POLL) {
            Ok(cmd) => b.handle(cmd, &out),
            Err(RecvTimeoutError::Timeout) => b.scan(false, &out),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    b.log.line("stop");
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::tests::Dir;

    fn wait(n: &Notes) -> Vec<Event> {
        for _ in 0..100 {
            let ev = n.take();
            if !ev.is_empty() {
                return ev;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Vec::new()
    }

    #[test]
    fn the_thread_saves_tells_and_logs_without_texts() {
        let d = Dir::new("thread");
        let (root, data) = (d.0.join("Notes"), d.0.join("data"));
        let n = Notes::start(root.clone(), data.clone()).unwrap();
        assert!(matches!(wait(&n)[0], Event::Notes { .. }));
        n.send(Cmd::Save { id: 1, path: None, notebook: "Casa".into(), text: "# Segreto\nla password è 1234\n".into(), base: None });
        let mut ev = wait(&n);
        while !ev.iter().any(|e| matches!(e, Event::Notes { .. })) {
            ev.extend(wait(&n));
        }
        let Event::Saved { result: Ok(s), .. } = &ev[0] else { panic!("{ev:?}") };
        assert_eq!(s.path, "Casa/Segreto.md");
        let Some(Event::Notes { notes, books, .. }) = ev.into_iter().find(|e| matches!(e, Event::Notes { .. })) else { unreachable!() };
        assert_eq!((notes.len(), books), (1, vec!["Casa".to_string()]));
        std::fs::write(root.join("fuori.md"), "# Da fuori\n").unwrap();
        let ev = wait(&n);
        assert!(matches!(&ev[0], Event::Notes { notes, .. } if notes.len() == 2), "{ev:?}");
        let log = std::fs::read_to_string(data.join("log")).unwrap();
        assert!(log.contains("saved") && !log.contains("Segreto") && !log.contains("1234"));
    }
}

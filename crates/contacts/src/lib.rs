//! contacts' back end: the one address book (`model`, `store`), the numbers
//! it compares (`phone`), and a thread of its own that keeps it. The window
//! sends `Cmd`s and reads `Event`s, woken by a byte on a pipe, as with tg and
//! wa.
//!
//! Files, in `$XDG_DATA_HOME/davide-apps/contacts` (readable by the owner
//! only): `sources/<source>`, `local`, `synced` (see `store`).

pub mod model;
pub mod phone;
pub mod store;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub use model::{Book, Contact, Fields, Record};
use store::Store;

/// The data directory, `$XDG_DATA_HOME/davide-apps/contacts`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/contacts")
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// What the window asks for.
pub enum Cmd {
    /// A form saved: a new contact (`id` is `None`) or the changes to one.
    Save { id: Option<String>, form: Fields },
    Delete(String),
}

/// What the window is told.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The book as it is now, and when each source last gave its list.
    Book { contacts: Vec<Contact>, synced: Vec<(String, i64)> },
    /// The id a `Save` gave its contact.
    Saved(String),
    /// Something the person should know.
    Notice(String),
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

    fn book(&self, book: &Book) {
        self.send(Event::Book { contacts: book.merged(), synced: book.synced.iter().map(|(s, t)| (s.clone(), *t)).collect() });
    }
}

pub struct Contacts {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl Contacts {
    /// Starts the back end; `dir` keeps the book.
    pub fn start(dir: PathBuf) -> std::io::Result<Contacts> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        std::thread::Builder::new().name("contacts".into()).spawn(move || run(dir, cmds, out))?;
        Ok(Contacts { tx, rx, wake })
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

fn run(dir: PathBuf, cmds: Receiver<Cmd>, out: Out) {
    let (store, mut book) = match Store::open(&dir) {
        Ok(s) => s,
        Err(e) => return out.send(Event::Notice(format!("the book does not open: {e}"))),
    };
    out.book(&book);
    while let Ok(cmd) = cmds.recv() {
        let saved = match cmd {
            Cmd::Save { id, form } => book.edit(id.as_deref(), form, now()).map(|id| out.send(Event::Saved(id))).is_some(),
            Cmd::Delete(id) => {
                book.delete(&id, now());
                true
            }
        };
        if saved {
            if let Err(e) = store.save_local(&book) {
                out.send(Event::Notice(format!("not saved: {e}")));
            }
        }
        out.book(&book);
    }
}

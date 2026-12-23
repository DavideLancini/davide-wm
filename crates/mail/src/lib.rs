//! mail's back end: the accounts (`config`), their IMAP and SMTP clients
//! (`imap`, `smtp` over `net`), MIME and HTML to text (`mime`, `html`), the
//! Maildir cache (`store`), the writing of mail (`compose`), OAuth 2.0
//! (`oauth`) and the secrets (`secret`), driven by `backend` on a thread of its
//! own. The window sends `Cmd`s and reads `Event`s, woken by a byte on a
//! pipe, as with tg, wa and contacts.
//!
//! Files: the accounts in `~/.config/davide-apps/mail`; the cache in
//! `~/.local/share/davide-apps/mail` (owner only). What the back end does goes
//! to the journal (`journalctl -t davide-mail`).

/// Our own line in the journal (`journalctl -t davide-mail`): what the back
/// end (or the window) did, never a message's text.
#[doc(hidden)]
pub use ::log as __log;

#[macro_export]
macro_rules! note {
    ($($t:tt)*) => { $crate::__log::info!(target: "mail", $($t)*) };
}

pub mod backend;
pub mod compose;
pub mod config;
pub mod html;
pub mod imap;
pub mod import;
pub mod mime;
pub mod model;
pub mod net;
pub mod nss;
pub mod oauth;
pub mod secret;
pub mod smtp;
pub mod store;
pub mod util;

#[cfg(test)]
mod mock;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub use backend::{AccountInfo, Backend, Cmd, Event, Kind, Need, Shown, To};
pub use compose::Draft;
pub use model::{Addr, Flags, Folder, Header, Role};

pub use config::dir;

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

pub struct Mail {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl Mail {
    /// Starts the back end; `dir` keeps the cache and the log.
    pub fn start(dir: PathBuf) -> std::io::Result<Mail> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        let again = tx.clone();
        store::private_dir(&dir)?;
        std::thread::Builder::new().name("mail".into()).spawn(move || run(dir, cmds, again, out))?;
        Ok(Mail { tx, rx, wake })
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

fn run(dir: PathBuf, cmds: Receiver<Cmd>, again: Sender<Cmd>, out: Out) {
    note!("start: pid {}", std::process::id());
    let mut b = match Backend::open(&config::path(), &dir, Box::new(secret::SecretService), ::contacts::dir(), again) {
        Ok(b) => b,
        Err(e) => return out.send(Event::Notice(format!("la posta non si apre: {e}"))),
    };
    let mut emit = |e: Event| out.send(e);
    b.start(&mut emit);
    while let Ok(cmd) = cmds.recv() {
        let quit = matches!(cmd, Cmd::Quit);
        b.handle(cmd, &mut emit);
        if quit {
            break;
        }
    }
    note!("stop");
}

impl Drop for Mail {
    /// The thread ends after the commands already sent (a message being sent is sent).
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
    }
}

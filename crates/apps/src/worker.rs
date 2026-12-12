//! Work that may block (disk, D-Bus, thumbnails) runs on threads of its own;
//! results come back through a channel, with a byte on a pipe to wake the
//! event loop.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::client::Job;

/// Runs jobs giving `D`s.
pub struct Worker<D> {
    tx: Sender<D>,
    rx: Receiver<D>,
    wake: (OwnedFd, OwnedFd),
}

impl<D: Send + 'static> Worker<D> {
    pub fn new() -> std::io::Result<Worker<D>> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (tx, rx) = channel();
        Ok(Worker { tx, rx, wake: unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) } })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.0.as_raw_fd()
    }

    pub fn run(&self, job: Job<D>) {
        let tx = self.tx.clone();
        let wake = self.wake.1.as_raw_fd();
        // Joined by nobody: the result arrives over the channel.
        let spawned = std::thread::Builder::new().name("job".into()).spawn(move || {
            let _ = tx.send(job());
            unsafe { libc::write(wake, b"x".as_ptr().cast(), 1) };
        });
        if let Err(e) = spawned {
            log!("cannot start a job: {e}");
        }
    }

    /// Results ready so far.
    pub fn take(&self) -> Vec<D> {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.wake.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
        self.rx.try_iter().collect()
    }
}

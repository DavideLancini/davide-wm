//! A scripted engine for the window's tests: it records the commands the
//! window sends and hands out the updates a test queued.

use std::os::fd::RawFd;

use super::engine::*;
use super::skin::{ChatSkin, TELEGRAM};

pub struct FakeEngine {
    pub caps: Caps,
    pub sent: Vec<Command>,
    pub queued: Vec<Update>,
    pub running: bool,
}

impl FakeEngine {
    pub fn new(caps: Caps) -> FakeEngine {
        FakeEngine { caps, sent: Vec::new(), queued: Vec::new(), running: false }
    }

    /// The commands sent since last asked.
    pub fn take_sent(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.sent)
    }
}

impl Engine for FakeEngine {
    const SKIN: &'static ChatSkin = &TELEGRAM;

    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn start(&mut self) -> std::io::Result<()> {
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) {
        self.running = false;
    }

    fn running(&self) -> bool {
        self.running
    }

    fn fds(&self) -> Vec<RawFd> {
        Vec::new()
    }

    fn poll(&mut self, out: &mut Vec<Update>) {
        out.append(&mut self.queued);
    }

    fn send(&mut self, cmd: Command) {
        self.sent.push(cmd);
    }

    fn cache_dir(&self) -> std::path::PathBuf {
        std::env::temp_dir().join("chatkit-test")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fake_records_commands_and_replays_updates() {
        let mut e = FakeEngine::new(Caps::default());
        e.send(Command::Chats);
        e.queued.push(Update::Note("x".into()));
        let mut out = Vec::new();
        e.poll(&mut out);
        assert_eq!((e.take_sent(), out), (vec![Command::Chats], vec![Update::Note("x".into())]));
    }
}

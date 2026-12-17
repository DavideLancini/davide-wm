//! wa's back end: WhatsApp, as a linked device, by `whatsapp-rust` on a tokio
//! runtime in a thread of its own. The window sends `Cmd`s and reads
//! `Event`s, woken by a byte on a pipe, as with tg. Whatever the account
//! sends goes through the `governor` first.

pub mod governor;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use whatsapp_rust::prelude::*;
use whatsapp_rust::types::events::Event as Wa;

use governor::{Governor, Kind, Verdict};

/// What the window asks for.
pub enum Cmd {
    /// A text message the person wrote.
    Send { chat: String, text: String },
    /// Disconnect and forget the pairing.
    LogOut,
}

/// What the window is told.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// Reaching WhatsApp.
    Connecting,
    /// The pairing code to show as a QR image: scan it from the phone's
    /// "linked devices".
    Qr(String),
    /// Paired, loading what the phone sends.
    Paired,
    /// Connected and in step.
    Ready,
    /// The connection dropped; the library reconnects.
    Offline,
    /// The phone unlinked this device, or the session ended.
    LoggedOut,
    /// A message, ours (from another device of the account) or theirs.
    Message { chat: String, from: String, name: String, text: String, time: i64, id: String, mine: bool },
    /// WhatsApp banned the number for a while: nothing is sent until it ends.
    Banned { seconds: u64 },
    /// A call was refused by the governor or failed.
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
}

pub struct Wa_ {
    tx: UnboundedSender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

/// The connection, on its thread.
pub use Wa_ as WhatsApp;

impl WhatsApp {
    /// Starts the back end; `dir` keeps the session (the account's keys),
    /// readable by the owner only.
    pub fn start(dir: PathBuf) -> std::io::Result<WhatsApp> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = unbounded_channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        std::thread::Builder::new().name("wa".into()).spawn(move || rt.block_on(run(dir, cmds, out)))?;
        Ok(WhatsApp { tx, rx, wake })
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

/// The text a message carries, if it is text.
fn text_of(m: &whatsapp_rust::waproto::whatsapp::Message) -> Option<String> {
    m.conversation.clone().or_else(|| m.extended_text_message.text.clone())
}

async fn run(dir: PathBuf, mut cmds: UnboundedReceiver<Cmd>, out: Out) {
    use std::os::unix::fs::DirBuilderExt;
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
    out.send(Event::Connecting);
    let out = Arc::new(out);
    let sink = out.clone();
    let store = match SqliteStore::open(dir.join("whatsapp.db").to_string_lossy().as_ref()).await {
        Ok(s) => s,
        Err(e) => return out.send(Event::Notice(format!("storage: {e}"))),
    };
    let built = Bot::builder()
        .with_backend(store)
        .on_event(move |ev, _client| {
            let sink = sink.clone();
            async move {
                match &*ev {
                    Wa::PairingQrCode(qr) => sink.send(Event::Qr(qr.code.clone())),
                    Wa::PairSuccess(_) => sink.send(Event::Paired),
                    Wa::Connected(_) => sink.send(Event::Ready),
                    Wa::Disconnected(_) => sink.send(Event::Offline),
                    Wa::LoggedOut(_) => sink.send(Event::LoggedOut),
                    Wa::TemporaryBan(b) => sink.send(Event::Banned { seconds: b.expire.as_secs() }),
                    Wa::Messages(batch) => {
                        for m in batch.iter() {
                            let Some(text) = text_of(&m.message) else { continue };
                            let info = &m.info;
                            sink.send(Event::Message {
                                chat: info.source.chat.to_string(),
                                from: info.source.sender.to_string(),
                                name: info.push_name.to_string(),
                                text,
                                time: info.timestamp.as_secs(),
                                id: info.id.to_string(),
                                mine: info.source.is_from_me,
                            });
                        }
                    }
                    _ => {}
                }
            }
        })
        .build()
        .await;
    let bot = match built {
        Ok(b) => b,
        Err(e) => return out.send(Event::Notice(format!("start: {e}"))),
    };
    let client = bot.client();
    let mut gov = Governor::new();
    let main = bot.run();
    tokio::pin!(main);
    loop {
        tokio::select! {
            _ = &mut main => return,
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { let _ = client.shutdown().await; return };
                match cmd {
                    Cmd::Send { chat, text } => {
                        match gov.ask(Kind::Message, Instant::now()) {
                            Verdict::Now => {}
                            Verdict::After(d) => {
                                tokio::time::sleep(d).await;
                                let _ = gov.ask(Kind::Message, Instant::now());
                            }
                            Verdict::Refused => {
                                out.send(Event::Notice("troppi messaggi in poco tempo: aspetta un minuto".into()));
                                continue;
                            }
                        }
                        match chat.parse::<Jid>() {
                            Ok(jid) => {
                                if let Err(e) = client.send_text(jid, text).await {
                                    out.send(Event::Notice(format!("invio: {e}")));
                                }
                            }
                            Err(e) => out.send(Event::Notice(format!("chat {chat}: {e}"))),
                        }
                    }
                    Cmd::LogOut => {
                        let _ = client.logout().await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unpaired session reaches WhatsApp and is given a QR code to scan.
    /// Needs the network and touches no account (a fresh store): run with
    /// `cargo test -p wa -- --ignored`.
    #[test]
    #[ignore]
    fn an_unpaired_session_gets_a_qr_code() {
        let dir = std::env::temp_dir().join(format!("wa-test-{}", std::process::id()));
        let wa = WhatsApp::start(dir.clone()).unwrap();
        let end = Instant::now() + std::time::Duration::from_secs(30);
        let mut qr = None;
        while qr.is_none() && Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(200));
            for e in wa.take() {
                eprintln!("{e:?}");
                if let Event::Qr(code) = e {
                    qr = Some(code);
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
        let code = qr.expect("a QR code within 30 s");
        assert!(code.split(',').count() >= 3, "ref,key,key,...: {code}");
    }
}

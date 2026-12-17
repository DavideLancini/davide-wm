//! wa's back end: WhatsApp, as a linked device, by `whatsapp-rust` on a tokio
//! runtime in a thread of its own. The window sends `Cmd`s and reads
//! `Event`s, woken by a byte on a pipe, as with tg. Whatever the account
//! sends goes through the `governor` first; what comes in is kept by the
//! `store`, since the servers keep nothing for a linked device.
//!
//! Files, in the directory given to `start` (readable by the owner only):
//! `whatsapp.db` (the library's: the account's keys, the session), and the
//! store's (`chats`, `names`, `messages/`).

pub mod governor;
pub mod store;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use whatsapp_rust::prelude::*;
use whatsapp_rust::types::events::Event as Wa;
use whatsapp_rust::waproto::whatsapp as proto;

use governor::{Governor, Kind, Verdict};
pub use store::{Chat, Msg};
use store::Store;

/// The data directory, `$XDG_DATA_HOME/davide-apps/wa`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/wa")
}

/// Messages sent to the window when a chat is opened.
const PAGE: usize = 80;

/// What the window asks for.
pub enum Cmd {
    /// A text message the person wrote.
    Send { chat: String, text: String },
    /// The chat is open: its latest messages, and its unread count back to
    /// zero here.
    Open(String),
    /// The person looked at the chat's new messages (the window is in front):
    /// the read receipts go out, at a human pace.
    Read(String),
    /// "typing…" in this chat.
    Typing(String),
    /// Disconnect and forget the pairing.
    LogOut,
}

/// What the window is told.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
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
    /// The connection ended for good (the QR codes ran out, WhatsApp closed
    /// it): a new start is the person's to ask for.
    Stopped,
    /// The chat list, as it is now.
    Chats(Vec<Chat>),
    /// A chat's latest messages, oldest first.
    History { chat: String, msgs: Vec<Msg> },
    /// A message that just arrived (or that this account sent elsewhere).
    Message(Msg),
    /// WhatsApp banned the number for a while: nothing is sent until it ends.
    Banned { seconds: u64 },
    /// Something the person should know: a call refused by the governor, a
    /// failure.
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

pub struct WhatsApp {
    tx: UnboundedSender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl WhatsApp {
    /// Starts the back end; `dir` keeps the session and the store.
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

/// What a message shows in a list or a bubble: its text, or a word for what
/// it carries. None for what is not a message to read (a reaction, an edit
/// notice, keys).
pub fn describe(m: &proto::Message) -> Option<String> {
    let caption = |c: &Option<String>, what: &str| match c.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => format!("{what} {c}"),
        None => what.to_string(),
    };
    if let Some(t) = m.conversation.clone().filter(|t| !t.is_empty()) {
        return Some(t);
    }
    if m.extended_text_message.is_set() {
        return m.extended_text_message.text.clone();
    }
    if m.image_message.is_set() {
        return Some(caption(&m.image_message.caption, "📷"));
    }
    if m.video_message.is_set() {
        return Some(caption(&m.video_message.caption, "🎬"));
    }
    if m.audio_message.is_set() {
        return Some(if m.audio_message.ptt.unwrap_or(false) { "🎤 Messaggio vocale".into() } else { "🎵 Audio".into() });
    }
    if m.document_message.is_set() {
        let name = m.document_message.file_name.clone().unwrap_or_else(|| "documento".into());
        return Some(format!("📄 {name}"));
    }
    if m.sticker_message.is_set() {
        return Some("Sticker".into());
    }
    if m.location_message.is_set() || m.live_location_message.is_set() {
        return Some("📍 Posizione".into());
    }
    if m.contact_message.is_set() {
        return Some(format!("👤 {}", m.contact_message.display_name.clone().unwrap_or_default()));
    }
    if m.poll_creation_message.is_set() {
        return Some(format!("📊 {}", m.poll_creation_message.name.clone().unwrap_or_default()));
    }
    None
}

fn jid_str(j: &Jid) -> String {
    j.to_string()
}

/// A history sync, kept: the chats with their names and flags, the messages.
fn keep_history(store: &mut Store, h: &proto::HistorySync) {
    for p in &h.pushnames {
        if let (Some(id), Some(name)) = (&p.id, &p.pushname) {
            store.set_name(id, name);
        }
    }
    for c in &h.conversations {
        let id = c.id.clone();
        let chat = store.chat_mut(&id);
        if let Some(n) = c.name.clone().or_else(|| c.display_name.clone()).filter(|n| !n.is_empty()) {
            chat.name = n;
        }
        chat.pinned = c.pinned.unwrap_or(0) > 0;
        chat.archived = c.archived.unwrap_or(false);
        chat.muted = c.mute_end_time.unwrap_or(0) > 0;
        chat.unread = c.unread_count.unwrap_or(0);
        let ts = c.conversation_timestamp.or(c.last_msg_timestamp).unwrap_or(0) as i64;
        if ts > chat.time {
            chat.time = ts;
        }
        for hm in &c.messages {
            let Some(w) = hm.message.as_option() else { continue };
            let Some(text) = w.message.as_option().and_then(describe) else { continue };
            let from_me = w.key.from_me.unwrap_or(false);
            let from = w.participant.clone().or_else(|| w.key.participant.clone()).unwrap_or_else(|| if from_me { String::new() } else { id.clone() });
            let m = Msg {
                id: w.key.id.clone().unwrap_or_default(),
                chat: id.clone(),
                name: if from_me { String::new() } else { w.push_name.clone().unwrap_or_else(|| store.name_of(&from)) },
                from,
                text,
                time: w.message_timestamp.unwrap_or(0) as i64,
                mine: from_me,
            };
            if !m.id.is_empty() {
                let _ = store.add(&m, false);
            }
        }
    }
}

async fn run(dir: PathBuf, mut cmds: UnboundedReceiver<Cmd>, out: Out) {
    use std::os::unix::fs::DirBuilderExt;
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
    out.send(Event::Connecting);
    let out = Arc::new(out);
    let store = match Store::open(&dir) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => return out.send(Event::Notice(format!("archivio: {e}"))),
    };
    let db = match SqliteStore::open(dir.join("whatsapp.db").to_string_lossy().as_ref()).await {
        Ok(s) => s,
        Err(e) => return out.send(Event::Notice(format!("sessione: {e}"))),
    };
    out.send(Event::Chats(store.lock().unwrap().chats()));
    let (sink, kept) = (out.clone(), store.clone());
    let built = Bot::builder()
        .with_backend(db)
        .on_event(move |ev, _client| {
            let (sink, store) = (sink.clone(), kept.clone());
            async move {
                match &*ev {
                    Wa::PairingQrCode(qr) => sink.send(Event::Qr(qr.code.clone())),
                    Wa::PairSuccess(_) => sink.send(Event::Paired),
                    Wa::Connected(_) => sink.send(Event::Ready),
                    Wa::Disconnected(_) => sink.send(Event::Offline),
                    Wa::LoggedOut(_) => sink.send(Event::LoggedOut),
                    Wa::TemporaryBan(b) => sink.send(Event::Banned { seconds: b.expire.as_secs() }),
                    Wa::HistorySync(h) => {
                        let Some(h) = h.get() else { return };
                        let mut s = store.lock().unwrap();
                        keep_history(&mut s, h);
                        s.trim();
                        let _ = s.flush();
                        sink.send(Event::Chats(s.chats()));
                    }
                    Wa::Messages(batch) => {
                        let mut s = store.lock().unwrap();
                        let mut news = Vec::new();
                        for m in batch.iter() {
                            let Some(text) = describe(&m.message) else { continue };
                            let info = &m.info;
                            let sender = jid_str(&info.source.sender);
                            let name = info.push_name.to_string();
                            if !info.source.is_from_me {
                                s.set_name(&sender, &name);
                            }
                            let msg = Msg {
                                id: info.id.to_string(),
                                chat: jid_str(&info.source.chat),
                                from: sender,
                                name,
                                text,
                                time: info.timestamp.as_secs(),
                                mine: info.source.is_from_me,
                            };
                            if s.add(&msg, true).unwrap_or(false) {
                                news.push(msg);
                            }
                        }
                        let _ = s.flush();
                        let chats = s.chats();
                        drop(s);
                        for m in news {
                            sink.send(Event::Message(m));
                        }
                        sink.send(Event::Chats(chats));
                    }
                    _ => {}
                }
            }
        })
        .build()
        .await;
    let bot = match built {
        Ok(b) => b,
        Err(e) => return out.send(Event::Notice(format!("avvio: {e}"))),
    };
    let client = bot.client();
    let mut gov = Governor::new();
    let main = bot.run();
    tokio::pin!(main);
    loop {
        tokio::select! {
            _ = &mut main => return out.send(Event::Stopped),
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { let _ = client.shutdown().await; return };
                match cmd {
                    Cmd::Send { chat, text } => {
                        if !allow(&mut gov, Kind::Message, true, &out).await {
                            continue;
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
                    Cmd::Open(chat) => {
                        let mut s = store.lock().unwrap();
                        let msgs = s.messages(&chat, PAGE);
                        if s.chat(&chat).is_some_and(|c| c.unread > 0) {
                            s.chat_mut(&chat).unread = 0;
                            let _ = s.flush();
                            out.send(Event::Chats(s.chats()));
                        }
                        out.send(Event::History { chat, msgs });
                    }
                    Cmd::Read(chat) => {
                        // Receipts for what the other side wrote last, not for
                        // the whole chat: one call, and only when the person
                        // is looking.
                        let (ids, sender): (Vec<String>, Option<String>) = {
                            let s = store.lock().unwrap();
                            let m: Vec<Msg> = s.messages(&chat, 20).into_iter().rev().filter(|m| !m.mine).take(5).collect();
                            (m.iter().map(|m| m.id.clone()).collect(), m.first().map(|m| m.from.clone()))
                        };
                        if ids.is_empty() || !allow(&mut gov, Kind::Receipt, false, &out).await {
                            continue;
                        }
                        let (Ok(jid), sender) = (chat.parse::<Jid>(), sender.and_then(|s| s.parse::<Jid>().ok())) else { continue };
                        let group = chat.ends_with("@g.us");
                        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                        let _ = client.mark_as_read(&jid, if group { sender.as_ref() } else { None }, &refs).await;
                    }
                    Cmd::Typing(chat) => {
                        if !allow(&mut gov, Kind::Typing, false, &out).await {
                            continue;
                        }
                        if let Ok(jid) = chat.parse::<Jid>() {
                            let _ = client.chatstate().send_composing(&jid).await;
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

/// Asks the governor; waits when it says to (for what the person asked
/// for), refuses otherwise.
async fn allow(gov: &mut Governor, kind: Kind, wait: bool, out: &Out) -> bool {
    match gov.ask(kind, Instant::now()) {
        Verdict::Now => true,
        Verdict::After(d) if wait => {
            tokio::time::sleep(d).await;
            let _ = gov.ask(kind, Instant::now());
            true
        }
        Verdict::After(_) => false,
        Verdict::Refused => {
            if wait {
                out.send(Event::Notice("troppi messaggi in poco tempo: aspetta un minuto".into()));
            }
            false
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

    /// A second start in the same directory, after the first was dropped
    /// (what Enter does after the QR codes ran out), gets a QR code again.
    #[test]
    #[ignore]
    fn a_restart_gets_a_qr_code_again() {
        let dir = std::env::temp_dir().join(format!("wa-restart-{}", std::process::id()));
        for round in 0..3 {
            let wa = WhatsApp::start(dir.clone()).unwrap();
            let end = Instant::now() + std::time::Duration::from_secs(30);
            let mut got = false;
            while !got && Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(200));
                for e in wa.take() {
                    eprintln!("round {round}: {e:?}");
                    got |= matches!(e, Event::Qr(_));
                }
            }
            assert!(got, "round {round}: no QR within 30 s");
            drop(wa);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn messages_are_described() {
        let mut text = proto::Message::default();
        text.conversation = Some("ciao".into());
        assert_eq!(describe(&text).as_deref(), Some("ciao"));
        assert_eq!(describe(&proto::Message::default()), None);
    }
}

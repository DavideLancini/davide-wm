//! wa's back end: WhatsApp, as a linked device, by `whatsapp-rust` on a tokio
//! runtime in a thread of its own. The window sends `Cmd`s and reads
//! `Event`s, woken by a byte on a pipe, as with tg. Whatever the account
//! sends goes through the `governor` first; what comes in is kept by the
//! `store`, since the servers keep nothing for a linked device.
//!
//! Files, in the directory given to `start` (readable by the owner only):
//! `whatsapp.db` (the library's: the account's keys, the session), the
//! store's (`chats`, `names`, `messages/`) and `wa.log` (what was done, never
//! a message's text).

pub mod governor;
pub mod log;
pub mod store;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use whatsapp_rust::prelude::*;
use whatsapp_rust::types::events::Event as Wa;
use whatsapp_rust::waproto::whatsapp as proto;

use governor::{Governor, Kind, Verdict};
pub use store::{Chat, Msg};
use store::Store;

/// A call to the library never waits longer than this: a send that hangs is
/// a failure to show, not a silence.
const CALL_LIMIT: Duration = Duration::from_secs(45);

/// The data directory, `$XDG_DATA_HOME/davide-apps/wa`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/wa")
}

/// The names the address book (the contacts app) knows for numbers we have no
/// name for; read again when the file changes.
fn names_file(dir: &std::path::Path) -> PathBuf {
    dir.parent().unwrap_or(dir).join("contacts/export/wa")
}

/// Takes the address book's names if its file changed since `seen`; true when
/// it did.
fn import_names(store: &Mutex<Store>, path: &std::path::Path, seen: &mut Option<std::time::SystemTime>) -> bool {
    let Some(mtime) = std::fs::metadata(path).and_then(|m| m.modified()).ok() else { return false };
    if *seen == Some(mtime) {
        return false;
    }
    *seen = Some(mtime);
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let mut s = store.lock().unwrap();
    s.import_names(&text);
    flush(&mut s);
    note!("names: read {} lines from {}", text.lines().count(), path.display());
    true
}

/// How often the address book's file is looked at.
const NAMES_EVERY: Duration = Duration::from_secs(180);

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

impl Cmd {
    /// For the log: the kind and the chat, the text's length only.
    fn describe(&self) -> String {
        match self {
            Cmd::Send { chat, text } => format!("Send {chat} ({} chars)", text.chars().count()),
            Cmd::Open(c) => format!("Open {c}"),
            Cmd::Read(c) => format!("Read {c}"),
            Cmd::Typing(c) => format!("Typing {c}"),
            Cmd::LogOut => "LogOut".into(),
        }
    }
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
    /// The governor refused (`refused`) or slowed down a call: `what` is
    /// held back for `wait_ms`.
    Limit { what: String, wait_ms: u64, refused: bool },
    /// The message was not sent (the reason says why): its text goes back to
    /// the composer.
    SendFailed { chat: String, text: String, reason: String },
    /// A message left (it shows in the chat as a message of ours).
    Sent,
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
        match &e {
            Event::Chats(c) => note!("to window: Chats ({})", c.len()),
            Event::History { chat, msgs } => note!("to window: History {chat} ({} messages)", msgs.len()),
            Event::Message(m) => note!("to window: Message {} in {} (mine {}, {} chars)", m.id, m.chat, m.mine, m.text.chars().count()),
            Event::SendFailed { chat, text, reason } => note!("to window: SendFailed {chat} ({} chars): {reason}", text.chars().count()),
            Event::Qr(_) => note!("to window: Qr"),
            e => note!("to window: {e:?}"),
        }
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
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
        log::init(&dir);
        note!("start in {}", dir.display());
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
        note!("from window: {}", cmd.describe());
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
/// Returns how many messages were new.
fn keep_history(store: &mut Store, h: &proto::HistorySync) -> usize {
    let mut kept = 0;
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
                match store.add(&m, false) {
                    Ok(new) => kept += new as usize,
                    Err(e) => note!("store: add failed for {}: {e}", m.chat),
                }
            }
        }
    }
    kept
}

/// Writes the store out, saying so in the log when it cannot.
fn flush(s: &mut Store) {
    if let Err(e) = s.flush() {
        note!("store: flush failed: {e}");
    }
}

async fn run(dir: PathBuf, mut cmds: UnboundedReceiver<Cmd>, out: Out) {
    out.send(Event::Connecting);
    let out = Arc::new(out);
    let store = match Store::open(&dir) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => {
            note!("store: open failed: {e}");
            return out.send(Event::Notice(format!("archivio: {e}")));
        }
    };
    let db = match SqliteStore::open(dir.join("whatsapp.db").to_string_lossy().as_ref()).await {
        Ok(s) => s,
        Err(e) => {
            note!("session: open failed: {e}");
            return out.send(Event::Notice(format!("sessione: {e}")));
        }
    };
    let (names, mut names_seen) = (names_file(&dir), None);
    import_names(&store, &names, &mut names_seen);
    out.send(Event::Chats(store.lock().unwrap().chats()));
    let mut names_tick = tokio::time::interval(NAMES_EVERY);
    names_tick.tick().await;
    let gov = Arc::new(Mutex::new(Governor::new()));
    let (sink, kept, limits) = (out.clone(), store.clone(), gov.clone());
    let built = Bot::builder()
        .with_backend(db)
        .on_event(move |ev, _client| {
            let (sink, store, gov) = (sink.clone(), kept.clone(), limits.clone());
            async move {
                note!("library event: {:?}", ev.kind());
                match &*ev {
                    Wa::PairingQrCode(qr) => sink.send(Event::Qr(qr.code.clone())),
                    Wa::PairSuccess(_) => sink.send(Event::Paired),
                    Wa::Connected(_) => {
                        gov.lock().unwrap().unban();
                        sink.send(Event::Ready)
                    }
                    Wa::Disconnected(d) => {
                        note!("disconnected: {:?}", d.reason);
                        sink.send(Event::Offline)
                    }
                    Wa::LoggedOut(l) => {
                        note!("logged out: {l:?}");
                        sink.send(Event::LoggedOut)
                    }
                    Wa::TemporaryBan(b) => {
                        note!("temporary ban: {:?} for {} s ({:?})", b.code, b.expire.as_secs(), b.message);
                        gov.lock().unwrap().ban(Instant::now() + b.expire);
                        sink.send(Event::Banned { seconds: b.expire.as_secs() })
                    }
                    Wa::ConnectFailure(f) => {
                        note!("connect failure: {:?} ({:?})", f.reason, f.message);
                        sink.send(Event::Notice(format!("connessione rifiutata: {:?}", f.reason)))
                    }
                    Wa::StreamError(e) => {
                        note!("stream error: {}", e.code);
                        sink.send(Event::Notice(format!("errore di flusso: {}", e.code)))
                    }
                    Wa::StreamReplaced(_) => sink.send(Event::Notice("sessione aperta altrove: questa è stata chiusa".into())),
                    Wa::ClientOutdated(_) => sink.send(Event::Notice("WhatsApp rifiuta questa versione del client".into())),
                    Wa::ServerAck(a) => {
                        note!("server ack: {} {:?} from {:?} error {:?}", a.id, a.class, a.from, a.error);
                        if let Some(code) = &a.error {
                            sink.send(Event::Notice(format!("il server ha rifiutato un invio (codice {code})")));
                        }
                    }
                    Wa::HistorySync(h) => {
                        let Some(h) = h.get() else { return };
                        let mut s = store.lock().unwrap();
                        let kept = keep_history(&mut s, h);
                        note!("history sync: type {:?}, {} conversations, {} messages kept", h.sync_type, h.conversations.len(), kept);
                        s.trim();
                        flush(&mut s);
                        sink.send(Event::Chats(s.chats()));
                    }
                    Wa::Messages(batch) => {
                        let mut s = store.lock().unwrap();
                        let mut news = Vec::new();
                        for m in batch.iter() {
                            let info = &m.info;
                            let Some(text) = describe(&m.message) else {
                                note!("message {} in {}: nothing to show (from me {})", info.id, info.source.chat, info.source.is_from_me);
                                continue;
                            };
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
                            let new = match s.add(&msg, true) {
                                Ok(n) => n,
                                Err(e) => {
                                    note!("store: add failed for {}: {e}", msg.chat);
                                    false
                                }
                            };
                            note!("message {} in {}: from me {}, {} chars, {}", msg.id, msg.chat, msg.mine, msg.text.chars().count(), if new { "kept" } else { "already known" });
                            if new {
                                news.push(msg);
                            }
                        }
                        note!("message batch: {} in the batch, {} new", batch.len(), news.len());
                        flush(&mut s);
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
        Err(e) => {
            note!("bot: build failed: {e}");
            return out.send(Event::Notice(format!("avvio: {e}")));
        }
    };
    let client = bot.client();
    let main = bot.run();
    tokio::pin!(main);
    note!("running");
    // The library's own loop runs on this task, polled by `main`: a command
    // waiting for the server inside this loop would stop it from ever
    // answering. Each command is a task of its own.
    loop {
        tokio::select! {
            _ = &mut main => {
                note!("the library's loop ended");
                return out.send(Event::Stopped);
            }
            _ = names_tick.tick() => {
                if import_names(&store, &names, &mut names_seen) {
                    out.send(Event::Chats(store.lock().unwrap().chats()));
                }
            }
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else {
                    note!("window gone: shutting down");
                    let _ = client.shutdown().await;
                    return;
                };
                tokio::spawn(handle(cmd, client.clone(), store.clone(), gov.clone(), out.clone()));
            }
        }
    }
}

/// A call to the library, in the log: its start, how it ended and how long
/// it took; ended with an error if it took longer than `CALL_LIMIT`.
async fn call<T, E: std::fmt::Display + std::fmt::Debug>(what: &str, chat: &str, f: impl std::future::Future<Output = Result<T, E>>) -> Result<T, String> {
    let t = Instant::now();
    note!("call {what} {chat}: start");
    let r = tokio::time::timeout(CALL_LIMIT, f).await;
    let ms = t.elapsed().as_millis();
    match r {
        Ok(Ok(v)) => {
            note!("call {what} {chat}: ok in {ms} ms");
            Ok(v)
        }
        Ok(Err(e)) => {
            note!("call {what} {chat}: failed in {ms} ms: {e} ({e:?})");
            Err(e.to_string())
        }
        Err(_) => {
            note!("call {what} {chat}: no answer after {ms} ms");
            Err(format!("nessuna risposta dopo {} s", CALL_LIMIT.as_secs()))
        }
    }
}

/// One command, away from the loop.
async fn handle(cmd: Cmd, client: Arc<Client>, store: Arc<Mutex<Store>>, gov: Arc<Mutex<Governor>>, out: Arc<Out>) {
    match cmd {
        Cmd::Send { chat, text } => {
            let fail = |reason: String| {
                note!("send to {chat} ({} chars) not sent: {reason}", text.chars().count());
                out.send(Event::SendFailed { chat: chat.clone(), text: text.clone(), reason });
            };
            if let Err(reason) = allow(&gov, Kind::Message, true, &out).await {
                return fail(reason);
            }
            let jid = match chat.parse::<Jid>() {
                Ok(j) => j,
                Err(e) => return fail(format!("indirizzo della chat non valido: {e}")),
            };
            match call("send_text", &chat, client.send_text(jid, text.clone())).await {
                Ok(sent) => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
                    let m = Msg { id: sent.message_id.to_string(), chat: chat.clone(), from: String::new(), name: String::new(), text: text.clone(), time: now, mine: true };
                    let mut s = store.lock().unwrap();
                    let new = s.add(&m, false).unwrap_or_else(|e| {
                        note!("store: add failed for {chat}: {e}");
                        false
                    });
                    flush(&mut s);
                    let chats = s.chats();
                    drop(s);
                    if new {
                        out.send(Event::Message(m));
                        out.send(Event::Chats(chats));
                    }
                    out.send(Event::Sent);
                }
                Err(e) => fail(e),
            }
        }
        Cmd::Open(chat) => {
            let mut s = store.lock().unwrap();
            let msgs = s.messages(&chat, PAGE);
            if s.chat(&chat).is_none() {
                note!("open {chat}: not in the store");
            }
            if s.chat(&chat).is_some_and(|c| c.unread > 0) {
                s.chat_mut(&chat).unread = 0;
                flush(&mut s);
                out.send(Event::Chats(s.chats()));
            }
            out.send(Event::History { chat, msgs });
        }
        Cmd::Read(chat) => {
            // Receipts for what the other side wrote last, not for the whole
            // chat: one call, and only when the person is looking.
            let (ids, sender): (Vec<String>, Option<String>) = {
                let s = store.lock().unwrap();
                let m: Vec<Msg> = s.messages(&chat, 20).into_iter().rev().filter(|m| !m.mine).take(5).collect();
                (m.iter().map(|m| m.id.clone()).collect(), m.first().map(|m| m.from.clone()))
            };
            if ids.is_empty() {
                note!("read {chat}: nothing to mark");
                return;
            }
            if let Err(reason) = allow(&gov, Kind::Receipt, false, &out).await {
                note!("read {chat}: skipped: {reason}");
                return;
            }
            let (Ok(jid), sender) = (chat.parse::<Jid>(), sender.and_then(|s| s.parse::<Jid>().ok())) else {
                note!("read {chat}: address not valid");
                return;
            };
            let group = chat.ends_with("@g.us");
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            let _ = call("mark_as_read", &chat, client.mark_as_read(&jid, if group { sender.as_ref() } else { None }, &refs)).await;
        }
        Cmd::Typing(chat) => {
            if let Err(reason) = allow(&gov, Kind::Typing, false, &out).await {
                note!("typing {chat}: skipped: {reason}");
                return;
            }
            if let Ok(jid) = chat.parse::<Jid>() {
                let _ = call("send_composing", &chat, client.chatstate().send_composing(&jid)).await;
            }
        }
        Cmd::LogOut => {
            note!("logout: start");
            let r = client.logout().await;
            note!("logout: {r:?}");
        }
    }
}

/// Asks the governor; waits when it says to (for what the person asked
/// for), refuses otherwise. The window is told of every delay and refusal;
/// the error is the reason, for the person.
async fn allow(gov: &Mutex<Governor>, kind: Kind, wait: bool, out: &Out) -> Result<(), String> {
    let limit = |wait: Duration, refused: bool| out.send(Event::Limit { what: kind.label().into(), wait_ms: wait.as_millis() as u64, refused });
    loop {
        let verdict = gov.lock().unwrap().ask(kind, Instant::now());
        note!("governor {kind:?}: {verdict:?}");
        match verdict {
            Verdict::Now => return Ok(()),
            Verdict::After(d) if wait => {
                limit(d, false);
                tokio::time::sleep(d).await;
            }
            Verdict::After(d) => return Err(format!("troppo presto, ancora {} ms", d.as_millis())),
            Verdict::Refused(d) => {
                limit(d, true);
                return Err(format!("limite {}: riprova tra {} s", kind.label(), d.as_secs() + 1));
            }
            Verdict::Banned(d) => return Err(format!("numero sospeso da WhatsApp, ancora {} min", d.as_secs().div_ceil(60))),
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
    fn every_kind_of_chat_address_parses() {
        for j in ["39333111222@s.whatsapp.net", "39333111222:12@s.whatsapp.net", "1203630@g.us", "123456789012345@lid", "123456789012345:3@lid"] {
            assert!(j.parse::<Jid>().is_ok(), "{j}");
        }
    }

    #[test]
    fn messages_are_described() {
        let mut text = proto::Message::default();
        text.conversation = Some("ciao".into());
        assert_eq!(describe(&text).as_deref(), Some("ciao"));
        assert_eq!(describe(&proto::Message::default()), None);
    }
}

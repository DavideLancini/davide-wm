//! wa's back end: WhatsApp, as a linked device, by `whatsapp-rust` on a tokio
//! runtime in a thread of its own. The window sends `Cmd`s and reads
//! `Event`s, woken by a byte on a pipe, as with tg. Whatever the account
//! sends goes through the `governor` first; what comes in is kept by the
//! `store`, since the servers keep nothing for a linked device.
//!
//! Files, in the directory given to `start` (readable by the owner only):
//! `whatsapp.db` (the library's: the account's keys, the session) and the
//! store's (`chats`, `names`, `messages/`). What was done goes to the journal
//! (`journalctl -t davide-wa`), never a message's text.

/// Our own line in the journal (`journalctl -t davide-wa`): what the back
/// end (or the window) did, never a message's text.
#[doc(hidden)]
pub use ::log as __log;

#[macro_export]
macro_rules! note {
    ($($t:tt)*) => { $crate::__log::info!(target: "wa", $($t)*) };
}

/// A recoverable trouble in the journal (priority warning).
#[macro_export]
macro_rules! note_warn {
    ($($t:tt)*) => { $crate::__log::warn!(target: "wa", $($t)*) };
}

/// A failure in the journal (priority err).
#[macro_export]
macro_rules! note_err {
    ($($t:tt)*) => { $crate::__log::error!(target: "wa", $($t)*) };
}

pub mod avatars;
pub mod check;
pub mod governor;
pub mod media;
pub mod outbox;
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

use governor::{Kind, Prio, Scheduler, Turn, Verdict};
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

/// The day's copy of the store, if it is not made yet.
fn back_up(dir: &std::path::Path) {
    match check::backup(dir) {
        Ok(true) => note!("backup: today's copy of the store made"),
        Ok(false) => {}
        Err(e) => note_err!("backup: failed: {e}"),
    }
}

/// How often the address book's file is looked at.
const NAMES_EVERY: Duration = Duration::from_secs(180);

/// This device was unlinked from here: the end of the library's loop is a
/// logout, not a connection that dropped.
static LOGGED_OUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Did the loop end because the server (or the phone) unlinked this device?
fn signed_out(reason: &RunCompletionReason) -> bool {
    match reason {
        RunCompletionReason::AutoReconnectDisabled { protocol_error: Some(ProtocolTerminalReason::ConnectFailure(f)), .. } => f.is_logged_out(),
        RunCompletionReason::AutoReconnectDisabled { protocol_error: Some(ProtocolTerminalReason::Conflict(ConflictKind::DeviceRemoved)), .. } => true,
        _ => false,
    }
}

/// Deletes the library's session (its keys, `whatsapp.db` and what SQLite
/// keeps beside it) so that the next start is a new device with a QR code.
/// What is ours (`chats`, `names`, `messages/`...) is not touched.
fn wipe_session(dir: &std::path::Path) {
    for f in ["whatsapp.db", "whatsapp.db-wal", "whatsapp.db-shm", "whatsapp.db-journal"] {
        match std::fs::remove_file(dir.join(f)) {
            Ok(()) => note!("session: {f} deleted"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => note_err!("session: {f} not deleted: {e}"),
        }
    }
}

/// One look at the governor for what the program does on its own: yes (and it
/// is counted) or no, with nothing said to the window.
fn permit(gov: &Mutex<Scheduler>, kind: Kind) -> bool {
    let verdict = gov.lock().unwrap().ask(kind, Instant::now());
    note!("governor {kind:?}: {verdict:?}");
    verdict == Verdict::Now
}

/// A group the account was just put in: its name and its members, asked once
/// (quietly, at the Lookup budget's pace).
async fn fill_group(client: Arc<Client>, store: Arc<Mutex<Store>>, gov: Arc<Mutex<Scheduler>>, out: Arc<Out>, jid: Jid) {
    let chat = jid.to_string();
    if !ask_quietly(&gov, Kind::Lookup, &format!("group:{chat}"), Prio::Visible, &out).await {
        return;
    }
    let t = Instant::now();
    match tokio::time::timeout(CALL_LIMIT, client.groups().fetch_metadata(&jid)).await {
        Ok(Ok(meta)) => {
            note!("group {chat}: {} members, {} ms", meta.participants.len(), t.elapsed().as_millis());
            let mut s = store.lock().unwrap();
            if let Some(subject) = meta.subject.filter(|s| !s.is_empty()) {
                s.set_title(&chat, &subject);
            }
            s.set_members(&chat, meta.participants.len());
            if let Some(created) = meta.creation_time {
                let c = s.chat_mut(&chat);
                c.time = c.time.max(created as i64);
            }
            flush(&mut s);
            let chats = s.chats();
            drop(s);
            out.send(Event::Chats(chats));
        }
        Ok(Err(e)) => note!("group {chat}: info not got: {e} ({e:?})"),
        Err(_) => note!("group {chat}: info did not answer"),
    }
}

/// How a wait for a turn ended.
#[derive(Debug, PartialEq, Eq)]
enum Got {
    Go,
    /// Taken out of the queue (`Cmd::Cancel`): not wanted any more.
    Cancelled,
    /// The same request was already waiting: that one will do it.
    Merged,
}

/// A request that waited longer than this is real trouble, said as such.
const TROUBLE: Duration = Duration::from_secs(120);

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn key_hash(key: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish() & 0xffff_ffff
}

/// Tells the window how long `kind`'s queue is.
fn announce(gov: &Mutex<Scheduler>, kind: Kind, out: &Out) {
    let (waiting, eta) = {
        let g = gov.lock().unwrap();
        (g.loud_depth(kind), g.eta(kind, Instant::now()))
    };
    out.send(Event::Queue { what: kind.label().into(), waiting, eta_ms: eta.as_millis() as u64 });
}

/// Joins `kind`'s queue under `key` and waits for its turn: highest priority
/// first, then in order, at the kind's budget. Nothing is refused for being
/// too many; `loud` ones are shown in the window as "in coda".
async fn wait_turn(gov: &Mutex<Scheduler>, kind: Kind, key: &str, prio: Prio, loud: bool, out: &Out) -> Got {
    let ticket = {
        let mut g = gov.lock().unwrap();
        let t = g.enqueue(kind, key, prio, loud, Instant::now());
        note!("queue {kind:?} {:08x}: {} (depth {})", key_hash(key), if t.is_some() { "enqueued" } else { "merged" }, g.depth(kind));
        t
    };
    let Some(ticket) = ticket else { return Got::Merged };
    announce(gov, kind, out);
    let mut warned = false;
    loop {
        let (turn, waited) = {
            let mut g = gov.lock().unwrap();
            let now = Instant::now();
            let waited = g.waited(kind, ticket, now).unwrap_or_default();
            (g.poll(ticket, kind, now), waited)
        };
        match turn {
            Turn::Go => {
                note!("queue {kind:?} {:08x}: released after {} ms", key_hash(key), waited.as_millis());
                announce(gov, kind, out);
                return Got::Go;
            }
            Turn::Cancelled => {
                note!("queue {kind:?} {:08x}: cancelled after {} ms", key_hash(key), waited.as_millis());
                announce(gov, kind, out);
                return Got::Cancelled;
            }
            Turn::Wait(d) => {
                if !warned && waited > TROUBLE {
                    warned = true;
                    note_warn!("queue {kind:?} {:08x}: waiting for {} s", key_hash(key), waited.as_secs());
                    out.send(Event::Limit { what: kind.label().into(), wait_ms: waited.as_millis() as u64, refused: false });
                }
                tokio::time::sleep(d.min(Duration::from_secs(1))).await;
            }
        }
    }
}

/// A turn for something the person asked for, with nothing to merge with.
async fn queued(gov: &Mutex<Scheduler>, kind: Kind, prio: Prio, out: &Out) -> Result<(), String> {
    let key = format!("#{}", SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    match wait_turn(gov, kind, &key, prio, true, out).await {
        Got::Go => Ok(()),
        _ => Err("annullato".into()),
    }
}

/// A turn for the program's own errand, quietly (pictures, group details).
async fn ask_quietly(gov: &Mutex<Scheduler>, kind: Kind, key: &str, prio: Prio, out: &Out) -> bool {
    wait_turn(gov, kind, key, prio, false, out).await == Got::Go
}

/// Asks the phone for a chat's latest messages again, for their media.
async fn refresh_descriptors(client: &Arc<Client>, store: &Mutex<Store>, gov: &Mutex<Scheduler>, shared: &Shared, out: &Out, chat: &str) {
    let newest = store.lock().unwrap().messages(chat, 1).into_iter().next();
    let Some(newest) = newest else { return };
    let Ok(jid) = chat.parse::<Jid>() else { return };
    if !ask_quietly(gov, Kind::Lookup, &format!("refresh:{chat}"), Prio::Background, out).await {
        return;
    }
    if shared.asking.lock().unwrap().replace(Instant::now()).is_some_and(|t| t.elapsed() < ASKING_FOR) {
        note!("refresh {chat}: another request is still out");
        return;
    }
    {
        let mut r = shared.refreshed.lock().unwrap();
        r.insert(chat.to_string());
        if let Err(e) = std::fs::write(shared.dir.join("refreshed"), r.iter().map(|c| format!("{c}\n")).collect::<String>()) {
            note_warn!("refresh: the list of refreshed chats is not written: {e}");
        }
    }
    let _ = call("fetch_message_history", chat, client.fetch_message_history(&jid, &newest.id, newest.mine, newest.time * 1000, 50)).await;
    let _ = out;
}

/// Looks up the queued pictures, one at a time, at the governor's pace.
async fn avatar_worker(client: Arc<Client>, gov: Arc<Mutex<Scheduler>>, shared: Arc<Shared>, out: Arc<Out>) {
    use whatsapp_rust::features::{ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType};
    loop {
        let next = shared.avatar_queue.lock().unwrap().pop_front();
        let Some(jid_str) = next else {
            shared.avatar_wake.notified().await;
            continue;
        };
        while !ONLINE.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let Ok(jid) = jid_str.parse::<Jid>() else { continue };
        if !ask_quietly(&gov, Kind::Lookup, &format!("avatar:{jid_str}"), Prio::Visible, &out).await {
            continue;
        }
        let t = Instant::now();
        let old = shared.avatars.lock().unwrap().id(&jid_str).map(str::to_string);
        let target = if jid_str.ends_with("@g.us") { ProfilePictureTarget::Group(&jid) } else { ProfilePictureTarget::Contact(&jid) };
        let request = ProfilePictureRequest::new(target, ProfilePictureType::Preview).existing_id(old.as_deref().filter(|_| shared.avatars.lock().unwrap().file(&jid_str).is_some()));
        let answer = tokio::time::timeout(CALL_LIMIT, client.pictures().lookup(request)).await;
        let now = now_secs();
        let ms = t.elapsed().as_millis();
        use avatars::State;
        match answer {
            Ok(Ok(ProfilePictureLookup::Found(pic))) => {
                let got = tokio::time::timeout(CALL_LIMIT, client.http_client().execute(whatsapp_rust::http::HttpRequest::get(pic.url.clone()))).await;
                match got {
                    Ok(Ok(r)) if r.status_code == 200 && !r.body.is_empty() && r.body.len() < (1 << 20) => {
                        let mut c = shared.avatars.lock().unwrap();
                        match c.put(&jid_str, &r.body) {
                            Ok(path) => {
                                c.set(&jid_str, &pic.id, State::Ok, now);
                                drop(c);
                                note!("avatar {jid_str}: found, {} bytes, {ms} ms", r.body.len());
                                out.send(Event::Avatar { jid: jid_str, path });
                            }
                            Err(e) => note_err!("avatar {jid_str}: not kept: {e}"),
                        }
                    }
                    other => {
                        note_warn!("avatar {jid_str}: the picture was not fetched ({})", match &other { Ok(Ok(r)) => format!("status {}", r.status_code), Ok(Err(e)) => e.to_string(), Err(_) => "no answer".into() });
                        shared.avatars.lock().unwrap().set(&jid_str, "", State::Failed, now);
                    }
                }
            }
            Ok(Ok(ProfilePictureLookup::Unchanged)) => {
                note!("avatar {jid_str}: unchanged, {ms} ms");
                shared.avatars.lock().unwrap().set(&jid_str, "", State::Ok, now);
            }
            Ok(Ok(ProfilePictureLookup::NotFound)) => {
                note!("avatar {jid_str}: none, {ms} ms");
                shared.avatars.lock().unwrap().set(&jid_str, "", State::None, now);
            }
            Ok(Ok(ProfilePictureLookup::NotAuthorized)) => {
                note!("avatar {jid_str}: hidden, {ms} ms");
                shared.avatars.lock().unwrap().set(&jid_str, "", State::Hidden, now);
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                note_err!("avatar {jid_str}: failed in {ms} ms: {e} ({e:?})");
                shared.avatars.lock().unwrap().set(&jid_str, "", State::Failed, now);
                // A refusal to answer so many: wait before the next.
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Err(_) => {
                note_warn!("avatar {jid_str}: no answer after {ms} ms");
                shared.avatars.lock().unwrap().set(&jid_str, "", State::Failed, now);
            }
        }
    }
}

/// What the commands share: the time of the last request for older messages,
/// the data directory and the two places for downloads.
struct Shared {
    asking: Mutex<Option<Instant>>,
    dir: PathBuf,
    downloads: tokio::sync::Semaphore,
    /// The person whose presence is followed: the open private chat's, one at a time.
    followed: Mutex<Option<Jid>>,
    /// The pictures asked for and not yet looked up, in order.
    avatar_queue: Mutex<std::collections::VecDeque<String>>,
    avatar_wake: tokio::sync::Notify,
    avatars: Mutex<avatars::Cache>,
    /// The chats whose recent messages were asked of the phone again to get
    /// their media descriptors (once each, ever).
    refreshed: Mutex<std::collections::HashSet<String>>,
    outbox: outbox::Outbox,
    /// One send at a time per chat, in the order they were asked.
    chat_locks: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The newest message to mark as read, by chat (the last asked wins).
    read_to: Mutex<std::collections::HashMap<String, String>>,
}

/// Whether the connection is up (the pictures wait while it is not).
static ONLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The most of the cache (`media/`) kept; the oldest folders go first.
const CACHE_LIMIT: u64 = 2 << 30;
/// A file larger than this is not fetched.
const FILE_LIMIT: u64 = 200 << 20;

/// Where a message's file lives: `media/<chat>_<id>/<name>`, the file's own
/// name when it has one.
pub fn media_path(dir: &std::path::Path, chat: &str, id: &str, info: &media::Info) -> PathBuf {
    let clean = |s: &str| -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect() };
    dir.join("media").join(format!("{}_{}", clean(chat), clean(id))).join(media::file_name(info, id))
}

/// Deletes the oldest folders of `media/` until it fits the limit.
fn prune_media(dir: &std::path::Path) {
    let root = dir.join("media");
    let size = |p: &std::path::Path| -> u64 { std::fs::read_dir(p).map_or(0, |d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()) };
    let mut all: Vec<(std::time::SystemTime, PathBuf, u64)> = std::fs::read_dir(&root).map_or_else(|_| Vec::new(), |d| d.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path(), size(&e.path())))).collect());
    let mut total: u64 = all.iter().map(|a| a.2).sum();
    all.sort();
    for (_, p, n) in all {
        if total <= CACHE_LIMIT {
            break;
        }
        let _ = std::fs::remove_dir_all(&p);
        total -= n;
        note_warn!("media: {} bytes removed to keep the cache under its limit", n);
    }
}

/// Uploads a WebP file and sends it as a sticker.
async fn send_sticker(client: &Client, store: &Mutex<Store>, gov: &Mutex<Scheduler>, shared: &Shared, out: &Out, chat: &str, path: &std::path::Path) -> Result<(), String> {
    queued(gov, Kind::Message, Prio::Explicit, out).await?;
    queued(gov, Kind::Media, Prio::Explicit, out).await?;
    let data = std::fs::read(path).map_err(|e| format!("file non leggibile: {e}"))?;
    if data.len() as u64 > (1 << 20) || !data.starts_with(b"RIFF") {
        return Err("non è uno sticker WebP (fino a 1 MB)".into());
    }
    let animated = data.windows(4).any(|w| w == b"ANIM");
    let jid = chat.parse::<Jid>().map_err(|e| format!("indirizzo della chat non valido: {e}"))?;
    let up = call("upload", chat, client.upload(data, whatsapp_rust::download::MediaType::Sticker, whatsapp_rust::upload::UploadOptions::default())).await?;
    let mut st = proto::message::StickerMessage::default();
    st.url = Some(up.url);
    st.direct_path = Some(up.direct_path);
    st.media_key = Some(up.media_key.to_vec());
    st.file_sha256 = Some(up.file_sha256.to_vec());
    st.file_enc_sha256 = Some(up.file_enc_sha256.to_vec());
    st.file_length = Some(up.file_length);
    st.media_key_timestamp = Some(up.media_key_timestamp);
    st.mimetype = Some("image/webp".into());
    st.is_animated = Some(animated);
    let mut msg = proto::Message::default();
    msg.sticker_message = st.into();
    let sent = send_msg(client, chat, jid, msg.clone()).await?;
    let m = Msg { id: sent.message_id.to_string(), chat: chat.to_string(), from: String::new(), name: String::new(), text: "Sticker".into(), time: now_secs(), mine: true, media: media::extract(&msg), reply: String::new() };
    let cached = media::info(&m.media).map(|i| media_path(&shared.dir, chat, &m.id, &i)).and_then(|p| {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p.parent()?).ok()?;
        std::fs::copy(path, &p).ok()?;
        Some(p)
    });
    let id = m.id.clone();
    echo(store, out, m);
    if let Some(path) = cached {
        out.send(Event::Media { chat: chat.to_string(), id, path });
    }
    Ok(())
}

/// What a file is sent as, by its name's ending.
fn send_kind(ext: &str) -> (whatsapp_rust::download::MediaType, &'static str, &'static str) {
    use whatsapp_rust::download::MediaType;
    match ext {
        "jpg" | "jpeg" => (MediaType::Image, "image", "image/jpeg"),
        "png" => (MediaType::Image, "image", "image/png"),
        "webp" => (MediaType::Image, "image", "image/webp"),
        "mp4" | "m4v" => (MediaType::Video, "video", "video/mp4"),
        "mov" => (MediaType::Video, "video", "video/quicktime"),
        "webm" => (MediaType::Video, "video", "video/webm"),
        "ogg" | "opus" => (MediaType::Audio, "audio", "audio/ogg; codecs=opus"),
        "mp3" => (MediaType::Audio, "audio", "audio/mpeg"),
        "m4a" | "aac" => (MediaType::Audio, "audio", "audio/mp4"),
        "pdf" => (MediaType::Document, "document", "application/pdf"),
        _ => (MediaType::Document, "document", "application/octet-stream"),
    }
}

/// Uploads a file and sends it: a photo, a video, a voice note, a file.
#[allow(clippy::too_many_arguments)]
async fn send_file(client: &Client, store: &Mutex<Store>, gov: &Mutex<Scheduler>, shared: &Shared, out: &Out, chat: &str, path: &std::path::Path, caption: &str, voice: Option<(u32, Vec<u8>)>) -> Result<(), String> {
    use whatsapp_rust::media::{AudioOptions, DocumentOptions, ImageOptions, VideoOptions};
    queued(gov, Kind::Message, Prio::Explicit, out).await?;
    queued(gov, Kind::Media, Prio::Explicit, out).await?;
    let meta = std::fs::metadata(path).map_err(|e| format!("file non leggibile: {e}"))?;
    if meta.len() > FILE_LIMIT {
        return Err(format!("il file è troppo grande ({} MB)", meta.len() >> 20));
    }
    let data = std::fs::read(path).map_err(|e| format!("file non leggibile: {e}"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (media_type, kind, mime) = send_kind(&ext);
    let jid = chat.parse::<Jid>().map_err(|e| format!("indirizzo della chat non valido: {e}"))?;
    let up = call("upload", chat, client.upload(data, media_type, whatsapp_rust::upload::UploadOptions::default())).await?;
    let cap = (!caption.is_empty()).then(|| caption.to_string());
    let msg = match kind {
        "image" => {
            let mut o = ImageOptions::default().with_mimetype(mime);
            if let Some(c) = &cap {
                o = o.with_caption(c.clone());
            }
            whatsapp_rust::media::image_message(up, o)
        }
        "video" => {
            let mut o = VideoOptions::default().with_mimetype(mime);
            if let Some(c) = &cap {
                o = o.with_caption(c.clone());
            }
            whatsapp_rust::media::video_message(up, o)
        }
        "audio" => {
            let mut o = AudioOptions::default().with_mimetype(mime);
            if let Some((secs, wave)) = voice {
                o = o.with_ptt(true).with_duration_seconds(secs).with_waveform(wave);
            }
            whatsapp_rust::media::audio_message(up, o)
        }
        _ => {
            let mut o = DocumentOptions::default().with_mimetype(mime).with_file_name(name);
            if let Some(c) = &cap {
                o = o.with_caption(c.clone());
            }
            whatsapp_rust::media::document_message(up, o)
        }
    };
    let sent = send_msg(client, chat, jid, msg.clone()).await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let text = describe(&msg).unwrap_or_else(|_| "file".into());
    let m = Msg { id: sent.message_id.to_string(), chat: chat.to_string(), from: String::new(), name: String::new(), text, time: now, mine: true, media: media::extract(&msg), reply: String::new() };
    // Our own copy is where a download would put it: it shows and opens at once.
    let cached = media::info(&m.media).map(|i| media_path(&shared.dir, chat, &m.id, &i)).and_then(|p| {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p.parent()?).ok()?;
        std::fs::copy(path, &p).ok()?;
        Some(p)
    });
    let id = m.id.clone();
    let mut s = store.lock().unwrap();
    let new = s.add(&m, true).unwrap_or_else(|e| {
        note_err!("store: add failed for {chat}: {e}");
        false
    });
    flush(&mut s);
    if let Err(e) = s.sync() {
        note_err!("store: sync failed: {e}");
    }
    let chats = s.chats();
    drop(s);
    if new {
        out.send(Event::Message(m));
        out.send(Event::Chats(chats));
    }
    if let Some(path) = cached {
        out.send(Event::Media { chat: chat.to_string(), id, path });
    }
    out.send(Event::Sent);
    Ok(())
}

/// The file of a message, downloaded and decrypted if it is not on the disk.
/// What `fetch_media` says when the same file was already queued.
const MERGED: &str = "già in coda";
/// And when it was taken out of the queue.
pub const CANCELLED: &str = "annullato";

#[allow(clippy::too_many_arguments)]
async fn fetch_media(client: &Client, store: &Mutex<Store>, gov: &Mutex<Scheduler>, shared: &Shared, out: &Out, chat: &str, id: &str, urgent: bool) -> Result<PathBuf, String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let msg = store.lock().unwrap().find(chat, id).ok_or("messaggio non trovato")?;
    let info = media::info(&msg.media).ok_or("il messaggio non ha un file")?;
    let path = media_path(&shared.dir, chat, id, &info);
    if path.exists() {
        return Ok(path);
    }
    if info.size > FILE_LIMIT {
        return Err(format!("il file è troppo grande ({} MB)", info.size >> 20));
    }
    let (prio, key) = (if urgent { Prio::Explicit } else { Prio::Visible }, format!("{chat}\t{id}"));
    match wait_turn(gov, Kind::Media, &key, prio, urgent, out).await {
        Got::Go => {}
        Got::Merged => return Err(MERGED.into()),
        Got::Cancelled => return Err(CANCELLED.into()),
    }
    let _slot = shared.downloads.acquire().await.map_err(|e| e.to_string())?;
    let m = media::message(&msg.media).ok_or("descrittore illeggibile")?;
    let limits = whatsapp_rust::download::DownloadLimits::default();
    let data = match info.kind {
        media::Kind::Image => call("download", chat, client.download(&*m.image_message, limits)).await,
        media::Kind::Video | media::Kind::Gif => call("download", chat, client.download(&*m.video_message, limits)).await,
        media::Kind::Voice | media::Kind::Audio => call("download", chat, client.download(&*m.audio_message, limits)).await,
        media::Kind::Document => call("download", chat, client.download(&*m.document_message, limits)).await,
        media::Kind::Sticker => call("download", chat, client.download(&*m.sticker_message, limits)).await,
    }?;
    note!("media: {} bytes of a {:?} for {chat}", data.len(), info.kind);
    let folder = path.parent().ok_or("percorso non valido")?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("part");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&data).and_then(|()| f.sync_all()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    prune_media(&shared.dir);
    Ok(path)
}

/// Stored messages sent to the window at a time when it scrolls back.
pub const LOCAL_PAGE: usize = 200;

/// How long one request for older messages is waited for before another is
/// made.
const ASKING_FOR: Duration = Duration::from_secs(60);

/// A chat's latest `n` messages as the window shows them: who wrote each by
/// the best name known.
fn shown(s: &Store, chat: &str, n: usize) -> Vec<Msg> {
    let mut msgs = s.messages(chat, n);
    for m in msgs.iter_mut().filter(|m| !m.mine) {
        m.name = s.display(&m.from, &m.name);
    }
    msgs
}

/// What this device tells the phone about itself when it is paired: the
/// "full history" kind (a Windows companion, as WhatsApp Web's own), so the
/// phone sends as much as it will, a year's worth, instead of the recent
/// messages only. Only a new pairing reads it.
fn full_history_props() -> whatsapp_rust::wacore::store::device::DevicePropsOverride {
    use whatsapp_rust::wacore::store::device::{default_history_sync_config, DevicePropsOverride};
    use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;
    let mut config = default_history_sync_config();
    config.full_sync_days_limit = Some(3650);
    config.storage_quota_mb = Some(10240);
    config.on_demand_ready = Some(true);
    config.complete_on_demand_ready = Some(true);
    DevicePropsOverride::new().with_platform_type(PlatformType::UWP).with_require_full_sync(true).with_history_sync_config(config)
}

/// Whether the connection is to be started with the session: only for a paired
/// account, and not if it was started four times in the last ten minutes
/// (a session that keeps restarting must not reconnect each time).
pub fn autostart() -> bool {
    let dir = dir();
    if !dir.join("whatsapp.db").exists() {
        return false;
    }
    let path = dir.join("starts");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut recent: Vec<u64> = std::fs::read_to_string(&path).unwrap_or_default().lines().filter_map(|l| l.parse().ok()).filter(|t| now.saturating_sub(*t) < 600).collect();
    if recent.len() >= 4 {
        note!("autostart: {} starts in ten minutes, not connecting by itself", recent.len());
        return false;
    }
    recent.push(now);
    if let Err(e) = std::fs::write(path, recent.iter().map(|t| format!("{t}\n")).collect::<String>()) {
        note_warn!("autostart: the list of starts is not written: {e}");
    }
    true
}

/// Messages sent to the window when a chat is opened.
pub const PAGE: usize = 80;

/// What the window asks for.
pub enum Cmd {
    /// A text message the person wrote.
    Send { chat: String, text: String, reply: Option<String> },
    /// The chats and people whose pictures the window shows: asked for one at
    /// a time, slowly, never twice before their time is up.
    Avatars(Vec<String>),
    /// A sticker (a WebP file) to send.
    SendSticker { chat: String, path: PathBuf },
    /// Something done to a message of a chat.
    Msg { chat: String, id: String, act: MsgAct },
    /// The chat is open: its latest messages, and its unread count back to
    /// zero here.
    Open(String),
    /// The person scrolled near the top of the `have` messages shown: more of
    /// the stored ones (from our disk only).
    Older { chat: String, have: usize },
    /// The person asked the phone for older messages than ours, once.
    Phone(String),
    /// The person looked at the chat's new messages (the window is in front):
    /// the read receipts go out, at a human pace.
    Read(String),
    /// The messages of the chat up to `id` (the newest the person has seen
    /// in the window) are read: receipts for them, and the unread count falls
    /// to what lies after it.
    ReadTo { chat: String, id: String },
    /// "typing…" in this chat.
    Typing(String),
    /// A file to send: with a caption, or as a voice note (its length and
    /// the levels of its waveform, 0 to 100).
    SendFile { chat: String, path: PathBuf, caption: String, voice: Option<(u32, Vec<u8>)> },
    /// The file of a message is wanted (it is downloaded if it is not here).
    /// `urgent`: the person asked (a click, a copy), not the window's own
    /// wish to show a picture in view.
    Fetch { chat: String, id: String, urgent: bool },
    /// These files are no longer wanted: those still waiting for their turn
    /// are dropped from the queue.
    Cancel { chat: String, ids: Vec<String> },
    /// Pin, silence, archive or mark a chat: the phone's list changes too.
    Chat { chat: String, act: ChatAct },
    /// Ask the server for the chat flags and the contacts' names again (a
    /// snapshot of the phone's app state: pins, silences, archives, names).
    Resync,
    /// Disconnect and forget the pairing.
    LogOut,
}

impl Cmd {
    /// For the log: the kind and the chat, the text's length only.
    fn describe(&self) -> String {
        match self {
            Cmd::Send { chat, text, reply } => format!("Send {chat} ({} chars, a reply {})", text.chars().count(), reply.is_some()),
            Cmd::Avatars(j) => format!("Avatars ({} people)", j.len()),
            Cmd::SendSticker { chat, .. } => format!("SendSticker {chat}"),
            Cmd::Msg { chat, id, act } => format!("Msg {chat} {id} {}", match act { MsgAct::Edit(t) => format!("Edit ({} chars)", t.chars().count()), a => format!("{a:?}") }),
            Cmd::Open(c) => format!("Open {c}"),
            Cmd::Older { chat, have } => format!("Older {chat} ({have} shown)"),
            Cmd::Phone(c) => format!("Phone {c}"),
            Cmd::Read(c) => format!("Read {c}"),
            Cmd::ReadTo { chat, id } => format!("ReadTo {chat} {id}"),
            Cmd::Typing(c) => format!("Typing {c}"),
            Cmd::Fetch { chat, id, urgent } => format!("Fetch {chat} {id} (urgent {urgent})"),
            Cmd::Cancel { chat, ids } => format!("Cancel {chat} ({} files)", ids.len()),
            Cmd::SendFile { chat, path, caption, voice } => format!("SendFile {chat} (a .{} file, {} chars of caption, voice {})", path.extension().map_or(String::new(), |e| e.to_string_lossy().into_owned()), caption.chars().count(), voice.is_some()),
            Cmd::Chat { chat, act } => format!("Chat {chat} {act:?}"),
            Cmd::Resync => "Resync".into(),
            Cmd::LogOut => "LogOut".into(),
        }
    }
}

/// What a group notification did to our store.
#[derive(Debug, Default, PartialEq)]
pub struct GroupChange {
    pub chat: String,
    /// The lines said in the chat (new ones only).
    pub lines: Vec<Msg>,
    /// The chat is new and its name is not known yet: to be asked once.
    pub needs_info: bool,
    pub changed: bool,
}

fn attr_of(node: &whatsapp_rust::wacore_binary::Node, key: &str) -> Option<String> {
    use whatsapp_rust::wacore_binary::node::NodeValue;
    node.attrs.0.iter().find(|(k, _)| k == key).map(|(_, v)| match v {
        NodeValue::String(s) => s.to_string(),
        NodeValue::Jid(j) => j.to_string(),
    })
}

/// A group notification, taken into the store: a group the account is in
/// exists as a chat from the moment it is created (or the account added), not
/// from its first message; renames, additions, removals and promotions are
/// lines in it. `me` are the account's own user parts (number and LID).
pub fn apply_group_update(store: &mut Store, u: &whatsapp_rust::types::events::GroupUpdate, me: &[String]) -> GroupChange {
    use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as A;
    let chat = u.group_jid.to_string();
    let mut out = GroupChange { chat: chat.clone(), ..Default::default() };
    let time = u.timestamp.as_secs();
    let is_me = |j: &str| me.iter().any(|m| !m.is_empty() && store::user_of(j) == m);
    let name = |store: &Store, j: &str| if is_me(j) { "tu".to_string() } else { store.display(j, "") };
    let actor_jid = u.participant.as_ref().map(ToString::to_string).or_else(|| u.participant_pn.as_ref().map(ToString::to_string));
    let actor = actor_jid.as_deref().map(|j| name(store, j));
    let by_me = actor_jid.as_deref().is_some_and(is_me);
    let known = store.chat(&chat).is_some();
    let key = format!("{chat}-{}-{}", u.notification_id.clone().unwrap_or_else(|| time.to_string()), u.action_index);
    let list = |store: &Store, ps: &[whatsapp_rust::wacore::stanza::groups::GroupParticipantInfo]| ps.iter().map(|p| name(store, &p.jid.to_string())).collect::<Vec<_>>().join(", ");
    let say = |store: &mut Store, out: &mut GroupChange, text: String| {
        if store.service(&chat, &key, &text, time).unwrap_or(false) {
            out.lines.push(Msg { id: format!("svc-{key}"), chat: chat.clone(), text, time, ..Default::default() });
        }
        out.changed = true;
    };
    match &*u.action {
        A::Create { raw, .. } => {
            let group = raw.get_optional_child("group").unwrap_or(raw);
            let subject = attr_of(group, "subject").unwrap_or_default();
            let creation = attr_of(group, "creation").and_then(|c| c.parse::<i64>().ok()).unwrap_or(time);
            let members = group.get_children_by_tag("participant").count();
            let chat_entry = store.chat_mut(&chat);
            chat_entry.group = true;
            chat_entry.time = chat_entry.time.max(creation);
            if !subject.is_empty() {
                store.set_title(&chat, &subject);
            }
            if members > 0 {
                store.set_members(&chat, members);
            }
            out.needs_info = subject.is_empty();
            let text = match (&actor, by_me, subject.is_empty()) {
                (_, true, false) => format!("Hai creato il gruppo «{subject}»"),
                (_, true, true) => "Hai creato il gruppo".to_string(),
                (Some(a), _, false) => format!("{a} ha creato il gruppo «{subject}»"),
                (Some(a), _, true) => format!("{a} ha creato il gruppo"),
                (None, _, false) => format!("Gruppo «{subject}» creato"),
                (None, _, true) => "Gruppo creato".to_string(),
            };
            say(store, &mut out, text);
        }
        A::Add { participants, .. } => {
            let added_me = participants.iter().any(|p| is_me(&p.jid.to_string()) || p.phone_number.as_ref().is_some_and(|n| is_me(&n.to_string())));
            if !known && !added_me {
                return out;
            }
            if !known {
                store.chat_mut(&chat).group = true;
                out.needs_info = true;
            }
            let text = if added_me {
                match (&actor, by_me) {
                    (Some(a), false) => format!("{a} ti ha aggiunto"),
                    _ => "Sei stato aggiunto al gruppo".to_string(),
                }
            } else {
                match (&actor, by_me) {
                    (_, true) => format!("Hai aggiunto {}", list(store, participants)),
                    (Some(a), _) => format!("{a} ha aggiunto {}", list(store, participants)),
                    (None, _) => format!("{} è stato aggiunto", list(store, participants)),
                }
            };
            let n = store.members(&chat).map(|n| n + participants.len());
            if let Some(n) = n {
                store.set_members(&chat, n);
            }
            say(store, &mut out, text);
        }
        A::Remove { participants, .. } if known => {
            let me_out = participants.iter().any(|p| is_me(&p.jid.to_string()));
            let left = actor_jid.as_deref().is_some_and(|a| participants.iter().all(|p| store::user_of(&p.jid.to_string()) == store::user_of(a)));
            let text = if me_out && left {
                "Hai lasciato il gruppo".to_string()
            } else if me_out {
                "Sei stato rimosso dal gruppo".to_string()
            } else if left {
                format!("{} ha lasciato il gruppo", list(store, participants))
            } else if by_me {
                format!("Hai rimosso {}", list(store, participants))
            } else {
                match &actor {
                    Some(a) => format!("{a} ha rimosso {}", list(store, participants)),
                    None => format!("{} è stato rimosso", list(store, participants)),
                }
            };
            if let Some(n) = store.members(&chat) {
                store.set_members(&chat, n.saturating_sub(participants.len()));
            }
            say(store, &mut out, text);
        }
        A::Subject { subject, .. } if known => {
            store.set_title(&chat, subject);
            let text = match (&actor, by_me) {
                (_, true) => format!("Hai cambiato il nome del gruppo in «{subject}»"),
                (Some(a), _) => format!("{a} ha cambiato il nome del gruppo in «{subject}»"),
                (None, _) => format!("Il nome del gruppo è ora «{subject}»"),
            };
            say(store, &mut out, text);
        }
        A::Promote { participants, .. } if known => {
            let text = format!("{} {} amministratore", if by_me { "Hai reso".to_string() } else { actor.clone().map_or("È stato reso".to_string(), |a| format!("{a} ha reso")) }, list(store, participants));
            say(store, &mut out, text);
        }
        A::Demote { participants, .. } if known => {
            let text = format!("{} {} dagli amministratori", if by_me { "Hai tolto".to_string() } else { actor.clone().map_or("È stato tolto".to_string(), |a| format!("{a} ha tolto")) }, list(store, participants));
            say(store, &mut out, text);
        }
        _ => {}
    }
    out
}

/// What can be done to a message.
#[derive(Clone, Debug, PartialEq)]
pub enum MsgAct {
    /// Replace the text of one of ours.
    Edit(String),
    /// Delete it for everyone (one of ours).
    Revoke,
    /// Delete it for us only.
    DeleteForMe,
    /// React with this emoji (empty takes ours back).
    React(String),
    /// Send it to another chat.
    Forward(String),
    Pin(bool),
}

/// What can be done to a chat from its entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChatAct {
    Pin(bool),
    Mute(bool),
    Archive(bool),
    /// Read (true) or marked as unread (false).
    Read(bool),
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
    /// How many messages of the chat were unread when it was opened (the
    /// last that many incoming ones); sent before the first `History`.
    Unread { chat: String, count: usize },
    /// A chat's latest messages, oldest first.
    History { chat: String, msgs: Vec<Msg> },
    /// A message that just arrived (or that this account sent elsewhere).
    Message(Msg),
    /// WhatsApp banned the number for a while: nothing is sent until it ends.
    Banned { seconds: u64 },
    /// The governor refused (`refused`) or slowed down a call: `what` is
    /// held back for `wait_ms`.
    Limit { what: String, wait_ms: u64, refused: bool },
    /// What waits in `what`'s queue (the things the person asked for) and
    /// roughly how long until it is through; none waiting: `waiting` is 0.
    Queue { what: String, waiting: usize, eta_ms: u64 },
    /// The message was not sent (the reason says why): its text goes back to
    /// the composer.
    SendFailed { chat: String, text: String, reason: String },
    /// A message left (it shows in the chat as a message of ours).
    Sent,
    /// The picture of a chat or a person is on the disk.
    Avatar { jid: String, path: PathBuf },
    /// A message was changed (edited, deleted) here.
    Amended(Msg),
    /// The reactions of a chat's messages: target, who, emoji.
    Reactions { chat: String, list: Vec<(String, String, String)> },
    /// Our messages `ids` reached the other side (2) or were read (3).
    Ack { chat: String, ids: Vec<String>, level: u8 },
    /// Someone is typing (or has stopped) in a chat.
    Typing { chat: String, typing: bool },
    /// A person is online, or was last seen at the time (seconds, 0: not told).
    Online { chat: String, online: bool, last_seen: i64 },
    /// A message's file is on the disk.
    Media { chat: String, id: String, path: PathBuf },
    /// It could not be fetched.
    MediaFailed { chat: String, id: String, reason: String },
    /// A chat has older messages than the window shows: the phone sent more.
    Fresh(String),
    /// What came of asking the phone for older messages (for the line at the
    /// top of the chat).
    PhoneAnswer { chat: String, text: String },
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

/// What a message answers, as `Msg::reply` keeps it: the quoted message's
/// id, its sender and its text.
pub fn quote_of(m: &proto::Message) -> String {
    use whatsapp_rust::wacore::proto_helpers::MessageExt;
    let m = m.get_base_message();
    let ctx = [m.extended_text_message.context_info.as_option(), m.image_message.context_info.as_option(), m.video_message.context_info.as_option(), m.audio_message.context_info.as_option(), m.document_message.context_info.as_option()].into_iter().flatten().next();
    let Some(c) = ctx else { return String::new() };
    let (Some(id), Some(q)) = (c.stanza_id.as_deref(), c.quoted_message.as_option()) else { return String::new() };
    let text: String = describe(q).unwrap_or_else(|_| "…".into()).replace('\u{1f}', " ").chars().take(160).collect();
    format!("{id}\u{1f}{}\u{1f}{text}", c.participant.as_deref().unwrap_or(""))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A text message, quoting another if `reply` says so.
fn reply_message(client: &Client, text: &str, reply: Option<&str>, quoted: Option<&Msg>) -> proto::Message {
    let mut msg = proto::Message::default();
    let Some(rid) = reply else {
        msg.conversation = Some(text.to_string());
        return msg;
    };
    let mut ctx = proto::ContextInfo::default();
    ctx.stanza_id = Some(rid.to_string());
    if let Some(q) = quoted {
        ctx.participant = Some(if q.mine { client.pn().map(|j| j.to_non_ad_string()).unwrap_or_default() } else { q.from.clone() });
        let mut inner = proto::Message::default();
        inner.conversation = Some(q.text.clone());
        ctx.quoted_message = inner.into();
    }
    let mut ext = proto::message::ExtendedTextMessage::default();
    ext.text = Some(text.to_string());
    ext.context_info = ctx.into();
    msg.extended_text_message = ext.into();
    msg
}

/// A message of ours just sent: kept, shown, and the chat read.
fn echo(store: &Mutex<Store>, out: &Out, m: Msg) {
    let mut s = store.lock().unwrap();
    let chat = m.chat.clone();
    let new = s.add(&m, true).unwrap_or_else(|e| {
        note_err!("store: add failed for {chat}: {e}");
        false
    });
    flush(&mut s);
    if let Err(e) = s.sync() {
        note_err!("store: sync failed: {e}");
    }
    let chats = s.chats();
    drop(s);
    if new {
        out.send(Event::Message(m));
        out.send(Event::Chats(chats));
    }
    out.send(Event::Sent);
}

/// What is done to a message: edited, deleted, reacted to, forwarded, pinned.
async fn message_act(client: &Client, store: &Mutex<Store>, out: &Out, chat: &str, id: &str, act: MsgAct) -> Result<(), String> {
    use whatsapp_rust::MessageRef;
    let jid = chat.parse::<Jid>().map_err(|e| format!("indirizzo della chat non valido: {e}"))?;
    let msg = store.lock().unwrap().find(chat, id).ok_or("messaggio non trovato")?;
    let sender: Option<Jid> = (!msg.mine).then(|| msg.from.parse::<Jid>().ok()).flatten();
    let target = MessageRef::new(&jid, whatsapp_rust::MessageId::new(id).map_err(|e| e.to_string())?, sender.as_ref(), msg.mine).map_err(|e| e.to_string())?;
    match act {
        MsgAct::Edit(text) => {
            let mut content = proto::Message::default();
            content.conversation = Some(text.clone());
            call("edit_message", chat, client.edit_message(whatsapp_rust::EditRequest::new(target, content))).await?;
            amend(store, out, chat, id, |m| m.text = text.clone());
        }
        MsgAct::Revoke => {
            call("revoke_message", chat, client.revoke_message(&target)).await?;
            amend(store, out, chat, id, |m| (m.text, m.media) = ("🚫 Messaggio eliminato".into(), String::new()));
        }
        MsgAct::DeleteForMe => {
            call("delete_message_for_me", chat, client.chat_actions().delete_message_for_me(&target, false, Some(msg.time))).await?;
            amend(store, out, chat, id, |m| (m.text, m.media) = ("🚫 Messaggio eliminato da te".into(), String::new()));
        }
        MsgAct::React(emoji) => {
            call("send_reaction", chat, client.send_reaction(&target, &emoji)).await?;
            react(store, out, chat, id, "me", &emoji);
        }
        MsgAct::Forward(to) => {
            let dest = to.parse::<Jid>().map_err(|e| format!("indirizzo della chat non valido: {e}"))?;
            let content = match media::message(&msg.media) {
                Some(m) if !msg.media.is_empty() => m,
                _ => {
                    let mut m = proto::Message::default();
                    m.conversation = Some(msg.text.clone());
                    m
                }
            };
            let sent = call("forward_message", &to, client.forward_message(dest, &content)).await?;
            let m = Msg { id: sent.message_id.to_string(), chat: to.clone(), from: String::new(), name: String::new(), text: msg.text.clone(), time: now_secs(), mine: true, media: msg.media.clone(), reply: String::new() };
            echo(store, out, m);
        }
        MsgAct::Pin(on) => {
            if on {
                call("pin_message", chat, client.pin_message(&target, whatsapp_rust::PinDuration::Days7)).await?;
            } else {
                call("unpin_message", chat, client.unpin_message(&target)).await?;
            }
        }
    }
    Ok(())
}

/// Changes a stored message (a new line of its id; the old one stays in the
/// file) and tells the window.
fn amend(store: &Mutex<Store>, out: &Out, chat: &str, id: &str, f: impl FnOnce(&mut Msg)) {
    let mut s = store.lock().unwrap();
    match s.amend(chat, id, f) {
        Ok(Some(m)) => {
            if let Err(e) = s.sync() {
                note_err!("store: sync failed: {e}");
            }
            drop(s);
            out.send(Event::Amended(m));
        }
        Ok(None) => {}
        Err(e) => note_err!("store: amend failed for {chat}: {e}"),
    }
}

/// A reaction kept, and the chat's told.
fn react(store: &Mutex<Store>, out: &Out, chat: &str, target: &str, who: &str, emoji: &str) {
    let mut s = store.lock().unwrap();
    if let Err(e) = s.react(chat, target, who, emoji) {
        note_err!("store: reaction not kept for {chat}: {e}");
        return;
    }
    let list = s.reactions(chat);
    drop(s);
    out.send(Event::Reactions { chat: chat.to_string(), list });
}

/// The message a reaction is to and its emoji ("" takes it back).
pub fn reaction_of(m: &proto::Message) -> Option<(String, String)> {
    let r = m.reaction_message.as_option()?;
    Some((r.key.as_option()?.id.clone()?, r.text.clone().unwrap_or_default()))
}

/// What a message shows in a list or a bubble: its text, or a word for what
/// it carries; wrappers (ephemeral, view once, edited, sent from another
/// device) are looked through. Err with the reason when it is not a message
/// to read (a reaction, a revoke or an edit notice, keys).
pub fn describe(m: &proto::Message) -> Result<String, &'static str> {
    use whatsapp_rust::wacore::proto_helpers::MessageExt;
    let m = m.get_base_message();
    let caption = |c: &Option<String>, what: &str| match c.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => format!("{what} {c}"),
        None => what.to_string(),
    };
    if let Some(t) = m.conversation.clone().filter(|t| !t.is_empty()) {
        return Ok(t);
    }
    if m.extended_text_message.is_set() {
        return m.extended_text_message.text.clone().filter(|t| !t.is_empty()).ok_or("empty text");
    }
    if m.image_message.is_set() {
        return Ok(caption(&m.image_message.caption, "📷"));
    }
    if m.video_message.is_set() || m.ptv_message.is_set() {
        return Ok(caption(&m.video_message.caption, "🎬"));
    }
    if m.audio_message.is_set() {
        return Ok(if m.audio_message.ptt.unwrap_or(false) { "🎤 Messaggio vocale".into() } else { "🎵 Audio".into() });
    }
    if m.document_message.is_set() {
        let name = m.document_message.file_name.clone().unwrap_or_else(|| "documento".into());
        return Ok(format!("📄 {name}"));
    }
    if m.sticker_message.is_set() || m.lottie_sticker_message.is_set() {
        return Ok("Sticker".into());
    }
    if m.location_message.is_set() || m.live_location_message.is_set() {
        return Ok("📍 Posizione".into());
    }
    if m.contact_message.is_set() {
        return Ok(format!("👤 {}", m.contact_message.display_name.clone().unwrap_or_default()));
    }
    if m.contacts_array_message.is_set() {
        return Ok("👥 Contatti".into());
    }
    for p in [&m.poll_creation_message, &m.poll_creation_message_v2, &m.poll_creation_message_v3] {
        if p.is_set() {
            return Ok(format!("📊 {}", p.name.clone().unwrap_or_default()));
        }
    }
    if m.buttons_message.is_set() {
        return Ok(m.buttons_message.content_text.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| "Messaggio con pulsanti".into()));
    }
    if m.buttons_response_message.is_set() {
        return Ok("Risposta a un pulsante".into());
    }
    if m.list_response_message.is_set() {
        return Ok(m.list_response_message.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| "Risposta a una lista".into()));
    }
    if m.list_message.is_set() {
        return Ok(m.list_message.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| "Lista".into()));
    }
    if m.template_message.is_set() || m.interactive_message.is_set() || m.highly_structured_message.is_set() {
        return Ok("Messaggio con pulsanti".into());
    }
    if m.group_invite_message.is_set() {
        return Ok("Invito a un gruppo".into());
    }
    if m.call_log_messsage.is_set() || m.call.is_set() {
        return Ok("📞 Chiamata".into());
    }
    if m.album_message.is_set() {
        return Ok("📷 Album".into());
    }
    if m.event_message.is_set() {
        return Ok("📅 Evento".into());
    }
    if m.product_message.is_set() || m.order_message.is_set() {
        return Ok("🛍 Prodotto".into());
    }
    if m.send_payment_message.is_set() || m.request_payment_message.is_set() || m.payment_invite_message.is_set() {
        return Ok("💳 Pagamento".into());
    }
    if m.protocol_message.is_set() {
        return Err(if m.protocol_message.edited_message.is_set() { "edit" } else { "protocol" });
    }
    if m.reaction_message.is_set() || m.enc_reaction_message.is_set() {
        return Err("reaction");
    }
    if m.poll_update_message.is_set() {
        return Err("poll vote");
    }
    if m.sender_key_distribution_message.is_set() || m.fast_ratchet_key_sender_key_distribution_message.is_set() {
        return Err("keys");
    }
    if m.pin_in_chat_message.is_set() || m.keep_in_chat_message.is_set() || m.placeholder_message.is_set() || m.sticker_sync_rmr_message.is_set() || m.secret_encrypted_message.is_set() || m.message_history_notice.is_set() || m.message_history_bundle.is_set() {
        return Err("service");
    }
    let mut bare = m.clone();
    bare.message_context_info = Default::default();
    if bare == proto::Message::default() {
        return Err("empty");
    }
    Ok("Messaggio non supportato".into())
}

fn jid_str(j: &Jid) -> String {
    j.to_string()
}

/// What one history sync held and what became of it, for the log.
#[derive(Default, Debug)]
struct Kept {
    conversations: usize,
    messages: usize,
    kept: usize,
    known: usize,
    no_body: usize,
    no_id: usize,
    skipped: std::collections::BTreeMap<&'static str, usize>,
    saved: usize,
    pushnames: usize,
    mappings: usize,
    /// The chats that got something.
    touched: Vec<String>,
}

fn pn_of(j: &Option<String>) -> Option<&str> {
    j.as_deref().filter(|j| j.ends_with("@s.whatsapp.net"))
}

fn lid_of(j: &Option<String>) -> Option<&str> {
    j.as_deref().filter(|j| j.ends_with("@lid"))
}

/// A history sync, kept: who is who first (the numbers of the `@lid`s, the
/// names), then the chats with their names and flags, the messages.
fn keep_history(store: &mut Store, h: &proto::HistorySync) -> Kept {
    let mut k = Kept::default();
    for m in &h.phone_number_to_lid_mappings {
        if let (Some(pn), Some(lid)) = (pn_of(&m.pn_jid), lid_of(&m.lid_jid)) {
            k.mappings += store.learn_lid(lid, pn) as usize;
        }
    }
    for c in &h.inline_contacts {
        if let (Some(pn), Some(lid)) = (pn_of(&c.pn_jid), lid_of(&c.lid_jid)) {
            k.mappings += store.learn_lid(lid, pn) as usize;
        }
        let name = c.full_name.clone().filter(|n| !n.is_empty()).or_else(|| c.first_name.clone()).unwrap_or_default();
        for j in [&c.pn_jid, &c.lid_jid].into_iter().flatten() {
            store.set_saved(j, &name);
        }
        k.saved += !name.is_empty() as usize;
    }
    for c in &h.conversations {
        let id: &str = &c.id;
        let (pn, lid) = (pn_of(&c.pn_jid).or(id.ends_with("@s.whatsapp.net").then_some(id)), lid_of(&c.lid_jid).or_else(|| lid_of(&c.account_lid)).or(id.ends_with("@lid").then_some(id)));
        if let (Some(pn), Some(lid)) = (pn, lid) {
            k.mappings += store.learn_lid(lid, pn) as usize;
        }
    }
    for p in &h.pushnames {
        if let (Some(id), Some(name)) = (&p.id, &p.pushname) {
            store.set_name(id, name);
            k.pushnames += 1;
        }
    }
    for c in &h.conversations {
        k.conversations += 1;
        let id = store.canon(&c.id);
        if id == "status@broadcast" {
            *k.skipped.entry("status chat").or_default() += c.messages.len();
            continue;
        }
        store.chat_mut(&id);
        if let Some(t) = c.end_of_history_transfer_type {
            store.set_end(&id, &format!("{t:?}"));
        }
        if let Some(n) = c.name.clone().or_else(|| c.display_name.clone()).filter(|n| !n.is_empty()) {
            store.set_title(&id, &n);
        }
        let (pinned, archived, muted) = (c.pinned.unwrap_or(0), c.archived.unwrap_or(false), c.mute_end_time.unwrap_or(0));
        let chat = store.chat_mut(&id);
        chat.unread = c.unread_count.unwrap_or(0);
        let ts = c.conversation_timestamp.or(c.last_msg_timestamp).unwrap_or(0) as i64;
        if ts > chat.time {
            chat.time = ts;
        }
        store.set_pinned(&id, pinned > 0, pinned as i64);
        store.set_archived(&id, archived);
        store.set_muted(&id, muted > 0, muted as i64);
        let (before, ups) = (k.kept, store.upgrades);
        for hm in &c.messages {
            k.messages += 1;
            let Some(w) = hm.message.as_option() else {
                k.no_body += 1;
                continue;
            };
            let Some(body) = w.message.as_option() else {
                *k.skipped.entry("no body (a service notice)").or_default() += 1;
                continue;
            };
            let text = match describe(body) {
                Ok(t) => t,
                Err(why) => {
                    *k.skipped.entry(why).or_default() += 1;
                    continue;
                }
            };
            for r in &w.reactions {
                if let (Some(target), Some(text)) = (w.key.id.as_deref(), r.text.as_deref()) {
                    let who = if r.key.from_me.unwrap_or(false) { "me".to_string() } else { r.key.participant.clone().unwrap_or_else(|| id.clone()) };
                    if let Err(e) = store.react(&id, target, &who, text) {
                        note_err!("store: reaction from a history chunk not kept for {id}: {e}");
                    }
                }
            }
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
                media: media::extract(body),
                reply: quote_of(body),
            };
            if m.id.is_empty() {
                k.no_id += 1;
                continue;
            }
            match store.add(&m, false) {
                Ok(true) => k.kept += 1,
                Ok(false) => k.known += 1,
                Err(e) => note_err!("store: add failed for {}: {e}", m.chat),
            }
        }
        if k.kept > before || store.upgrades > ups {
            k.touched.push(id);
        }
    }
    k
}

/// Writes the store out, saying so in the log when it cannot.
fn flush(s: &mut Store) {
    if let Err(e) = s.flush() {
        note_err!("store: flush failed: {e}");
    }
}

/// A chat's flags changed: written out, and the window told.
fn changed(s: &mut Store, sink: &Out) {
    flush(s);
    let (pinned, archived, muted) = s.flags();
    note!("chats now: {pinned} pinned, {archived} archived, {muted} muted");
    sink.send(Event::Chats(s.chats()));
}

/// Keeps a batch of incoming messages: in the store and on the disk, then
/// the window is told. Called by the library's durability hook before it
/// acknowledges the messages to the server, so an error here makes the server
/// send them again.
async fn keep_messages(client: &Client, store: &Mutex<Store>, sink: &Out, batch: &[whatsapp_rust::wacore::types::events::InboundMessage]) -> Result<(), String> {
    // What the library knows of who is who, before the
    // store is locked: asking waits.
    let mut pairs = Vec::new();
    for m in batch.iter() {
        let src = &m.info.source;
        for j in [&src.chat, &src.sender] {
            if j.to_string().ends_with("@lid") {
                if let Ok(Some(e)) = client.get_lid_pn_entry(j).await {
                    pairs.push((e.lid.to_string(), e.phone_number.to_string()));
                }
            }
        }
        for alt in [&src.sender_alt, &src.recipient_alt].into_iter().flatten() {
            let other = if src.chat.to_string().ends_with("@lid") { &src.chat } else { &src.sender };
            if alt.to_string().ends_with("@s.whatsapp.net") && other.to_string().ends_with("@lid") && !src.is_group {
                pairs.push((other.user.to_string(), alt.user.to_string()));
            }
        }
    }
    let mut s = store.lock().unwrap();
    for (lid, pn) in pairs {
        if s.learn_lid(&lid, &pn) {
            note!("learned that a lid is a phone number (from a message)");
        }
    }
    let mut news = Vec::new();
    let mut failed = None;
    let mut reacted = std::collections::BTreeSet::new();
    let mut skipped = std::collections::BTreeMap::<&str, usize>::new();
    for m in batch.iter() {
        let info = &m.info;
        let chat = s.canon(&jid_str(&info.source.chat));
        if chat == "status@broadcast" || info.is_status_stanza {
            *skipped.entry("status").or_default() += 1;
            continue;
        }
        if let Some((target, emoji)) = reaction_of(&m.message) {
            let who = if info.source.is_from_me { "me".to_string() } else { jid_str(&info.source.sender) };
            if s.react(&chat, &target, &who, &emoji).is_ok() {
                reacted.insert(chat.clone());
            }
            continue;
        }
        let text = match describe(&m.message) {
            Ok(t) => t,
            Err(why) => {
                note_warn!("message {} in {chat}: not shown ({why}), from me {}", info.id, info.source.is_from_me);
                *skipped.entry(why).or_default() += 1;
                continue;
            }
        };
        let sender = jid_str(&info.source.sender);
        let pushed = info.push_name.to_string();
        if !info.source.is_from_me {
            s.set_name(&sender, &pushed);
        }
        let msg = Msg {
            id: info.id.to_string(),
            chat,
            name: if info.source.is_from_me { String::new() } else { s.display(&sender, &pushed) },
            from: sender,
            text,
            time: info.timestamp.as_secs(),
            mine: info.source.is_from_me,
            media: media::extract(&m.message),
            reply: quote_of(&m.message),
        };
        let new = match s.add(&msg, true) {
            Ok(n) => n,
            Err(e) => {
                note_err!("store: add failed for {}: {e}", msg.chat);
                failed = Some(e.to_string());
                false
            }
        };
        note!("message {} in {}: from me {}, {} chars, {}", msg.id, msg.chat, msg.mine, msg.text.chars().count(), if new { "kept" } else { "already known" });
        if new {
            news.push(msg);
        }
    }
    note_warn!("message batch: {} in the batch, {} new, not shown {:?}", batch.len(), news.len(), skipped);
    flush(&mut s);
    if let Err(e) = s.sync() {
        note_err!("store: sync failed: {e}");
        failed = failed.or(Some(e.to_string()));
    }
    let chats = s.chats();
    drop(s);
    for m in news {
        sink.send(Event::Message(m));
    }
    for chat in reacted {
        let list = store.lock().unwrap().reactions(&chat);
        sink.send(Event::Reactions { chat, list });
    }
    sink.send(Event::Chats(chats));
    if let Some(e) = failed {
        return Err(e);
    }

    Ok(())
}

/// What the library asks of us before it tells the server a message or a
/// history chunk arrived: that it is on our disk.
struct Durable {
    store: Arc<Mutex<Store>>,
    out: Arc<Out>,
    dir: PathBuf,
}

#[async_trait::async_trait]
impl whatsapp_rust::InboundDurabilityHook for Durable {
    async fn on_messages(&self, client: Arc<Client>, batch: &[whatsapp_rust::wacore::types::events::InboundMessage]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match keep_messages(&client, &self.store, &self.out, batch).await {
            Ok(()) => Ok(()),
            Err(e) => {
                note_err!("keeping a batch of {} messages failed, the library will redeliver: {e} ({e:?})", batch.len());
                self.out.send(Event::Notice(format!("salvataggio dei messaggi fallito: {e}")));
                Err(e.into())
            }
        }
    }
}

#[async_trait::async_trait]
impl whatsapp_rust::HistorySyncCaptureHook for Durable {
    async fn on_history_sync(&self, _client: Arc<Client>, message_id: &str, sync_type: Option<proto::message::HistorySyncType>, compressed: &[u8]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let r = capture_chunk(&self.dir, message_id, compressed).and_then(|()| {
            note!("history chunk {message_id} ({sync_type:?}, {} bytes) is on the disk", compressed.len());
            keep_chunk(&self.store, &self.out, &self.dir, message_id, compressed)
        });
        if let Err(e) = &r {
            note_err!("history chunk {message_id} not kept: {e}");
            self.out.send(Event::Notice(format!("salvataggio della cronologia fallito: {e}")));
        }
        r.map_err(Into::into)
    }
}

/// The chunks in `history/` that were saved but not kept (the program ended
/// between the two) are kept now.
fn replay_chunks(dir: &std::path::Path, store: &Mutex<Store>, out: &Out) {
    let Ok(files) = std::fs::read_dir(dir.join("history")) else { return };
    for f in files.flatten() {
        let path = f.path();
        let Some(id) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".zlib")).map(str::to_string) else { continue };
        if path.with_extension("done").exists() {
            continue;
        }
        match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| keep_chunk(store, out, dir, &id, &b).map_err(|e| e.to_string())) {
            Ok(()) => note!("history chunk {id}: kept from the disk after a restart"),
            Err(e) => note_err!("history chunk {id}: not kept: {e}"),
        }
    }
}

/// One history chunk, inflated and kept: the store written and synced, the
/// chunk marked done.
fn keep_chunk(store: &Mutex<Store>, out: &Out, dir: &std::path::Path, id: &str, compressed: &[u8]) -> std::io::Result<()> {
    use std::io::Read;
    let mut bytes = Vec::new();
    flate2::read::ZlibDecoder::new(compressed).read_to_end(&mut bytes)?;
    let body = whatsapp_rust::waproto::codec::history_sync_decode(&bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    let mut s = store.lock().unwrap();
    let k = keep_history(&mut s, &body);
    note!(
        "history sync {id}: type {:?}, chunk {:?}, progress {:?}%: {} conversations, {} messages ({} kept, {} already known, {} without body, {} without id, skipped {:?}), {} status messages left out, {} push names, {} saved names, {} new lid-number pairs",
        body.sync_type,
        body.chunk_order,
        body.progress,
        k.conversations,
        k.messages,
        k.kept,
        k.known,
        k.no_body,
        k.no_id,
        k.skipped,
        body.status_v3_messages.len(),
        k.pushnames,
        k.saved,
        k.mappings
    );
    s.trim();
    s.flush()?;
    s.sync()?;
    let skipped: usize = k.skipped.values().sum();
    note!("sync {:?} chunk {:?}: {} conversations, {} messages, {} new, {skipped} skipped", body.sync_type, body.chunk_order, k.conversations, k.messages, k.kept);
    let (chats, numbers, with) = s.counts();
    note!("store: {chats} chats, {numbers} of them with only a number, {with} with messages on disk");
    out.send(Event::Chats(s.chats()));
    drop(s);
    std::fs::File::create(dir.join("history").join(format!("{}.done", id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>())))?;
    for chat in k.touched {
        out.send(Event::Fresh(chat));
    }
    Ok(())
}

/// The history chunk as the phone sent it, kept in `history/` (written to a
/// temporary file, synced, renamed, the directory synced) before the library
/// says it arrived. It is kept: the store can be rebuilt from these.
fn capture_chunk(dir: &std::path::Path, id: &str, compressed: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let h = dir.join("history");
    std::fs::create_dir_all(&h)?;
    let name: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let path = h.join(format!("{name}.zlib"));
    if path.exists() {
        return Ok(());
    }
    let tmp = h.join(format!("{name}.part"));
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(compressed)?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path)?;
    std::fs::File::open(&h)?.sync_all()
}

async fn run(dir: PathBuf, mut cmds: UnboundedReceiver<Cmd>, out: Out) {
    out.send(Event::Connecting);
    let out = Arc::new(out);
    let store = match Store::open(&dir) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => {
            note_err!("store: open failed: {e}");
            return out.send(Event::Notice(format!("archivio: {e}")));
        }
    };
    let db = match SqliteStore::open(dir.join("whatsapp.db").to_string_lossy().as_ref()).await {
        Ok(s) => s,
        Err(e) => {
            note_err!("session: open failed: {e}");
            return out.send(Event::Notice(format!("sessione: {e}")));
        }
    };
    let (names, mut names_seen) = (names_file(&dir), None);
    import_names(&store, &names, &mut names_seen);
    out.send(Event::Chats(store.lock().unwrap().chats()));
    let mut names_tick = tokio::time::interval(NAMES_EVERY);
    names_tick.tick().await;
    let mut backup_tick = tokio::time::interval(Duration::from_secs(6 * 3600));
    backup_tick.tick().await;
    back_up(&dir);
    for line in check::report(&dir).lines() {
        note!("check: {line}");
    }
    let gov = Arc::new(Mutex::new(Scheduler::new()));
    let (sink, kept, limits) = (out.clone(), store.clone(), gov.clone());
    let durable = Arc::new(Durable { store: store.clone(), out: out.clone(), dir: dir.clone() });
    replay_chunks(&dir, &store, &out);
    let built = Bot::builder()
        .with_backend(db)
        .with_inbound_durability_hook_arc(durable.clone())
        .with_history_sync_capture_hook_arc(durable)
        .with_device_props(full_history_props())
        // Nothing the phone sends may be dropped for want of room: the default
        // keeps 256 events waiting and throws the newest away, and a history
        // is thousands of events.
        .with_event_delivery(EventDelivery::Ordered { capacity: 1 << 16 })
        .on_event(move |ev, client| {
            let (sink, store, gov) = (sink.clone(), kept.clone(), limits.clone());
            async move {
                note!("library event: {:?}", ev.kind());
                match &*ev {
                    Wa::PairingQrCode(qr) => sink.send(Event::Qr(qr.code.clone())),
                    Wa::PairSuccess(_) => sink.send(Event::Paired),
                    Wa::Connected(_) => {
                        note!("connected");
                        ONLINE.store(true, std::sync::atomic::Ordering::SeqCst);
                        gov.lock().unwrap().unban();
                        sink.send(Event::Ready)
                    }
                    Wa::Disconnected(d) => {
                        ONLINE.store(false, std::sync::atomic::Ordering::SeqCst);
                        note_warn!("disconnected: {:?} ({d:?})", d.reason);
                        sink.send(Event::Offline)
                    }
                    Wa::LoggedOut(l) => {
                        note_err!("logged out: {l:?}");
                        sink.send(Event::LoggedOut)
                    }
                    Wa::TemporaryBan(b) => {
                        note_warn!("temporary ban: {:?} for {} s ({:?})", b.code, b.expire.as_secs(), b.message);
                        gov.lock().unwrap().ban(Instant::now() + b.expire);
                        sink.send(Event::Banned { seconds: b.expire.as_secs() })
                    }
                    Wa::ConnectFailure(f) => {
                        note_err!("connect failure: {:?} ({:?}) {f:?}", f.reason, f.message);
                        sink.send(Event::Notice(format!("connessione rifiutata: {:?}", f.reason)))
                    }
                    Wa::StreamError(e) => {
                        note_err!("stream error: {} ({e:?})", e.code);
                        sink.send(Event::Notice(format!("errore di flusso: {}", e.code)))
                    }
                    Wa::StreamReplaced(_) => {
                        note_err!("stream replaced: the session was opened elsewhere");
                        sink.send(Event::Notice("sessione aperta altrove: questa è stata chiusa".into()))
                    }
                    Wa::ClientOutdated(_) => {
                        note_err!("client outdated: WhatsApp refuses this version");
                        sink.send(Event::Notice("WhatsApp rifiuta questa versione del client".into()))
                    }
                    Wa::ServerAck(a) => {
                        note!("server ack: {} {:?} from {:?} error {:?}", a.id, a.class, a.from, a.error);
                        if let Some(code) = &a.error {
                            sink.send(Event::Notice(format!("il server ha rifiutato un invio (codice {code})")));
                        }
                    }
                    Wa::HistorySync(h) => {
                        note!("history sync event: type {}, chunk {:?}, progress {:?} (kept by the capture hook before the receipt)", h.sync_type(), h.chunk_order(), h.progress());
                    }
                    Wa::PinUpdate(u) => {
                        let pinned = u.action.pinned.unwrap_or(false);
                        let mut s = store.lock().unwrap();
                        s.set_pinned(&u.jid.to_string(), pinned, u.action_timestamp.map_or(0, |t| t.as_secs()));
                        note!("pin update: pinned {pinned}, full sync {}", u.from_full_sync);
                        changed(&mut s, &sink);
                    }
                    Wa::MuteUpdate(u) => {
                        let muted = u.action.muted.unwrap_or(false);
                        let mut s = store.lock().unwrap();
                        s.set_muted(&u.jid.to_string(), muted, u.action.mute_end_timestamp.unwrap_or(0));
                        note!("mute update: muted {muted}, full sync {}", u.from_full_sync);
                        changed(&mut s, &sink);
                    }
                    Wa::ArchiveUpdate(u) => {
                        let archived = u.action.archived.unwrap_or(false);
                        let mut s = store.lock().unwrap();
                        s.set_archived(&u.jid.to_string(), archived);
                        note!("archive update: archived {archived}, full sync {}", u.from_full_sync);
                        changed(&mut s, &sink);
                    }
                    Wa::MarkChatAsReadUpdate(u) => {
                        let read = u.action.read.unwrap_or(true);
                        let mut s = store.lock().unwrap();
                        s.set_read(&u.jid.to_string(), read);
                        note!("read mark update: read {read}, full sync {}", u.from_full_sync);
                        changed(&mut s, &sink);
                    }
                    Wa::DeleteChatUpdate(u) => note!("delete chat update (our copy of the messages is kept), full sync {}", u.from_full_sync),
                    Wa::ClearChatUpdate(u) => note!("clear chat update (our copy of the messages is kept), full sync {}", u.from_full_sync),
                    Wa::GroupUpdate(u) => {
                        let me: Vec<String> = [client.pn(), client.lid()].into_iter().flatten().map(|j| j.user.to_string()).collect();
                        let mut s = store.lock().unwrap();
                        let change = apply_group_update(&mut s, u, &me);
                        if change.changed {
                            note!("group update in {}: {} lines, needs info {}", change.chat, change.lines.len(), change.needs_info);
                            flush(&mut s);
                            let _ = s.sync();
                            let chats = s.chats();
                            drop(s);
                            for m in change.lines {
                                sink.send(Event::Message(m));
                            }
                            sink.send(Event::Chats(chats));
                            if change.needs_info {
                                if let Ok(jid) = change.chat.parse::<Jid>() {
                                    tokio::spawn(fill_group(client.clone(), store.clone(), gov.clone(), sink.clone(), jid));
                                }
                            }
                        }
                    }
                    Wa::Receipt(r) => {
                        let level = match r.r#type {
                            whatsapp_rust::types::presence::ReceiptType::Delivered => 2,
                            whatsapp_rust::types::presence::ReceiptType::Read | whatsapp_rust::types::presence::ReceiptType::Played => 3,
                            _ => 0,
                        };
                        if level > 0 && !r.source.is_from_me {
                            let chat = store.lock().unwrap().canon(&jid_str(&r.source.chat));
                            sink.send(Event::Ack { chat, ids: r.message_ids.iter().map(ToString::to_string).collect(), level });
                        }
                    }
                    Wa::ChatPresence(u) => {
                        if !u.source.is_from_me {
                            let chat = store.lock().unwrap().canon(&jid_str(&u.source.chat));
                            sink.send(Event::Typing { chat, typing: u.state != whatsapp_rust::types::presence::ChatActivity::Idle });
                        }
                    }
                    Wa::Presence(p) => {
                        let chat = store.lock().unwrap().canon(&jid_str(&p.from));
                        sink.send(Event::Online { chat, online: p.status == whatsapp_rust::types::presence::PresenceStatus::Available, last_seen: p.last_seen.map_or(0, |t| t.as_secs()) });
                    }
                    Wa::ContactUpdate(u) => {
                        let a = &u.action;
                        let name = a.full_name.clone().filter(|n| !n.is_empty()).or_else(|| a.first_name.clone()).unwrap_or_default();
                        let mut s = store.lock().unwrap();
                        let (pn, lid) = (pn_of(&a.pn_jid).map(str::to_string).or_else(|| u.jid.to_string().ends_with("@s.whatsapp.net").then(|| u.jid.to_string())), lid_of(&a.lid_jid).map(str::to_string).or_else(|| u.jid.to_string().ends_with("@lid").then(|| u.jid.to_string())));
                        if let (Some(pn), Some(lid)) = (&pn, &lid) {
                            s.learn_lid(lid, pn);
                        }
                        for j in [pn, lid].into_iter().flatten() {
                            s.set_saved(&j, &name);
                        }
                        note!("contact update: full sync {}, name {} chars, number known {}", u.from_full_sync, name.chars().count(), a.pn_jid.is_some());
                        flush(&mut s);
                        if !u.from_full_sync {
                            sink.send(Event::Chats(s.chats()));
                        }
                    }
                    Wa::Messages(batch) => {
                        note!("message batch event: {} messages, committed before the ack: {}", batch.len(), batch.hook_committed);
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
            note_err!("bot: build failed: {e}");
            return out.send(Event::Notice(format!("avvio: {e}")));
        }
    };
    let client = bot.client();
    // Chats kept under an `@lid` whose number the library knows are the
    // number's chat.
    let lids = store.lock().unwrap().lid_chats();
    let mut merged = 0;
    for lid in &lids {
        let Ok(jid) = lid.parse::<Jid>() else { continue };
        if let Ok(Some(e)) = client.get_lid_pn_entry(&jid).await {
            merged += store.lock().unwrap().learn_lid(&e.lid, &e.phone_number) as usize;
        }
    }
    {
        let mut s = store.lock().unwrap();
        let (chats, numbers, with) = s.counts();
        note!("store at start: {chats} chats, {numbers} with only a number, {with} with messages on disk; {} in lid form, {merged} joined to their number", lids.len());
        flush(&mut s);
        out.send(Event::Chats(s.chats()));
    }
    let shared = Arc::new(Shared { asking: Mutex::new(None), dir: dir.clone(), downloads: tokio::sync::Semaphore::new(2), followed: Mutex::new(None), avatar_queue: Mutex::new(Default::default()), avatar_wake: tokio::sync::Notify::new(), avatars: Mutex::new(avatars::Cache::open(&dir)), refreshed: Mutex::new(std::fs::read_to_string(dir.join("refreshed")).unwrap_or_default().lines().map(str::to_string).collect()), outbox: outbox::Outbox::open(&dir), chat_locks: Mutex::new(Default::default()), read_to: Mutex::new(Default::default()) });
    tokio::spawn(resend_outbox(client.clone(), store.clone(), gov.clone(), shared.clone(), out.clone()));
    tokio::spawn(avatar_worker(client.clone(), gov.clone(), shared.clone(), out.clone()));
    let main = bot.run();
    tokio::pin!(main);
    note!("running");
    // The library's own loop runs on this task, polled by `main`: a command
    // waiting for the server inside this loop would stop it from ever
    // answering. Each command is a task of its own.
    loop {
        tokio::select! {
            reason = &mut main => {
                note_err!("the library's loop ended: {reason:?}");
                if LOGGED_OUT.swap(false, std::sync::atomic::Ordering::SeqCst) || signed_out(&reason) {
                    // The library keeps its keys after a logout: the server
                    // would refuse them at every start. A new pairing needs a
                    // new session; the chats and messages are ours and stay.
                    drop(client);
                    wipe_session(&dir);
                    return out.send(Event::LoggedOut);
                }
                return out.send(Event::Stopped);
            }
            _ = backup_tick.tick() => back_up(&dir),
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
                tokio::spawn(handle(cmd, client.clone(), store.clone(), gov.clone(), shared.clone(), out.clone()));
            }
        }
    }
}

/// A call to the library, in the log: its start, how it ended and how long
/// it took; ended with an error if it took longer than `CALL_LIMIT`.
async fn call<T, E: std::fmt::Display + std::fmt::Debug>(what: &str, chat: &str, f: impl std::future::Future<Output = Result<T, E>>) -> Result<T, String> {
    let t = Instant::now();
    // A group send is the call that fails in ways only the library's detail
    // explains: its debug lines are kept for the length of the call.
    let _verbose = (what == "send_message" && chat.ends_with("@g.us")).then(jlog::verbose);
    note!("call {what} {chat}: start");
    let r = tokio::time::timeout(CALL_LIMIT, f).await;
    let ms = t.elapsed().as_millis();
    match r {
        Ok(Ok(v)) => {
            note!("call {what} {chat}: ok in {ms} ms");
            Ok(v)
        }
        Ok(Err(e)) => {
            note_err!("call {what} {chat}: failed in {ms} ms: {e} ({e:?})");
            Err(e.to_string())
        }
        Err(_) => {
            note_warn!("call {what} {chat}: no answer after {ms} ms");
            Err(format!("nessuna risposta dopo {} s", CALL_LIMIT.as_secs()))
        }
    }
}

/// `send_message`, with what is known of a group when the send to it fails
/// (the answer's code and text are in the error; the library's debug lines
/// for the call are kept by `call`).
async fn send_msg(client: &Client, chat: &str, jid: Jid, msg: whatsapp_rust::waproto::whatsapp::Message) -> Result<whatsapp_rust::SendResult, String> {
    let _verbose = chat.ends_with("@g.us").then(jlog::verbose);
    let r = call("send_message", chat, client.send_message(jid.clone(), msg)).await;
    if r.is_err() && chat.ends_with("@g.us") {
        match tokio::time::timeout(Duration::from_secs(10), client.groups().routing_info(&jid)).await {
            Ok(Ok(g)) => note_err!("group send {chat} failed; the group: {} participants, addressing {:?}, community announce {:?}, online {}", g.participants.len(), g.addressing_mode, g.is_community_announce, ONLINE.load(std::sync::atomic::Ordering::SeqCst)),
            Ok(Err(e)) => note_err!("group send {chat} failed; the group's routing info is not available: {e} ({e:?})"),
            Err(_) => note_err!("group send {chat} failed; the group's routing info did not answer in 10 s"),
        }
    }
    r
}

/// The send lock of a chat: its messages leave one at a time, in the order they were asked.
fn chat_lock(shared: &Shared, chat: &str) -> Arc<tokio::sync::Mutex<()>> {
    shared.chat_locks.lock().unwrap().entry(chat.to_string()).or_default().clone()
}

/// A text of the outbox: waits its turn, is sent, and leaves the outbox
/// (sent, or failed and given back to the person).
async fn send_text(client: &Client, store: &Mutex<Store>, gov: &Mutex<Scheduler>, shared: &Shared, out: &Out, item: outbox::Item) {
    let outbox::Item { id, chat, reply, text } = item;
    let reply = Some(reply).filter(|r| !r.is_empty());
    let fail = |reason: String| {
        note_warn!("send to {chat} ({} chars) not sent: {reason}", text.chars().count());
        if let Err(e) = shared.outbox.done(&id) {
            note_err!("outbox: {id} not closed: {e}");
        }
        out.send(Event::SendFailed { chat: chat.clone(), text: text.clone(), reason });
    };
    let lock = chat_lock(shared, &chat);
    let _turn = lock.lock().await;
    if let Err(reason) = queued(gov, Kind::Message, Prio::Explicit, out).await {
        return fail(reason);
    }
    let jid = match chat.parse::<Jid>() {
        Ok(j) => j,
        Err(e) => return fail(format!("indirizzo della chat non valido: {e}")),
    };
    let quoted = reply.as_deref().and_then(|r| store.lock().unwrap().find(&chat, r));
    let msg = reply_message(client, &text, reply.as_deref(), quoted.as_ref());
    if let Err(e) = shared.outbox.sending(&id) {
        note_err!("outbox: {id} not marked: {e}");
    }
    match send_msg(client, &chat, jid, msg.clone()).await {
        Ok(sent) => {
            let m = Msg { id: sent.message_id.to_string(), chat: chat.clone(), from: String::new(), name: String::new(), text: text.clone(), time: now_secs(), mine: true, media: String::new(), reply: quote_of(&msg) };
            echo(store, out, m);
            if let Err(e) = shared.outbox.done(&id) {
                note_err!("outbox: {id} not closed: {e}");
            }
        }
        Err(e) => fail(e),
    }
}

/// After a start: what was written and not sent is sent now, once the
/// connection is up; a send that was cut off is not repeated (it may have
/// left) but said.
async fn resend_outbox(client: Arc<Client>, store: Arc<Mutex<Store>>, gov: Arc<Mutex<Scheduler>>, shared: Arc<Shared>, out: Arc<Out>) {
    let left = shared.outbox.recover();
    if left.queued.is_empty() && left.cut.is_empty() {
        return;
    }
    note!("outbox: {} messages to send again, {} cut off mid-send", left.queued.len(), left.cut.len());
    for item in &left.cut {
        note_warn!("outbox: {} to {} was cut off mid-send; not repeated", item.id, item.chat);
        let _ = shared.outbox.done(&item.id);
        out.send(Event::Notice(format!("un messaggio a {} è stato interrotto durante l'invio: controlla se è partito", item.chat)));
    }
    let waited = Instant::now();
    while !ONLINE.load(std::sync::atomic::Ordering::SeqCst) && waited.elapsed() < Duration::from_secs(600) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    for item in left.queued {
        let (client, store, gov, shared, out) = (client.clone(), store.clone(), gov.clone(), shared.clone(), out.clone());
        tokio::spawn(async move { send_text(&client, &store, &gov, &shared, &out, item).await });
        tokio::task::yield_now().await;
    }
}

/// One command, away from the loop.
async fn handle(cmd: Cmd, client: Arc<Client>, store: Arc<Mutex<Store>>, gov: Arc<Mutex<Scheduler>>, shared: Arc<Shared>, out: Arc<Out>) {
    match cmd {
        Cmd::Send { chat, text, reply } => {
            // Written to the outbox before anything else: it survives a crash
            // while it waits its turn.
            let item = outbox::Item { id: format!("{:x}-{}", now_secs(), SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)), chat: chat.clone(), reply: reply.clone().unwrap_or_default(), text: text.clone() };
            if let Err(e) = shared.outbox.add(&item) {
                note_err!("send to {chat}: outbox not written: {e}");
                return out.send(Event::SendFailed { chat, text, reason: format!("coda di invio non scritta: {e}") });
            }
            send_text(&client, &store, &gov, &shared, &out, item).await;
        }
        Cmd::Avatars(jids) => {
            let now = now_secs();
            let mut queued = 0;
            let (mut cached, mut by_alias) = (0, 0);
            for jid in jids {
                // What is on the disk, under the JID asked for or under the same
                // person's other form (the list holds a number where the picture
                // may have been fetched for the `@lid`).
                let aliases = store.lock().unwrap().alias_forms(&jid);
                let (file, fresh) = {
                    let c = shared.avatars.lock().unwrap();
                    let mut forms = std::iter::once(&jid).chain(aliases.iter());
                    let file = forms.clone().find_map(|f| c.file(f).map(|p| (p, f == &jid)));
                    let fresh = forms.any(|f| c.fresh(f, now));
                    (file, fresh)
                };
                if let Some((path, own)) = file {
                    cached += 1;
                    by_alias += !own as usize;
                    out.send(Event::Avatar { jid: jid.clone(), path });
                }
                if !fresh && !shared.avatar_queue.lock().unwrap().contains(&jid) {
                    shared.avatar_queue.lock().unwrap().push_back(jid);
                    queued += 1;
                }
            }
            note!("avatars: {cached} from the disk ({by_alias} under another form of the JID), {queued} to look up");
            if queued > 0 {
                shared.avatar_wake.notify_one();
            }
        }
        Cmd::SendSticker { chat, path } => {
            let lock = chat_lock(&shared, &chat);
            let _turn = lock.lock().await;
            if let Err(reason) = send_sticker(&client, &store, &gov, &shared, &out, &chat, &path).await {
                note_warn!("send of a sticker to {chat} not sent: {reason}");
                out.send(Event::Notice(format!("sticker non inviato: {reason}")));
            }
        }
        Cmd::Msg { chat, id, act } => {
            if let Err(reason) = queued(&gov, if matches!(act, MsgAct::React(_)) { Kind::Action } else { Kind::Message }, Prio::Explicit, &out).await {
                return out.send(Event::Notice(reason));
            }
            if let Err(e) = message_act(&client, &store, &out, &chat, &id, act).await {
                note_warn!("action on message {id} in {chat} failed: {e}");
                out.send(Event::Notice(e));
            }
        }
        Cmd::Open(chat) => {
            let unread;
            let msgs = {
                let s = store.lock().unwrap();
                let msgs = shown(&s, &chat, PAGE);
                if s.chat(&chat).is_none() {
                    note_warn!("open {chat}: not in the store");
                }
                // The count stays until the window says the messages were seen.
                unread = s.chat(&chat).map_or(0, |c| c.unread as usize);
                msgs
            };
            out.send(Event::Unread { chat: chat.clone(), count: unread });
            out.send(Event::History { chat: chat.clone(), msgs });
            let list = store.lock().unwrap().reactions(&chat);
            out.send(Event::Reactions { chat: chat.clone(), list });
            // Pictures and files of messages stored before descriptors were kept:
            // the phone is asked once for this chat's latest messages, which come
            // with them (a bounded request, behind the Lookup budget).
            // Online and last seen: for the chat in front only, one at a time.
            if chat.ends_with("@s.whatsapp.net") && permit(&gov, Kind::Lookup) {
                if let Ok(jid) = chat.parse::<Jid>() {
                    let before = shared.followed.lock().unwrap().replace(jid.clone());
                    if let Some(old) = before.filter(|o| *o != jid) {
                        let _ = call("presence_unsubscribe", "", client.presence().unsubscribe(&old)).await;
                    }
                    let _ = call("presence_subscribe", &chat, client.presence().subscribe(jid)).await;
                }
            }
            let bare = store.lock().unwrap().undescribed(&chat, PAGE);
            if bare > 0 && !shared.refreshed.lock().unwrap().contains(&chat) {
                note!("open {chat}: {bare} of the last {PAGE} messages are media with no descriptor");
                refresh_descriptors(&client, &store, &gov, &shared, &out, &chat).await;
            }
        }
        Cmd::Older { chat, have } => {
            // What is on our disk, a page at a time: no network, no budget.
            let (msgs, total) = {
                let s = store.lock().unwrap();
                (shown(&s, &chat, have + LOCAL_PAGE), s.count(&chat))
            };
            note!("older {chat}: {} of {total} stored messages to the window", msgs.len());
            out.send(Event::History { chat: chat.clone(), msgs });
            let list = store.lock().unwrap().reactions(&chat);
            out.send(Event::Reactions { chat, list });
        }
        Cmd::Phone(chat) => {
            // The person asked, once: the phone is asked for 50 messages older
            // than the oldest we hold.
            let (oldest, listed) = {
                let s = store.lock().unwrap();
                (s.messages(&chat, usize::MAX).into_iter().next(), s.chat(&chat).map_or(0, |c| c.time))
            };
            // A chat the phone listed without sending its messages has nothing
            // to start from: its last message's time stands in for one.
            let anchor = match oldest {
                Some(m) => (m.id, m.mine, m.time),
                None if listed > 0 => (String::new(), false, listed + 1),
                None => return out.send(Event::PhoneAnswer { chat, text: "nessun messaggio da cui partire".into() }),
            };
            if wait_turn(&gov, Kind::Lookup, &format!("phone:{chat}"), Prio::Explicit, true, &out).await != Got::Go {
                return out.send(Event::PhoneAnswer { chat, text: "richiesta già in coda".into() });
            }
            if shared.asking.lock().unwrap().replace(Instant::now()).is_some_and(|t| t.elapsed() < ASKING_FOR) {
                note!("phone {chat}: another request is still out");
                return out.send(Event::PhoneAnswer { chat, text: "un'altra richiesta è ancora in corso".into() });
            }
            let Ok(jid) = chat.parse::<Jid>() else { return };
            match call("fetch_message_history", &chat, client.fetch_message_history(&jid, &anchor.0, anchor.1, anchor.2 * 1000, 50)).await {
                Ok(_) => out.send(Event::PhoneAnswer { chat, text: "richiesta inviata al telefono, attendo la risposta…".into() }),
                Err(e) => out.send(Event::PhoneAnswer { chat, text: format!("richiesta non riuscita: {e}") }),
            }
        }
        Cmd::SendFile { chat, path, caption, voice } => {
            let lock = chat_lock(&shared, &chat);
            let _turn = lock.lock().await;
            if let Err(reason) = send_file(&client, &store, &gov, &shared, &out, &chat, &path, &caption, voice).await {
                note_warn!("send of a file to {chat} not sent: {reason}");
                out.send(Event::SendFailed { chat, text: caption, reason });
            }
        }
        Cmd::Fetch { chat, id, urgent } => match fetch_media(&client, &store, &gov, &shared, &out, &chat, &id, urgent).await {
            Ok(path) => out.send(Event::Media { chat, id, path }),
            Err(e) if e == MERGED => {}
            Err(e) => out.send(Event::MediaFailed { chat, id, reason: e }),
        },
        Cmd::Cancel { chat, ids } => {
            let n = ids.iter().filter(|id| gov.lock().unwrap().cancel(Kind::Media, &format!("{chat}\t{id}"))).count();
            note!("cancel {chat}: {n} of {} files taken out of the queue", ids.len());
            announce(&gov, Kind::Media, &out);
        }
        Cmd::Read(chat) => {
            // Receipts for what the other side wrote last, not for the whole
            // chat: one call per chat however many were asked (the requests
            // waiting for their turn are one), and only when the person is looking.
            if wait_turn(&gov, Kind::Receipt, &format!("read:{chat}"), Prio::Visible, false, &out).await != Got::Go {
                return;
            }
            let (ids, sender): (Vec<String>, Option<String>) = {
                let s = store.lock().unwrap();
                let m: Vec<Msg> = s.messages(&chat, 20).into_iter().rev().filter(|m| !m.mine).take(5).collect();
                (m.iter().map(|m| m.id.clone()).collect(), m.first().map(|m| m.from.clone()))
            };
            if ids.is_empty() {
                note!("read {chat}: nothing to mark");
                return;
            }
            let (Ok(jid), sender) = (chat.parse::<Jid>(), sender.and_then(|s| s.parse::<Jid>().ok())) else {
                note_warn!("read {chat}: address not valid");
                return;
            };
            let group = chat.ends_with("@g.us");
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            let _ = call("mark_as_read", &chat, client.mark_as_read(&jid, if group { sender.as_ref() } else { None }, &refs)).await;
        }
        Cmd::ReadTo { chat, id } => {
            shared.read_to.lock().unwrap().insert(chat.clone(), id);
            if wait_turn(&gov, Kind::Receipt, &format!("read:{chat}"), Prio::Visible, false, &out).await != Got::Go {
                return;
            }
            let Some(upto) = shared.read_to.lock().unwrap().remove(&chat) else { return };
            let (ids, sender, after) = {
                let mut s = store.lock().unwrap();
                let all = s.messages(&chat, usize::MAX);
                let at = all.iter().position(|m| m.id == upto).map_or(all.len(), |p| p + 1);
                let m: Vec<&Msg> = all[..at].iter().rev().filter(|m| !m.mine).take(5).collect();
                let after = all[at..].iter().filter(|m| !m.mine).count() as u32;
                let ids: Vec<String> = m.iter().map(|m| m.id.clone()).collect();
                let sender = m.first().map(|m| m.from.clone());
                if s.chat(&chat).is_some_and(|c| c.unread > after) {
                    s.chat_mut(&chat).unread = after;
                    flush(&mut s);
                    out.send(Event::Chats(s.chats()));
                }
                (ids, sender, after)
            };
            note!("read {chat}: {} receipts up to a message, {after} still unread", ids.len());
            if ids.is_empty() {
                return;
            }
            let (Ok(jid), sender) = (chat.parse::<Jid>(), sender.and_then(|s| s.parse::<Jid>().ok())) else { return };
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            let _ = call("mark_as_read", &chat, client.mark_as_read(&jid, if chat.ends_with("@g.us") { sender.as_ref() } else { None }, &refs)).await;
        }
        Cmd::Typing(chat) => {
            if let Err(reason) = stale(&gov, Kind::Typing) {
                note_warn!("typing {chat}: skipped: {reason}");
                return;
            }
            if let Ok(jid) = chat.parse::<Jid>() {
                let _ = call("send_composing", &chat, client.chatstate().send_composing(&jid)).await;
            }
        }
        Cmd::Chat { chat, act } => {
            if let Err(reason) = queued(&gov, Kind::Action, Prio::Explicit, &out).await {
                return out.send(Event::Notice(reason));
            }
            let Ok(jid) = chat.parse::<Jid>() else { return };
            let actions = client.chat_actions();
            let done = match act {
                ChatAct::Pin(true) => call("pin_chat", &chat, actions.pin_chat(&jid)).await,
                ChatAct::Pin(false) => call("unpin_chat", &chat, actions.unpin_chat(&jid)).await,
                ChatAct::Mute(true) => call("mute_chat", &chat, actions.mute_chat(&jid)).await,
                ChatAct::Mute(false) => call("unmute_chat", &chat, actions.unmute_chat(&jid)).await,
                ChatAct::Archive(a) => call(if a { "archive_chat" } else { "unarchive_chat" }, &chat, async { if a { actions.archive_chat(&jid, None).await } else { actions.unarchive_chat(&jid, None).await } }).await,
                ChatAct::Read(r) => call("mark_chat_as_read", &chat, actions.mark_chat_as_read(&jid, r, None)).await,
            };
            match done {
                Ok(()) => {
                    let mut s = store.lock().unwrap();
                    match act {
                        ChatAct::Pin(p) => s.set_pinned(&chat, p, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)),
                        ChatAct::Mute(m) => s.set_muted(&chat, m, 0),
                        ChatAct::Archive(a) => s.set_archived(&chat, a),
                        ChatAct::Read(r) => s.set_read(&chat, r),
                    }
                    flush(&mut s);
                    out.send(Event::Chats(s.chats()));
                }
                Err(e) => {
                    note_warn!("chat action on {chat} failed: {e}");
                    out.send(Event::Notice(format!("azione sulla chat non riuscita: {e}")));
                }
            }
        }
        Cmd::Resync => {
            if let Err(reason) = queued(&gov, Kind::Lookup, Prio::Explicit, &out).await {
                return out.send(Event::Notice(format!("risincronizzazione: {reason}")));
            }
            use whatsapp_rust::{AppStateResyncMode, WAPatchName};
            // The groups the account is in that we hold no chat for (one request).
            match call("list_participating", "", client.groups().list_participating()).await {
                Ok(groups) => {
                    let mut s = store.lock().unwrap();
                    let mut added = 0;
                    for g in groups {
                        let id = g.id.to_string();
                        if s.chat(&id).is_none() {
                            s.chat_mut(&id).group = true;
                            added += 1;
                        }
                        if let Some(subject) = g.subject.filter(|n| !n.is_empty()) {
                            s.set_title(&id, &subject);
                        }
                        if let Some(n) = g.participant_count {
                            s.set_members(&id, n as usize);
                        }
                    }
                    note!("groups: {added} chats made for groups with no chat");
                    flush(&mut s);
                    out.send(Event::Chats(s.chats()));
                }
                Err(e) => note!("groups: list not got: {e}"),
            }
            match call("resync_app_state", "", client.resync_app_state([WAPatchName::Regular, WAPatchName::CriticalUnblockLow], AppStateResyncMode::Snapshot)).await {
                Ok(report) => note!("resync: synced {:?}, not synced {:?}", report.synced, report.unsynced().collect::<Vec<_>>()),
                Err(e) => {
                    note_warn!("resync failed: {e}");
                    out.send(Event::Notice(format!("risincronizzazione non riuscita: {e}")));
                }
            }
        }
        Cmd::LogOut => {
            note!("logout: start");
            LOGGED_OUT.store(true, std::sync::atomic::Ordering::SeqCst);
            let r = client.logout().await;
            note!("logout: {r:?}");
        }
    }
}

/// For what goes stale (typing, presence): done now or not at all, and no
/// word to the window.
fn stale(gov: &Mutex<Scheduler>, kind: Kind) -> Result<(), String> {
    let verdict = gov.lock().unwrap().ask(kind, Instant::now());
    match verdict {
        Verdict::Now => Ok(()),
        v => {
            note!("governor {kind:?}: dropped, {v:?}");
            Err(format!("{v:?}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(group: &str, actor: Option<&str>, action: whatsapp_rust::wacore::stanza::groups::GroupNotificationAction) -> whatsapp_rust::types::events::GroupUpdate {
        update_n("N1", group, actor, action)
    }

    fn update_n(nid: &str, group: &str, actor: Option<&str>, action: whatsapp_rust::wacore::stanza::groups::GroupNotificationAction) -> whatsapp_rust::types::events::GroupUpdate {
        let at = whatsapp_rust::wacore::time::from_secs(1_800_000_000).unwrap();
        let base = whatsapp_rust::types::events::GroupUpdate::builder().group_jid(group.parse().unwrap()).notification_id(nid.to_string()).timestamp(at).is_lid_addressing_mode(false).action(Box::new(action));
        match actor {
            Some(a) => base.participant(a.parse().unwrap()).build(),
            None => base.build(),
        }
    }

    #[test]
    fn a_group_created_or_joined_is_a_chat_at_once_and_its_changes_are_lines() {
        use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction as A, GroupParticipantInfo};
        use whatsapp_rust::wacore_binary::builder::NodeBuilder;
        let d = std::env::temp_dir().join(format!("wa-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = Store::open(&d).unwrap();
        let me = vec!["39111".to_string()];
        let group = "120363000000000001@g.us";
        s.set_saved("39222@s.whatsapp.net", "Anna");
        let raw = NodeBuilder::new("create")
            .children([NodeBuilder::new("group")
                .attr("id", "120363000000000001")
                .attr("subject", "Gita")
                .attr("creation", "1799999000")
                .children([NodeBuilder::new("participant").attr("jid", "39111@s.whatsapp.net").build(), NodeBuilder::new("participant").attr("jid", "39222@s.whatsapp.net").build()])
                .build()])
            .build();
        let change = apply_group_update(&mut s, &update(group, Some("39222@s.whatsapp.net"), A::create().raw(raw).build()), &me);
        let c = s.chat(group).expect("the chat exists before any message");
        assert_eq!((c.name.as_str(), c.group, c.time, c.last.as_str()), ("Gita", true, 1_800_000_000, "Anna ha creato il gruppo «Gita»"));
        assert_eq!(s.chats().iter().find(|c| c.id == group).unwrap().members, 2);
        assert_eq!(change.lines.len(), 1);
        assert!(!change.needs_info);
        // The same notification again is the same line.
        let raw = NodeBuilder::new("create").children([NodeBuilder::new("group").attr("subject", "Gita").build()]).build();
        assert!(apply_group_update(&mut s, &update(group, Some("39222@s.whatsapp.net"), A::create().raw(raw).build()), &me).lines.is_empty());
        // A rename, a member added, a member who leaves.
        let renamed = apply_group_update(&mut s, &update_n("N2", group, Some("39222@s.whatsapp.net"), A::subject().subject("Gita 2".to_string()).build()), &me);
        assert_eq!(s.chat(group).unwrap().name, "Gita 2");
        assert_eq!(renamed.lines[0].text, "Anna ha cambiato il nome del gruppo in «Gita 2»");
        let one = |jid: &str| vec![GroupParticipantInfo::builder().jid(jid.parse().unwrap()).build()];
        let left = apply_group_update(&mut s, &update_n("N3", group, Some("39333@s.whatsapp.net"), A::remove().participants(one("39333@s.whatsapp.net")).build()), &me);
        assert!(left.lines[0].text.ends_with("ha lasciato il gruppo"), "{}", left.lines[0].text);
        // The account added to a group it had no chat for: a chat, a line, the name to be asked.
        let other = "120363000000000002@g.us";
        let added = apply_group_update(&mut s, &update_n("N4", other, Some("39222@s.whatsapp.net"), A::add().participants(one("39111@s.whatsapp.net")).build()), &me);
        assert!(s.chat(other).is_some() && added.needs_info);
        assert_eq!(added.lines[0].text, "Anna ti ha aggiunto");
        // News of a group we hold no chat for, that does not name the account, makes none.
        let stranger = "120363000000000003@g.us";
        let none = apply_group_update(&mut s, &update(stranger, None, A::subject().subject("x".to_string()).build()), &me);
        assert!(s.chat(stranger).is_none() && none.lines.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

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
    fn a_logout_deletes_the_session_and_keeps_our_store() {
        let dir = std::env::temp_dir().join(format!("wa-wipe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("messages")).unwrap();
        for f in ["whatsapp.db", "whatsapp.db-wal", "whatsapp.db-shm", "chats", "names"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        wipe_session(&dir);
        for f in ["whatsapp.db", "whatsapp.db-wal", "whatsapp.db-shm"] {
            assert!(!dir.join(f).exists(), "{f}");
        }
        for f in ["chats", "names", "messages"] {
            assert!(dir.join(f).exists(), "{f}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_an_unlink_is_a_logout() {
        use whatsapp_rust::wacore::types::events::ConnectFailureReason;
        let ended = |p| RunCompletionReason::AutoReconnectDisabled { connection: None, connect_error: None, protocol_error: p };
        assert!(signed_out(&ended(Some(ProtocolTerminalReason::ConnectFailure(ConnectFailureReason::LoggedOut)))));
        assert!(signed_out(&ended(Some(ProtocolTerminalReason::Conflict(ConflictKind::DeviceRemoved)))));
        assert!(!signed_out(&ended(Some(ProtocolTerminalReason::Conflict(ConflictKind::Replaced)))));
        assert!(!signed_out(&ended(Some(ProtocolTerminalReason::ConnectFailure(ConnectFailureReason::ClientOutdated)))));
        assert!(!signed_out(&ended(None)));
        assert!(!signed_out(&RunCompletionReason::Stopped));
    }

    /// After a logout the next start has no session left: a QR code to scan,
    /// as a first run. Needs the network; touches no account (a fresh store).
    #[test]
    #[ignore]
    fn after_a_logout_the_next_start_gets_a_qr_code() {
        let dir = std::env::temp_dir().join(format!("wa-logout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = WhatsApp::start(dir.clone()).unwrap();
        std::thread::sleep(Duration::from_secs(5));
        first.send(Cmd::LogOut);
        let end = Instant::now() + Duration::from_secs(20);
        let mut out = false;
        while !out && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
            out = first.take().iter().any(|e| matches!(e, Event::LoggedOut));
        }
        assert!(out, "no LoggedOut after the logout");
        assert!(!dir.join("whatsapp.db").exists());
        drop(first);
        let wa = WhatsApp::start(dir.clone()).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        let mut qr = false;
        while !qr && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
            qr = wa.take().iter().any(|e| matches!(e, Event::Qr(_)));
        }
        let _ = std::fs::remove_dir_all(dir);
        assert!(qr, "no QR code after the logout");
    }

    #[test]
    fn files_are_sent_as_what_they_are_and_cached_by_message() {
        use whatsapp_rust::download::MediaType;
        assert!(matches!(send_kind("jpg"), (MediaType::Image, "image", "image/jpeg")));
        assert!(matches!(send_kind("mp4"), (MediaType::Video, "video", _)));
        assert!(matches!(send_kind("ogg"), (MediaType::Audio, "audio", _)));
        assert!(matches!(send_kind("zip"), (MediaType::Document, "document", _)));
        let info = media::Info { kind: media::Kind::Document, size: 1, mime: String::new(), name: "relazione finale.pdf".into(), seconds: 0, width: 0, height: 0, thumb: Vec::new(), waveform: Vec::new(), animated: false, caption: String::new() };
        let p = media_path(std::path::Path::new("/d"), "39333@s.whatsapp.net", "3EB0AB", &info);
        assert_eq!(p, std::path::Path::new("/d/media/39333_s.whatsapp.net_3EB0AB/relazione finale.pdf"));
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
        assert_eq!(describe(&text).as_deref(), Ok("ciao"));
        assert_eq!(describe(&proto::Message::default()), Err("empty"));
        let mut inner = proto::Message::default();
        inner.conversation = Some("riservato".into());
        let mut wrapper = proto::message::FutureProofMessage::default();
        wrapper.message = inner.into();
        let mut wrapped = proto::Message::default();
        wrapped.ephemeral_message = wrapper.into();
        assert_eq!(describe(&wrapped).as_deref(), Ok("riservato"));
    }
}

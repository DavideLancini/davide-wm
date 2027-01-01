//! tg's back end: the connection to Telegram, run by `grammers` on a tokio
//! runtime in a thread of its own (ADR-004). The window sends it `Cmd`s and
//! reads its `Event`s, woken by a byte on a pipe.
//!
//! Files, in `~/.local/share/davide-apps/tg`, readable by the owner only:
//! `api` (the app's api_id and api_hash from my.telegram.org, a line each)
//! and `session` (see `session.rs`). Downloads go to
//! `~/.cache/davide-apps/tg`: `pictures` (what the messages show) and
//! `files` (what was opened).

mod chat;
mod contacts;
pub mod secret;
mod secret_link;
mod session;
mod stickers;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use grammers_client::media::Attribute;
use grammers_client::message::InputMessage;
use grammers_client::sender::{ConnectionParams, UpdatesConfiguration};
use grammers_client::session::types::PeerRef;
use grammers_client::session::Session;
use grammers_client::update::Update;
use grammers_client::{tl, Client, InvocationError, SenderPool, SignInError};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

pub use secret_link::{secret_chat_id, secret_of};
pub use chat::{Anchor, Audio, Chat, ChatId, Doing, Folder, Kind, Msg, Reaction, Span, StarTx, Status, Style};
use session::FileSession;
pub use stickers::{Pack, Sticker};

/// Wait before trying again to reach Telegram.
const RETRY: Duration = Duration::from_secs(5);
/// Chats listed, most recent first.
const CHATS: usize = 200;
/// Messages per page of a chat's history or of a search.
const PAGE: usize = 50;

/// What the window asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Api { id: i32, hash: String },
    Phone(String),
    Code(String),
    Password(String),
    /// Back from the code or password step to the phone number.
    Restart,
    LogOut,
    /// The chat list again.
    Chats,
    /// The folders again.
    Folders,
    /// The last page of a chat's history.
    Open(ChatId),
    /// The page before message `before`.
    Older { chat: ChatId, before: i32 },
    /// The messages around the first unread one: a page up to message
    /// `after` (the last read) and the page after it.
    OpenAt { chat: ChatId, after: i32 },
    /// The page after message `after`.
    Newer { chat: ChatId, after: i32 },
    /// The messages up to `max_id` are read (what the view has shown).
    ReadUpTo { chat: ChatId, max_id: i32 },
    /// The chat's messages are read.
    Read(ChatId),
    Send { chat: ChatId, text: String, reply_to: Option<i32> },
    Edit { chat: ChatId, id: i32, text: String },
    Delete { chat: ChatId, ids: Vec<i32> },
    Forward { from: ChatId, ids: Vec<i32>, to: ChatId },
    Search { chat: ChatId, query: String },
    /// The picture a message shows.
    Picture { chat: ChatId, id: i32 },
    /// A message's photo or file, downloaded whole, to open.
    Download { chat: ChatId, id: i32 },
    /// A message's photo or file, copied to this path (downloaded first).
    Save { chat: ChatId, id: i32, to: PathBuf },
    /// The profile picture of a chat or of a sender.
    Avatar(ChatId),
    /// The user is typing in this chat.
    Typing(ChatId),
    /// Ask this person for a secret chat.
    SecretStart { user: ChatId, name: String },
    /// End a secret chat, on both sides.
    SecretClose(ChatId),
    /// React to a message with this emoji, or take the reaction back (None).
    React { chat: ChatId, id: i32, emoji: Option<String> },
    /// Pin a message of a chat, or unpin it.
    PinMessage { chat: ChatId, id: i32, on: bool },
    /// The chat's latest pinned message.
    Pinned(ChatId),
    /// The reactions one can pick from.
    ReactionList,
    /// The account's Telegram Stars: the balance and the latest entries.
    Stars,
    /// The chat pinned to the top of the list, or not.
    Pin { chat: ChatId, on: bool },
    /// The chat's notifications off, or back on.
    Mute { chat: ChatId, on: bool },
    /// The chat moved to the archive, or back.
    Archive { chat: ChatId, on: bool },
    /// The chat marked as unread.
    MarkUnread(ChatId),
    /// Files sent one message each (a photo when it is a small picture),
    /// the first with the caption and the reply.
    SendFiles { chat: ChatId, files: Vec<PathBuf>, caption: String, reply_to: Option<i32> },
    /// A recorded voice message (an Ogg Opus file), sent.
    SendVoice { chat: ChatId, path: PathBuf, seconds: u32, waveform: Vec<u8>, reply_to: Option<i32> },
    /// The sticker sets the account has installed.
    StickerSets,
    /// What a pack of stickers holds.
    Stickers(Pack),
    /// The picture of a sticker the panel shows (by document id).
    StickerPicture(i64),
    /// A sticker (by document id, from a pack fetched this session) sent.
    SendSticker { chat: ChatId, id: i64, reply_to: Option<i32> },
}

/// A decoded picture: RGBA, row-major.
#[derive(Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What the window is told, each step replacing the one before.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// No api_id and api_hash saved yet.
    NeedApi,
    /// Reaching Telegram, or waiting to try again after `Error`.
    Connecting,
    NeedPhone,
    NeedCode,
    NeedPassword { hint: Option<String> },
    /// Logged in, as this name.
    Ready { name: String },
    /// The last command failed; the step stays.
    Error(String),
    Chats(Vec<Chat>),
    /// The account's chat folders, in their order.
    Folders(Vec<Folder>),
    /// A page of a chat's history, oldest first: the latest (`older` false)
    /// or the one before what the window has.
    History { chat: ChatId, messages: Vec<Msg>, older: bool },
    /// The messages around a point of the history (`at_end`: the newest is
    /// among them), replacing what the window had of the chat.
    Around { chat: ChatId, messages: Vec<Msg>, at_end: bool },
    /// The page after what the window has, oldest first (`at_end`: it was the last).
    Newer { chat: ChatId, messages: Vec<Msg>, at_end: bool },
    /// A message, new or changed.
    Message(Msg),
    /// Messages gone: in `chat`, or (private chats and groups, whose ids
    /// are the account's) in whichever chat has them.
    Deleted { chat: Option<ChatId>, ids: Vec<i32> },
    /// Read elsewhere: the chat's unread count now.
    Unread { chat: ChatId, count: i32 },
    /// Messages matching a search, newest first.
    Found { chat: ChatId, query: String, messages: Vec<Msg> },
    Picture { chat: ChatId, id: i32, picture: Picture },
    /// A static sticker's WebP file, for the window to decode.
    Webp { chat: ChatId, id: i32, data: Vec<u8> },
    /// The installed sticker sets: where to find each, and its title.
    StickerSets(Vec<(Pack, String)>),
    /// What a pack holds.
    Stickers { pack: Pack, stickers: Vec<Sticker> },
    /// A sticker's WebP picture, for the panel.
    StickerWebp { id: i64, data: Vec<u8> },
    /// What the back end is doing for the user, or nothing (empty).
    Note(String),
    /// Someone is typing, recording or sending in a chat (`who` is a person; in a private chat, the chat).
    Typing { chat: ChatId, who: Option<ChatId>, doing: Doing },
    /// A message's reactions changed.
    Reactions { chat: ChatId, id: i32, reactions: Vec<Reaction> },
    /// The chat's latest pinned message, if any.
    Pinned { chat: ChatId, msg: Option<Msg> },
    /// The Stars balance and the latest entries of its history.
    Stars { balance: i64, history: Vec<StarTx> },
    /// The emoji reactions that can be used.
    ReactionList(Vec<String>),
    /// A user's last-seen status changed.
    Status { chat: ChatId, status: Status },
    /// The other side read our messages up to `max_id`.
    ReadOutbox { chat: ChatId, max_id: i32 },
    /// A profile picture, a few dozen pixels across.
    Avatar { chat: ChatId, picture: Picture },
    /// A download is done, at this path.
    Downloaded { chat: ChatId, id: i32, path: PathBuf },
}

/// The running back end; dropping it ends the connection and the thread.
pub struct Tg {
    tx: UnboundedSender<Cmd>,
    rx: std::sync::mpsc::Receiver<Event>,
    wake: OwnedFd,
}

/// The data directory, `$XDG_DATA_HOME/davide-apps/tg`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/tg")
}

/// The download directory, `$XDG_CACHE_HOME/davide-apps/tg`.
pub fn cache() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    cache.join("davide-apps/tg")
}

#[derive(Clone)]
struct Out {
    tx: std::sync::mpsc::Sender<Event>,
    wake: Arc<OwnedFd>,
}

impl Out {
    fn send(&self, e: Event) {
        if let Event::Error(m) = &e {
            log::error!(target: "tg", "error shown in the window: {m}");
        }
        let _ = self.tx.send(e);
        unsafe { libc::write(self.wake.as_raw_fd(), b"x".as_ptr().cast(), 1) };
    }
}

impl Tg {
    pub fn start(dir: PathBuf) -> std::io::Result<Tg> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = unbounded_channel();
        let (events, rx) = std::sync::mpsc::channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        std::thread::Builder::new().name("tg".into()).spawn(move || rt.block_on(run(dir, cmds, out)))?;
        Ok(Tg { tx, rx, wake })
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

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())
}

/// Writes `data` at `path` through a temporary file, in a directory only
/// the owner reads.
fn save(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// A JPEG halved until it is no more than twice `PICTURE` across.
fn decode(data: &[u8]) -> Option<Picture> {
    let mut img = jpeg::decode(data).inspect_err(|e| log::warn!(target: "tg", "picture of {} bytes not decoded: {e}", data.len())).ok()?;
    while img.width.max(img.height) >= 2 * chat::PICTURE as usize && img.width.min(img.height) >= 2 {
        img = jpeg::halve(&img);
    }
    Some(Picture { width: img.width as u32, height: img.height as u32, rgba: img.pixels })
}

/// A file name of `name` that cannot leave its directory.
fn plain_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c == '/' || c == '\0' { '_' } else { c }).collect();
    let n = n.trim_start_matches('.');
    if n.is_empty() { "file".into() } else { n.to_string() }
}

fn read_api(dir: &Path) -> Option<(i32, String)> {
    let text = std::fs::read_to_string(dir.join("api")).ok()?;
    let mut lines = text.lines();
    let id = lines.next()?.trim().parse().ok()?;
    let hash = lines.next()?.trim().to_string();
    Some((id, hash))
}

/// An error as the window shows it.
fn describe(e: &InvocationError) -> String {
    log::warn!(target: "tg", "request failed: {e} ({e:?})");
    match e {
        InvocationError::Rpc(r) => match (r.name.as_str(), r.value) {
            ("FLOOD_WAIT", Some(s)) => format!("troppi tentativi: riprova tra {s} s"),
            ("PHONE_NUMBER_INVALID", _) => "numero non valido (con il prefisso, es. +39…)".into(),
            ("PHONE_NUMBER_BANNED", _) => "numero bloccato da Telegram".into(),
            ("PHONE_CODE_EXPIRED", _) => "codice scaduto: Esc e chiedine un altro".into(),
            (name, _) => format!("Telegram: {name}"),
        },
        InvocationError::Io(e) => format!("rete: {e}"),
        e => e.to_string(),
    }
}

fn sign_in_error(e: SignInError) -> String {
    match e {
        SignInError::SignUpRequired => "nessun account con questo numero: registrati dall'app ufficiale".into(),
        SignInError::InvalidCode => "codice errato".into(),
        SignInError::InvalidPassword(_) => "password errata".into(),
        SignInError::PasswordRequired(_) => "serve la password".into(),
        SignInError::Other(e) => describe(&e),
    }
}

/// Why a session ended.
enum End {
    /// The window is gone.
    Closed,
    LoggedOut,
    /// Telegram refused the api_id and api_hash.
    BadApi,
}

async fn run(dir: PathBuf, mut cmds: UnboundedReceiver<Cmd>, out: Out) {
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return out.send(Event::Error(format!("{}: {e}", dir.display())));
    }
    let path = dir.join("session");
    loop {
        let Some((id, hash)) = api(&dir, &mut cmds, &out).await else { return };
        let session = Arc::new(FileSession::open(path.clone()));
        let params = ConnectionParams { device_model: "davide-apps".into(), app_version: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
        let SenderPool { runner, handle, updates } = SenderPool::with_configuration(Arc::clone(&session), id, params);
        let client = Client::new(handle);
        let pool = tokio::spawn(runner.run());
        let link = Link { client: client.clone(), session: Arc::clone(&session), out: out.clone(), me: Default::default(), photos: Default::default(), fetching: Arc::new(tokio::sync::Semaphore::new(4)), secrets: Arc::new(std::sync::Mutex::new(secret::load_chats(&dir).into_iter().map(|c| (c.id, c)).collect())), dir: dir.clone(), stickers: Default::default() };
        let end = account(&link, &hash, &mut cmds, updates).await;
        drop((link, client));
        let _ = pool.await;
        log::info!(target: "tg", "session ended: {}", match end { End::Closed => "closed", End::LoggedOut => "logged out", End::BadApi => "bad api id/hash" });
        match end {
            End::Closed => return,
            End::LoggedOut => {
                if let Err(e) = std::fs::remove_file(&path) {
                    log::warn!(target: "tg", "logout: the session file was not removed: {e} ({e:?})");
                }
            }
            End::BadApi => {
                if let Err(e) = std::fs::remove_file(dir.join("api")) {
                    log::warn!(target: "tg", "bad api: the saved api file was not removed: {e} ({e:?})");
                }
                out.send(Event::Error("api_id o api_hash non validi".into()));
            }
        }
    }
}

/// The saved api_id and api_hash, else the ones the window gives (saved).
async fn api(dir: &Path, cmds: &mut UnboundedReceiver<Cmd>, out: &Out) -> Option<(i32, String)> {
    if let Some(api) = read_api(dir) {
        return Some(api);
    }
    out.send(Event::NeedApi);
    loop {
        if let Cmd::Api { id, hash } = cmds.recv().await? {
            match write_private(&dir.join("api"), &format!("{id}\n{hash}\n")) {
                Ok(()) => return Some((id, hash)),
                Err(e) => {
                    log::error!(target: "tg", "the api file was not written: {e} ({e:?})");
                    out.send(Event::Error(e.to_string()))
                }
            }
        }
    }
}

/// The secret chat a command is for, when it is for one.
fn secret_command(cmd: &Cmd) -> Option<ChatId> {
    let chat = match cmd {
        Cmd::Open(c) | Cmd::Read(c) | Cmd::Typing(c) | Cmd::Avatar(c) => *c,
        Cmd::Older { chat, .. }
        | Cmd::OpenAt { chat, .. }
        | Cmd::Newer { chat, .. }
        | Cmd::ReadUpTo { chat, .. }
        | Cmd::Send { chat, .. }
        | Cmd::Edit { chat, .. }
        | Cmd::Delete { chat, .. }
        | Cmd::Search { chat, .. }
        | Cmd::Picture { chat, .. }
        | Cmd::Download { chat, .. }
        | Cmd::Save { chat, .. }
        | Cmd::SendFiles { chat, .. }
        | Cmd::SendVoice { chat, .. }
        | Cmd::SendSticker { chat, .. }
        | Cmd::React { chat, .. }
        | Cmd::PinMessage { chat, .. }
        | Cmd::Pinned(chat)
        | Cmd::Pin { chat, .. }
        | Cmd::Mute { chat, .. }
        | Cmd::Archive { chat, .. }
        | Cmd::MarkUnread(chat) => *chat,
        Cmd::Forward { from, to, .. } => [*from, *to].into_iter().find(|c| secret_of(*c).is_some())?,
        _ => return None,
    };
    secret_of(chat).map(|_| chat)
}

/// A file's type from its name, for what Telegram shows each kind as.
fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "oga" | "opus") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("txt" | "md" | "log") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// A profile picture's file in the cache: the chat and the photo's id.
fn avatar_file(chat: ChatId, photo_id: i64) -> PathBuf {
    cache().join("avatars").join(format!("{}_{photo_id}.jpg", chat.bot_api_dialog_id_unchecked()))
}

/// How long a sender's picture is trusted without asking Telegram.
const AVATAR_TTL: Duration = Duration::from_secs(24 * 3600);

/// The newest cached picture of `chat` (any photo id) and its age.
fn cached_avatar(chat: ChatId) -> Option<(PathBuf, Duration)> {
    let prefix = format!("{}_", chat.bot_api_dialog_id_unchecked());
    std::fs::read_dir(cache().join("avatars"))
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?.elapsed().unwrap_or_default())))
        .min_by_key(|(_, age)| *age)
}

fn photo_id(p: &grammers_client::media::ChatPhoto) -> i64 {
    match &p.raw {
        tl::enums::InputFileLocation::InputPeerPhotoFileLocation(l) => l.photo_id,
        _ => 0,
    }
}

/// A voice message's waveform, 5-bit samples packed little-endian.
fn pack_waveform(samples: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; (samples.len() * 5).div_ceil(8) + 1];
    for (i, s) in samples.iter().enumerate() {
        let (byte, bit) = (i * 5 / 8, i * 5 % 8);
        let word = ((*s & 31) as u16) << bit;
        out[byte] |= word as u8;
        out[byte + 1] |= (word >> 8) as u8;
    }
    out.truncate((samples.len() * 5).div_ceil(8));
    out
}

/// What the account's commands work with.
#[derive(Clone)]
struct Link {
    client: Client,
    session: Arc<FileSession>,
    out: Out,
    /// The profile pictures of the listed chats, as the list gave them.
    photos: Arc<std::sync::Mutex<std::collections::HashMap<ChatId, grammers_client::media::ChatPhoto>>>,
    /// Profile pictures being fetched at once.
    fetching: Arc<tokio::sync::Semaphore>,
    /// The account's own chat, once logged in.
    me: Arc<std::sync::OnceLock<ChatId>>,
    /// The data directory: the secret chats live under it.
    dir: PathBuf,
    /// The secret chats, by their own ids.
    secrets: Arc<std::sync::Mutex<std::collections::HashMap<i32, secret::Chat>>>,
    /// The stickers of the packs fetched, by document id: what sending one needs.
    stickers: Arc<std::sync::Mutex<std::collections::HashMap<i64, tl::types::Document>>>,
}

/// Logs in if needed, then serves the window's commands and Telegram's
/// updates until the log out or the window's end.
async fn account(link: &Link, hash: &str, cmds: &mut UnboundedReceiver<Cmd>, updates: tokio::sync::mpsc::Receiver<grammers_client::session::updates::UpdatesLike>) -> End {
    let (client, out) = (&link.client, &link.out);
    out.send(Event::Connecting);
    let authorized = loop {
        match client.is_authorized().await {
            Ok(a) => break a,
            Err(e) => {
                out.send(Event::Error(describe(&e)));
                tokio::select! {
                    _ = tokio::time::sleep(RETRY) => out.send(Event::Connecting),
                    cmd = cmds.recv() => if cmd.is_none() { return End::Closed },
                }
            }
        }
    };
    let user = if authorized {
        match client.get_me().await {
            Ok(u) => Some(u),
            Err(e) => {
                log::warn!(target: "tg", "get_me failed: {e} ({e:?})");
                None
            }
        }
    } else {
        match login(client, hash, cmds, out).await {
            Ok(u) => Some(u),
            Err(end) => return end,
        }
    };
    if let Some(u) = &user {
        let _ = link.me.set(u.id());
    }
    let name = user.map_or_else(String::new, |u| u.full_name());
    out.send(Event::Ready { name });
    // The list first: it caches the peers the updates refer to.
    link.chats().await;
    link.folders().await;
    let sharing = link.clone();
    tokio::spawn(async move { sharing.share_contacts().await });
    let mut stream = match client.stream_updates(updates, UpdatesConfiguration { catch_up: false }).await {
        Ok(s) => Some(s),
        Err(e) => {
            out.send(Event::Error(format!("aggiornamenti: {e}")));
            None
        }
    };
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(Cmd::LogOut) => {
                    if let Err(e) = client.sign_out().await {
                        out.send(Event::Error(describe(&e)));
                        continue;
                    }
                    return End::LoggedOut;
                }
                Some(cmd) => {
                    if let Err(e) = link.command(cmd).await {
                        out.send(Event::Error(e));
                    }
                }
                None => return End::Closed,
            },
            update = async { stream.as_mut().unwrap().next().await }, if stream.is_some() => match update {
                Ok(u) => link.update(u),
                Err(e) => out.send(Event::Error(describe(&e))),
            },
        }
    }
}

impl Link {
    async fn peer(&self, chat: ChatId) -> Result<PeerRef, String> {
        match self.session.peer_ref(chat).await {
            Ok(Some(p)) => Ok(p),
            _ => Err("chat sconosciuta: ricarica la lista".into()),
        }
    }

    async fn chats(&self) {
        let mut it = self.client.iter_dialogs().limit(CHATS);
        let mut chats = Vec::new();
        loop {
            match it.next().await {
                Ok(Some(d)) => {
                    if let Ok(Some(photo)) = d.peer().photo(false).await {
                        self.photos.lock().unwrap().insert(d.peer_id(), photo);
                    }
                    chats.push(chat::chat(&d));
                }
                Ok(None) => break,
                Err(e) => return self.out.send(Event::Error(describe(&e))),
            }
        }
        // People tg has no name for get the one the address book has.
        if chats.iter().any(|c| c.name.is_empty() && c.kind == Kind::User) {
            let names = contacts::names(&self.dir);
            for c in chats.iter_mut().filter(|c| c.name.is_empty() && c.kind == Kind::User) {
                if let Some(n) = names.get(&c.id.bot_api_dialog_id_unchecked()) {
                    c.name = n.clone();
                }
            }
        }
        chats.extend(self.secret_list());
        self.out.send(Event::Chats(chats));
    }

    async fn folders(&self) {
        match self.client.invoke(&tl::functions::messages::GetDialogFilters {}).await {
            Ok(tl::enums::messages::DialogFilters::Filters(f)) => self.out.send(Event::Folders(chat::folders(f.filters, self.me.get().copied()))),
            Err(e) => self.out.send(Event::Error(format!("cartelle: {}", describe(&e)))),
        }
    }

    async fn history(&self, chat: ChatId, before: Option<i32>) -> Result<(), String> {
        let peer = self.peer(chat).await?;
        let mut it = self.client.iter_messages(peer).limit(PAGE);
        if let Some(id) = before {
            it = it.offset_id(id);
        }
        let mut messages = Vec::new();
        while let Some(m) = it.next().await.map_err(|e| describe(&e))? {
            messages.push(chat::msg(&m));
        }
        messages.reverse();
        self.out.send(Event::History { chat, messages, older: before.is_some() });
        Ok(())
    }

    /// Up to one page of the messages after `after`, oldest first, and
    /// whether that reaches the newest.
    async fn after(&self, chat: ChatId, after: i32) -> Result<(Vec<Msg>, bool), String> {
        let peer = self.peer(chat).await?;
        let mut it = self.client.iter_messages(peer).reverse(true).offset_id(after).limit(PAGE);
        let mut messages = Vec::new();
        while let Some(m) = it.next().await.map_err(|e| describe(&e))? {
            messages.push(chat::msg(&m));
        }
        messages.sort_by_key(|m| m.id);
        let at_end = messages.len() < PAGE;
        Ok((messages, at_end))
    }

    /// A page up to message `after` and the page after it, as one window.
    async fn around(&self, chat: ChatId, after: i32) -> Result<(), String> {
        let peer = self.peer(chat).await?;
        let mut it = self.client.iter_messages(peer).offset_id(after + 1).limit(PAGE / 2);
        let mut messages = Vec::new();
        while let Some(m) = it.next().await.map_err(|e| describe(&e))? {
            messages.push(chat::msg(&m));
        }
        let (newer, at_end) = self.after(chat, after).await?;
        messages.extend(newer);
        messages.sort_by_key(|m| m.id);
        messages.dedup_by_key(|m| m.id);
        self.out.send(Event::Around { chat, messages, at_end });
        Ok(())
    }

    async fn command(&self, cmd: Cmd) -> Result<(), String> {
        let e = |e: InvocationError| describe(&e);
        // What a secret chat does itself; what it cannot do is said.
        if let Some(chat) = secret_command(&cmd) {
            return match cmd {
                Cmd::Open(chat) => {
                    self.secret_history(chat, None);
                    Ok(())
                }
                Cmd::Older { chat, before } => {
                    self.secret_history(chat, Some(before));
                    Ok(())
                }
                Cmd::Send { text, .. } => self.secret_text(chat, text).await,
                Cmd::Read(chat) | Cmd::ReadUpTo { chat, .. } => self.secret_read(chat).await,
                Cmd::Typing(chat) => self.secret_typing(chat).await,
                Cmd::Avatar(_) | Cmd::Pinned(_) => Ok(()),
                _ => Err("nelle chat segrete questo non è ancora possibile".into()),
            };
        }
        match cmd {
            Cmd::SecretStart { user, name } => self.secret_start(user, name).await?,
            Cmd::SecretClose(chat) => self.secret_close(chat).await?,
            Cmd::Chats => self.chats().await,
            Cmd::Folders => self.folders().await,
            Cmd::Open(chat) => self.history(chat, None).await?,
            Cmd::Older { chat, before } => self.history(chat, Some(before)).await?,
            Cmd::OpenAt { chat, after } => self.around(chat, after).await?,
            Cmd::Newer { chat, after } => {
                let (messages, at_end) = self.after(chat, after).await?;
                self.out.send(Event::Newer { chat, messages, at_end });
            }
            Cmd::ReadUpTo { chat, max_id } => {
                let peer = self.peer(chat).await?;
                match chat.kind() {
                    grammers_client::session::types::PeerKind::Channel => self.client.invoke(&tl::functions::channels::ReadHistory { channel: peer.into(), max_id }).await.map(drop),
                    _ => self.client.invoke(&tl::functions::messages::ReadHistory { peer: peer.into(), max_id }).await.map(drop),
                }
                .map_err(e)?
            }
            Cmd::Read(chat) => self.client.mark_as_read(self.peer(chat).await?).await.map_err(e)?,
            Cmd::Send { chat, text, reply_to } => {
                let m = self.client.send_message(self.peer(chat).await?, InputMessage::new().text(text).reply_to(reply_to)).await.map_err(e)?;
                self.out.send(Event::Message(chat::msg(&m)));
            }
            Cmd::Edit { chat, id, text } => {
                let peer = self.peer(chat).await?;
                self.client.edit_message(peer, id, InputMessage::new().text(text)).await.map_err(e)?;
                for m in self.client.get_messages_by_id(peer, &[id]).await.map_err(e)?.into_iter().flatten() {
                    self.out.send(Event::Message(chat::msg(&m)));
                }
            }
            Cmd::Delete { chat, ids } => {
                self.client.delete_messages(self.peer(chat).await?, &ids).await.map_err(e)?;
                self.out.send(Event::Deleted { chat: Some(chat), ids });
            }
            Cmd::Forward { from, ids, to } => {
                let (src, dst) = (self.peer(from).await?, self.peer(to).await?);
                for m in self.client.forward_messages(dst, &ids, src).await.map_err(e)?.into_iter().flatten() {
                    self.out.send(Event::Message(chat::msg(&m)));
                }
            }
            Cmd::Search { chat, query } => {
                let mut it = self.client.search_messages(self.peer(chat).await?).query(&query).limit(PAGE);
                let mut messages = Vec::new();
                while let Some(m) = it.next().await.map_err(e)? {
                    messages.push(chat::msg(&m));
                }
                self.out.send(Event::Found { chat, query, messages });
            }
            Cmd::Picture { chat, id } => {
                let link = self.clone();
                tokio::spawn(async move { link.picture(chat, id).await });
            }
            Cmd::Save { chat, id, to } => {
                let link = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = link.save(chat, id, to).await {
                        link.out.send(Event::Note(String::new()));
                        link.out.send(Event::Error(e));
                    }
                });
            }
            Cmd::React { chat, id, emoji } => {
                use grammers_client::message::InputReactions;
                let peer = self.peer(chat).await?;
                let reactions = emoji.as_deref().map_or_else(InputReactions::remove, InputReactions::emoticon);
                self.client.send_reactions(peer, id, reactions).await.map_err(e)?;
            }
            Cmd::PinMessage { chat, id, on } => {
                let peer = self.peer(chat).await?;
                let pin = tl::functions::messages::UpdatePinnedMessage { silent: true, unpin: !on, pm_oneside: false, peer: peer.into(), id };
                self.client.invoke(&pin).await.map_err(e)?;
                self.pinned(chat).await;
            }
            Cmd::Pinned(chat) => self.pinned(chat).await,
            Cmd::Stars => {
                let status = self.client.invoke(&tl::functions::payments::GetStarsStatus { ton: false, peer: tl::enums::InputPeer::PeerSelf }).await.map_err(e)?;
                let (balance, history) = chat::stars(&status);
                self.out.send(Event::Stars { balance, history });
            }
            Cmd::ReactionList => {
                let all = self.client.invoke(&tl::functions::messages::GetAvailableReactions { hash: 0 }).await.map_err(e)?;
                if let tl::enums::messages::AvailableReactions::Reactions(r) = all {
                    let list = r.reactions.into_iter().map(|a| {
                        let tl::enums::AvailableReaction::Reaction(a) = a;
                        a
                    });
                    self.out.send(Event::ReactionList(list.filter(|a| !a.inactive && !a.premium).map(|a| a.reaction).collect()));
                }
            }
            Cmd::Pin { chat, on } => {
                let peer = self.peer(chat).await?;
                let toggle = tl::functions::messages::ToggleDialogPin { pinned: on, peer: tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer: peer.into() }) };
                self.client.invoke(&toggle).await.map_err(e)?;
                self.chats().await;
            }
            Cmd::Mute { chat, on } => {
                let peer = self.peer(chat).await?;
                let settings = tl::types::InputPeerNotifySettings { show_previews: None, silent: None, mute_until: Some(if on { i32::MAX } else { 0 }), sound: None, stories_muted: None, stories_hide_sender: None, stories_sound: None };
                let update = tl::functions::account::UpdateNotifySettings {
                    peer: tl::enums::InputNotifyPeer::Peer(tl::types::InputNotifyPeer { peer: peer.into() }),
                    settings: tl::enums::InputPeerNotifySettings::Settings(settings),
                };
                self.client.invoke(&update).await.map_err(e)?;
                self.chats().await;
            }
            Cmd::Archive { chat, on } => {
                let peer = self.peer(chat).await?;
                let edit = tl::functions::folders::EditPeerFolders { folder_peers: vec![tl::enums::InputFolderPeer::Peer(tl::types::InputFolderPeer { peer: peer.into(), folder_id: if on { 1 } else { 0 } })] };
                self.client.invoke(&edit).await.map_err(e)?;
                self.chats().await;
            }
            Cmd::MarkUnread(chat) => {
                let peer = self.peer(chat).await?;
                let mark = tl::functions::messages::MarkDialogUnread { unread: true, parent_peer: None, peer: tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer: peer.into() }) };
                self.client.invoke(&mark).await.map_err(e)?;
            }
            Cmd::Typing(chat) => {
                let peer = self.peer(chat).await?;
                if let Err(e) = self.client.action(peer).oneshot(tl::enums::SendMessageAction::SendMessageTypingAction).await {
                    log::debug!(target: "tg", "typing action failed: {e}");
                }
            }
            Cmd::Avatar(chat) => {
                let link = self.clone();
                tokio::spawn(async move { link.avatar(chat).await });
            }
            Cmd::SendFiles { chat, files, caption, reply_to } => {
                let link = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = link.send_files(chat, files, caption, reply_to).await {
                        link.out.send(Event::Note(String::new()));
                        link.out.send(Event::Error(e));
                    }
                });
            }
            Cmd::SendVoice { chat, path, seconds, waveform, reply_to } => {
                let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                let name = path.file_name().map_or_else(|| "voice.ogg".into(), |n| n.to_string_lossy().into_owned());
                let up = self.client.upload_stream(&mut std::io::Cursor::new(&data), data.len(), name).await.map_err(|e| e.to_string())?;
                let msg = InputMessage::new()
                    .document(up)
                    .mime_type("audio/ogg")
                    .attribute(Attribute::Voice { duration: Duration::from_secs(seconds as u64), waveform: Some(pack_waveform(&waveform)) })
                    .reply_to(reply_to);
                let m = self.client.send_message(self.peer(chat).await?, msg).await.map_err(e)?;
                if let Err(e) = std::fs::remove_file(&path) {
                    log::warn!(target: "tg", "voice message sent, its file was not removed: {e}");
                }
                self.out.send(Event::Message(chat::msg(&m)));
            }
            Cmd::StickerSets => self.sticker_sets().await?,
            Cmd::Stickers(pack) => self.stickers(pack).await?,
            Cmd::StickerPicture(id) => {
                let link = self.clone();
                tokio::spawn(async move { link.sticker_picture(id).await });
            }
            Cmd::SendSticker { chat, id, reply_to } => self.send_sticker(chat, id, reply_to).await?,
            Cmd::Download { chat, id } => {
                let link = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = link.download(chat, id).await {
                        link.out.send(Event::Error(e));
                    }
                });
            }
            Cmd::Api { .. } | Cmd::Phone(_) | Cmd::Code(_) | Cmd::Password(_) | Cmd::Restart | Cmd::LogOut => {}
        }
        Ok(())
    }

    async fn media(&self, chat: ChatId, id: i32) -> Result<grammers_client::media::Media, String> {
        let peer = self.peer(chat).await?;
        let m = self.client.get_messages_by_id(peer, &[id]).await.map_err(|e| describe(&e))?.into_iter().flatten().next();
        m.and_then(|m| m.media()).ok_or_else(|| "il messaggio non ha più il file".into())
    }

    async fn fetch<D: grammers_client::media::Downloadable>(&self, d: &D) -> Result<Vec<u8>, String> {
        let mut it = self.client.iter_download(d);
        let mut data = Vec::new();
        while let Some(chunk) = it.next().await.map_err(|e| describe(&e))? {
            data.extend(chunk);
        }
        Ok(data)
    }

    /// The picture of message `id`, from the cache or downloaded into it.
    /// Failures stay quiet: the message keeps its label.
    async fn picture(&self, chat: ChatId, id: i32) {
        let path = cache().join("pictures").join(format!("{}_{id}.jpg", chat.bot_api_dialog_id_unchecked()));
        // A static sticker is a whole WebP file, which the window decodes.
        let webp = path.with_extension("webp");
        if let Ok(data) = std::fs::read(&webp) {
            return self.out.send(Event::Webp { chat, id, data });
        }
        let data = match std::fs::read(&path) {
            Ok(d) => d,
            Err(_) => {
                let Ok(media) = self.media(chat, id).await else { return };
                if let grammers_client::media::Media::Sticker(s) = &media {
                    // An animated one shows its thumbnail, a WebP too.
                    let data = if s.document.mime_type() == Some("image/webp") {
                        self.fetch(&s.document).await
                    } else {
                        let Some(size) = chat::thumb(&media, chat::STICKER) else { return };
                        self.fetch(&size).await
                    };
                    let data = match data {
                        Ok(d) => d,
                        Err(e) => return log::warn!(target: "tg", "sticker {id} of chat {chat:?}: fetch failed: {e}"),
                    };
                    if let Err(e) = save(&webp, &data) {
                        log::warn!(target: "tg", "sticker cache write failed: {e} ({e:?})");
                    }
                    return self.out.send(Event::Webp { chat, id, data });
                }
                let Some(size) = chat::thumb(&media, chat::PICTURE) else { return };
                let data = match self.fetch(&size).await {
                    Ok(d) => d,
                    Err(e) => return log::warn!(target: "tg", "picture {id} of chat {chat:?}: fetch failed: {e}"),
                };
                if let Err(e) = save(&path, &data) {
                    log::warn!(target: "tg", "picture cache write failed: {e} ({e:?})");
                }
                data
            }
        };
        if let Some(picture) = decode(&data) {
            self.out.send(Event::Picture { chat, id, picture });
        }
    }

        /// The latest pinned message of `chat`, as the window shows it.
    async fn pinned(&self, chat: ChatId) {
        let Ok(peer) = self.peer(chat).await else { return };
        let mut it = self.client.search_messages(peer).filter(tl::enums::MessagesFilter::InputMessagesFilterPinned).limit(1);
        if let Ok(found) = it.next().await {
            self.out.send(Event::Pinned { chat, msg: found.map(|m| chat::msg(&m)) });
        }
    }

    /// Uploads and sends `files` to `chat`, one message each.
    async fn send_files(&self, chat: ChatId, files: Vec<PathBuf>, caption: String, reply_to: Option<i32>) -> Result<(), String> {
        let peer = self.peer(chat).await?;
        for (k, path) in files.iter().enumerate() {
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let size = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?.len();
            if !path.is_file() || size == 0 {
                return Err(format!("{name}: non è un file da inviare"));
            }
            self.out.send(Event::Note(format!("invio di {name}…")));
            let up = self.client.upload_file(path).await.map_err(|e| format!("{name}: {e}"))?;
            let mime = mime_of(path);
            let msg = InputMessage::new().text(if k == 0 { caption.as_str() } else { "" }).reply_to(if k == 0 { reply_to } else { None });
            // Pictures up to 10 MB go as photos (compressed), the rest as files.
            let msg = if mime.starts_with("image/") && mime != "image/gif" && size <= 10 << 20 { msg.photo(up) } else { msg.document(up).mime_type(mime) };
            let m = self.client.send_message(peer, msg).await.map_err(|e| describe(&e))?;
            self.out.send(Event::Message(chat::msg(&m)));
        }
        self.out.send(Event::Note(String::new()));
        Ok(())
    }

    /// The profile picture of `chat`, from the cache or downloaded into it.
    /// A list's chats know their photo; a sender is asked about, at most
    /// once a day. Failures stay quiet: the chat keeps its initial.
    async fn avatar(&self, chat: ChatId) {
        let Ok(_slot) = self.fetching.acquire().await else { return };
        let known = self.photos.lock().unwrap().get(&chat).cloned();
        let path = match known {
            Some(p) => {
                let path = avatar_file(chat, photo_id(&p));
                if !path.exists() {
                    let data = match self.fetch(&p).await {
                        Ok(d) => d,
                        Err(e) => return log::warn!(target: "tg", "avatar of chat {chat:?}: fetch failed: {e}"),
                    };
                    if let Err(e) = save(&path, &data) {
                        log::warn!(target: "tg", "avatar cache write failed: {e} ({e:?})");
                    }
                }
                Some(path)
            }
            None => match cached_avatar(chat).filter(|(_, age)| *age < AVATAR_TTL) {
                Some((path, _)) => Some(path),
                None => {
                    let Ok(peer) = self.peer(chat).await else { return };
                    let Ok(peer) = self.client.resolve_peer(peer).await else { return };
                    match peer.photo(false).await {
                        Ok(Some(p)) => {
                            let data = match self.fetch(&p).await {
                                Ok(d) => d,
                                Err(e) => return log::warn!(target: "tg", "avatar of chat {chat:?}: fetch failed: {e}"),
                            };
                            let path = avatar_file(chat, photo_id(&p));
                            if let Err(e) = save(&path, &data) {
                                log::warn!(target: "tg", "avatar cache write failed: {e} ({e:?})");
                            }
                            Some(path)
                        }
                        Ok(None) => None,
                        Err(e) => return log::debug!(target: "tg", "avatar of chat {chat:?}: photo lookup failed: {e}"),
                    }
                }
            },
        };
        let Some(mut img) = path.and_then(|p| std::fs::read(p).ok()).and_then(|d| {
            jpeg::decode(&d).inspect_err(|e| log::warn!(target: "tg", "avatar of chat {chat:?}: {} bytes not decoded: {e}", d.len())).ok()
        }) else {
            return;
        };
        // Shown at most a few dozen pixels across: half the size, a quarter of the memory.
        if img.width >= 120 {
            img = jpeg::halve(&img);
        }
        self.out.send(Event::Avatar { chat, picture: Picture { width: img.width as u32, height: img.height as u32, rgba: img.pixels } });
    }

    /// Message `id`'s photo or file in the cache, downloaded if missing.
    async fn download(&self, chat: ChatId, id: i32) -> Result<(), String> {
        let path = self.cached(chat, id).await?;
        self.out.send(Event::Downloaded { chat, id, path });
        Ok(())
    }

    /// Message `id`'s file copied to `to`.
    async fn save(&self, chat: ChatId, id: i32, to: PathBuf) -> Result<(), String> {
        self.out.send(Event::Note("scarico il file…".into()));
        let from = self.cached(chat, id).await?;
        tokio::fs::copy(&from, &to).await.map_err(|e| format!("{}: {e}", to.display()))?;
        self.out.send(Event::Note(format!("salvato in {}", to.display())));
        Ok(())
    }

    /// The path of message `id`'s photo or file in the cache, downloaded if missing.
    async fn cached(&self, chat: ChatId, id: i32) -> Result<PathBuf, String> {
        let media = self.media(chat, id).await?;
        let name = plain_name(&chat::file_name(&media, id).ok_or("niente da scaricare")?);
        let path = cache().join("files").join(format!("{}_{id}", chat.bot_api_dialog_id_unchecked())).join(name);
        if !path.exists() {
            let data = self.fetch(&media).await?;
            save(&path, &data).map_err(|e| e.to_string())?;
        }
        Ok(path)
    }

    fn update(&self, u: Update) {
        use tl::enums::Update as U;
        match u {
            Update::NewMessage(m) | Update::MessageEdited(m) => self.out.send(Event::Message(chat::msg(&m))),
            Update::MessageDeleted(d) => {
                let chat = d.channel_id().and_then(ChatId::channel);
                self.out.send(Event::Deleted { chat, ids: d.into_messages() });
            }
            Update::Raw(r) => match r.raw {
                U::ReadHistoryInbox(r) => self.out.send(Event::Unread { chat: r.peer.into(), count: r.still_unread_count }),
                U::Encryption(u) => {
                    let link = self.clone();
                    tokio::spawn(async move { link.secret_update(u.chat).await });
                }
                U::NewEncryptedMessage(m) => {
                    let (chat_id, date, bytes) = match m.message {
                        tl::enums::EncryptedMessage::Message(x) => (x.chat_id, x.date, x.bytes),
                        tl::enums::EncryptedMessage::Service(x) => (x.chat_id, x.date, x.bytes),
                    };
                    let link = self.clone();
                    tokio::spawn(async move { link.secret_incoming(chat_id, bytes, date).await });
                }
                U::EncryptedChatTyping(t) => self.out.send(Event::Typing { chat: secret_chat_id(t.chat_id), who: Some(secret_chat_id(t.chat_id)), doing: Doing::Typing }),
                U::EncryptedMessagesRead(r) => self.secret_read_marked(r.chat_id, r.max_date as i64),
                U::UserTyping(t) => {
                    if let (Some(chat), Some(doing)) = (ChatId::user(t.user_id), chat::doing(&t.action)) {
                        self.out.send(Event::Typing { chat, who: Some(chat), doing });
                    }
                }
                U::ChatUserTyping(t) => {
                    if let (Some(chat), Some(doing)) = (ChatId::chat(t.chat_id), chat::doing(&t.action)) {
                        self.out.send(Event::Typing { chat, who: Some(t.from_id.into()), doing });
                    }
                }
                U::ChannelUserTyping(t) => {
                    if let (Some(chat), Some(doing)) = (ChatId::channel(t.channel_id), chat::doing(&t.action)) {
                        self.out.send(Event::Typing { chat, who: Some(t.from_id.into()), doing });
                    }
                }
                U::MessageReactions(r) => self.out.send(Event::Reactions { chat: r.peer.into(), id: r.msg_id, reactions: chat::reactions_of(&r.reactions) }),
                U::PinnedMessages(r) => {
                    let (link, chat) = (self.clone(), ChatId::from(r.peer));
                    tokio::spawn(async move { link.pinned(chat).await });
                }
                U::PinnedChannelMessages(r) => {
                    if let Some(chat) = ChatId::channel(r.channel_id) {
                        let link = self.clone();
                        tokio::spawn(async move { link.pinned(chat).await });
                    }
                }
                U::UserStatus(u) => {
                    if let Some(chat) = ChatId::user(u.user_id) {
                        self.out.send(Event::Status { chat, status: chat::status(&u.status) });
                    }
                }
                U::ReadHistoryOutbox(r) => self.out.send(Event::ReadOutbox { chat: r.peer.into(), max_id: r.max_id }),
                U::ReadChannelOutbox(r) => {
                    if let Some(chat) = ChatId::channel(r.channel_id) {
                        self.out.send(Event::ReadOutbox { chat, max_id: r.max_id });
                    }
                }
                // Pinned, muted or archived from another device: the list again.
                U::DialogPinned(_) | U::PinnedDialogs(_) | U::FolderPeers(_) => {
                    let link = self.clone();
                    tokio::spawn(async move { link.chats().await });
                }
                U::DialogFilter(_) | U::DialogFilterOrder(_) | U::DialogFilters => {
                    let link = self.clone();
                    tokio::spawn(async move { link.folders().await });
                }
                U::ReadChannelInbox(r) => {
                    if let Some(chat) = ChatId::channel(r.channel_id) {
                        self.out.send(Event::Unread { chat, count: r.still_unread_count });
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Phone, code, then the password if the account has one.
async fn login(client: &Client, hash: &str, cmds: &mut UnboundedReceiver<Cmd>, out: &Out) -> Result<grammers_client::peer::User, End> {
    out.send(Event::NeedPhone);
    let mut token = None;
    let mut password = None;
    loop {
        match cmds.recv().await.ok_or(End::Closed)? {
            Cmd::Phone(phone) => match client.request_login_code(&phone, hash).await {
                Ok(t) => {
                    token = Some(t);
                    out.send(Event::NeedCode);
                }
                Err(InvocationError::Rpc(r)) if r.name == "API_ID_INVALID" => return Err(End::BadApi),
                Err(e) => out.send(Event::Error(describe(&e))),
            },
            Cmd::Code(code) => {
                let Some(t) = &token else { continue };
                match client.sign_in(t, &code).await {
                    Ok(u) => return Ok(u),
                    Err(SignInError::PasswordRequired(p)) => {
                        out.send(Event::NeedPassword { hint: p.hint().map(str::to_string) });
                        password = Some(p);
                    }
                    Err(e) => out.send(Event::Error(sign_in_error(e))),
                }
            }
            Cmd::Password(pw) => {
                let Some(p) = password.take() else { continue };
                match client.check_password(p, pw.as_bytes()).await {
                    Ok(u) => return Ok(u),
                    Err(SignInError::InvalidPassword(p)) => {
                        password = Some(p);
                        out.send(Event::Error("password errata".into()));
                    }
                    Err(e) => {
                        log::warn!(target: "tg", "sign-in with the password failed: {e:?}");
                        token = None;
                        out.send(Event::NeedPhone);
                        out.send(Event::Error(sign_in_error(e)));
                    }
                }
            }
            Cmd::Restart => {
                (token, password) = (None, None);
                out.send(Event::NeedPhone);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_typed_by_their_names() {
        assert_eq!(mime_of(Path::new("/a/Foto.JPG")), "image/jpeg");
        assert_eq!(mime_of(Path::new("clip.mp4")), "video/mp4");
        assert_eq!(mime_of(Path::new("archivio.tar.xz")), "application/octet-stream");
    }

    /// Reaches Telegram with a made-up api_id: a fresh session gets its
    /// authorization key and asks for the phone number; Telegram refuses
    /// the api_id when the code is asked for. Needs the network.
    #[test]
    #[ignore]
    fn connects_and_asks_for_the_phone() {
        let dir = std::env::temp_dir().join(format!("davide-tg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("api"), "1\n00000000000000000000000000000000\n").unwrap();
        let tg = Tg::start(dir.clone()).unwrap();
        let mut seen = Vec::new();
        for _ in 0..300 {
            seen.extend(tg.take());
            if seen.contains(&Event::NeedPhone) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let session = std::fs::read_to_string(dir.join("session")).unwrap_or_default();
        assert_eq!(seen, [Event::Connecting, Event::NeedPhone]);
        assert!(session.lines().any(|l| l.starts_with("dc ") && !l.ends_with(" -")));
        tg.send(Cmd::Phone("+390000000000".into()));
        seen.clear();
        for _ in 0..300 {
            seen.extend(tg.take());
            if seen.contains(&Event::NeedApi) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let api = dir.join("api").exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen, [Event::Error("api_id o api_hash non validi".into()), Event::NeedApi]);
        assert!(!api);
    }

    /// With the account logged in at `DAVIDE_TG_LIVE` (a copy of the data
    /// directory): lists the chats and reads the first one's last page,
    /// without marking anything read. Prints counts only.
    #[test]
    #[ignore]
    fn lists_chats_and_history() {
        let Some(dir) = std::env::var_os("DAVIDE_TG_LIVE") else { return };
        let tg = Tg::start(PathBuf::from(dir)).unwrap();
        let wait = |want: &dyn Fn(&Event) -> bool| -> Vec<Event> {
            let mut seen = Vec::new();
            for _ in 0..300 {
                seen.extend(tg.take());
                if seen.iter().any(want) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            seen
        };
        let seen = wait(&|e| matches!(e, Event::Chats(_)));
        let Some(Event::Chats(chats)) = seen.into_iter().find(|e| matches!(e, Event::Chats(_))) else { panic!("no chats") };
        let unread: i32 = chats.iter().map(|c| c.unread).sum();
        eprintln!("{} chats, {} unread, {} with a last message, {} archived, {} contacts, {} bots", chats.len(), unread, chats.iter().filter(|c| c.last.is_some()).count(), chats.iter().filter(|c| c.archived).count(), chats.iter().filter(|c| c.contact).count(), chats.iter().filter(|c| c.bot).count());
        let seen = wait(&|e| matches!(e, Event::Folders(_)));
        if let Some(Event::Folders(folders)) = seen.into_iter().find(|e| matches!(e, Event::Folders(_))) {
            let held: Vec<usize> = folders.iter().map(|f| chats.iter().filter(|c| f.holds(c)).count()).collect();
            eprintln!("{} folders, chats in each: {held:?}", folders.len());
        }
        tg.send(Cmd::Open(chats[0].id));
        let seen = wait(&|e| matches!(e, Event::History { .. }));
        let Some(Event::History { messages, .. }) = seen.into_iter().find(|e| matches!(e, Event::History { .. })) else { panic!("no history") };
        eprintln!("{} messages, {} with entities, {} with media", messages.len(), messages.iter().filter(|m| !m.spans.is_empty()).count(), messages.iter().filter(|m| m.media.is_some()).count());
        assert!(messages.windows(2).all(|w| w[0].id < w[1].id));
        if let Some(first) = messages.first() {
            tg.send(Cmd::Older { chat: chats[0].id, before: first.id });
            let seen = wait(&|e| matches!(e, Event::History { older: true, .. }));
            let Some(Event::History { messages: page, .. }) = seen.into_iter().find(|e| matches!(e, Event::History { .. })) else { panic!("no older page") };
            eprintln!("{} older messages", page.len());
            assert!(page.iter().all(|m| m.id < first.id));
        }
        let mut pictured = messages.iter().find(|m| m.picture.is_some()).cloned();
        for c in chats.iter().skip(1).take(15) {
            if pictured.is_some() {
                break;
            }
            tg.send(Cmd::Open(c.id));
            let seen = wait(&|e| matches!(e, Event::History { .. }));
            if let Some(Event::History { messages, .. }) = seen.into_iter().find(|e| matches!(e, Event::History { .. })) {
                eprintln!("{} links in a chat's page", messages.iter().map(|m| m.links.len()).sum::<usize>());
                pictured = messages.into_iter().find(|m| m.picture.is_some());
            }
        }
        if let Some(m) = pictured {
            tg.send(Cmd::Picture { chat: m.chat, id: m.id });
            let seen = wait(&|e| matches!(e, Event::Picture { .. }));
            match seen.into_iter().find(|e| matches!(e, Event::Picture { .. })) {
                Some(Event::Picture { picture, .. }) => eprintln!("picture {}x{} (thumb {:?}, {:?})", picture.width, picture.height, m.picture, m.media),
                _ => eprintln!("no picture for {:?}", m.media),
            }
        }
        tg.send(Cmd::Search { chat: chats[0].id, query: "a".into() });
        let seen = wait(&|e| matches!(e, Event::Found { .. }));
        let Some(Event::Found { messages: found, .. }) = seen.into_iter().find(|e| matches!(e, Event::Found { .. })) else { panic!("no search") };
        eprintln!("{} found", found.len());
    }
}

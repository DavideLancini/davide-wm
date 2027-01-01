//! wa, the WhatsApp client. One window: the QR code to pair the first time,
//! then the chat list and the open chat (`draw.rs`). The connection is the
//! `wa` crate's, behind its governor: this window only asks for what the
//! person does (open a chat, write, look at the new messages).

mod draw;
mod panels;
pub mod service;

pub use ::wa::autostart;

/// What `davide-wm msg wa-check` prints: whether the store is whole.
pub fn check_report() -> String {
    ::wa::check::report(&::wa::dir())
}

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ::wa::media::{self, Info, Kind};
use ::wa::{note, Chat, ChatAct, Cmd, Event, Msg as Message, MsgAct};
use files::png::Image;
use wire::*;

use crate::audio::{PlayEvent, Player, RecordEvent, Recorder};
use crate::canvas::Canvas;
use crate::chatui::{Scroller, FRAME};
use crate::client::{Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

const APP_ID: &str = "davide-wa";
const APP_NAME: &str = "WhatsApp Beta";
const TITLE: &str = "WhatsApp";
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// "typing…" is told at most this often.
const TYPING_EVERY: Duration = Duration::from_secs(4);
/// A limit or a failure stays shown at least this long, a failure to
/// send this long.
const SHOWN: Duration = Duration::from_secs(2);
const FAILURE_SHOWN: Duration = Duration::from_secs(30);
/// A message still on its way after this long is shown as slow.
static PENDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
const SLOW_SEND: Duration = Duration::from_secs(3);
/// A send waiting in the queue is slow only after this long.
const QUEUE_TROUBLE: Duration = Duration::from_secs(120);

mod key {
    pub const RETURN: u32 = 0xff0d;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const UP: u32 = 0xff52;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const TAB: u32 = 0xff09;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
}

/// What the window shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Starting,
    /// Scan this from the phone.
    Qr(String),
    Paired,
    Ready,
    Offline,
    LoggedOut,
    /// The connection ended (the QR codes ran out): Enter starts again.
    Stopped,
}

/// How serious what the indicator says is: orange is a limit of ours, red is
/// something that does not work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Limit,
    Fault,
}

/// What the governor holds back.
struct Held {
    what: String,
    refused: bool,
    /// When the wait ends, and until when it stays shown.
    ready: Instant,
    shown: Instant,
}

pub struct Window {
    pub surface: u32,
    xdg: u32,
    toplevel: u32,
    size: (i32, i32),
    pending: (i32, i32),
}

/// Wanted: a window, or only the connection (the start of the session).
pub struct Open {
    pub window: bool,
}

/// What the file chooser is wanted for.
#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    /// Files to send to the open chat.
    Send,
    /// A destination for a message's file: the message, the name to offer.
    Save { id: String, name: String },
}

/// A range of text across the messages: where it began and where it is now,
/// each a message (by id) and a byte of what it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Sel {
    pub anchor: (String, usize),
    pub head: (String, usize),
}

/// What a click or a right click found.
struct Hit {
    msg: usize,
    /// The byte of the message's text there, on a row of text.
    byte: Option<usize>,
    kind: HitKind,
}

enum HitKind {
    /// The line that asks the phone for older messages.
    Load,
    Pic,
    /// The lines of a document's card.
    Card,
    /// A voice note: its play button, or where in it (0 to 1).
    Voice { play: bool, frac: f64 },
    Text,
}

/// The word of `text` around byte `at`, as a range.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let at = at.min(text.len());
    let (before, after) = text.split_at(at);
    let Some(here) = after.chars().next().or_else(|| before.chars().next_back()) else { return (0, 0) };
    let k = class(here);
    let start = before.char_indices().rev().take_while(|(_, c)| class(*c) == k).last().map_or(at, |(i, _)| i);
    let end = after.char_indices().find(|(_, c)| class(*c) != k).map_or(text.len(), |(i, _)| at + i);
    (start, end)
}

/// A copy of messages that hold files: the messages (id and the bytes of
/// their text taken) and the files still to come.
pub struct CopyJob {
    req: Vec<(String, (usize, usize))>,
    pending: Vec<String>,
    total: usize,
    failed: Vec<(String, String)>,
}

/// What a copy puts on the clipboard.
#[derive(Debug, PartialEq)]
pub struct Copied {
    pub text: String,
    /// The files of the messages, as absolute paths, in order.
    pub files: Vec<std::path::PathBuf>,
    /// A note line stands in place of each file that is not there, and why.
    pub notes: Vec<String>,
    /// Some text of the messages is in it (not only paths and notes).
    pub has_text: bool,
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Image => "immagine",
        Kind::Video => "video",
        Kind::Gif => "gif",
        Kind::Voice => "vocale",
        Kind::Audio => "audio",
        Kind::Document => "file",
        Kind::Sticker => "sticker",
    }
}

/// `file://` and the path with what a URI does not take written as `%XX`.
pub fn file_uri(path: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(*b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What can be done to a chat from its entry; the labels are tg's.
/// The emoji of the reactions' menu.
const REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    // A message.
    Reply,
    Edit,
    Forward,
    React,
    /// One emoji of the reactions' menu (an index of `REACTIONS`).
    Emoji(u8),
    PinMessage,
    RevokeAll,
    DeleteMe,
    Open,
    Save,
    Show,
    CopyPath,
    Copy,
    CopyImage,
    Select,
    // A chat.
    MarkRead,
    MarkUnread,
    Pin,
    Unpin,
    Mute,
    Unmute,
    Archive,
    Unarchive,
}

impl Act {
    pub fn label(&self) -> &'static str {
        match self {
            Act::Reply => "Rispondi",
            Act::Edit => "Modifica",
            Act::Forward => "Inoltra",
            Act::React => "Reagisci…",
            Act::Emoji(i) => REACTIONS[*i as usize],
            Act::PinMessage => "Fissa il messaggio",
            Act::RevokeAll => "Elimina per tutti",
            Act::DeleteMe => "Elimina per me",
            Act::Open => "Apri",
            Act::Save => "Salva con nome…",
            Act::Show => "Mostra nella cartella",
            Act::CopyPath => "Copia percorso",
            Act::Copy => "Copia",
            Act::CopyImage => "Copia immagine",
            Act::Select => "Seleziona",
            Act::MarkRead => "Segna come letta",
            Act::MarkUnread => "Segna come non letta",
            Act::Pin => "Fissa in alto",
            Act::Unpin => "Non fissare più",
            Act::Mute => "Silenzia",
            Act::Unmute => "Attiva le notifiche",
            Act::Archive => "Archivia",
            Act::Unarchive => "Estrai dall'archivio",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Act::Reply | Act::Edit | Act::Forward | Act::React | Act::Emoji(_) | Act::PinMessage | Act::RevokeAll | Act::DeleteMe => "",
            Act::Open | Act::Save | Act::Show | Act::CopyPath | Act::CopyImage | Act::Select => "",
            Act::Copy => "Ctrl+C",
            Act::MarkRead | Act::MarkUnread => "Ctrl+U",
            Act::Pin | Act::Unpin => "Ctrl+P",
            Act::Mute | Act::Unmute => "Ctrl+M",
            Act::Archive | Act::Unarchive => "Ctrl+E",
        }
    }

    fn cmd(self, chat: String) -> Cmd {
        let act = match self {
            Act::Reply | Act::Edit | Act::Forward | Act::React | Act::Emoji(_) | Act::PinMessage | Act::RevokeAll | Act::DeleteMe | Act::Open | Act::Save | Act::Show | Act::CopyPath | Act::Copy | Act::CopyImage | Act::Select => return Cmd::Open(chat),
            Act::MarkRead => ChatAct::Read(true),
            Act::MarkUnread => ChatAct::Read(false),
            Act::Pin => ChatAct::Pin(true),
            Act::Unpin => ChatAct::Pin(false),
            Act::Mute => ChatAct::Mute(true),
            Act::Unmute => ChatAct::Mute(false),
            Act::Archive => ChatAct::Archive(true),
            Act::Unarchive => ChatAct::Archive(false),
        };
        Cmd::Chat { chat, act }
    }
}

/// The right button's menu, over a chat's entry.
pub struct Menu {
    pub chat: String,
    /// The message it is over, if it is a message's.
    pub msg: Option<String>,
    pub at: (i32, i32),
    pub acts: Vec<Act>,
    pub hover: Option<usize>,
    /// A deletion waits for a second click: its place in `acts`.
    pub armed: Option<usize>,
}

/// What a media message shows: what it is, and the picture to draw (the
/// small preview the message carries, the whole one once fetched).
#[derive(Clone)]
pub struct Shown {
    pub info: Info,
    pub pic: Option<Rc<Image>>,
}

/// The text a message shows: what is written, or the caption of its media.
pub fn body(m: &Message, shown: Option<&Shown>) -> String {
    match shown {
        Some(s) => s.info.caption.clone(),
        None => m.text.clone(),
    }
}

/// `m:ss`.
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A voice note's levels as `n` bars of text.
pub fn wave_text(levels: &[u8], n: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    (0..n)
        .map(|i| {
            if levels.is_empty() {
                return BARS[1];
            }
            let (a, b) = (i * levels.len() / n, ((i + 1) * levels.len() / n).max(i * levels.len() / n + 1).min(levels.len()));
            let top = levels[a..b].iter().copied().max().unwrap_or(0) as usize;
            BARS[(top * 7 / 100).min(7)]
        })
        .collect()
}

/// A size and a kind of file, as a line.
pub fn size_label(bytes: u64, mime: &str) -> String {
    let size = if bytes >= 10 << 20 { format!("{} MB", bytes >> 20) } else if bytes >= 1 << 20 { format!("{:.1} MB", bytes as f64 / (1 << 20) as f64) } else if bytes >= 1 << 10 { format!("{} kB", bytes >> 10) } else { format!("{bytes} B") };
    let kind = mime.rsplit('/').next().unwrap_or("").trim();
    if kind.is_empty() { size } else { format!("{size} · {kind}") }
}

/// What is to happen to a file once it is downloaded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Follow {
    Open,
    Show,
    CopyPath,
    CopyImage,
    Play,
    /// Offered a place to be saved to.
    Save,
    /// Only to be had (the picture is shown larger).
    View,
}

/// The voice note that plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Playing {
    pub id: String,
    pub total: f64,
    pub pos: f64,
    pub paused: bool,
}

/// What wa asks the bus to show.
pub enum Notice {
    Show { key: u64, title: String, body: String },
    Withdraw(u64),
}

/// A picture up to this size is fetched when it comes into view.
const AUTO_IMAGE: u64 = 3 << 20;
/// A message older than this when it arrives (the server's backlog after a
/// long absence) does not ring.
const FRESH: i64 = 600;

/// Where the keys go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Focus {
    /// The list's filter: with no chat open, what is typed searches.
    Filter,
    Composer,
}

pub struct Wa {
    pub windows: Vec<Window>,
    backend: Option<::wa::WhatsApp>,
    step: Step,
    notice: Option<String>,
    /// Why the last message was not sent, and until when to say so.
    failure: Option<(String, Instant)>,
    /// The texts that were not sent, back in the composer when their chat is
    /// open.
    drafts: Vec<(String, String)>,
    held: Option<Held>,
    /// WhatsApp banned the number until then.
    ban: Option<Instant>,
    /// Messages handed to the back end, not yet sent.
    sending: Vec<Instant>,
    chats: Vec<Chat>,
    /// The open chat's id and its latest messages.
    open: Option<String>,
    msgs: Vec<Message>,
    /// The chat list's scroll, in pixels from its top.
    list_scroll: Scroller,
    /// The folder shown: all, unread, groups, archived.
    folder: usize,
    filter: Editor,
    /// The chat the arrows have chosen in the list.
    picked: usize,
    focus: Focus,
    /// Rows of the messages hidden below the view.
    /// The messages' scroll, in pixels up from the bottom.
    scroll: Scroller,
    /// What the messages' extent was and what the last message was, to keep
    /// the view in place when content comes.
    extent: (f32, String),
    /// What the list last followed (the selection, the folder, the filter): it
    /// follows again only when that changes, never while the person scrolls.
    follow_key: String,
    /// All the stored messages of the open chat are shown.
    exhausted: bool,
    /// What came of asking the phone for older ones, and since when it is asked.
    phone_line: Option<String>,
    phone_asked: Option<Instant>,
    /// How many messages were shown when older ones were last asked for.
    asked: Option<usize>,
    composer: Editor,
    /// The window has the keyboard.
    active: bool,
    typing: Option<Instant>,
    menu: Option<Menu>,
    /// The media of the messages shown, by message id.
    media: HashMap<String, Shown>,
    /// How far our messages got (1 sent, 2 delivered, 3 read), by id.
    acks: HashMap<String, u8>,
    /// The open chat's reactions: by message, who and emoji.
    reactions: HashMap<String, Vec<(String, String)>>,
    /// Who is typing, until when, by chat.
    typing_in: HashMap<String, Instant>,
    /// Online or last seen, by chat.
    online: HashMap<String, (bool, i64)>,
    /// The message the next one answers.
    replying: Option<String>,
    /// The message of ours being edited.
    editing: Option<String>,
    /// A message to send to the chat picked: its chat and id.
    forwarding: Option<(String, String)>,
    /// Files downloaded, by message id.
    files: HashMap<String, std::path::PathBuf>,
    /// Downloads asked for and not done, and what each is for.
    follow: HashMap<String, Follow>,
    fetching: HashSet<String>,
    /// Pictures whose fetch failed: not tried again by itself.
    fetch_failed: HashSet<String>,
    playing: Option<Playing>,
    player: Option<Player>,
    recorder: Option<Recorder>,
    /// A voice note being recorded: its chat, seconds so far, the level now.
    recording: Option<(String, f64, f32)>,
    /// Files are being dragged over the window.
    dropping: bool,
    drop: Option<u32>,
    /// A copy waiting for the files of the messages it takes.
    copying: Option<CopyJob>,
    /// Unread messages the back end said the open chat had, until the page
    /// that holds the first of them is loaded.
    unread_open: Option<usize>,
    /// The first unread message of the open chat: the divider goes before it.
    divider: Option<String>,
    /// The view is to be put at the divider (or the bottom) once laid out.
    place: bool,
    /// The newest incoming message receipts were asked for, and in which chat.
    read_sent: Option<(String, String)>,
    /// Texts sent and not yet echoed by the back end: chat, text, id of the
    /// bubble shown for them meanwhile.
    pending: Vec<(String, String, String)>,
    /// What waits in the back end's queues: what, how many, roughly how long.
    queues: HashMap<String, (usize, Duration)>,
    /// Why a file did not come, by message id.
    reasons: HashMap<String, String>,
    /// Where the data directory is (the files are under `media/`).
    dir: std::path::PathBuf,
    emojis: Option<panels::EmojiPanel>,
    stickers: Option<panels::StickerPanel>,
    /// The stickers of the panel, decoded.
    sticker_pics: HashMap<std::path::PathBuf, Rc<Image>>,
    /// The pictures of chats and people, decoded (None: none to show), by JID.
    avatars: HashMap<String, Option<Rc<Image>>>,
    /// The JIDs already asked for.
    avatars_asked: HashSet<String>,
    sel: Option<Sel>,
    /// The button is down on text: moving extends the selection.
    selecting: bool,
    chooser: Option<Want>,
    /// A line in the header for what is going on ("scarico il file…").
    note: Option<String>,
    notices: Vec<Notice>,
    /// The chats with a notification, by key (their place here).
    notified: Vec<String>,
}

impl Default for Wa {
    fn default() -> Wa {
        Wa { windows: Vec::new(), backend: None, step: Step::Starting, notice: None, failure: None, drafts: Vec::new(), held: None, ban: None, sending: Vec::new(), chats: Vec::new(), open: None, msgs: Vec::new(), list_scroll: Scroller::new(), folder: 0, filter: Editor::new(), picked: 0, focus: Focus::Filter, scroll: Scroller::new(), extent: (0.0, String::new()), follow_key: String::new(), exhausted: false, phone_line: None, phone_asked: None, asked: None, composer: Editor::new(), active: false, typing: None, menu: None, media: HashMap::new(), acks: HashMap::new(), reactions: HashMap::new(), typing_in: HashMap::new(), online: HashMap::new(), replying: None, editing: None, forwarding: None, files: HashMap::new(), follow: HashMap::new(), fetching: HashSet::new(), fetch_failed: HashSet::new(), playing: None, player: None, recorder: None, recording: None, dropping: false, drop: None, copying: None, unread_open: None, divider: None, place: false, read_sent: None, pending: Vec::new(), queues: HashMap::new(), reasons: HashMap::new(), dir: ::wa::dir(), emojis: None, stickers: None, sticker_pics: HashMap::new(), avatars: HashMap::new(), avatars_asked: HashSet::new(), sel: None, selecting: false, chooser: None, note: None, notices: Vec::new(), notified: Vec::new() }
    }
}

/// A JID's number, for a name we were not given.
pub(crate) fn name_of(jid: &str) -> String {
    ::wa::store::user_of(jid).to_string()
}

impl Wa {
    pub fn take_chooser(&mut self) -> Option<Want> {
        self.chooser.take()
    }

    /// A line in the header; empty takes it away.
    pub fn say(&mut self, line: &str) {
        self.note = (!line.is_empty()).then(|| line.to_string());
    }

    /// The text of message `id` as shown, if it is loaded.
    fn text_of(&self, id: &str) -> Option<String> {
        self.msgs.iter().find(|m| m.id == id).map(|m| body(m, self.media.get(&m.id)))
    }

    /// The selected bytes of each message's text, by id, in order.
    pub fn sel_spans(&self) -> HashMap<String, (usize, usize)> {
        self.sel_list().into_iter().map(|(m, s)| (m.id.clone(), s)).collect()
    }

    fn sel_list(&self) -> Vec<(&Message, (usize, usize))> {
        let Some(sel) = &self.sel else { return Vec::new() };
        let at = |id: &str| self.msgs.iter().position(|m| m.id == id);
        let (Some(a), Some(b)) = (at(&sel.anchor.0), at(&sel.head.0)) else { return Vec::new() };
        let ((i, from), (j, to)) = if (a, sel.anchor.1) <= (b, sel.head.1) { ((a, sel.anchor.1), (b, sel.head.1)) } else { ((b, sel.head.1), (a, sel.anchor.1)) };
        (i..=j)
            .map(|k| {
                let m = &self.msgs[k];
                let len = body(m, self.media.get(&m.id)).len();
                (m, (if k == i { from.min(len) } else { 0 }, if k == j { to.min(len) } else { len }))
            })
            .collect()
    }

    /// The selected text: inside one message as it is, across several each
    /// with a line of its sender and time.
    pub fn sel_text(&self) -> Option<String> {
        let list = self.sel_list();
        let text = |m: &Message, (a, b): (usize, usize)| body(m, self.media.get(&m.id)).get(a..b).unwrap_or("").to_string();
        match list[..] {
            [] => None,
            [(m, s)] => Some(text(m, s)).filter(|t| !t.is_empty()),
            _ => {
                let parts: Vec<String> = list
                    .into_iter()
                    .filter_map(|(m, s)| {
                        let t = text(m, s);
                        let who = if m.mine { "Tu".to_string() } else if m.name.is_empty() { name_of(&m.from) } else { m.name.clone() };
                        (!t.is_empty()).then(|| format!("{who}, {}\n{t}", crate::chatui::hm(m.time)))
                    })
                    .collect();
                Some(parts.join("\n\n")).filter(|t| !t.is_empty())
            }
        }
    }

    /// Where the file of message `id` is (or would be) in the cache.
    fn file_path(&self, id: &str) -> Option<std::path::PathBuf> {
        let shown = self.media.get(id)?;
        let chat = self.open.as_deref()?;
        Some(::wa::media_path(&self.dir, chat, id, &shown.info))
    }

    /// The messages a copy takes and the bytes of the text of each: the
    /// selection if it holds `id` (or `id` is none), else the message alone.
    fn copy_request(&self, id: Option<&str>) -> Vec<(String, (usize, usize))> {
        let list = self.sel_list();
        if !list.is_empty() && id.is_none_or(|id| list.iter().any(|(m, _)| m.id == id)) {
            return list.into_iter().map(|(m, s)| (m.id.clone(), s)).collect();
        }
        let Some(id) = id else { return Vec::new() };
        match self.msgs.iter().find(|m| m.id == id) {
            Some(m) => vec![(m.id.clone(), (0, body(m, self.media.get(&m.id)).len()))],
            None => Vec::new(),
        }
    }

    /// The text of a copy: what is written as it is, and each file as its
    /// absolute path on a line of its own at the place of its message (a note
    /// where it is not on the disk); across several messages, each under a
    /// line of its sender and time.
    pub fn copy_text(&self, req: &[(String, (usize, usize))]) -> Copied {
        let mut out = Copied { text: String::new(), files: Vec::new(), notes: Vec::new(), has_text: false };
        let mut parts = Vec::new();
        for (id, (a, b)) in req {
            let Some(m) = self.msgs.iter().find(|m| &m.id == id) else { continue };
            let shown = self.media.get(id);
            let mut lines: Vec<String> = Vec::new();
            let text = body(m, shown).get(*a..*b).unwrap_or("").to_string();
            let old_media = shown.is_none() && ::wa::store::is_media_text(&m.text) && m.media.is_empty();
            if !text.is_empty() && !old_media {
                out.has_text = true;
                lines.push(text);
            }
            if let Some(s) = shown {
                match self.file_path(id).filter(|p| p.is_file()) {
                    Some(p) => {
                        lines.push(p.to_string_lossy().into_owned());
                        out.files.push(p);
                    }
                    None => {
                        let what = if s.info.name.is_empty() { kind_word(s.info.kind).to_string() } else { s.info.name.clone() };
                        out.notes.push(what.clone());
                        lines.push(format!("[non scaricato: {what}]"));
                    }
                }
            } else if old_media {
                out.notes.push(m.text.clone());
                lines.push(format!("[non scaricato: {}]", m.text));
            }
            if !lines.is_empty() {
                let who = if m.mine { "Tu".to_string() } else if m.name.is_empty() { name_of(&m.from) } else { m.name.clone() };
                parts.push((format!("{who}, {}", crate::chatui::hm(m.time)), lines.join("\n")));
            }
        }
        out.text = match &parts[..] {
            [] => String::new(),
            [(_, one)] => one.clone(),
            _ => parts.iter().map(|(who, t)| format!("{who}\n{t}")).collect::<Vec<_>>().join("\n\n"),
        };
        out
    }

    /// The files a copy has still to fetch: those of its messages that are
    /// not on the disk and that have a descriptor to fetch them by.
    fn copy_missing(&self, req: &[(String, (usize, usize))]) -> Vec<String> {
        req.iter().filter(|(id, _)| self.file_path(id).is_some_and(|p| !p.is_file())).map(|(id, _)| id.clone()).collect()
    }

    /// What can be done to message `id`.
    fn message_acts(&self, id: &str) -> Vec<Act> {
        let Some(m) = self.msgs.iter().find(|m| m.id == id) else { return Vec::new() };
        let mut acts = vec![Act::Reply];
        if m.mine && !self.media.contains_key(id) && !m.text.starts_with('🚫') {
            acts.push(Act::Edit);
        }
        acts.push(Act::Forward);
        acts.push(Act::React);
        if let Some(s) = self.media.get(id) {
            acts.extend([Act::Open, Act::Save, Act::Show, Act::CopyPath]);
            if matches!(s.info.kind, Kind::Image | Kind::Sticker) {
                acts.push(Act::CopyImage);
            }
        }
        if !body(m, self.media.get(id)).is_empty() || self.media.contains_key(id) {
            acts.push(Act::Copy);
        }
        acts.push(Act::Select);
        acts.push(Act::PinMessage);
        if m.mine {
            acts.push(Act::RevokeAll);
        }
        acts.push(Act::DeleteMe);
        acts
    }

    /// What can be done to `chat` now.
    fn chat_acts(&self, chat: &str) -> Vec<Act> {
        let Some(c) = self.chats.iter().find(|c| c.id == chat) else { return Vec::new() };
        vec![
            if c.unread > 0 { Act::MarkRead } else { Act::MarkUnread },
            if c.pinned { Act::Unpin } else { Act::Pin },
            if c.muted { Act::Unmute } else { Act::Mute },
            if c.archived { Act::Unarchive } else { Act::Archive },
        ]
    }

    /// The chat the shortcuts act on: the open one, else the highlighted.
    fn target_chat(&self) -> Option<String> {
        self.open.clone().or_else(|| self.visible().get(self.picked).map(|c| c.id.clone()))
    }

    /// The picture of a downloaded message, shown instead of its preview.
    fn show_file(&mut self, id: &str, path: &std::path::Path) {
        let Some(shown) = self.media.get_mut(id) else { return };
        let Ok(data) = std::fs::read(path) else { return };
        let pic = match shown.info.kind {
            Kind::Image => media::jpeg_rgba(&data, 1280).map(|(w, h, rgba)| Image::new(w, h, rgba)).or_else(|| files::png::decode(&data).ok()),
            Kind::Sticker => crate::webp::decode(&data, 256),
            _ => None,
        };
        if let Some(p) = pic {
            shown.pic = Some(Rc::new(p));
        }
    }

    /// Learns what the media of `msgs` are, from their descriptors (once each).
    fn learn(&mut self, msgs: &[Message]) {
        let fresh: Vec<&Message> = msgs.iter().filter(|m| !m.media.is_empty() && !self.media.contains_key(&m.id)).collect();
        for m in fresh {
            let Some(info) = media::info(&m.media) else { continue };
            let pic = (!info.thumb.is_empty()).then(|| media::jpeg_rgba(&info.thumb, 512)).flatten().map(|(w, h, rgba)| Rc::new(Image::new(w, h, rgba)));
            self.media.insert(m.id.clone(), Shown { info, pic });
        }
    }

    pub fn ctx(&self) -> draw::Ctx<'_> {
        let unread = self.divider.as_deref().and_then(|id| {
            let at = self.msgs.iter().position(|m| m.id == id)?;
            Some((id, self.msgs[at..].iter().filter(|m| !m.mine && !::wa::store::is_service(m)).count()))
        });
        draw::Ctx { media: &self.media, acks: &self.acks, reactions: &self.reactions, top: self.top_line(), unread }
    }

    /// Where the first unread of the last `count` incoming messages is, if
    /// that many are loaded.
    fn boundary(&self, count: usize) -> Option<usize> {
        let incoming: Vec<usize> = (0..self.msgs.len()).filter(|&k| !self.msgs[k].mine && !::wa::store::is_service(&self.msgs[k])).collect();
        incoming.len().checked_sub(count).filter(|_| count > 0).map(|k| incoming[k])
    }

    /// A text the person sends: shown at once as a bubble of ours until the
    /// back end echoes it, and the view goes to it.
    fn send_text(&mut self, chat: String, text: String, reply: Option<String>) -> Cmd {
        let id = format!("pending-{}", self.pending.len() as u64 + PENDING.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        if self.open.as_deref() == Some(chat.as_str()) {
            self.msgs.push(Message { id: id.clone(), chat: chat.clone(), from: String::new(), name: String::new(), text: text.clone(), time, mine: true, media: String::new(), reply: String::new() });
        }
        self.pending.push((chat.clone(), text.clone(), id));
        self.scroll.go_to(0.0);
        Cmd::Send { chat, text, reply }
    }

    /// The bubble shown for a text that was echoed or failed goes.
    fn settle_pending(&mut self, chat: &str, text: &str) {
        if let Some(k) = self.pending.iter().position(|p| p.0 == chat && p.1 == text) {
            let (_, _, id) = self.pending.remove(k);
            self.msgs.retain(|m| m.id != id);
        }
    }

    /// The view is away from the newest message.
    pub(crate) fn away(&self, ch: i32) -> bool {
        self.open.is_some() && self.scroll.pos() > 2.0 * ch as f32
    }

    /// The line at the top of a chat whose stored messages are all shown.
    fn top_line(&self) -> Option<String> {
        if !self.exhausted || self.open.is_none() {
            return None;
        }
        Some(match (&self.phone_asked, &self.phone_line) {
            (Some(_), _) => "Richiesta al telefono: attendo la risposta…".to_string(),
            (None, Some(t)) => format!("{t} · clicca per riprovare"),
            (None, None) => "Carica messaggi più vecchi dal telefono".to_string(),
        })
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// The key of a chat's notification.
    fn key_of(&mut self, chat: &str) -> u64 {
        match self.notified.iter().position(|c| c == chat) {
            Some(k) => k as u64,
            None => {
                self.notified.push(chat.to_string());
                self.notified.len() as u64 - 1
            }
        }
    }

    /// A new message rings unless it is ours, old, from a muted or archived
    /// chat, or in the chat the person is looking at.
    fn announce(&mut self, m: &Message, now: i64) {
        let chat = self.chats.iter().find(|c| c.id == m.chat);
        let seen = !self.windows.is_empty() && self.active && self.open.as_deref() == Some(m.chat.as_str());
        if m.mine || seen || now - m.time > FRESH || chat.is_some_and(|c| c.muted || c.archived) {
            return;
        }
        let title = chat.map_or_else(|| name_of(&m.chat), |c| c.name.clone());
        let who = if chat.is_some_and(|c| c.group) && !m.name.is_empty() { format!("{}: ", m.name) } else { String::new() };
        let body: String = format!("{who}{}", m.text.replace('\n', " ")).chars().take(200).collect();
        let key = self.key_of(&m.chat);
        self.notices.push(Notice::Show { key, title, body });
    }

    /// The folders' names and how many chats in each have news.
    pub(crate) fn tabs(&self) -> Vec<(String, u32)> {
        let news = |f: &dyn Fn(&Chat) -> bool| self.chats.iter().filter(|c| c.unread > 0 && f(c)).count() as u32;
        vec![
            ("Tutte".into(), news(&|c| !c.archived)),
            ("Non lette".into(), news(&|c| !c.archived)),
            ("Gruppi".into(), news(&|c| !c.archived && c.group)),
            ("Archiviate".into(), news(&|c| c.archived)),
        ]
    }

    /// The chats of the folder, matching the filter.
    pub(crate) fn visible(&self) -> Vec<&Chat> {
        let needle = self.filter.text().trim().to_lowercase();
        self.chats
            .iter()
            .filter(|c| match self.folder {
                1 => !c.archived && c.unread > 0,
                2 => !c.archived && c.group,
                3 => c.archived,
                _ => !c.archived,
            })
            .filter(|c| needle.is_empty() || c.name.to_lowercase().contains(&needle))
            .collect()
    }

    /// What the connection's symbol and the header's second line say, if something is
    /// blocked, limited or wrong at `now`: the most serious first.
    pub(crate) fn indicator(&self, now: Instant) -> Option<(Level, String)> {
        let left = |t: Instant| t.saturating_duration_since(now);
        let secs = |d: Duration| if d < Duration::from_secs(10) { format!("{:.1} s", d.as_secs_f32()) } else { format!("{} s", d.as_secs()) };
        if let Some(until) = self.ban.filter(|u| *u > now) {
            let d = left(until).as_secs();
            return Some((Level::Fault, format!("sospeso: {}:{:02}", d / 60, d % 60)));
        }
        if let Some((why, _)) = self.failure.as_ref().filter(|(_, t)| *t > now) {
            return Some((Level::Fault, why.clone()));
        }
        if let Some(n) = &self.notice {
            return Some((Level::Fault, n.clone()));
        }
        if self.step == Step::Offline {
            return Some((Level::Fault, "offline".into()));
        }
        if let Some(h) = self.held.as_ref().filter(|h| h.shown > now) {
            let wait = left(h.ready);
            let text = if h.refused { format!("{}: attendi {}", h.what, secs(wait)) } else { format!("{}: in attesa {}", h.what, secs(wait)) };
            return Some((Level::Limit, text));
        }
        let oldest = self.sending.iter().map(|t| now.saturating_duration_since(*t)).max()?;
        let limit = if self.queues.contains_key("messaggi") { QUEUE_TROUBLE } else { SLOW_SEND };
        (oldest > limit).then(|| (Level::Limit, format!("invio in corso da {} s", oldest.as_secs())))
    }

    /// What waits in the back end, for the header: not a failure, a queue.
    pub(crate) fn queue_line(&self) -> Option<String> {
        let mut all: Vec<_> = self.queues.iter().collect();
        all.sort();
        let parts: Vec<String> = all.iter().map(|(what, (n, eta))| format!("{what}: {n} in coda, circa {} s", eta.as_secs().max(1))).collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// Something in the indicator changes with time.
    fn timed(&self) -> bool {
        self.held.is_some() || self.ban.is_some() || self.failure.is_some() || !self.sending.is_empty() || !self.typing_in.is_empty() || self.phone_asked.is_some()
    }

    /// Forgets what ran out.
    fn expire(&mut self, now: Instant) {
        self.held = self.held.take().filter(|h| h.shown > now);
        self.ban = self.ban.filter(|t| *t > now);
        self.failure = self.failure.take().filter(|(_, t)| *t > now);
        self.typing_in.retain(|_, t| *t > now);
        if self.phone_asked.is_some_and(|t| now.duration_since(t) > Duration::from_secs(60)) {
            self.phone_asked = None;
            self.phone_line = Some("il telefono non ha risposto (o non ha altro)".into());
        }
    }

    /// Opens a chat: its messages are asked for, the view goes to the end.
    fn open_chat(&mut self, id: &str) -> Vec<Cmd> {
        self.keep_draft();
        let mut cmds = Vec::new();
        if let Some(old) = self.open.clone().filter(|o| o != id) {
            // Files wanted for the chat left behind are not wanted any more.
            let ids: Vec<String> = self.fetching.drain().collect();
            self.follow.clear();
            self.copying = None;
            if !ids.is_empty() {
                cmds.push(Cmd::Cancel { chat: old, ids });
            }
        }
        self.open = Some(id.to_string());
        self.msgs.clear();
        self.reactions.clear();
        self.scroll.set(0.0);
        self.extent = (0.0, String::new());
        self.asked = None;
        (self.replying, self.editing, self.sel) = (None, None, None);
        (self.unread_open, self.divider, self.place, self.read_sent) = (None, None, true, None);
        (self.exhausted, self.phone_line, self.phone_asked) = (false, None, None);
        self.composer = Editor::new();
        if let Some(k) = self.drafts.iter().position(|(c, _)| c == id) {
            let (_, text) = self.drafts.remove(k);
            self.composer.insert_text(&text);
        }
        self.focus = Focus::Composer;
        cmds.push(Cmd::Open(id.to_string()));
        cmds
    }

    /// What was written in the open chat and not sent stays for when it is opened again.
    fn keep_draft(&mut self) {
        let Some(chat) = self.open.clone() else { return };
        let text = self.composer.text().to_string();
        self.drafts.retain(|(c, _)| *c != chat);
        if !text.trim().is_empty() && self.editing.is_none() {
            self.drafts.push((chat, text));
        }
    }

    fn set_folder(&mut self, k: usize) {
        self.folder = k;
        self.list_scroll.set(0.0);
        self.picked = 0;
    }

    fn move_selection(&mut self, delta: isize) -> Vec<Cmd> {
        let ids: Vec<String> = self.visible().iter().map(|c| c.id.clone()).collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let at = self.open.as_ref().and_then(|o| ids.iter().position(|i| i == o));
        let k = match at {
            Some(a) => (a as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
            None => 0,
        };
        self.open_chat(&ids[k])
    }
}

impl Program for Wa {
    type Request = Open;
    type Done = ();

    fn font_points() -> f32 {
        crate::chatui::SMALL_POINTS
    }

    fn index(&self, surface: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.surface == surface)
    }

    fn by_xdg(&self, xdg: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.xdg == xdg)
    }

    fn by_toplevel(&self, toplevel: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.toplevel == toplevel)
    }

    fn set_pending(&mut self, toplevel: u32, size: (i32, i32)) {
        if let Some(w) = self.windows.iter_mut().find(|w| w.toplevel == toplevel) {
            w.pending = size;
        }
    }

    fn size_of(&self, surface: u32) -> Option<(i32, i32)> {
        self.windows.iter().find(|w| w.surface == surface).map(|w| w.size)
    }

    /// A window, or the connection of a paired account: messages keep
    /// coming (and are kept) with no window.
    fn busy(&self) -> bool {
        !self.windows.is_empty() || (self.backend.is_some() && matches!(self.step, Step::Ready | Step::Offline | Step::Starting | Step::Paired))
    }

    fn request(c: &mut Client<Wa>, open: Open) {
        c.open_wa(open.window);
    }

    /// Messages handed to the back end and not yet sent.
    fn working(&self) -> bool {
        !self.sending.is_empty()
    }

    /// The folder tab and the open chat.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}", self.folder, self.open.as_deref().unwrap_or("")))
    }

    fn restore(c: &mut Client<Wa>, state: &str) {
        let (folder, chat) = state.split_once('\n').unwrap_or((state, ""));
        c.open_wa(true);
        c.app.set_folder(folder.parse().unwrap_or(0));
        if !chat.is_empty() {
            for cmd in c.app.open_chat(chat) {
                c.wa_send(cmd);
            }
        }
    }

    fn configure(c: &mut Client<Wa>, s: &mut State, i: usize, serial: u32) {
        c.wa_configure(s, i, serial);
    }

    fn close(c: &mut Client<Wa>, s: &mut State, i: usize) {
        c.wa_close(s, i);
    }

    fn key(c: &mut Client<Wa>, s: &mut State, i: usize, code: u32) {
        c.wa_key(s, i, code);
    }

    fn button(c: &mut Client<Wa>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.wa_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Wa>, s: &mut State, i: usize) {
        c.wa_motion(s, i);
    }

    fn wheel(c: &mut Client<Wa>, s: &mut State, i: usize, steps: i32) {
        c.wa_wheel_px(s, i, steps as f64, false);
    }

    fn pointer_left(c: &mut Client<Wa>) {
        c.wa_editor().release();
    }

    fn draw(c: &Client<Wa>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_wa(canvas, surface, focused);
    }

    fn active(c: &mut Client<Wa>, _i: usize, active: bool) {
        c.app.active = active;
        // Looking at the chat again: what is in view is read.
        if active {
            c.wa_mark_visible(_i);
        }
    }

    /// Once a second while the indicator counts something down.
    fn tick_every(&self) -> Option<Duration> {
        if self.scroll.moving() || self.list_scroll.moving() {
            return Some(FRAME);
        }
        self.timed().then_some(Duration::from_secs(1))
    }

    fn wheel_px(c: &mut Client<Wa>, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        c.wa_wheel_px(s, i, dy, precise)
    }

    fn tick(c: &mut Client<Wa>, s: &mut State) {
        if c.app.scroll.moving() || c.app.list_scroll.moving() {
            c.wa_glide(s);
        }
        c.app.expire(Instant::now());
        if !c.app.windows.is_empty() {
            c.wa_damage(s, 0);
        }
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::wa::WhatsApp::fd).into_iter().chain(self.player.as_ref().map(Player::fd)).chain(self.recorder.as_ref().map(Recorder::fd)).collect()
    }

    fn fd_ready(c: &mut Client<Wa>, s: &mut State, fd: std::os::fd::RawFd) {
        if c.app.player.as_ref().is_some_and(|p| p.fd() == fd) || c.app.recorder.as_ref().is_some_and(|r| r.fd() == fd) {
            return c.wa_sound(s);
        }
        c.wa_ready(s);
    }

    fn pasted(c: &mut Client<Wa>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        match kind {
            PasteKind::Text => {
                if let Some(i) = c.app.index(surface) {
                    c.wa_editor().insert_text(&String::from_utf8_lossy(data));
                    c.wa_damage(s, i);
                }
            }
            PasteKind::Drop { offer, .. } => {
                c.send(Msg::new(offer, wl_data_offer::req::FINISH));
                c.send(Msg::new(offer, wl_data_offer::req::DESTROY));
                c.offers.remove(&offer);
                c.flush();
                c.wa_files(s, "text/uri-list", data);
            }
            PasteKind::Files(mime) => c.wa_files(s, &mime, data),
        }
    }

    fn drag_enter(c: &mut Client<Wa>, s: &mut State, serial: u32, _surface: u32, _pos: (f64, f64), offer: u32) {
        let mimes = c.offers.get(&offer).cloned().unwrap_or_default();
        let files = matches!(c.app.step, Step::Ready | Step::Offline) && c.app.open.is_some() && mimes.iter().any(|m| m == "text/uri-list");
        c.send(Msg::new(offer, wl_data_offer::req::ACCEPT).uint(serial).opt_str(files.then_some("text/uri-list")));
        if files {
            c.send(Msg::new(offer, wl_data_offer::req::SET_ACTIONS).uint(1).uint(1));
        }
        c.flush();
        c.app.drop = files.then_some(offer);
        c.app.dropping = files;
        if !c.app.windows.is_empty() {
            c.wa_damage(s, 0);
        }
    }

    fn drag_leave(c: &mut Client<Wa>, s: &mut State) {
        if let Some(offer) = c.app.drop.take() {
            c.offers.remove(&offer);
            c.send(Msg::new(offer, wl_data_offer::req::DESTROY));
            c.flush();
        }
        c.app.dropping = false;
        if !c.app.windows.is_empty() {
            c.wa_damage(s, 0);
        }
    }

    fn drag_drop(c: &mut Client<Wa>, s: &mut State) {
        c.app.dropping = false;
        if let (Some(offer), Some(w)) = (c.app.drop.take(), c.app.windows.first()) {
            let surface = w.surface;
            c.receive(offer, "text/uri-list", surface, PasteKind::Drop { dest: std::path::PathBuf::new(), action: 1, offer });
        }
        if !c.app.windows.is_empty() {
            c.wa_damage(s, 0);
        }
    }
}

impl Client<Wa> {
    /// The connection, started if it is not; and, if wanted, the window
    /// (there is only ever one).
    pub fn open_wa(&mut self, window: bool) {
        if self.app.backend.is_none() {
            match self.start_wa() {
                Ok(()) => self.app.step = Step::Starting,
                Err(e) => self.app.notice = Some(format!("non parte: {e}")),
            }
        }
        if !window || !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        note!("window: opened");
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    #[cfg(not(test))]
    fn start_wa(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::wa::WhatsApp::start(::wa::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_wa(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn wa_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app, self.app.windows[i].size, self.cell())
    }

    fn wa_resize_editor(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.wa_layout(i);
        let (cols, rows) = Editor::cells_in(cell, l.composer.2, l.composer.3);
        self.app.composer.set_size(cols, rows);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        self.app.filter.set_size(cols, rows);
    }

    fn wa_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    fn wa_send(&mut self, cmd: Cmd) {
        if let Cmd::Open(chat) | Cmd::Read(chat) = &cmd {
            if let Some(k) = self.app.notified.iter().position(|c| c == chat) {
                self.app.notices.push(Notice::Withdraw(k as u64));
            }
        }
        if matches!(cmd, Cmd::Send { .. }) {
            self.app.sending.push(Instant::now());
            self.arm();
        }
        match &self.app.backend {
            Some(b) => b.send(cmd),
            None => note!("window: no back end, command dropped"),
        }
    }

    /// The pictures of what is on the screen are asked for (once each; the
    /// back end looks them up slowly, one at a time).
    fn wa_avatars(&mut self, i: usize) {
        // The back end answers from its disk when it is not connected: asking
        // is for the pictures it has as much as for the ones it will fetch.
        if !matches!(self.app.step, Step::Ready | Step::Offline) {
            return;
        }
        let l = self.wa_layout(i);
        let (cw, ch) = self.cell();
        let t = &self.app;
        let shown = (l.list.3 / l.entry_h).max(1) as usize + 1;
        let first_entry = (t.list_scroll.pos() / l.entry_h as f32) as usize;
        let mut want: Vec<String> = t.visible().iter().skip(first_entry).take(shown + 1).map(|c| c.id.clone()).collect();
        if let Some(chat) = t.chats.iter().find(|c| Some(&c.id) == t.open.as_ref()) {
            want.push(chat.id.clone());
            if chat.group {
                let all = draw::rows(&t.msgs, &t.ctx(), true, (l.view.2 / cw).max(1) as usize, (cw, ch));
                let seen = draw::visible_rows(all.len(), l.view, ch, t.scroll.pos().round() as i32);
                want.extend(seen.iter().map(|(k, _)| &all[*k]).filter(|r| r.sender.is_some()).map(|r| t.msgs[r.msg].from.clone()));
            }
        }
        let fresh: Vec<String> = want.into_iter().filter(|j| !j.is_empty() && !self.app.avatars_asked.contains(j)).collect();
        if fresh.is_empty() {
            return;
        }
        self.app.avatars_asked.extend(fresh.iter().cloned());
        self.wa_send(Cmd::Avatars(fresh));
    }

    /// The list scrolled so the chosen or open chat shows.
    fn wa_follow(&mut self, i: usize) {
        self.wa_avatars(i);
        self.wa_scroll_limits(i);
        self.wa_mark_visible(i);
        let l = self.wa_layout(i);
        let eh = l.entry_h;
        let ids: Vec<String> = self.app.visible().iter().map(|c| c.id.clone()).collect();
        let t = &mut self.app;
        t.picked = t.picked.min(ids.len().saturating_sub(1));
        t.list_scroll.set_max((ids.len() as i32 * eh - l.list.3).max(0) as f32);
        let at = match (&t.open, t.focus) {
            (Some(o), Focus::Composer) => ids.iter().position(|i| i == o),
            _ => Some(t.picked),
        };
        // The list follows the selection only when the selection (or the folder, or
        // the filter) changes: never while the person scrolls the list.
        let key = format!("{:?}|{}|{}|{}", t.open.as_ref().filter(|_| t.focus == Focus::Composer), t.picked, t.folder, t.filter.text());
        let changed = std::mem::replace(&mut t.follow_key, key.clone()) != key;
        if let Some(at) = at.filter(|_| changed) {
            let (top, bottom) = ((at as i32 * eh) as f32, ((at as i32 + 1) * eh) as f32);
            let (pos, view) = (t.list_scroll.target(), l.list.3 as f32);
            if top < pos {
                t.list_scroll.go_to(top);
            } else if bottom > pos + view {
                t.list_scroll.go_to(bottom - view);
            }
        }
    }

    /// The messages' extent: set after what is shown changed; a message that
    /// came while the view was scrolled up leaves it where it was.
    fn wa_scroll_limits(&mut self, i: usize) {
        let l = self.wa_layout(i);
        let (cw, ch) = self.cell();
        let t = &self.app;
        let Some(chat) = t.chats.iter().find(|c| Some(&c.id) == t.open.as_ref()) else { return };
        let all = draw::rows(&t.msgs, &t.ctx(), chat.group, (l.view.2 / cw).max(1) as usize, (cw, ch));
        let n = all.len();
        let divider = all.iter().position(|r| r.divider);
        let total = (n as i32 * ch) as f32;
        let last = t.msgs.last().map(|m| m.id.clone()).unwrap_or_default();
        let t = &mut self.app;
        let (old_total, old_last) = std::mem::replace(&mut t.extent, (total, last.clone()));
        t.scroll.set_max(draw::rows_extent(n, l.view.3, ch));
        if t.place && t.unread_open.is_none() && !t.msgs.is_empty() {
            t.place = false;
            match divider {
                // The first unread message at the top of the view, the divider
                // in the line above it.
                Some(k) => t.scroll.set(((n - k) as i32 * ch - l.view.3).max(0) as f32),
                None => t.scroll.set(0.0),
            }
        } else if last != old_last && total > old_total && old_total > 0.0 {
            if t.msgs.last().is_some_and(|m| m.mine) {
                // What the person just sent is in view.
                t.scroll.go_to(0.0);
            } else {
                t.scroll.shift(total - old_total);
            }
        }
    }

    /// The newest incoming message in view is read: one receipt request for
    /// the chat, and only when the window is in front and it is newer than
    /// the last asked for.
    fn wa_mark_visible(&mut self, i: usize) {
        if i >= self.app.windows.len() {
            return;
        }
        let l = self.wa_layout(i);
        let (cw, ch) = self.cell();
        let t = &self.app;
        let Some(chat) = t.chats.iter().find(|c| Some(&c.id) == t.open.as_ref()) else { return };
        if !t.active || chat.unread == 0 || t.unread_open.is_some() || t.place || t.msgs.is_empty() {
            return;
        }
        let all = draw::rows(&t.msgs, &t.ctx(), chat.group, (l.view.2 / cw).max(1) as usize, (cw, ch));
        let seen = draw::visible_rows(all.len(), l.view, ch, t.scroll.pos().round() as i32);
        let newest = seen.iter().filter_map(|(k, _)| all.get(*k).map(|r| r.msg)).filter(|&m| !t.msgs[m].mine && !::wa::store::is_service(&t.msgs[m])).max();
        let Some(m) = newest else { return };
        let key = (chat.id.clone(), t.msgs[m].id.clone());
        if t.read_sent.as_ref() == Some(&key) {
            return;
        }
        self.app.read_sent = Some(key.clone());
        self.wa_send(Cmd::ReadTo { chat: key.0, id: key.1 });
    }

    pub(crate) fn wa_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (110 * cell.0, 34 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.wa_resize_editor(i);
        self.ack_configure(s, xdg, surface, serial);
        // A window opened over a connection that is already up has no event to
        // wake it: what is on its screen (the pictures) is asked for now.
        self.wa_follow(i);
        self.wa_damage(s, i);
    }

    /// Closes the window; the connection ends with it unless a login is
    /// still to be done (it will be, next time).
    pub(crate) fn wa_close(&mut self, s: &mut State, i: usize) {
        note!("window: closed");
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        if self.app.windows.is_empty() {
            // The window's state goes; the connection and the chats stay.
            let t = &mut self.app;
            *t = Wa { backend: t.backend.take(), step: std::mem::replace(&mut t.step, Step::Starting), chats: std::mem::take(&mut t.chats), notices: std::mem::take(&mut t.notices), notified: std::mem::take(&mut t.notified), ban: t.ban, notice: t.notice.take(), ..Wa::default() };
        }
    }

    /// Opens or closes the sticker panel: it lists the files there are.
    fn wa_stickers_toggle(&mut self) {
        if self.app.stickers.take().is_some() {
            return;
        }
        let files = panels::sticker_files(&::wa::dir());
        for f in &files {
            if !self.app.sticker_pics.contains_key(f) {
                if let Some(img) = std::fs::read(f).ok().and_then(|d| crate::webp::decode(&d, 160)) {
                    self.app.sticker_pics.insert(f.clone(), Rc::new(img));
                }
            }
        }
        self.app.stickers = Some(panels::StickerPanel { hover: usize::MAX, scroll: 0, files });
    }

    /// What was waited for a file: opens, plays or copies it.
    fn wa_follow_file(&mut self, id: &str, path: &std::path::Path, f: Follow) {
        let shown = crate::client::quote(&path.to_string_lossy());
        match f {
            Follow::Open => self.spawn(&format!("xdg-open {shown}")),
            Follow::Show => self.spawn(&format!("davide-wm msg files {shown}")),
            Follow::CopyPath => self.set_text_clipboard(path.to_string_lossy().into_owned()),
            Follow::CopyImage => {
                let img = self.app.media.get(id).and_then(|s| s.pic.clone());
                if let Some(img) = img {
                    let png = files::png::encode(img.width, img.height, &img.rgba, &[]);
                    self.set_blob_clipboard(&["image/png"], png);
                }
            }
            Follow::Play => self.wa_play(id, path),
            Follow::Save => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.app.chooser = Some(Want::Save { id: id.to_string(), name });
            }
            Follow::View => {}
        }
    }

    /// Copies `req`: at once if all its files are on the disk, else after
    /// fetching them one at a time ("scarico N file…", Esc cancels).
    fn wa_copy(&mut self, req: Vec<(String, (usize, usize))>) {
        if req.is_empty() {
            return;
        }
        let pending = self.app.copy_missing(&req);
        for id in &pending {
            self.app.fetch_failed.remove(id);
            self.app.reasons.remove(id);
        }
        if pending.is_empty() {
            return self.wa_copy_finish(&req, &[]);
        }
        note!("window: copy of {} messages waits for {} files", req.len(), pending.len());
        self.app.copying = Some(CopyJob { req, total: pending.len(), pending, failed: Vec::new() });
        self.wa_copy_go_on();
    }

    /// The copy in wait: the files that came are crossed off, the next is
    /// asked for, and with none left the text goes to the clipboard.
    fn wa_copy_go_on(&mut self) {
        let Some(mut job) = self.app.copying.take() else { return };
        let (here, rest): (Vec<String>, Vec<String>) = job.pending.drain(..).partition(|id| self.app.file_path(id).is_some_and(|p| p.is_file()));
        let _ = here;
        for id in rest {
            if self.app.fetch_failed.contains(&id) {
                let why = self.app.reasons.get(&id).cloned().unwrap_or_else(|| "non riuscito".into());
                job.failed.push((id, why));
            } else {
                job.pending.push(id);
            }
        }
        if job.pending.is_empty() {
            let (req, failed) = (job.req, job.failed);
            return self.wa_copy_finish(&req, &failed);
        }
        let next = job.pending[0].clone();
        let total = job.total;
        let done = total.saturating_sub(job.pending.len());
        let eta = self.app.queues.get("file").map_or(Duration::from_secs(10 * job.pending.len() as u64), |q| q.1);
        self.app.say(&format!("scarico {} di {total}, circa {} s", done + 1, eta.as_secs().max(1)));
        self.app.copying = Some(job);
        if !self.app.fetching.contains(&next) {
            self.wa_want(&next, Follow::View);
        }
    }

    fn wa_copy_finish(&mut self, req: &[(String, (usize, usize))], failed: &[(String, String)]) {
        self.app.say("");
        let c = self.app.copy_text(req);
        if c.text.is_empty() {
            return;
        }
        if !failed.is_empty() {
            let why = failed.iter().map(|f| f.1.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
            self.app.failure = Some((format!("{} file non scaricati: {why}", failed.len()), Instant::now() + FAILURE_SHOWN));
        } else if !c.notes.is_empty() {
            self.app.failure = Some((format!("{} file non scaricati (messaggi senza descrittore)", c.notes.len()), Instant::now() + FAILURE_SHOWN));
        }
        note!("window: copy of {} messages, {} files, {} notes", req.len(), c.files.len(), c.notes.len());
        if !c.has_text && !c.files.is_empty() {
            let uris: Vec<u8> = c.files.iter().map(|p| file_uri(p)).collect::<Vec<_>>().join("\r\n").into_bytes();
            self.set_files_clipboard(c.text, uris);
        } else {
            self.set_text_clipboard(c.text);
        }
    }

    /// Ends the connection too: the back end shuts down cleanly (no logout) and
    /// the app ends 30 s later, when nothing keeps it busy. Messages that come
    /// meanwhile wait in the server's queue, as for any linked device that is
    /// off; the next start of the session (or `msg wa`) connects again.
    fn wa_quit(&mut self) {
        note!("window: quit asked, the connection ends");
        let keys = 0..self.app.notified.len() as u64;
        self.app.notices.extend(keys.map(Notice::Withdraw));
        self.app.backend = None;
        self.app.step = Step::Starting;
    }

    /// A notification was clicked: the window, on that chat.
    pub(crate) fn wa_notice(&mut self, s: &mut State, key: u64) {
        let Some(chat) = self.app.notified.get(key as usize).cloned() else { return };
        self.open_wa(true);
        for cmd in self.app.open_chat(&chat) {
            self.wa_send(cmd);
        }
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_resize_editor(i);
            self.wa_damage(s, i);
        }
    }

    /// The back end's news.
    pub(crate) fn wa_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        let events = b.take();
        self.wa_events(s, events);
    }

    /// What the back end said.
    pub(crate) fn wa_events(&mut self, s: &mut State, events: Vec<Event>) {
        self.app.expire(Instant::now());
        let mut more = Vec::new();
        let mut follows = Vec::new();
        for e in events {
            let t = &mut self.app;
            match e {
                Event::Connecting => t.step = Step::Starting,
                Event::Qr(code) => t.step = Step::Qr(code),
                Event::Paired => t.step = Step::Paired,
                Event::Ready => {
                    t.step = Step::Ready;
                    t.notice = None;
                    t.ban = None;
                }
                Event::Offline => t.step = Step::Offline,
                Event::LoggedOut => t.step = Step::LoggedOut,
                Event::Stopped => t.step = Step::Stopped,
                Event::Banned { seconds } => {
                    t.ban = Some(Instant::now() + Duration::from_secs(seconds));
                    note!("window: banned for {seconds} s");
                }
                Event::Notice(n) => {
                    note!("window: notice shown: {n}");
                    t.notice = Some(n);
                }
                Event::Queue { what, waiting, eta_ms } => {
                    if waiting == 0 {
                        t.queues.remove(&what);
                    } else {
                        t.queues.insert(what, (waiting, Duration::from_millis(eta_ms)));
                    }
                }
                Event::Limit { what, wait_ms, refused } => {
                    let (now, wait) = (Instant::now(), Duration::from_millis(wait_ms));
                    note!("window: limit shown: {what}, {wait_ms} ms, refused {refused}");
                    t.held = Some(Held { what, refused, ready: now + wait, shown: now + wait.max(SHOWN) });
                }
                Event::PhoneAnswer { chat, text } => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        if !text.contains("attendo") {
                            t.phone_asked = None;
                        }
                        t.phone_line = Some(text);
                    }
                }
                Event::Fresh(chat) => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        (t.phone_asked, t.phone_line) = (None, Some("ricevuti dal telefono altri messaggi".into()));
                        t.exhausted = false;
                        t.asked = None;
                        more.push(Cmd::Older { chat, have: t.msgs.len() });
                    }
                }
                Event::Avatar { jid, path } => {
                    let pic = match std::fs::read(&path) {
                        Ok(d) => media::jpeg_rgba(&d, 160).map(|(w, h, rgba)| Rc::new(Image::new(w, h, rgba))),
                        Err(e) => {
                            note!("window: avatar of {jid} not read: {e}");
                            None
                        }
                    };
                    if pic.is_none() {
                        note!("window: avatar of {jid} not decoded ({})", path.display());
                    }
                    t.avatars.insert(jid, pic);
                }
                Event::Amended(m) => {
                    t.learn(std::slice::from_ref(&m));
                    t.media.remove(&m.id);
                    t.learn(std::slice::from_ref(&m));
                    if let Some(x) = t.msgs.iter_mut().find(|x| x.id == m.id) {
                        *x = m;
                    }
                }
                Event::Reactions { chat, list } => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        t.reactions.clear();
                        for (target, who, emoji) in list {
                            t.reactions.entry(target).or_default().push((who, emoji));
                        }
                    }
                }
                Event::Ack { ids, level, .. } => {
                    for id in ids {
                        let e = t.acks.entry(id).or_insert(1);
                        *e = (*e).max(level);
                    }
                }
                Event::Typing { chat, typing } => {
                    if typing {
                        t.typing_in.insert(chat, Instant::now() + Duration::from_secs(6));
                    } else {
                        t.typing_in.remove(&chat);
                    }
                }
                Event::Online { chat, online, last_seen } => {
                    t.online.insert(chat, (online, last_seen));
                }
                Event::Sent => {
                    if !t.sending.is_empty() {
                        t.sending.remove(0);
                    }
                }
                Event::SendFailed { chat, text, reason } => {
                    t.settle_pending(&chat, &text);
                    if !t.sending.is_empty() {
                        t.sending.remove(0);
                    }
                    note!("window: send failed in {chat} ({} chars): {reason}; text back in the composer", text.chars().count());
                    let name = t.chats.iter().find(|c| c.id == chat).map_or_else(|| name_of(&chat), |c| c.name.clone());
                    let shown = if t.open.as_deref() == Some(chat.as_str()) { reason } else { format!("{name}: {reason}") };
                    t.failure = Some((shown, Instant::now() + FAILURE_SHOWN));
                    if t.open.as_deref() == Some(chat.as_str()) {
                        let draft = t.composer.text().to_string();
                        t.composer = Editor::new();
                        t.composer.insert_text(&text);
                        if !draft.is_empty() {
                            t.composer.insert_text("\n");
                            t.composer.insert_text(&draft);
                        }
                        t.focus = Focus::Composer;
                    } else {
                        t.drafts.push((chat, text));
                    }
                }
                Event::Media { chat: _, id, path } => {
                    t.fetching.remove(&id);
                    t.note = None;
                    t.files.insert(id.clone(), path.clone());
                    t.show_file(&id, &path);
                    if let Some(f) = t.follow.remove(&id) {
                        follows.push((id, path, f));
                    }
                }
                Event::MediaFailed { id, reason, .. } => {
                    t.fetching.remove(&id);
                    t.fetch_failed.insert(id.clone());
                    t.follow.remove(&id);
                    t.note = None;
                    t.reasons.insert(id.clone(), reason.clone());
                    if t.copying.is_none() && reason != ::wa::CANCELLED {
                        t.failure = Some((reason, Instant::now() + FAILURE_SHOWN));
                    }
                }
                Event::Chats(list) => {
                    t.chats = list;
                    if !matches!(t.step, Step::Offline | Step::LoggedOut) {
                        t.step = Step::Ready;
                    }
                }
                Event::Unread { chat, count } => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        t.unread_open = (count > 0).then_some(count);
                        t.divider = None;
                        t.place = true;
                    }
                }
                Event::History { chat, msgs } => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        // Older ones came in above: the view stays where it was.
                        if t.msgs.is_empty() {
                            t.scroll.set(0.0);
                        }
                        t.learn(&msgs);
                        t.msgs = msgs;
                        for (c, text, id) in t.pending.iter().filter(|p| p.0 == chat) {
                            let time = t.msgs.last().map_or(0, |m| m.time);
                            t.msgs.push(Message { id: id.clone(), chat: c.clone(), from: String::new(), name: String::new(), text: text.clone(), time, mine: true, media: String::new(), reply: String::new() });
                        }
                        // A page that came back short was the last of what we hold.
                        let want = t.asked.map_or(::wa::PAGE, |h| h + ::wa::LOCAL_PAGE);
                        t.exhausted = t.msgs.len() - t.pending.iter().filter(|p| p.0 == chat).count() < want;
                        // Opened with unread messages: the page must hold the first of them.
                        if let Some(count) = t.unread_open {
                            match t.boundary(count) {
                                Some(k) => (t.divider, t.unread_open, t.place) = (Some(t.msgs[k].id.clone()), None, true),
                                None if !t.exhausted => {
                                    t.asked = Some(t.msgs.len());
                                    more.push(Cmd::Older { chat, have: t.msgs.len() });
                                }
                                None => {
                                    let first = t.msgs.iter().find(|m| !m.mine && !::wa::store::is_service(m)).map(|m| m.id.clone());
                                    (t.divider, t.unread_open, t.place) = (first, None, true);
                                }
                            }
                        }
                    }
                }
                Event::Message(m) => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
                    t.announce(&m, now);
                    if m.mine {
                        if let Some(k) = t.notified.iter().position(|c| *c == m.chat) {
                            t.notices.push(Notice::Withdraw(k as u64));
                        }
                    }
                    t.learn(std::slice::from_ref(&m));
                    if t.open.as_deref() == Some(m.chat.as_str()) {
                        if m.mine {
                            t.settle_pending(&m.chat, &m.text);
                        }
                        t.msgs.push(m);
                    }
                }
            }
        }
        for cmd in more {
            self.wa_send(cmd);
        }
        for (id, path, f) in follows {
            self.wa_follow_file(&id, &path, f);
        }
        self.wa_copy_go_on();
        self.arm();
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_resize_editor(i);
            self.wa_follow(i);
            self.wa_stickers(i);
            self.wa_damage(s, i);
        }
    }

    pub(crate) fn wa_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let (ctrl, shift, alt) = (m & mods::CTRL != 0, m & mods::SHIFT != 0, m & mods::ALT != 0);
        if ctrl && base == Some(0x77) {
            return self.wa_close(s, i);
        }
        if ctrl && base == Some(0x71) {
            // Quit: the window goes and so does the connection, until the
            // session starts again or `msg wa` opens it.
            self.wa_close(s, i);
            return self.wa_quit();
        }
        if ctrl && shift && base == Some(0x72) {
            self.wa_send(Cmd::Resync);
            return;
        }
        if ctrl && shift && base == Some(0x6c) {
            self.wa_send(Cmd::LogOut);
            return;
        }
        if matches!(self.app.step, Step::Stopped | Step::LoggedOut) && matches!(sym, key::RETURN | key::KP_ENTER) {
            // Asked for by the person, once: a new connection.
            self.app.backend = None;
            self.app.step = Step::Starting;
            if let Err(e) = self.start_wa() {
                self.app.notice = Some(format!("non parte: {e}"));
            }
            return self.wa_damage(s, i);
        }
        if !matches!(self.app.step, Step::Ready | Step::Offline) {
            if matches!(sym, key::RETURN | key::KP_ENTER) {
                note!("window: Enter ignored, the connection is in step {:?}", self.app.step);
            }
            return;
        }
        if self.app.recording.is_some() {
            match sym {
                key::RETURN | key::KP_ENTER => self.wa_record(true),
                key::ESCAPE => self.app.recorder.iter().for_each(Recorder::cancel),
                _ => {}
            }
            return self.wa_damage(s, i);
        }
        let ch = self.cell().1;
        let rows = (self.wa_layout(i).view.3 / ch).max(1) as usize;
        let t = &mut self.app;
        let mut cmds = Vec::new();
        let mut copy = None;
        let mut cancel = None;
        let mut older = false;
        // Ctrl+Tab: the next folder (Ctrl+Shift+Tab: the one before).
        if (t.emojis.is_some() || t.stickers.is_some()) && sym == key::ESCAPE {
            (t.emojis, t.stickers) = (None, None);
        } else if ctrl && base == Some(0x2e) && t.open.is_some() {
            t.stickers = None;
            t.emojis = if t.emojis.is_some() { None } else { Some(panels::EmojiPanel { tab: 0, hover: usize::MAX }) };
        } else if ctrl && base == Some(0x2c) && t.open.is_some() {
            t.emojis = None;
            self.wa_stickers_toggle();
            return self.wa_damage(s, i);
        } else if t.menu.is_some() && sym == key::ESCAPE {
            t.menu = None;
        } else if sym == key::ESCAPE && t.copying.is_some() {
            if let Some(job) = t.copying.take() {
                if let Some(chat) = t.open.clone() {
                    cancel = Some(Cmd::Cancel { chat, ids: job.pending.clone() });
                }
                for id in &job.pending {
                    t.fetching.remove(id);
                    t.follow.remove(id);
                }
            }
            t.say("copia annullata");
        } else if sym == key::ESCAPE && t.sel.is_some() {
            t.sel = None;
        } else if ctrl && !shift && base == Some(0x63) && t.sel.is_some() && t.composer.selection().is_none() {
            copy = Some(t.copy_request(None));
        } else if ctrl && matches!(base, Some(0x70 | 0x6d | 0x65 | 0x75)) {
            if let Some(chat) = t.target_chat() {
                let acts = t.chat_acts(&chat);
                let pick = match base {
                    Some(0x70) => acts.get(1),
                    Some(0x6d) => acts.get(2),
                    Some(0x65) => acts.get(3),
                    _ => acts.first(),
                };
                if let Some(act) = pick {
                    cmds.push(act.cmd(chat));
                }
            }
        } else if ctrl && base == Some(0x6b) {
            t.focus = Focus::Filter;
        } else if ctrl && matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
            let n = t.tabs().len();
            let k = if shift || sym == key::ISO_LEFT_TAB { (t.folder + n - 1) % n } else { (t.folder + 1) % n };
            t.set_folder(k);
        } else if t.focus == Focus::Filter {
            let n = t.visible().len();
            match sym {
                key::UP => t.picked = t.picked.saturating_sub(1),
                key::DOWN => t.picked = (t.picked + 1).min(n.saturating_sub(1)),
                key::RETURN | key::KP_ENTER => {
                    let id = t.visible().get(t.picked).map(|c| c.id.clone());
                    if let Some(id) = id {
                        match t.forwarding.take() {
                            Some((chat, msg)) => {
                                cmds.push(Cmd::Msg { chat, id: msg, act: MsgAct::Forward(id) });
                                t.note = None;
                                t.focus = Focus::Composer;
                            }
                            None => cmds = t.open_chat(&id),
                        }
                    }
                }
                key::ESCAPE => {
                    if t.forwarding.take().is_some() {
                        t.note = None;
                    }
                    t.filter = Editor::new();
                    t.picked = 0;
                    if t.open.is_some() {
                        t.focus = Focus::Composer;
                    }
                }
                _ => match t.filter.key(sym, text, m) {
                    Effect::Unhandled => return,
                    Effect::Done => t.picked = 0,
                    Effect::Copy(text) => self.set_text_clipboard(text),
                    Effect::Paste => self.wa_paste(),
                },
            }
        } else {
            match sym {
                key::UP | key::DOWN if alt => cmds = t.move_selection(if sym == key::UP { -1 } else { 1 }),
                key::ESCAPE if t.replying.is_some() || t.editing.is_some() => {
                    if t.editing.take().is_some() {
                        t.composer = Editor::new();
                    }
                    t.replying = None;
                }
                key::ESCAPE => {
                    t.keep_draft();
                    t.open = None;
                    t.msgs.clear();
                    t.focus = Focus::Filter;
                }
                key::PAGE_UP => {
                    t.scroll.go_to(t.scroll.target() + rows.saturating_sub(1) as f32 * ch as f32);
                    older = true;
                }
                key::PAGE_DOWN => t.scroll.go_to(t.scroll.target() - rows.saturating_sub(1) as f32 * ch as f32),
                key::RETURN | key::KP_ENTER if !shift => {
                    let text = t.composer.text().trim().to_string();
                    if let (Some(chat), false) = (t.open.clone(), text.is_empty()) {
                        match t.editing.take() {
                            Some(id) => cmds.push(Cmd::Msg { chat, id, act: MsgAct::Edit(text) }),
                            None => {
                                let reply = t.replying.take();
                                cmds.push(t.send_text(chat, text, reply));
                            }
                        }
                        t.composer = Editor::new();
                        t.scroll.go_to(0.0);
                        t.typing = None;
                    }
                }
                _ => {
                    let before = t.composer.text().len();
                    match t.composer.key(sym, text, m) {
                        Effect::Unhandled => return,
                        Effect::Done => {}
                        Effect::Copy(text) => self.set_text_clipboard(text),
                        Effect::Paste => self.wa_paste(),
                    }
                    // "typing…", while the person types, now and then.
                    let t = &mut self.app;
                    if t.composer.text().len() > before && t.typing.is_none_or(|at| at.elapsed() > TYPING_EVERY) {
                        if let Some(chat) = t.open.clone() {
                            t.typing = Some(Instant::now());
                            cmds.push(Cmd::Typing(chat));
                        }
                    }
                }
            }
        }
        for cmd in cmds {
            self.wa_send(cmd);
        }
        if let Some(cmd) = cancel {
            self.wa_send(cmd);
        }
        if let Some(req) = copy {
            self.wa_copy(req);
        }
        if older {
            self.wa_older(i);
        }
        self.wa_resize_editor(i);
        self.wa_follow(i);
        self.wa_damage(s, i);
    }

    /// At the top of what is shown: the person scrolled there, so older
    /// messages are asked for (once for each amount shown).
    fn wa_older(&mut self, i: usize) {
        self.wa_scroll_limits(i);
        self.wa_mark_visible(i);
        let (_, ch) = self.cell();
        let t = &mut self.app;
        let Some(chat) = t.open.clone() else { return };
        // Twenty rows from the top: the next page of what is on our disk is read.
        if !t.exhausted && t.scroll.pos() >= t.scroll.max() - 20.0 * ch as f32 && t.asked != Some(t.msgs.len()) {
            t.asked = Some(t.msgs.len());
            let have = t.msgs.len();
            self.wa_send(Cmd::Older { chat, have });
        }
    }

    /// The editor the keys type into.
    fn wa_editor(&mut self) -> &mut Editor {
        match self.app.focus {
            Focus::Filter => &mut self.app.filter,
            Focus::Composer => &mut self.app.composer,
        }
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn wa_paste(&mut self) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            return self.wa_editor().insert_text(&t);
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let Some(surface) = self.app.windows.first().map(|w| w.surface) else { return };
        let has = |m: &str| mimes.iter().any(|x| x == m);
        let chat = matches!(self.app.step, Step::Ready | Step::Offline) && self.app.open.is_some() && self.app.focus == Focus::Composer;
        // Files copied in a file manager, or a picture with no text with it, go to the chat.
        if chat && has("x-special/gnome-copied-files") {
            return self.receive(offer, "x-special/gnome-copied-files", surface, PasteKind::Files("text/uri-list".into()));
        }
        if chat && !TEXT_TYPES.into_iter().any(has) {
            if let Some(mime) = ["image/png", "image/jpeg"].into_iter().find(|m| has(m)) {
                return self.receive(offer, mime, surface, PasteKind::Files(mime.into()));
            }
        }
        if let Some(mime) = TEXT_TYPES.into_iter().find(|m| has(m)) {
            self.receive(offer, mime, surface, PasteKind::Text);
        }
    }

    pub(crate) fn wa_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        let (x, y) = self.mouse.pos;
        if button == 0x111 && pressed && matches!(self.app.step, Step::Ready | Step::Offline) {
            self.app.menu = None;
            let l = self.wa_layout(i);
            if crate::chatui::contains(l.list, x, y) {
                let k = ((y - l.list.1 as f64 + self.app.list_scroll.pos().round() as f64) / l.entry_h as f64) as usize;
                let chat = self.app.visible().get(k).map(|c| c.id.clone());
                if let Some(chat) = chat {
                    let acts = self.app.chat_acts(&chat);
                    self.app.menu = Some(Menu { chat, msg: None, at: (x as i32, y as i32), acts, hover: None, armed: None });
                }
            } else if let (Some(chat), Some(hit)) = (self.app.open.clone(), self.wa_hit(i, x, y).filter(|h| !matches!(h.kind, HitKind::Load))) {
                let id = self.app.msgs[hit.msg].id.clone();
                let acts = self.app.message_acts(&id);
                if !acts.is_empty() {
                    self.app.menu = Some(Menu { chat, msg: Some(id), at: (x as i32, y as i32), acts, hover: None, armed: None });
                }
            }
            return self.wa_damage(s, i);
        }
        if button != 0x110 {
            return;
        }
        if pressed && (self.app.emojis.is_some() || self.app.stickers.is_some()) {
            let composer = self.wa_layout(i).composer;
            let (smile, sticker) = panels::buttons(composer);
            let inside = |r: crate::chatui::Rect| crate::chatui::contains(r, x, y);
            if let Some(p) = &mut self.app.emojis {
                match panels::emoji_hit(p, composer, x, y) {
                    Some(panels::EmojiHit::Tab(k)) => p.tab = k,
                    Some(panels::EmojiHit::Item(c, _)) => {
                        self.app.composer.insert_text(&c.to_string());
                        self.app.focus = Focus::Composer;
                    }
                    None if !inside(smile) && !inside(sticker) => self.app.emojis = None,
                    None => {}
                }
                if self.app.emojis.is_some() && !inside(smile) && !inside(sticker) {
                    self.wa_resize_editor(i);
                    return self.wa_damage(s, i);
                }
            }
            if let Some(p) = &self.app.stickers {
                match panels::sticker_hit(p, composer, x, y) {
                    Some(k) => {
                        let file = p.files[k].clone();
                        if let Some(chat) = self.app.open.clone() {
                            self.wa_send(Cmd::SendSticker { chat, path: file });
                        }
                        self.app.stickers = None;
                        return self.wa_damage(s, i);
                    }
                    None if !inside(smile) && !inside(sticker) && !crate::chatui::contains(panels::sticker_rect(composer), x, y) => self.app.stickers = None,
                    None => {
                        if !inside(smile) && !inside(sticker) {
                            return self.wa_damage(s, i);
                        }
                    }
                }
            }
        }
        if pressed && self.app.open.is_some() && self.app.away(self.cell().1) && crate::chatui::contains(draw::down_button(self.wa_layout(i).view, self.cell().1), x, y) {
            self.app.scroll.go_to(0.0);
            return self.wa_damage(s, i);
        }
        if pressed && self.app.open.is_some() && matches!(self.app.step, Step::Ready | Step::Offline) {
            let composer = self.wa_layout(i).composer;
            let (smile, sticker) = panels::buttons(composer);
            if crate::chatui::contains(smile, x, y) {
                self.app.stickers = None;
                self.app.emojis = if self.app.emojis.is_some() { None } else { Some(panels::EmojiPanel { tab: 0, hover: usize::MAX }) };
                return self.wa_damage(s, i);
            }
            if crate::chatui::contains(sticker, x, y) {
                self.app.emojis = None;
                self.wa_stickers_toggle();
                return self.wa_damage(s, i);
            }
        }
        if pressed && self.app.menu.is_some() {
            let size = self.app.windows[i].size;
            let cell = self.cell();
            let mut m = self.app.menu.take().unwrap();
            if let Some(k) = draw::menu_item(&m, size, cell, x, y) {
                let act = m.acts[k];
                match m.msg.clone() {
                    // A deletion asks twice.
                    Some(_) if matches!(act, Act::RevokeAll | Act::DeleteMe) && m.armed != Some(k) => {
                        m.armed = Some(k);
                        self.app.menu = Some(m);
                    }
                    // The reactions are a menu of their own.
                    Some(id) if act == Act::React => {
                        let acts = (0..REACTIONS.len() as u8).map(Act::Emoji).collect();
                        self.app.menu = Some(Menu { chat: m.chat, msg: Some(id), at: m.at, acts, hover: None, armed: None });
                    }
                    Some(id) => self.wa_message_act(act, &id),
                    None => self.wa_send(act.cmd(m.chat)),
                }
            }
            return self.wa_damage(s, i);
        }
        if !pressed {
            self.app.selecting = false;
            if self.app.sel.as_ref().is_some_and(|s| s.anchor == s.head) {
                self.app.sel = None;
            }
            return self.wa_editor().release();
        }
        if pressed && matches!(self.app.step, Step::Ready | Step::Offline) {
            if let Some(hit) = self.wa_hit(i, x, y) {
                self.wa_click(i, hit, s.mods() & mods::SHIFT != 0);
                return self.wa_damage(s, i);
            }
            if self.app.sel.is_some() && !crate::chatui::contains(self.wa_layout(i).view, x, y) {
                self.app.sel = None;
            }
        }
        let l = self.wa_layout(i);
        let browsing = matches!(self.app.step, Step::Ready | Step::Offline);
        if browsing {
            if let Some(k) = l.rail_items.iter().position(|r| crate::chatui::contains(*r, x, y)) {
                self.app.set_folder(k);
                return self.wa_damage(s, i);
            }
            if crate::chatui::contains(l.list, x, y) {
                let k = ((y - l.list.1 as f64 + self.app.list_scroll.pos().round() as f64) / l.entry_h as f64) as usize;
                let id = self.app.visible().get(k).map(|c| c.id.clone());
                if let Some(id) = id {
                    if let Some((chat, msg)) = self.app.forwarding.take() {
                        self.app.note = None;
                        self.app.focus = Focus::Composer;
                        self.wa_send(Cmd::Msg { chat, id: msg, act: MsgAct::Forward(id) });
                    } else {
                        for cmd in self.app.open_chat(&id) {
                            self.wa_send(cmd);
                        }
                        self.wa_resize_editor(i);
                    }
                }
                return self.wa_damage(s, i);
            }
            if self.app.open.is_some() && (crate::chatui::contains(l.attach, x, y) || crate::chatui::contains(l.action, x, y)) {
                let on_action = crate::chatui::contains(l.action, x, y);
                let send = !self.app.composer.text().trim().is_empty() && on_action;
                if self.app.recording.is_some() && on_action {
                    self.wa_record(true);
                } else if send {
                    let text = self.app.composer.text().trim().to_string();
                    let chat = self.app.open.clone().unwrap_or_default();
                    match self.app.editing.take() {
                        Some(id) => self.wa_send(Cmd::Msg { chat, id, act: MsgAct::Edit(text) }),
                        None => {
                            let reply = self.app.replying.take();
                            let cmd = self.app.send_text(chat, text, reply);
                            self.wa_send(cmd);
                        }
                    }
                    self.app.composer = Editor::new();
                    self.app.scroll.go_to(0.0);
                    self.wa_resize_editor(i);
                } else if on_action {
                    self.wa_record(false);
                } else {
                    self.app.chooser = Some(Want::Send);
                }
                return self.wa_damage(s, i);
            }
        }
        // A click in the search field or the composer gives it the keys.
        let (rx, ry) = if crate::chatui::contains(l.filter, x, y) {
            self.app.focus = Focus::Filter;
            (l.filter.0, l.filter.1)
        } else if self.app.open.is_some() && crate::chatui::contains(l.composer, x, y) {
            self.app.focus = Focus::Composer;
            (l.composer.0, l.composer.1)
        } else {
            return;
        };
        let now = Instant::now();
        let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
        let shift = s.mods() & mods::SHIFT != 0;
        let cell = self.cell();
        self.wa_editor().press(cell, x - rx as f64, y - ry as f64, shift, double);
        self.wa_damage(s, i);
    }

    pub(crate) fn wa_motion(&mut self, s: &mut State, i: usize) {
        if self.app.emojis.is_some() || self.app.stickers.is_some() {
            let (x, y) = self.mouse.pos;
            let composer = self.wa_layout(i).composer;
            if let Some(p) = &mut self.app.emojis {
                let hover = match panels::emoji_hit(p, composer, x, y) {
                    Some(panels::EmojiHit::Item(_, k)) => k,
                    _ => usize::MAX,
                };
                if hover != p.hover {
                    p.hover = hover;
                    self.wa_damage(s, i);
                }
            }
            if let Some(p) = &mut self.app.stickers {
                let hover = panels::sticker_hit(p, composer, x, y).unwrap_or(usize::MAX);
                if hover != p.hover {
                    p.hover = hover;
                    self.wa_damage(s, i);
                }
            }
        }
        if self.app.selecting && self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.wa_layout(i);
            // Dragging above or below the view scrolls it.
            if y < l.view.1 as f64 {
                self.app.scroll.drag(6.0);
                self.wa_older(i);
            } else if y > (l.view.1 + l.view.3) as f64 {
                self.app.scroll.drag(-6.0);
            }
            let y = y.clamp(l.view.1 as f64 + 1.0, (l.view.1 + l.view.3) as f64 - 1.0);
            if let Some(hit) = self.wa_hit(i, x, y) {
                if let (Some(b), Some(sel)) = (hit.byte, self.app.sel.as_mut()) {
                    sel.head = (self.app.msgs[hit.msg].id.clone(), b);
                }
            }
            return self.wa_damage(s, i);
        }
        if let Some(m) = &self.app.menu {
            let (x, y) = self.mouse.pos;
            let hover = draw::menu_item(m, self.app.windows[i].size, self.cell(), x, y);
            if hover != m.hover {
                self.app.menu.as_mut().unwrap().hover = hover;
                self.wa_damage(s, i);
            }
        }
        if self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.wa_layout(i);
            let cell = self.cell();
            let (bx, by) = match self.app.focus {
                Focus::Filter => (l.filter.0, l.filter.1),
                Focus::Composer => (l.composer.0, l.composer.1),
            };
            if self.wa_editor().drag(cell, x - bx as f64, y - by as f64) {
                self.wa_damage(s, i);
            }
        }
    }

    /// The row of the messages under (x, y), and what is there.
    fn wa_hit(&self, i: usize, x: f64, y: f64) -> Option<Hit> {
        let l = self.wa_layout(i);
        if !crate::chatui::contains(l.view, x, y) {
            return None;
        }
        let (cw, ch) = self.cell();
        let t = &self.app;
        let chat = t.chats.iter().find(|c| Some(&c.id) == t.open.as_ref())?;
        let all = draw::rows(&t.msgs, &t.ctx(), chat.group, (l.view.2 / cw).max(1) as usize, (cw, ch));
        let seen = draw::visible_rows(all.len(), l.view, ch, t.scroll.pos().round() as i32);
        let (k, _) = *seen.iter().find(|(_, top)| (*top as f64) <= y && y < (*top + ch) as f64)?;
        let r = all.get(k)?;
        if r.load {
            return Some(Hit { msg: 0, byte: None, kind: HitKind::Load });
        }
        if r.day {
            return None;
        }
        let left = l.view.0 + r.left as i32 * cw;
        if x < left as f64 || x >= (left + r.width as i32 * cw) as f64 {
            return None;
        }
        let col = (((x - (left + cw) as f64) / cw as f64).floor().max(0.0)) as usize;
        let kind = if r.pic.is_some() {
            HitKind::Pic
        } else if let Some((wave, ws)) = r.voice {
            HitKind::Voice { play: col < ws, frac: (col.saturating_sub(ws) as f64 / wave.max(1) as f64).min(1.0) }
        } else if r.start.is_none() && !r.text.is_empty() && t.media.contains_key(&t.msgs[r.msg].id) {
            HitKind::Card
        } else {
            HitKind::Text
        };
        let byte = r.start.map(|s| {
            let mut used = 0;
            let mut at = r.text.len();
            for (b, c) in r.text.char_indices() {
                let w = crate::textedit::cells(&c.to_string());
                if used + w > col {
                    at = b;
                    break;
                }
                used += w;
            }
            s + at
        });
        Some(Hit { msg: r.msg, byte, kind })
    }

    /// A left click on a message: its media, or the start of a selection.
    fn wa_click(&mut self, i: usize, hit: Hit, shift: bool) {
        if let HitKind::Load = hit.kind {
            if let (Some(chat), None) = (self.app.open.clone(), self.app.phone_asked) {
                (self.app.phone_asked, self.app.phone_line) = (Some(Instant::now()), None);
                self.wa_send(Cmd::Phone(chat));
                self.arm();
            }
            return;
        }
        let id = self.app.msgs[hit.msg].id.clone();
        match hit.kind {
            HitKind::Load => {}
            HitKind::Pic | HitKind::Card => {
                self.app.sel = None;
                let kind = self.app.media.get(&id).map(|s| s.info.kind);
                self.wa_want(&id, if kind == Some(Kind::Sticker) { Follow::View } else { Follow::Open });
            }
            HitKind::Voice { play, frac } => {
                self.app.sel = None;
                match self.app.playing.clone() {
                    Some(p) if p.id == id && !play => {
                        let to = frac * p.total;
                        if let Some(pl) = self.app.player.as_mut() {
                            pl.seek(to);
                        }
                    }
                    Some(p) if p.id == id => self.wa_pause(),
                    _ => self.wa_want(&id, Follow::Play),
                }
            }
            HitKind::Text => {
                let Some(b) = hit.byte else { return };
                let now = Instant::now();
                let n = match self.mouse.clicks {
                    (c, Some(t)) if c >= 1 && now.duration_since(t) < Duration::from_millis(400) => (c + 1).min(3),
                    _ => 1,
                };
                self.mouse.clicks = (n, Some(now));
                let text = self.app.text_of(&id).unwrap_or_default();
                let sel = &mut self.app.sel;
                match (n, shift, sel.clone()) {
                    (_, true, Some(old)) => *sel = Some(Sel { anchor: old.anchor, head: (id, b) }),
                    (2, ..) => {
                        let (a, z) = word_at(&text, b);
                        *sel = Some(Sel { anchor: (id.clone(), a), head: (id, z) });
                    }
                    (3, ..) => *sel = Some(Sel { anchor: (id.clone(), 0), head: (id, text.len()) }),
                    _ => {
                        *sel = Some(Sel { anchor: (id.clone(), b), head: (id, b) });
                    }
                }
                self.app.selecting = n == 1;
                self.wa_focus_messages(i);
            }
        }
    }

    /// Clicking a message takes the keys off the search field.
    fn wa_focus_messages(&mut self, _i: usize) {
        if self.app.open.is_some() {
            self.app.focus = Focus::Composer;
        }
    }

    /// The file of a message, to do `f` with when it is here.
    fn wa_want(&mut self, id: &str, f: Follow) {
        self.wa_want_as(id, f, true);
    }

    /// As `wa_want`; `urgent` is what the person asked for, not a picture
    /// the window shows on its own.
    fn wa_want_as(&mut self, id: &str, f: Follow, urgent: bool) {
        if let Some(path) = self.app.files.get(id).filter(|p| p.exists()).cloned() {
            return self.wa_follow_file(id, &path, f);
        }
        if self.app.fetching.contains(id) {
            self.app.follow.insert(id.to_string(), f);
            return;
        }
        let Some(chat) = self.app.open.clone() else { return };
        self.app.follow.insert(id.to_string(), f);
        self.app.fetching.insert(id.to_string());
        self.app.say("scarico il file…");
        self.wa_send(Cmd::Fetch { chat, id: id.to_string(), urgent });
    }

    /// An act chosen in a message's menu.
    fn wa_message_act(&mut self, act: Act, id: &str) {
        match act {
            Act::Open => self.wa_want(id, Follow::Open),
            Act::Save => self.wa_want(id, Follow::Save),
            Act::Show => self.wa_want(id, Follow::Show),
            Act::CopyPath => self.wa_want(id, Follow::CopyPath),
            Act::CopyImage => self.wa_want(id, Follow::CopyImage),
            Act::Copy => {
                let req = self.app.copy_request(Some(id));
                self.wa_copy(req);
            }
            Act::Reply => {
                self.app.replying = Some(id.to_string());
                self.app.editing = None;
                self.app.focus = Focus::Composer;
            }
            Act::Edit => {
                if let Some(t) = self.app.msgs.iter().find(|m| m.id == id).map(|m| m.text.clone()) {
                    self.app.composer = Editor::new();
                    self.app.composer.insert_text(&t);
                    (self.app.editing, self.app.replying, self.app.focus) = (Some(id.to_string()), None, Focus::Composer);
                }
            }
            Act::Forward => {
                if let Some(chat) = self.app.open.clone() {
                    self.app.forwarding = Some((chat, id.to_string()));
                    (self.app.focus, self.app.filter, self.app.picked) = (Focus::Filter, Editor::new(), 0);
                    self.app.say("inoltra a: scegli la chat, Invio");
                }
            }
            Act::PinMessage => self.wa_msg(id, MsgAct::Pin(true)),
            Act::RevokeAll => self.wa_msg(id, MsgAct::Revoke),
            Act::DeleteMe => self.wa_msg(id, MsgAct::DeleteForMe),
            Act::Emoji(i) => self.wa_msg(id, MsgAct::React(REACTIONS[i as usize].to_string())),
            Act::React | Act::MarkRead | Act::MarkUnread | Act::Pin | Act::Unpin | Act::Mute | Act::Unmute | Act::Archive | Act::Unarchive => {}
            Act::Select => {
                let len = self.app.text_of(id).map_or(0, |t| t.len());
                self.app.sel = Some(Sel { anchor: (id.to_string(), 0), head: (id.to_string(), len) });
            }
        }
    }

    /// Something done to a message of the open chat.
    fn wa_msg(&mut self, id: &str, act: MsgAct) {
        if let Some(chat) = self.app.open.clone() {
            self.wa_send(Cmd::Msg { chat, id: id.to_string(), act });
        }
    }

    fn wa_pause(&mut self) {
        let Some(p) = self.app.playing.as_mut() else { return };
        p.paused = !p.paused;
        let paused = p.paused;
        if let Some(pl) = self.app.player.as_mut() {
            if paused {
                pl.pause();
            } else {
                pl.resume();
            }
        }
    }

    /// Plays the voice note at `path`.
    fn wa_play(&mut self, id: &str, path: &std::path::Path) {
        if self.app.player.is_none() {
            match Player::new() {
                Ok(p) => self.app.player = Some(p),
                Err(e) => {
                    self.app.failure = Some((format!("audio: {e}"), Instant::now() + FAILURE_SHOWN));
                    return;
                }
            }
        }
        if let Some(p) = self.app.player.as_mut() {
            p.play(path.to_path_buf());
        }
        self.app.playing = Some(Playing { id: id.to_string(), total: 0.0, pos: 0.0, paused: false });
        note!("window: playing a voice note");
    }

    /// The player's news.
    pub(crate) fn wa_sound(&mut self, s: &mut State) {
        let recorded = self.app.recorder.as_ref().map(Recorder::take).unwrap_or_default();
        for e in recorded {
            match e {
                RecordEvent::Level { secs, level } => {
                    if let Some(r) = self.app.recording.as_mut() {
                        (r.1, r.2) = (secs, level);
                    }
                }
                RecordEvent::Done { path, seconds, waveform } => {
                    let chat = self.app.recording.take().map(|r| r.0);
                    self.app.recorder = None;
                    if let Some(chat) = chat {
                        let wave: Vec<u8> = waveform.iter().map(|v| (*v as u32 * 100 / 31).min(100) as u8).collect();
                        self.wa_send(Cmd::SendFile { chat, path, caption: String::new(), voice: Some((seconds, wave)) });
                    }
                }
                RecordEvent::Cancelled => (self.app.recording, self.app.recorder) = (None, None),
                RecordEvent::Failed(e) => {
                    (self.app.recording, self.app.recorder) = (None, None);
                    self.app.failure = Some((format!("registrazione: {e}"), Instant::now() + FAILURE_SHOWN));
                }
            }
        }
        let events = self.app.player.as_ref().map(Player::take).unwrap_or_default();
        for e in events {
            match e {
                PlayEvent::Started { total } => {
                    if let Some(p) = self.app.playing.as_mut() {
                        p.total = total;
                    }
                }
                PlayEvent::Position(t) => {
                    if let Some(p) = self.app.playing.as_mut() {
                        p.pos = t;
                    }
                }
                PlayEvent::Paused(b) => {
                    if let Some(p) = self.app.playing.as_mut() {
                        p.paused = b;
                    }
                }
                PlayEvent::Ended => self.app.playing = None,
                PlayEvent::Failed(e) => {
                    note!("window: the player failed: {e}");
                    self.app.playing = None;
                    self.app.failure = Some((format!("audio: {e}"), Instant::now() + FAILURE_SHOWN));
                }
            }
        }
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_damage(s, i);
        }
    }

    /// Pictures and stickers in view are fetched (two at a time at most, a
    /// picture up to 3 MB): they are what a chat is read for. A file already
    /// in the cache is only shown. Videos and documents wait for a click.
    fn wa_stickers(&mut self, i: usize) {
        let l = self.wa_layout(i);
        let (cw, ch) = self.cell();
        let t = &self.app;
        let Some(chat) = t.chats.iter().find(|c| Some(&c.id) == t.open.as_ref()) else { return };
        let all = draw::rows(&t.msgs, &t.ctx(), chat.group, (l.view.2 / cw).max(1) as usize, (cw, ch));
        let seen = draw::visible_rows(all.len(), l.view, ch, t.scroll.pos().round() as i32);
        let mut ids: Vec<String> = seen.iter().map(|(k, _)| &all[*k]).filter(|r| r.pic.is_some()).map(|r| t.msgs[r.msg].id.clone()).collect();
        ids.dedup();
        let chat_id = chat.id.clone();
        let mut shown = Vec::new();
        let mut want = Vec::new();
        for id in ids {
            let Some(sh) = self.app.media.get(&id) else { continue };
            let auto = sh.info.kind == Kind::Sticker || (sh.info.kind == Kind::Image && sh.info.size <= AUTO_IMAGE);
            if !auto || self.app.fetch_failed.contains(&id) || self.app.files.contains_key(&id) || self.app.fetching.contains(&id) || self.app.follow.contains_key(&id) {
                continue;
            }
            // Kept from before (a restart): no need to ask.
            let path = ::wa::media_path(&::wa::dir(), &chat_id, &id, &sh.info);
            if path.exists() {
                shown.push((id, path));
            } else {
                want.push(id);
            }
        }
        for (id, path) in shown {
            self.app.files.insert(id.clone(), path.clone());
            self.app.show_file(&id, &path);
        }
        let room = 2usize.saturating_sub(self.app.fetching.len());
        for id in want.into_iter().take(room) {
            self.wa_want_as(&id, Follow::View, false);
        }
    }

    /// A file saved where the person chose.
    pub(crate) fn wa_saved(&mut self, s: &mut State, id: &str, to: std::path::PathBuf) {
        if let Some(from) = self.app.files.get(id) {
            match std::fs::copy(from, &to) {
                Ok(_) => self.app.say(&format!("salvato in {}", to.display())),
                Err(e) => self.app.failure = Some((format!("non salvato: {e}"), Instant::now() + FAILURE_SHOWN)),
            }
        }
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_damage(s, i);
        }
    }

    /// Files chosen, dropped or pasted: sent to the open chat, one message
    /// each; what was written is the first one's caption.
    pub(crate) fn wa_attached(&mut self, s: &mut State, files: Vec<std::path::PathBuf>) {
        let Some(chat) = self.app.open.clone() else { return };
        for (k, path) in files.into_iter().filter(|p| p.is_file()).take(10).enumerate() {
            let caption = if k == 0 { std::mem::replace(&mut self.app.composer, Editor::new()).text().trim().to_string() } else { String::new() };
            self.wa_send(Cmd::SendFile { chat: chat.clone(), path, caption, voice: None });
        }
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_resize_editor(i);
            self.wa_damage(s, i);
        }
    }

    /// A paste or drop of `mime` data: a list of files, or a picture.
    fn wa_files(&mut self, s: &mut State, mime: &str, data: &[u8]) {
        let files = match mime {
            "image/png" | "image/jpeg" => {
                let ext = if mime == "image/png" { "png" } else { "jpg" };
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let path = ::wa::dir().join("paste").join(format!("immagine-{stamp}.{ext}"));
                match path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| std::fs::write(&path, data)) {
                    Ok(()) => vec![path],
                    Err(e) => return self.app.failure = Some((format!("immagine: {e}"), Instant::now() + FAILURE_SHOWN)),
                }
            }
            _ => {
                let text = String::from_utf8_lossy(data);
                let uris: Vec<String> = text.lines().map(str::trim).filter(|l| l.starts_with("file://")).map(str::to_string).collect();
                crate::bus::paths(&uris)
            }
        };
        self.wa_attached(s, files);
    }

    /// The microphone button: starts a voice note, or (`finish`) sends it.
    fn wa_record(&mut self, finish: bool) {
        if finish {
            self.app.recorder.iter().for_each(Recorder::finish);
            return;
        }
        let Some(chat) = self.app.open.clone() else { return };
        if !self.app.composer.text().trim().is_empty() || self.app.recorder.is_some() {
            return;
        }
        match Recorder::start(&::wa::dir().join("voice")) {
            Ok(r) => {
                self.app.recorder = Some(r);
                self.app.recording = Some((chat, 0.0, 0.0));
                note!("window: recording a voice note");
            }
            Err(e) => self.app.failure = Some((format!("registrazione: {e}"), Instant::now() + FAILURE_SHOWN)),
        }
    }

    /// The wheel or the touchpad over the list or the messages: whole notches
    /// glide, fingers on a touchpad move the view as they move.
    pub(crate) fn wa_wheel_px(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        let (x, y) = self.mouse.pos;
        let l = self.wa_layout(i);
        let (_, ch) = self.cell();
        if crate::chatui::contains(l.list, x, y) {
            self.app.list_scroll.wheel(dy, precise, l.entry_h as f32 * 1.5);
        } else if crate::chatui::contains(l.view, x, y) {
            self.wa_scroll_limits(i);
            // Down is forward, toward the newest: the origin is the bottom.
            self.app.scroll.wheel(-dy, precise, 3.0 * ch as f32);
            self.wa_older(i);
        } else {
            return false;
        }
        self.wa_stickers(i);
        self.wa_avatars(i);
        self.wa_damage(s, i);
        true
    }

    /// The glide's frame: both views move on, and what came into view is asked for.
    pub(crate) fn wa_glide(&mut self, s: &mut State) {
        let moved = self.app.scroll.step(FRAME) | self.app.list_scroll.step(FRAME);
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            if moved || self.app.scroll.moving() || self.app.list_scroll.moving() {
                self.wa_older(i);
                self.wa_stickers(i);
                self.wa_avatars(i);
            }
            self.wa_damage(s, i);
        }
    }

    pub(crate) fn draw_wa(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::sized(crate::chatui::SMALL_POINTS);
        }
        let Some(g) = g.as_mut() else { return };
        let size = self.app.windows[i].size;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        draw::draw(c, g, &self.app, size, focused, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, name: &str, time: i64, last: &str, unread: u32) -> Chat {
        Chat { id: id.into(), name: name.into(), group: id.ends_with("@g.us"), time, last: last.into(), unread, ..Default::default() }
    }

    fn msg(id: &str, chat: &str, from: &str, name: &str, time: i64, text: &str, mine: bool) -> Message {
        Message { id: id.into(), chat: chat.into(), from: from.into(), name: name.into(), text: text.into(), time, mine, media: String::new(), reply: String::new() }
    }

    #[test]
    fn a_message_rings_unless_it_is_ours_old_muted_or_in_view() {
        let now = 1_764_590_400;
        let mut w = Wa::default();
        w.chats = vec![chat("1@s.whatsapp.net", "Anna", now, "x", 0), Chat { muted: true, ..chat("2@s.whatsapp.net", "Bruno", now, "x", 0) }];
        let shown = |w: &Wa| w.notices.iter().filter(|n| matches!(n, Notice::Show { .. })).count();
        w.announce(&msg("a", "1@s.whatsapp.net", "1@s.whatsapp.net", "Anna", now, "ciao", false), now);
        assert_eq!(shown(&w), 1);
        w.announce(&msg("b", "1@s.whatsapp.net", "", "", now, "mio", true), now);
        w.announce(&msg("c", "2@s.whatsapp.net", "2@s.whatsapp.net", "Bruno", now, "muto", false), now);
        w.announce(&msg("d", "1@s.whatsapp.net", "1@s.whatsapp.net", "Anna", now - 3600, "vecchio", false), now);
        assert_eq!(shown(&w), 1);
        // The chat open and looked at: no ring.
        w.windows.push(Window { surface: 1, xdg: 2, toplevel: 3, size: (1, 1), pending: (0, 0) });
        (w.open, w.active) = (Some("1@s.whatsapp.net".into()), true);
        w.announce(&msg("e", "1@s.whatsapp.net", "1@s.whatsapp.net", "Anna", now, "visto", false), now);
        assert_eq!(shown(&w), 1);
    }

    #[test]
    fn the_list_follows_the_selection_only_when_it_changes() {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Wa::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        a.app.set_pending(a.app.windows[0].toplevel, (1100, 760));
        a.wa_configure(&mut s, 0, 1);
        a.app.step = Step::Ready;
        a.app.chats = (0..60).map(|k| chat(&format!("{k:02}@s.whatsapp.net"), &format!("Chat {k}"), 1000 - k, "x", 0)).collect();
        a.app.picked = 2;
        a.wa_follow(0);
        let eh = a.wa_layout(0).entry_h as f32;
        // The person scrolls forty entries down, with the third still selected.
        a.app.list_scroll.set(40.0 * eh);
        for _ in 0..5 {
            a.wa_follow(0);
        }
        assert_eq!(a.app.list_scroll.pos(), 40.0 * eh, "the list fought the wheel");
        // The wheel goes on from where it is.
        a.mouse.pos = (300.0, 300.0);
        a.wa_wheel_px(&mut s, 0, 3.0, false);
        a.wa_follow(0);
        assert!(a.app.list_scroll.target() > 40.0 * eh);
        // Choosing another chat brings it into view.
        a.app.picked = 5;
        a.wa_follow(0);
        assert!(a.app.list_scroll.target() < 40.0 * eh);
    }

    #[test]
    fn a_service_line_is_a_centred_pill_not_a_bubble() {
        let mut m = msg("svc-1", "g@g.us", "", "", 1_764_590_400, "Anna ha creato il gruppo «Gita»", false);
        m.id = "svc-1".into();
        let w = Wa::default();
        let rows = draw::rows(&[m], &w.ctx(), true, 60, (12, 24));
        assert_eq!(rows.len(), 2, "the day and the line");
        assert!(rows[1].day && rows[1].sender.is_none() && rows[1].text.starts_with("Anna ha creato"));
    }

    /// A client with one window of 1100×760 over a connection that is up, and
    /// the chats of the snapshots.
    fn live(chats: Vec<Chat>) -> (Client<Wa>, State, u32) {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Wa::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        // The connection was up before the window: nothing will say so again.
        a.app.step = Step::Ready;
        a.app.chats = chats;
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel, (1100, 760));
        a.wa_configure(&mut s, 0, 1);
        (a, s, surface)
    }

    fn draw_to_pixels(a: &Client<Wa>, surface: u32) -> Vec<u32> {
        let mut px = vec![0u32; 1100 * 760];
        a.draw_wa(&mut Canvas::new(&mut px, 1100, 760), surface, true);
        px
    }

    /// The pixels that differ between two drawings inside `r`.
    fn differing(a: &[u32], b: &[u32], r: crate::chatui::Rect) -> usize {
        let mut n = 0;
        for y in r.1.max(0)..(r.1 + r.3).min(760) {
            for x in r.0.max(0)..(r.0 + r.2).min(1100) {
                n += (a[(y * 1100 + x) as usize] != b[(y * 1100 + x) as usize]) as usize;
            }
        }
        n
    }

    #[test]
    fn a_window_opened_over_a_live_connection_asks_for_its_pictures_at_once() {
        let chats = vec![chat("39333111@s.whatsapp.net", "Anna Rossi", 100, "x", 0), chat("1203@g.us", "Famiglia", 90, "y", 0)];
        let (a, _s, _) = live(chats);
        assert!(a.app.avatars_asked.contains("39333111@s.whatsapp.net") && a.app.avatars_asked.contains("1203@g.us"), "{:?}", a.app.avatars_asked);
    }

    #[test]
    fn a_picture_replaces_the_letter_in_the_list_the_header_and_beside_a_group_message() {
        let chats = vec![chat("39333111@s.whatsapp.net", "Anna Rossi", 100, "x", 0), chat("1203@g.us", "Famiglia", 90, "y", 0)];
        let (mut a, mut s, surface) = live(chats);
        a.app.open = Some("1203@g.us".into());
        a.app.focus = Focus::Composer;
        a.app.msgs = vec![msg("1", "1203@g.us", "39333111@s.whatsapp.net", "Anna", 1_764_590_400, "ciao", false)];
        a.wa_configure(&mut s, 0, 2);
        let bare = draw_to_pixels(&a, surface);
        let face = |c: [u8; 3]| {
            let mut rgba = Vec::new();
            for _ in 0..64 * 64 {
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            Some(Rc::new(Image::new(64, 64, rgba)))
        };
        a.app.avatars.insert("39333111@s.whatsapp.net".into(), face([250, 250, 10]));
        a.app.avatars.insert("1203@g.us".into(), face([10, 250, 250]));
        let with = draw_to_pixels(&a, surface);
        let l = a.wa_layout(0);
        let entry = |k: i32| (l.list.0 + 8, l.list.1 + k * l.entry_h + 6, l.entry_h - 12, l.entry_h - 12);
        assert!(differing(&bare, &with, entry(0)) > 200, "the first chat's picture is not drawn");
        assert!(differing(&bare, &with, entry(1)) > 200, "the group's picture is not drawn");
        assert!(differing(&bare, &with, l.header) > 200, "the header's picture is not drawn");
        assert!(differing(&bare, &with, (l.view.0, l.view.1, 40, l.view.3)) > 100, "the sender's picture is not drawn");
    }

    /// The pictures the account has kept (if this machine has any) decode, the
    /// progressive ones too; nothing of them is printed.
    #[test]
    fn the_avatar_files_there_are_decode() {
        let Ok(dir) = std::fs::read_dir(::wa::dir().join("avatars")) else { return };
        let mut seen = 0;
        for f in dir.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "jpg")).take(40) {
            let data = std::fs::read(f.path()).unwrap();
            let (w, h, rgba) = ::wa::media::jpeg_rgba(&data, 160).unwrap_or_else(|| panic!("a kept avatar of {} bytes does not decode", data.len()));
            assert!(w > 0 && h > 0 && w.max(h) <= 160 && rgba.len() == (w * h * 4) as usize);
            assert!(rgba.chunks(4).any(|p| p[..3] != rgba[..3]), "a picture of one colour");
            seen += 1;
        }
        eprintln!("{seen} avatar files decoded");
    }

    #[test]
    fn rows_show_at_a_pixel_offset_with_the_edge_rows_partly() {
        let view = (0, 100, 200, 100);
        // At rest: the last four rows of ten, 25 px each.
        let at_rest = draw::visible_rows(10, view, 25, 0);
        assert_eq!(at_rest, vec![(6, 100), (7, 125), (8, 150), (9, 175)]);
        // Half a row up: the one above shows by half, the last by half too.
        let half = draw::visible_rows(10, view, 25, 12);
        assert_eq!(half.first(), Some(&(5, 87)));
        assert_eq!(half.last(), Some(&(9, 187)));
        assert_eq!(half.len(), 5);
        // Few rows: they sit at the bottom.
        assert_eq!(draw::visible_rows(2, view, 25, 0), vec![(0, 150), (1, 175)]);
        assert_eq!(draw::rows_extent(10, 100, 25), 150.0);
        assert_eq!(draw::rows_extent(2, 100, 25), 0.0);
    }

    #[test]
    fn a_selection_copies_as_tg_does() {
        let now = 1_764_590_400;
        let mut w = Wa::default();
        w.msgs = vec![msg("a", "c", "x@s.whatsapp.net", "Anna", now, "ciao a tutti", false), msg("b", "c", "", "", now + 60, "tutto bene", true)];
        w.sel = Some(Sel { anchor: ("a".into(), 5), head: ("a".into(), 6) });
        assert_eq!(w.sel_text().as_deref(), Some("a"));
        w.sel = Some(Sel { anchor: ("a".into(), 5), head: ("b".into(), 5) });
        let t = w.sel_text().unwrap();
        assert!(t.starts_with("Anna, ") && t.contains("\na tutti\n\nTu, ") && t.ends_with("\ntutto"), "{t}");
        assert_eq!(word_at("ciao a tutti", 1), (0, 4));
        assert_eq!(word_at("ciao a tutti", 8), (7, 12));
    }

    fn attached(w: &mut Wa, id: &str, kind: Kind, name: &str, caption: &str, file: Option<&str>) {
        let info = Info { kind, size: 10, mime: String::new(), name: name.into(), seconds: 0, width: 0, height: 0, thumb: Vec::new(), waveform: Vec::new(), animated: false, caption: caption.into() };
        let path = ::wa::media_path(&w.dir, w.open.as_deref().unwrap(), id, &info);
        if let Some(data) = file {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, data).unwrap();
        }
        w.media.insert(id.into(), Shown { info, pic: None });
    }

    fn all(w: &Wa) -> Vec<(String, (usize, usize))> {
        w.msgs.iter().map(|m| (m.id.clone(), (0, body(m, w.media.get(&m.id)).len()))).collect()
    }

    #[test]
    fn a_copy_takes_the_paths_of_the_files() {
        let now = 1_764_590_400;
        let dir = std::env::temp_dir().join(format!("wa-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut w = Wa::default();
        w.dir = dir.clone();
        w.open = Some("c@s.whatsapp.net".into());
        w.msgs = vec![
            msg("t", "c", "x@s.whatsapp.net", "Anna", now, "ecco le foto", false),
            msg("p", "c", "x@s.whatsapp.net", "Anna", now + 60, "", false),
            msg("d", "c", "", "", now + 120, "", true),
            msg("v", "c", "x@s.whatsapp.net", "Anna", now + 180, "", false),
        ];
        attached(&mut w, "p", Kind::Image, "", "il mare", Some("jpeg"));
        attached(&mut w, "d", Kind::Document, "conto corrente.pdf", "", Some("pdf"));
        attached(&mut w, "v", Kind::Voice, "", "", Some("ogg"));
        let c = w.copy_text(&all(&w));
        let path = |id: &str| w.file_path(id).unwrap().to_string_lossy().into_owned();
        assert!(c.has_text && c.notes.is_empty() && c.files.len() == 3);
        assert!(c.files.iter().all(|p| p.is_absolute() && p.starts_with(&dir)));
        let hm = |t| crate::chatui::hm(t);
        let want = format!(
            "Anna, {}\necco le foto\n\nAnna, {}\nil mare\n{}\n\nTu, {}\n{}\n\nAnna, {}\n{}",
            hm(now),
            hm(now + 60),
            path("p"),
            hm(now + 120),
            path("d"),
            hm(now + 180),
            path("v")
        );
        assert_eq!(c.text, want);
        assert!(path("d").ends_with("/conto corrente.pdf"));
        // One attachment alone is its path; nothing else but files: no text.
        let one = w.copy_text(&[("d".into(), (0, 0))]);
        assert_eq!(one.text, path("d"));
        assert!(!one.has_text);
        assert_eq!(file_uri(&one.files[0]), format!("file://{}", path("d").replace(' ', "%20")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_notes_the_file_that_is_not_there() {
        let now = 1_764_590_400;
        let dir = std::env::temp_dir().join(format!("wa-copy-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut w = Wa::default();
        w.dir = dir.clone();
        w.open = Some("c@s.whatsapp.net".into());
        w.msgs = vec![
            msg("d", "c", "x@s.whatsapp.net", "Anna", now, "", false),
            msg("p", "c", "x@s.whatsapp.net", "Anna", now + 60, "", false),
            msg("o", "c", "x@s.whatsapp.net", "Anna", now + 120, "📷 Foto", false),
        ];
        attached(&mut w, "d", Kind::Document, "relazione.pdf", "", None);
        attached(&mut w, "p", Kind::Image, "", "", Some("jpeg"));
        assert_eq!(w.copy_missing(&all(&w)), vec!["d".to_string()]);
        let c = w.copy_text(&all(&w));
        assert_eq!(c.notes.len(), 2);
        assert!(c.text.contains("\n[non scaricato: relazione.pdf]\n"), "{}", c.text);
        assert!(c.text.contains(&format!("\n{}\n", w.file_path("p").unwrap().display())));
        assert!(c.text.ends_with("[non scaricato: 📷 Foto]"), "{}", c.text);
        assert_eq!(c.files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queue_is_a_line_in_the_header_not_a_failure() {
        let now = Instant::now();
        let mut w = Wa::default();
        w.queues.insert("file".into(), (9, Duration::from_secs(40)));
        w.sending.push(now);
        w.queues.insert("messaggi".into(), (3, Duration::from_secs(9)));
        assert_eq!(w.queue_line().as_deref(), Some("file: 9 in coda, circa 40 s · messaggi: 3 in coda, circa 9 s"));
        // A send waiting its turn is not slow until it has waited two minutes.
        assert_eq!(w.indicator(now + Duration::from_secs(30)), None);
        assert_eq!(w.indicator(now + Duration::from_secs(130)).map(|i| i.0), Some(Level::Limit));
    }

    fn stored(n: usize, unread_from: usize) -> Vec<Message> {
        (0..n).map(|k| msg(&format!("m{k}"), "c@s.whatsapp.net", "x@s.whatsapp.net", "Anna", 1_764_590_400 + k as i64 * 60, &format!("riga {k}"), false)).take(n).map(|m| Message { chat: "c@s.whatsapp.net".into(), ..m }).skip(unread_from.min(n)).collect()
    }

    fn opened(unread: u32) -> (Client<Wa>, State) {
        let chat_id = "c@s.whatsapp.net";
        let (mut a, s, _) = live(vec![Chat { unread, ..chat(chat_id, "Anna", 1_764_590_400, "x", 0) }]);
        a.app.active = true;
        let _ = a.app.open_chat(chat_id);
        (a, s)
    }

    fn top_msg(a: &Client<Wa>) -> usize {
        let l = a.wa_layout(0);
        let (cw, ch) = a.cell();
        let t = &a.app;
        let all = draw::rows(&t.msgs, &t.ctx(), false, (l.view.2 / cw).max(1) as usize, (cw, ch));
        let seen = draw::visible_rows(all.len(), l.view, ch, t.scroll.pos().round() as i32);
        all[seen[0].0].msg
    }

    #[test]
    fn a_chat_opens_at_its_first_unread_message() {
        let (mut a, mut s) = opened(40);
        let id = "c@s.whatsapp.net".to_string();
        a.wa_events(&mut s, vec![Event::Unread { chat: id.clone(), count: 40 }, Event::History { chat: id.clone(), msgs: stored(300, 220) }]);
        // 300 stored, the page held 80 incoming: the 40 unread are inside it.
        a.wa_follow(0);
        assert_eq!(a.app.divider.as_deref(), Some("m260"));
        assert_eq!(a.app.msgs[top_msg(&a)].id, "m260", "message #261 is at the top");
        assert!(a.app.away(a.cell().1));
        // The divider says how many.
        let rows = draw::rows(&a.app.msgs, &a.app.ctx(), false, 80, a.cell());
        assert_eq!(rows.iter().find(|r| r.divider).map(|r| r.text.as_str()), Some("40 messaggi non letti"));
        // A message arriving meanwhile leaves the view and the divider where they are.
        let before = (a.app.scroll.pos(), a.app.divider.clone());
        a.wa_events(&mut s, vec![Event::Message(msg("new", &id, "x@s.whatsapp.net", "Anna", 1_800_000_000, "ancora", false))]);
        a.wa_follow(0);
        assert_eq!(a.app.divider, before.1);
        assert_eq!(a.app.msgs[top_msg(&a)].id, "m260");
    }

    #[test]
    fn the_page_is_widened_until_it_holds_the_boundary() {
        let (mut a, mut s) = opened(120);
        let id = "c@s.whatsapp.net".to_string();
        a.wa_events(&mut s, vec![Event::Unread { chat: id.clone(), count: 120 }, Event::History { chat: id.clone(), msgs: stored(300, 220) }]);
        assert!(a.app.unread_open.is_some() && a.app.divider.is_none(), "80 loaded are not enough for 120");
        a.wa_events(&mut s, vec![Event::History { chat: id.clone(), msgs: stored(300, 20) }]);
        assert_eq!(a.app.divider.as_deref(), Some("m180"));
        assert!(a.app.unread_open.is_none());
    }

    #[test]
    fn a_chat_with_nothing_unread_opens_at_the_bottom() {
        let (mut a, mut s) = opened(0);
        let id = "c@s.whatsapp.net".to_string();
        a.wa_events(&mut s, vec![Event::Unread { chat: id.clone(), count: 0 }, Event::History { chat: id, msgs: stored(300, 220) }]);
        a.wa_follow(0);
        assert_eq!(a.app.scroll.pos(), 0.0);
        assert!(a.app.divider.is_none() && !a.app.away(a.cell().1));
    }

    #[test]
    fn only_what_is_in_view_is_read() {
        let (mut a, mut s) = opened(40);
        let id = "c@s.whatsapp.net".to_string();
        a.wa_events(&mut s, vec![Event::Unread { chat: id.clone(), count: 40 }, Event::History { chat: id.clone(), msgs: stored(300, 220) }]);
        a.wa_follow(0);
        let seen = a.app.read_sent.clone().expect("the visible ones were read");
        assert_eq!(seen.0, id);
        let k: usize = seen.1[1..].parse().unwrap();
        // Only up to the bottom of the first screenful: far from the newest, m299.
        assert!((260..299).contains(&k), "read up to {seen:?}");
        // Not asked again for the same view; scrolling to the end reads the newest.
        a.app.read_sent = Some((id.clone(), "m0".into()));
        a.app.scroll.set(0.0);
        a.wa_follow(0);
        assert_eq!(a.app.read_sent, Some((id.clone(), "m299".into())));
        // A window that is not in front reads nothing.
        a.app.read_sent = None;
        a.app.active = false;
        a.wa_follow(0);
        assert_eq!(a.app.read_sent, None);
    }

    #[test]
    fn what_is_sent_shows_at_once_and_the_view_goes_to_it() {
        let (mut a, mut s) = opened(0);
        let id = "c@s.whatsapp.net".to_string();
        a.wa_events(&mut s, vec![Event::Unread { chat: id.clone(), count: 0 }, Event::History { chat: id.clone(), msgs: stored(300, 0) }]);
        a.wa_follow(0);
        // Reading history far up.
        a.app.scroll.set(5000.0);
        assert!(a.app.away(a.cell().1));
        let cmd = a.app.send_text(id.clone(), "ciao".into(), None);
        assert!(matches!(cmd, Cmd::Send { .. }));
        assert_eq!(a.app.scroll.target(), 0.0);
        assert!(a.app.msgs.last().is_some_and(|m| m.mine && m.id.starts_with("pending-")));
        a.wa_follow(0);
        assert_eq!(a.app.scroll.target(), 0.0, "the new row did not push the target away");
        // The echo replaces the bubble, and still the view is at the end.
        a.wa_events(&mut s, vec![Event::Message(msg("real", &id, "", "", 1_800_000_000, "ciao", true))]);
        a.wa_follow(0);
        assert_eq!(a.app.msgs.iter().filter(|m| m.mine).count(), 1);
        assert_eq!(a.app.msgs.last().map(|m| m.id.as_str()), Some("real"));
        assert_eq!(a.app.scroll.target(), 0.0);
        // Incoming messages follow only at the bottom: scrolled up, the view stays.
        a.app.scroll.set(300.0);
        let pos = a.app.scroll.pos();
        a.wa_events(&mut s, vec![Event::Message(msg("in", &id, "x@s.whatsapp.net", "Anna", 1_800_000_100, "risposta", false))]);
        a.wa_follow(0);
        assert!(a.app.scroll.pos() > pos);
    }

    #[test]
    fn the_indicator_says_what_is_held_back() {
        let now = Instant::now();
        let mut w = Wa::default();
        assert_eq!(w.indicator(now), None);
        w.sending.push(now);
        assert_eq!(w.indicator(now + Duration::from_secs(1)), None);
        assert_eq!(w.indicator(now + Duration::from_secs(5)), Some((Level::Limit, "invio in corso da 5 s".into())));
        w.held = Some(Held { what: "messaggi".into(), refused: true, ready: now + Duration::from_secs(12), shown: now + Duration::from_secs(12) });
        assert_eq!(w.indicator(now), Some((Level::Limit, "messaggi: attendi 12 s".into())));
        // Once it ends, it goes.
        assert_eq!(w.indicator(now + Duration::from_secs(13)).map(|i| i.1), Some("invio in corso da 13 s".into()));
        w.sending.clear();
        assert_eq!(w.indicator(now + Duration::from_secs(13)), None);
        w.step = Step::Offline;
        assert_eq!(w.indicator(now).map(|i| i.0), Some(Level::Fault));
        w.failure = Some(("nessuna risposta dopo 45 s".into(), now + Duration::from_secs(30)));
        assert_eq!(w.indicator(now), Some((Level::Fault, "nessuna risposta dopo 45 s".into())));
        w.ban = Some(now + Duration::from_secs(125));
        assert_eq!(w.indicator(now), Some((Level::Fault, "sospeso: 2:05".into())));
    }

    /// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the QR code, the chats, a group.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Wa::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel, (1100, 760));
        a.wa_configure(&mut s, 0, 1);
        let now = 1_764_590_400;
        let chats = vec![
            Chat { pinned: true, ..chat("39333111@s.whatsapp.net", "Anna Rossi", now - 60, "ci vediamo alle otto", 2) },
            chat("1203@g.us", "Famiglia", now - 3600, "Marco: domenica pranzo da me?", 0),
            Chat { muted: true, ..chat("39333222@s.whatsapp.net", "Bruno", now - 86400 * 3, "📷 Foto", 0) },
        ];
        let group = "1203@g.us";
        let mut face = Vec::new();
        for y in 0..48u32 {
            for x in 0..48u32 {
                face.extend_from_slice(&[(x * 5) as u8, 140, (y * 5) as u8, 255]);
            }
        }
        a.app.avatars.insert("39333111@s.whatsapp.net".into(), Some(Rc::new(Image::new(48, 48, face))));
        let msgs = vec![
            msg("1", group, "39333111@s.whatsapp.net", "Anna", now - 90000, "Ciao a tutti!", false),
            msg("2", group, "39333444@s.whatsapp.net", "Marco", now - 3700, "domenica pranzo da me? Porto io il dolce, voi pensate al resto, ma sappiate che il forno è rotto", false),
            msg("3", group, "39333000@s.whatsapp.net", "", now - 3650, "Io ci sono 👍", true),
            msg("4", group, "39333111@s.whatsapp.net", "Anna", now - 3600, "Anch'io", false),
        ];
        let shots = [("wa-qr", Step::Qr("2@abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ,kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk,yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy,1".into())), ("wa-chats", Step::Ready), ("wa-group", Step::Ready), ("wa-limit", Step::Ready), ("wa-fault", Step::Ready), ("wa-menu", Step::Ready), ("wa-media", Step::Ready), ("wa-rec", Step::Ready), ("wa-panels", Step::Ready), ("wa-half", Step::Ready)];
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for (name, step) in shots {
            a.app.step = step;
            a.app.chats = chats.clone();
            a.app.menu = (name == "wa-menu").then(|| Menu { chat: "1203@g.us".into(), msg: None, at: (260, 150), acts: a.app.chat_acts("1203@g.us"), hover: Some(1), armed: None });
            let now = Instant::now();
            a.app.held = (name == "wa-limit").then(|| Held { what: "messaggi".into(), refused: true, ready: now + Duration::from_secs(40), shown: now + Duration::from_secs(40) });
            a.app.failure = (name == "wa-fault").then(|| ("limite messaggi: riprova tra 41 s".to_string(), now + Duration::from_secs(30)));
            a.app.emojis = None;
            a.app.stickers = None;
            a.app.recording = (name == "wa-rec").then(|| (group.to_string(), 7.0, 0.5));
            a.app.dropping = name == "wa-rec";
            a.app.scroll = Scroller::new();
            a.app.list_scroll = Scroller::new();
            if name == "wa-half" {
                a.app.open = Some(group.into());
                a.app.focus = Focus::Composer;
                let ch = a.cell().1 as f32;
                a.app.msgs = msgs.clone();
                a.app.scroll.set_max(100.0 * ch);
                a.app.scroll.set(1.5 * ch);
                a.app.list_scroll.set_max(300.0);
                a.app.list_scroll.set(30.0);
                a.app.exhausted = true;
            }
            if name == "wa-panels" {
                a.app.open = Some(group.into());
                a.app.msgs = msgs.clone();
                a.app.focus = Focus::Composer;
                a.app.emojis = Some(panels::EmojiPanel { tab: 0, hover: 3 });
                let files: Vec<std::path::PathBuf> = (0..5).map(|k| format!("s{k}.webp").into()).collect();
                for (k, f) in files.iter().enumerate() {
                    let mut rgba = Vec::new();
                    for y in 0..64u32 {
                        for x in 0..64u32 {
                            let inside = (x as i32 - 32).pow(2) + (y as i32 - 32).pow(2) < 900;
                            rgba.extend_from_slice(&if inside { [200, (k * 50) as u8, 80, 255] } else { [0, 0, 0, 0] });
                        }
                    }
                    a.app.sticker_pics.insert(f.clone(), Rc::new(Image::new(64, 64, rgba)));
                }
                a.app.stickers = Some(panels::StickerPanel { hover: 1, scroll: 0, files });
            }
            if name == "wa-rec" {
                a.app.open = Some(group.into());
                a.app.msgs = msgs.clone();
                a.app.focus = Focus::Composer;
            }
            if name == "wa-media" {
                let t0 = 1_764_590_400i64;
                a.app.open = Some(group.into());
                a.app.focus = Focus::Composer;
                let photo = |w: u32, h: u32, hue: u8| {
                    let mut rgba = Vec::new();
                    for y in 0..h {
                        for x in 0..w {
                            rgba.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, hue, 255]);
                        }
                    }
                    Rc::new(Image::new(w, h, rgba))
                };
                let info = |kind, size, mime: &str, name: &str, seconds, width, height, caption: &str| Info { kind, size, mime: mime.into(), name: name.into(), seconds, width, height, thumb: Vec::new(), waveform: (0..40).map(|i| ((i * 37) % 100) as u8).collect(), animated: false, caption: caption.into() };
                let mut ms = vec![
                    msg("m1", group, "39333111@s.whatsapp.net", "Anna", t0 - 900, "", false),
                    msg("m2", group, "39333444@s.whatsapp.net", "Marco", t0 - 800, "", false),
                    msg("m3", group, "39333000@s.whatsapp.net", "", t0 - 700, "", true),
                    msg("m4", group, "39333111@s.whatsapp.net", "Anna", t0 - 600, "", false),
                    msg("m5", group, "39333444@s.whatsapp.net", "Marco", t0 - 500, "una gif", false),
                    msg("m6", group, "39333000@s.whatsapp.net", "", t0 - 400, "ok, selezionato questo testo", true),
                ];
                for (m, id) in ms.iter_mut().zip(["m1", "m2", "m3", "m4", "m5", "m6"]) {
                    m.id = id.into();
                }
                a.app.media.insert("m1".into(), Shown { info: info(Kind::Image, 245_000, "image/jpeg", "", 0, 1280, 720, "Il tramonto di ieri"), pic: Some(photo(160, 90, 90)) });
                a.app.media.insert("m2".into(), Shown { info: info(Kind::Video, 4_500_000, "video/mp4", "", 23, 720, 1280, ""), pic: Some(photo(90, 160, 200)) });
                a.app.media.insert("m3".into(), Shown { info: info(Kind::Voice, 31_000, "audio/ogg", "", 23, 0, 0, ""), pic: None });
                a.app.media.insert("m4".into(), Shown { info: info(Kind::Document, 1_300_000, "application/pdf", "relazione-finale.pdf", 0, 0, 0, ""), pic: None });
                a.app.media.insert("m5".into(), Shown { info: info(Kind::Gif, 800_000, "video/mp4", "", 3, 320, 240, "una gif"), pic: Some(photo(80, 60, 30)) });
                ms[5].reply = "m1\u{1f}39333111@s.whatsapp.net\u{1f}Il tramonto di ieri".into();
                a.app.acks.insert("m6".into(), 3);
                a.app.reactions.insert("m5".into(), vec![("x".into(), "👍".into()), ("y".into(), "👍".into()), ("me".into(), "❤️".into())]);
                a.app.msgs = ms;
                a.app.playing = Some(Playing { id: "m3".into(), total: 23.0, pos: 9.0, paused: false });
                a.app.sel = Some(Sel { anchor: ("m6".into(), 3), head: ("m6".into(), 14) });
                a.app.note = Some("scarico il file…".into());
            }
            if name.starts_with("wa-") && !["wa-qr", "wa-chats", "wa-media", "wa-rec", "wa-panels", "wa-half"].contains(&name) {
                a.app.open = Some(group.into());
                a.app.msgs = msgs.clone();
                a.app.focus = Focus::Composer;
            }
            a.wa_configure(&mut s, 0, 1);
            let mut px = vec![0u32; 1100 * 760];
            a.draw_wa(&mut Canvas::new(&mut px, 1100, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1100, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_wa(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }
}

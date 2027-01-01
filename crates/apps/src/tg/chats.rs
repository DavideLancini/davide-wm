//! The logged-in view's state: the chat list, the open chat's history,
//! the composer and what the keys do to them. No drawing and no Wayland:
//! keys come in as keysyms, commands for the back end go out.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use std::time::{Duration, Instant};

use ::tg::{Chat, ChatId, Cmd, Doing, Event, Folder, Kind, Msg, Pack, Sticker};
use files::png::Image;

use crate::audio::{PlayEvent, RecordEvent};
use crate::chatui::Scroller;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

mod key {
    pub const BACKSPACE: u32 = 0xff08;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const UP: u32 = 0xff52;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const DELETE: u32 = 0xffff;
    pub const TAB: u32 = 0xff09;
    pub const LEFT_TAB: u32 = 0xfe20;
    pub const LEFT: u32 = 0xff51;
    pub const RIGHT: u32 = 0xff53;
}

/// Where the keys go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Focus {
    Composer,
    /// A message is selected; letters act on it.
    Messages,
    /// Typing filters the chat list (the field is always on screen); Enter
    /// opens (or forwards to) a chat.
    Filter,
    /// Typing a search in the open chat.
    Search,
}

#[derive(Default)]
pub struct History {
    /// Oldest first.
    pub messages: Vec<Msg>,
    /// Nothing older to load.
    pub complete: bool,
    /// An older page is on its way.
    pub loading: bool,
    /// The newest messages are not here (the window opened at the first
    /// unread one): a newer page is to be asked for as the view nears the end.
    pub gap_below: bool,
    /// A newer page is on its way.
    pub newer_loading: bool,
    /// Asked for at the first unread message: the last read id and how many
    /// are unread, to find it when the messages come.
    unread_after: Option<(i32, i32)>,
    /// The first unread message (a divider stands before it) and how many there were.
    pub unread_from: Option<i32>,
    pub unread_n: i32,
}

/// The first unread incoming message of `messages`: the first after
/// `read_inbox`; when that is not known, the `unread`th incoming from the end.
fn first_unread(messages: &[Msg], read_inbox: i32, unread: i32) -> Option<i32> {
    let incoming = || messages.iter().filter(|m| !m.out && !m.service);
    if read_inbox > 0 {
        return incoming().find(|m| m.id > read_inbox).map(|m| m.id);
    }
    let all: Vec<&Msg> = incoming().collect();
    all.get(all.len().saturating_sub(unread.max(1) as usize)).map(|m| m.id)
}

/// Unread messages from this many on are looked for where they are, not in the latest page.
pub(super) const FAR_UNREAD: i32 = 45;
/// At most one read mark this often (the newest visible message wins).
const READ_EVERY: Duration = Duration::from_millis(400);

/// What the sound player is asked to do.
#[derive(Debug, PartialEq)]
pub enum PlayCmd {
    Play(PathBuf),
    Pause,
    Resume,
    Seek(f64),
    Stop,
}

/// What the recorder is asked to do.
#[derive(Debug, PartialEq)]
pub enum RecCmd {
    Start,
    /// Stop, and send what was recorded.
    Finish,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayState {
    /// The file is being downloaded.
    Loading,
    Playing,
    Paused,
}

/// The audio message being played (one at a time).
pub struct Playback {
    pub chat: ChatId,
    pub id: i32,
    pub state: PlayState,
    /// Seconds played, and in all.
    pub pos: f64,
    pub total: f64,
    path: Option<PathBuf>,
}

/// The voice message being recorded.
pub struct Recording {
    pub chat: ChatId,
    pub reply_to: Option<i32>,
    pub secs: f64,
    /// How loud each recent moment was, 0–1, the last 100 ms each.
    pub levels: Vec<f32>,
}

/// The reactions picker, opened from a message's menu.
pub struct Picker {
    pub msg: i32,
    /// Its top left corner, in the window.
    pub at: (i32, i32),
    pub hover: usize,
}

/// Reactions in a row of the picker.
pub const PICKER_COLS: usize = 8;
/// Emoji in a row of the composer's panel.
pub const EMOJI_COLS: usize = 10;

/// The composer's emoji panel: a category and the emoji under the pointer.
pub struct EmojiPanel {
    pub tab: usize,
    pub hover: usize,
}

/// Stickers in a row of the sticker panel, and rows on screen.
pub const STICKER_COLS: usize = 4;
pub const STICKER_ROWS: usize = 4;

/// The composer's sticker panel: the pack shown (an index of `packs`), the
/// sticker under the pointer, how far the grid and the list of packs are
/// scrolled.
pub struct StickerPanel {
    pub pack: usize,
    pub hover: usize,
    pub scroll: usize,
    pub list_top: usize,
}

/// A range of text across the messages: where it began and where it is
/// now, each a message and a byte of its text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sel {
    pub anchor: (i32, usize),
    pub head: (i32, usize),
}

/// A piece of what a copy holds: text, or an attachment (copied as its path).
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text(String),
    File { chat: ChatId, id: i32, name: String },
}

/// A copy waiting for its attachments to be on disk, one download at a time.
pub struct CopyJob {
    /// Per message: the sender-and-time line (across several), what it holds.
    blocks: Vec<(Option<String>, Vec<Piece>)>,
    files: Vec<(ChatId, i32, String)>,
    got: Vec<Result<PathBuf, String>>,
}

/// What to do with a file once it has been downloaded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Follow {
    Open,
    Show,
    CopyPath,
    CopyImage,
}

/// How long someone stays "typing" without another sign of it.
const TYPING_FOR: Duration = Duration::from_secs(6);
/// How often our own typing is announced.
const TYPING_EVERY: Duration = Duration::from_secs(4);

/// Someone typing, recording or sending in a chat.
pub struct Typist {
    pub who: Option<ChatId>,
    pub doing: Doing,
    until: Instant,
}

/// What can be done to a message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// Plays or pauses its audio.
    Play,
    Reply,
    Edit,
    Forward,
    Copy,
    /// Its first link, in the browser.
    OpenLink,
    /// Its photo or file, downloaded, with its application.
    Open,
    /// Its photo or file, saved where the file chooser says.
    Save,
    /// Its file's folder in the file manager, the file selected (downloaded first).
    Show,
    /// Its file's path on the clipboard (downloaded first).
    CopyPath,
    /// Its picture on the clipboard.
    CopyImage,
    /// The whole message selected, to copy it with others.
    Select,
    /// Opens the reactions to pick one.
    React,
    /// Pins the message in its chat, or unpins it.
    PinMessage,
    UnpinMessage,
    // What can be done to a chat, from its entry in the list.
    /// Asks the person for an end-to-end encrypted chat.
    StartSecret,
    /// Ends a secret chat, on both sides.
    CloseSecret,
    MarkRead,
    MarkUnread,
    Pin,
    Unpin,
    Mute,
    Unmute,
    Archive,
    Unarchive,
    Delete,
}

impl Act {
    pub fn label(self, armed: bool) -> &'static str {
        match self {
            Act::Play => "Riproduci / pausa",
            Act::Reply => "Rispondi",
            Act::Edit => "Modifica",
            Act::Forward => "Inoltra",
            Act::Copy => "Copia",
            Act::OpenLink => "Apri il link",
            Act::Open => "Apri",
            Act::Save => "Salva con nome…",
            Act::Show => "Mostra nella cartella",
            Act::CopyPath => "Copia percorso",
            Act::CopyImage => "Copia immagine",
            Act::Select => "Seleziona",
            Act::React => "Reagisci…",
            Act::PinMessage => "Fissa il messaggio",
            Act::UnpinMessage => "Non fissare più",
            Act::StartSecret => "Avvia una chat segreta",
            Act::CloseSecret => "Chiudi la chat segreta",
            Act::MarkRead => "Segna come letta",
            Act::MarkUnread => "Segna come non letta",
            Act::Pin => "Fissa in alto",
            Act::Unpin => "Non fissare più",
            Act::Mute => "Silenzia",
            Act::Unmute => "Attiva le notifiche",
            Act::Archive => "Archivia",
            Act::Unarchive => "Estrai dall'archivio",
            Act::Delete if armed => "Elimina davvero",
            Act::Delete => "Elimina",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Act::Play => "Spazio",
            Act::Reply => "r",
            Act::Edit => "e",
            Act::Forward => "f",
            Act::Copy => "c",
            Act::OpenLink | Act::Open => "o",
            Act::Save => "s",
            Act::Show | Act::CopyPath | Act::CopyImage | Act::Select => "",
            Act::React | Act::PinMessage | Act::UnpinMessage | Act::StartSecret | Act::CloseSecret => "",
            Act::MarkRead | Act::MarkUnread => "Ctrl+U",
            Act::Pin | Act::Unpin => "Ctrl+P",
            Act::Mute | Act::Unmute => "Ctrl+M",
            Act::Archive | Act::Unarchive => "Ctrl+E",
            Act::Delete => "Canc",
        }
    }
}

/// The menu of a message, opened with the right button.
pub struct Menu {
    pub msg: i32,
    /// The menu is a chat's, not a message's.
    pub chat: Option<ChatId>,
    /// Its top left corner, in the window.
    pub at: (i32, i32),
    pub acts: Vec<Act>,
    pub hover: Option<usize>,
}

/// A desktop notification to show for a message that arrived.
pub struct Notice {
    pub chat: ChatId,
    pub title: String,
    pub body: String,
}

/// What a key did, besides changing the state.
#[derive(Default)]
pub struct Reaction {
    pub cmds: Vec<Cmd>,
    pub copy: Option<String>,
    /// A link for the browser.
    pub open: Option<String>,
    pub paste: bool,
    pub play: Option<PlayCmd>,
    pub record: Option<RecCmd>,
    /// The file chooser is wanted, to send files.
    pub attach: bool,
    /// A file to save: the chooser is wanted for its destination (chat, message, name).
    pub save: Option<(ChatId, i32, String)>,
    /// The attachments' `file://` URIs (a list), offered with the text.
    pub uris: Option<String>,
    /// A picture for the clipboard: its type and bytes.
    pub image: Option<(&'static str, Vec<u8>)>,
    /// The key was for none of this.
    pub unhandled: bool,
}

impl Reaction {
    fn cmd(cmd: Cmd) -> Reaction {
        Reaction { cmds: vec![cmd], ..Reaction::default() }
    }
}

pub struct Chats {
    pub list: Vec<Chat>,
    pub open: Option<ChatId>,
    pub history: HashMap<ChatId, History>,
    pub focus: Focus,
    pub composer: Editor,
    /// The list's search field: filters the chats.
    pub filter: Editor,
    /// The query of the search in the open chat.
    pub find: Editor,
    /// The highlighted entry of the list, while filtering or with no chat
    /// open.
    pub picked: usize,
    pub folders: Vec<Folder>,
    /// The folder shown (an index of `folders`, one past them the
    /// archive), else all the chats.
    pub folder: Option<usize>,
    /// The tab to show once the folders are known (after an upgrade of the compositor).
    pub tab: Option<usize>,
    /// First entry of the list on screen.
    pub list_top: usize,
    pub selected: Option<i32>,
    /// Rows of the message view scrolled up from the bottom.
    pub scroll: usize,
    pub reply: Option<i32>,
    pub editing: Option<i32>,
    /// Messages to forward once a chat is picked: from, ids.
    pub forward: Option<(ChatId, Vec<i32>)>,
    /// A search's results, newest first, shown instead of the history.
    pub found: Option<(String, Vec<Msg>)>,
    /// Delete pressed once on this message: once more deletes it.
    pub confirm: Option<i32>,
    /// A line for the user: what happened, or what a key will do.
    pub note: Option<String>,
    /// The window has the keyboard: what arrives in the open chat is read.
    pub active: bool,
    pub menu: Option<Menu>,
    /// Pictures of messages, as downloaded.
    pub pictures: HashMap<(ChatId, i32), Image>,
    /// Pictures asked for.
    wanted: HashSet<(ChatId, i32)>,
    /// Profile pictures, as downloaded.
    pub avatars: HashMap<ChatId, Image>,
    /// Profile pictures asked for.
    avatars_wanted: HashSet<ChatId>,
    /// Notifications to show.
    pub notices: Vec<Notice>,
    pub playback: Option<Playback>,
    pub recording: Option<Recording>,
    /// Files are being dragged over the window.
    pub dropping: bool,
    /// Who is typing where.
    pub typing: HashMap<ChatId, Vec<Typist>>,
    /// Each chat's latest pinned message, once known.
    pub pinned: HashMap<ChatId, Option<Msg>>,
    /// The emoji one can react with.
    pub reaction_list: Vec<String>,
    reactions_asked: bool,
    pub picker: Option<Picker>,
    /// The emoji panel over the composer, while open.
    pub emojis: Option<EmojiPanel>,
    pub stickers: Option<StickerPanel>,
    /// The text selected across the messages.
    pub sel: Option<Sel>,
    /// The open chat's view is to be put at its first unread message.
    pub jump_unread: bool,
    /// Height of the messages' view, as last laid out.
    pub view_h: i32,
    /// The newest message seen in view not yet marked read, and when a mark was last sent.
    read_pending: Option<(ChatId, i32)>,
    read_sent: Option<Instant>,
    /// A copy of the selection waiting for downloads.
    pub copying: Option<CopyJob>,
    /// Downloads of a cancelled copy still to arrive, to be dropped.
    pub dropped: HashSet<(ChatId, i32)>,
    /// The messages' scroll, in pixels up from the bottom; `scroll` (whole
    /// rows) is what it comes to, and whoever sets `scroll` moves it there.
    pub msgs: Scroller,
    /// The chat list's, in pixels down from the top, likewise with `list_top`.
    pub listed: Scroller,
    /// Pixels in a row of the messages and in an entry of the list.
    pub row_px: i32,
    pub entry_px: i32,
    /// The newest message and number of rows last laid out, to keep the view
    /// still when content comes in below it.
    anchor: (Option<ChatId>, Option<i32>, usize, bool),
    /// Where the button went down on text: dragging extends the selection from here.
    pub drag_from: Option<(i32, usize)>,
    /// What a download asked for is to be followed by.
    pub follow: HashMap<(ChatId, i32), Follow>,
    /// The installed sticker sets, once the back end has said.
    pub sticker_sets: Option<Vec<(Pack, String)>>,
    sticker_sets_asked: bool,
    /// What the packs asked for hold.
    pub sticker_items: HashMap<Pack, Vec<Sticker>>,
    sticker_asked: std::collections::HashSet<Pack>,
    /// The stickers' pictures, as downloaded, and those asked for.
    pub sticker_pics: HashMap<i64, Image>,
    sticker_wanted: std::collections::HashSet<i64>,
    /// The Stars balance and history, once fetched.
    pub stars: Option<(i64, Vec<::tg::StarTx>)>,
    /// The Stars page is shown in place of the chat.
    pub stars_open: bool,
    stars_asked: bool,
    /// When our own typing was last announced.
    last_ping: Option<Instant>,
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

impl Chats {
    pub fn new() -> Chats {
        Chats {
            list: Vec::new(),
            open: None,
            history: HashMap::new(),
            focus: Focus::Composer,
            composer: Editor::new(),
            filter: Editor::new(),
            find: Editor::new(),
            picked: 0,
            folders: Vec::new(),
            folder: None,
            tab: None,
            list_top: 0,
            selected: None,
            scroll: 0,
            reply: None,
            editing: None,
            forward: None,
            found: None,
            confirm: None,
            note: None,
            active: false,
            menu: None,
            pictures: HashMap::new(),
            wanted: HashSet::new(),
            avatars: HashMap::new(),
            avatars_wanted: HashSet::new(),
            notices: Vec::new(),
            playback: None,
            recording: None,
            dropping: false,
            typing: HashMap::new(),
            pinned: HashMap::new(),
            reaction_list: Vec::new(),
            reactions_asked: false,
            picker: None,
            emojis: None,
            stickers: None,
            sel: None,
            jump_unread: false,
            view_h: 0,
            read_pending: None,
            read_sent: None,
            copying: None,
            dropped: HashSet::new(),
            msgs: Scroller::new(),
            listed: Scroller::new(),
            row_px: 16,
            entry_px: 44,
            anchor: (None, None, 0, false),
            drag_from: None,
            follow: HashMap::new(),
            sticker_sets: None,
            sticker_sets_asked: false,
            sticker_items: HashMap::new(),
            sticker_asked: Default::default(),
            sticker_pics: HashMap::new(),
            sticker_wanted: Default::default(),
            stars: None,
            stars_open: false,
            stars_asked: false,
            last_ping: None,
        }
    }

    /// The window got or lost the keyboard; getting it reads the open chat.
    pub fn set_active(&mut self, active: bool) -> Vec<Cmd> {
        self.active = active;
        match self.open {
            Some(o) if active => self.open_chat(o),
            _ => Vec::new(),
        }
    }

    pub fn chat(&self, id: ChatId) -> Option<&Chat> {
        self.list.iter().find(|c| c.id == id)
    }

    fn chat_mut(&mut self, id: ChatId) -> Option<&mut Chat> {
        self.list.iter_mut().find(|c| c.id == id)
    }

    /// The editor the keys type into.
    pub fn editor(&mut self) -> &mut Editor {
        match self.focus {
            Focus::Filter => &mut self.filter,
            Focus::Search => &mut self.find,
            _ => &mut self.composer,
        }
    }

    /// Indices of the list's chats shown: those whose name has the filter's
    /// text (in all the chats), else the folder's (its pinned ones first)
    /// or the archive, else all but the archived.
    pub fn visible(&self) -> Vec<usize> {
        let f = lower(self.filter.text().trim());
        if !f.is_empty() {
            return (0..self.list.len()).filter(|i| lower(&self.list[*i].name).contains(&f)).collect();
        }
        let archive = self.folder == Some(self.folders.len());
        let Some(folder) = self.folder.and_then(|k| self.folders.get(k)) else {
            return (0..self.list.len()).filter(|i| self.list[*i].archived == archive).collect();
        };
        let pinned = folder.pinned.iter().filter_map(|id| self.list.iter().position(|c| c.id == *id));
        let rest = (0..self.list.len()).filter(|i| folder.holds(&self.list[*i]) && !folder.pinned.contains(&self.list[*i].id));
        pinned.chain(rest).collect()
    }

    /// The tabs over the list: all the chats, the folders, the archive if
    /// it has chats; each with its number of chats with unread messages.
    pub fn tabs(&self) -> Vec<(String, usize)> {
        let unread = |f: Option<&Folder>, archived: bool| self.list.iter().filter(|c| c.unread > 0 && f.map_or(c.archived == archived, |f| f.holds(c))).count();
        let mut tabs = vec![("Tutte".to_string(), unread(None, false))];
        tabs.extend(self.folders.iter().map(|f| (f.title.clone(), unread(Some(f), false))));
        if self.list.iter().any(|c| c.archived) {
            tabs.push(("Archivio".to_string(), unread(None, true)));
        }
        tabs
    }

    /// Shows tab `k` (0 all the chats, then the folders, the archive).
    pub fn set_folder(&mut self, k: usize) {
        self.folder = k.checked_sub(1).filter(|f| *f < self.tabs().len() - 1);
        (self.list_top, self.picked) = (0, 0);
    }

    fn step_folder(&mut self, delta: isize) {
        let n = self.tabs().len() as isize;
        let at = self.folder.map_or(0, |f| f as isize + 1);
        self.set_folder((at + delta).rem_euclid(n) as usize);
    }

    /// Puts the keys in the list's search field, the highlight on the open
    /// chat.
    pub fn focus_filter(&mut self) {
        self.focus = Focus::Filter;
        self.selected = None;
        self.picked = self.open.and_then(|o| self.visible().iter().position(|i| self.list[*i].id == o)).unwrap_or(0);
    }

    /// Finds the first unread message of `chat` in what came for it, if it
    /// was asked for that way: the divider goes before it and the view there.
    fn find_unread(&mut self, chat: ChatId) -> bool {
        let Some(h) = self.history.get_mut(&chat) else { return false };
        let Some((read_inbox, unread)) = h.unread_after.take() else { return false };
        h.unread_from = first_unread(&h.messages, read_inbox, unread);
        h.unread_n = unread;
        let found = h.unread_from.is_some();
        self.jump_unread |= found && self.open == Some(chat);
        found
    }

    /// When the open chat's first unread message has come, puts it at the top
    /// of the view (`view_h` pixels high, rows of `ch`), its divider above it.
    pub fn jump_to_unread(&mut self, rows: &[super::draw::Row], view_h: i32, ch: i32) {
        if !self.jump_unread {
            return;
        }
        let from = self.open.and_then(|o| self.history.get(&o)).and_then(|h| h.unread_from);
        if let Some(k) = from.and_then(|id| super::draw::divider_row(rows, id)) {
            self.msgs.set(((rows.len() - k) as i32 * ch - view_h).max(0) as f32);
            self.mirror_scroll();
        }
        self.jump_unread = false;
    }

    /// The button that takes back to the bottom is due: the view is well
    /// above it, or the newest messages are not loaded.
    pub fn away_from_bottom(&self) -> bool {
        self.open.and_then(|o| self.history.get(&o)).is_some_and(|h| h.gap_below) || self.msgs_px() > self.view_h as f32 / 2.0
    }

    /// Back to the newest messages: gliding when they are here, else
    /// loaded first.
    pub fn jump_bottom(&mut self) -> Vec<Cmd> {
        let Some(chat) = self.open else { return Vec::new() };
        self.settle_scroll();
        match self.history.get_mut(&chat) {
            Some(h) if h.gap_below => {
                (h.loading, h.gap_below) = (true, false);
                self.msgs.set(0.0);
                self.mirror_scroll();
                vec![Cmd::Open(chat)]
            }
            _ => {
                self.msgs.go_to(0.0);
                Vec::new()
            }
        }
    }

    /// The view at the newest message at once (after sending); the latest
    /// page first when the window holds a stretch of the middle.
    fn go_to_bottom(&mut self) -> Vec<Cmd> {
        self.scroll = 0;
        self.msgs.set(0.0);
        match self.open {
            Some(chat) if self.history.get(&chat).is_some_and(|h| h.gap_below) => self.jump_bottom(),
            _ => Vec::new(),
        }
    }

    /// The page after the window's, when the view nears its end.
    pub fn newer(&mut self) -> Vec<Cmd> {
        let Some(chat) = self.open else { return Vec::new() };
        let Some(h) = self.history.get_mut(&chat) else { return Vec::new() };
        if !h.gap_below || h.newer_loading || h.loading {
            return Vec::new();
        }
        let Some(last) = h.messages.last() else { return Vec::new() };
        h.newer_loading = true;
        vec![Cmd::Newer { chat, after: last.id }]
    }

    /// The incoming messages in view tell how far the chat is read: the
    /// mark goes out for the newest, once in a while (`flush_read`).
    pub fn read_visible(&mut self, newest_visible: Option<i32>, now: Instant) -> Vec<Cmd> {
        let (Some(chat), true) = (self.open, self.active) else { return Vec::new() };
        let read = self.chat(chat).map_or(i32::MAX, |c| c.read_inbox);
        if let Some(id) = newest_visible.filter(|id| *id > read) {
            if self.read_pending.is_none_or(|p| p.0 != chat || p.1 < id) {
                self.read_pending = Some((chat, id));
            }
        }
        self.flush_read(now)
    }

    /// A read mark waits for its turn.
    pub fn read_waiting(&self) -> bool {
        self.read_pending.is_some()
    }

    /// Sends the waiting read mark if none went lately.
    pub fn flush_read(&mut self, now: Instant) -> Vec<Cmd> {
        let Some((chat, max_id)) = self.read_pending else { return Vec::new() };
        if self.open != Some(chat) || !self.active {
            self.read_pending = None;
            return Vec::new();
        }
        if self.read_sent.is_some_and(|t| now.duration_since(t) < READ_EVERY) {
            return Vec::new();
        }
        (self.read_pending, self.read_sent) = (None, Some(now));
        let before = self.chat(chat).map_or(0, |c| c.read_inbox);
        let (newest, counted) = self.history.get(&chat).map_or((0, 0), |h| (h.messages.last().map_or(0, |m| m.id), h.messages.iter().filter(|m| !m.out && !m.service && m.id > before && m.id <= max_id).count() as i32));
        let Some(c) = self.chat_mut(chat) else { return Vec::new() };
        c.read_inbox = max_id;
        c.unread = if max_id >= newest.max(c.last.as_ref().map_or(0, |l| l.id)) { 0 } else { (c.unread - counted).max(0) };
        vec![if c.secret { Cmd::Read(chat) } else { Cmd::ReadUpTo { chat, max_id } }]
    }

    /// The open chat is left: its divider goes.
    fn leave_unread(&mut self) {
        if let Some(h) = self.open.and_then(|o| self.history.get_mut(&o)) {
            h.unread_from = None;
        }
    }

    /// Closes the open chat; the list's highlight goes to it.
    fn close_chat(&mut self) {
        self.leave_unread();
        let Some(o) = self.open.take() else { return };
        self.jump_unread = false;
        (self.stickers, self.sel) = (None, None);
        self.picked = self.visible().iter().position(|i| self.list[*i].id == o).unwrap_or(0);
        (self.selected, self.scroll, self.reply, self.editing, self.found, self.confirm, self.menu) = (None, 0, None, None, None, None, None);
        if !self.composer.text().is_empty() {
            self.composer = Editor::new();
        }
    }

    /// The messages the selection covers and, in each, the bytes of its text.
    pub fn sel_list(&self) -> Vec<(&Msg, (usize, usize))> {
        let Some(s) = self.sel else { return Vec::new() };
        let shown = self.shown();
        let at = |id: i32| shown.iter().position(|m| m.id == id);
        let (Some(a), Some(b)) = (at(s.anchor.0), at(s.head.0)) else { return Vec::new() };
        let ((i, from), (j, to)) = if (a, s.anchor.1) <= (b, s.head.1) { ((a, s.anchor.1), (b, s.head.1)) } else { ((b, s.head.1), (a, s.anchor.1)) };
        (i..=j)
            .filter(|k| !shown[*k].service)
            .map(|k| {
                let m = shown[k];
                let len = m.text.len();
                (m, (if k == i { from.min(len) } else { 0 }, if k == j { to.min(len) } else { len }))
            })
            .collect()
    }

    /// The selected bytes of each message, by id.
    pub fn sel_spans(&self) -> HashMap<i32, (usize, usize)> {
        self.sel_list().into_iter().map(|(m, s)| (m.id, s)).collect()
    }

    /// Whether message `id` is part of the selection.
    pub fn sel_touches(&self, id: i32) -> bool {
        self.sel_list().iter().any(|(m, _)| m.id == id)
    }

    /// What the selection holds, message by message: its text (inside one
    /// message, as it is; across several, each under a line of its sender and
    /// time), and the attachments of the messages taken whole.
    fn sel_blocks(&self) -> Vec<(Option<String>, Vec<Piece>)> {
        let list = self.sel_list();
        let several = list.len() > 1;
        let mut blocks = Vec::new();
        for (m, (from, to)) in list {
            let mut pieces = Vec::new();
            let text = if from < to {
                m.text[from..to].to_string()
            } else if m.text.is_empty() && !m.file {
                m.media.as_ref().map(|l| format!("[{l}]")).unwrap_or_default()
            } else {
                String::new()
            };
            if !text.is_empty() {
                pieces.push(Piece::Text(text));
            }
            if m.file && from == 0 && to == m.text.len() {
                pieces.push(Piece::File { chat: m.chat, id: m.id, name: m.file_name.clone().unwrap_or_default() });
            }
            if !pieces.is_empty() {
                let who = if m.out { "Tu" } else { m.sender.as_str() };
                blocks.push((several.then(|| format!("{who}, {}", crate::chatui::hm(m.date))), pieces));
            }
        }
        blocks
    }

    /// The blocks as text, an attachment as what `file` says of it.
    fn assemble(blocks: &[(Option<String>, Vec<Piece>)], file: impl Fn(&ChatId, i32, &str) -> String) -> String {
        let block = |(head, pieces): &(Option<String>, Vec<Piece>)| {
            let lines: Vec<String> = pieces.iter().map(|p| match p { Piece::Text(t) => t.clone(), Piece::File { chat, id, name } => file(chat, *id, name) }).collect();
            match head {
                Some(h) => format!("{h}\n{}", lines.join("\n")),
                None => lines.join("\n"),
            }
        };
        blocks.iter().map(block).collect::<Vec<_>>().join("\n\n")
    }

    /// The selected text, attachments by their names.
    pub fn sel_text(&self) -> Option<String> {
        let text = Chats::assemble(&self.sel_blocks(), |_, _, name| name.to_string());
        Some(text).filter(|t| !t.is_empty())
    }

    /// Copies the selection: text at once; with attachments in it, their
    /// absolute paths, each downloaded first (one after the other), then the
    /// whole goes to the clipboard. None: nothing selected.
    pub fn copy_selection(&mut self) -> Option<Reaction> {
        let blocks = self.sel_blocks();
        if blocks.is_empty() {
            return None;
        }
        let files: Vec<(ChatId, i32, String)> = blocks.iter().flat_map(|b| b.1.iter()).filter_map(|p| match p { Piece::File { chat, id, name } => Some((*chat, *id, name.clone())), _ => None }).collect();
        if files.is_empty() {
            return Some(Reaction { copy: Some(Chats::assemble(&blocks, |_, _, n| n.to_string())), ..Reaction::default() });
        }
        let first = (files[0].0, files[0].1);
        self.note = Some(format!("scarico {} file…", files.len()));
        self.copying = Some(CopyJob { blocks, files, got: Vec::new() });
        Some(Reaction::cmd(Cmd::Download { chat: first.0, id: first.1 }))
    }

    /// The download of the copy's current attachment ended: the next is asked
    /// for, or, with all done, the copy is made (a failed one stands as a
    /// note line). None when no copy waits for it.
    pub fn copy_progress(&mut self, chat: Option<(ChatId, i32)>, result: Result<PathBuf, String>) -> Option<Reaction> {
        let job = self.copying.as_mut()?;
        let at = job.got.len();
        if chat.is_some_and(|c| c != (job.files[at].0, job.files[at].1)) {
            return None;
        }
        job.got.push(result);
        if job.got.len() < job.files.len() {
            let (chat, id, _) = &job.files[job.got.len()];
            self.note = Some(format!("scarico {} file…", job.files.len() - job.got.len()));
            return Some(Reaction::cmd(Cmd::Download { chat: *chat, id: *id }));
        }
        let job = self.copying.take()?;
        self.note = None;
        let path_of = |chat: &ChatId, id: i32| job.files.iter().position(|f| f.0 == *chat && f.1 == id).and_then(|k| job.got[k].as_ref().ok());
        let text = Chats::assemble(&job.blocks, |chat, id, name| match path_of(chat, id) {
            Some(p) => p.to_string_lossy().into_owned(),
            None => format!("[non scaricato: {name}]"),
        });
        // Only attachments: a file manager can paste them too.
        let only_files = job.blocks.iter().all(|b| b.1.iter().all(|p| matches!(p, Piece::File { .. })));
        let paths: Vec<PathBuf> = job.got.iter().filter_map(|r| r.as_ref().ok().cloned()).collect();
        let uris = (only_files && !paths.is_empty()).then(|| files::uri::uri_list(&paths));
        Some(Reaction { copy: Some(text), uris, ..Reaction::default() })
    }

    /// Esc: the copy waiting for downloads is dropped (what still arrives is ignored).
    pub fn cancel_copy(&mut self) -> bool {
        let Some(job) = self.copying.take() else { return false };
        if let Some((chat, id, _)) = job.files.get(job.got.len()) {
            self.dropped.insert((*chat, *id));
        }
        self.note = Some("copia annullata".into());
        true
    }

    /// The word of message `id`'s text around byte `at`, as a range.
    pub fn word_at(&self, id: i32, at: usize) -> (usize, usize) {
        let Some(m) = self.message(id) else { return (0, 0) };
        let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
        let at = at.min(m.text.len());
        let (before, after) = m.text.split_at(at);
        let Some(here) = after.chars().next().or_else(|| before.chars().next_back()) else { return (0, 0) };
        let k = class(here);
        let start = before.char_indices().rev().take_while(|(_, c)| class(*c) == k).last().map_or(at, |(i, _)| i);
        let end = after.char_indices().find(|(_, c)| class(*c) != k).map_or(m.text.len(), |(i, _)| at + i);
        (start, end)
    }

    /// The messages the view shows: the search's results (oldest first) or
    /// the open chat's history.
    pub fn shown(&self) -> Vec<&Msg> {
        if let Some((_, found)) = &self.found {
            return found.iter().rev().collect();
        }
        self.open.and_then(|c| self.history.get(&c)).map_or_else(Vec::new, |h| h.messages.iter().collect())
    }

    pub fn message(&self, id: i32) -> Option<&Msg> {
        let chat = self.open?;
        self.history.get(&chat)?.messages.iter().find(|m| m.id == id).or_else(|| self.found.as_ref()?.1.iter().find(|m| m.id == id && m.chat == chat))
    }

    /// Opens a chat: its history (once), and marks it read while the
    /// window has the keyboard.
    pub fn open_chat(&mut self, id: ChatId) -> Vec<Cmd> {
        let mut cmds = Vec::new();
        self.stars_open = false;
        if self.open != Some(id) {
            self.leave_unread();
            self.open = Some(id);
            (self.stickers, self.sel) = (None, None);
            (self.selected, self.scroll, self.reply, self.editing, self.found, self.confirm) = (None, 0, None, None, None, None);
            self.msgs.set(0.0);
            self.jump_unread = false;
            let (unread, read_inbox, secret) = self.chat(id).map_or((0, 0, false), |c| (c.unread, c.read_inbox, c.secret));
            match self.history.entry(id) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(History { loading: true, unread_after: (unread > 0).then_some((read_inbox, unread)), ..History::default() });
                    cmds.push(if unread >= FAR_UNREAD && read_inbox > 0 && !secret { Cmd::OpenAt { chat: id, after: read_inbox } } else { Cmd::Open(id) });
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    // Back in a chat the window has: the divider goes where the unread begin.
                    let h = e.get_mut();
                    h.unread_from = (unread > 0 && !h.gap_below).then(|| first_unread(&h.messages, read_inbox, unread)).flatten();
                    h.unread_n = unread;
                    self.jump_unread = h.unread_from.is_some();
                }
            }
        }
        cmds
    }

    /// The previous (`delta` < 0) or next chat in the list shown; with none
    /// open, the highlighted one.
    pub fn step_chat(&mut self, delta: isize) -> Vec<Cmd> {
        let shown = self.visible();
        if shown.is_empty() {
            return Vec::new();
        }
        let at = self.open.and_then(|o| shown.iter().position(|i| self.list[*i].id == o));
        let to = match at {
            Some(i) => (i as isize + delta).clamp(0, shown.len() as isize - 1) as usize,
            None => self.picked.min(shown.len() - 1),
        };
        let id = self.list[shown[to]].id;
        self.open_chat(id)
    }

    /// Whether either view is still gliding.
    pub fn scrolling(&self) -> bool {
        self.msgs.moving() || self.listed.moving()
    }

    /// Where the messages are scrolled, in pixels up from the bottom: the
    /// scroller's, unless `scroll` was set to something else since.
    pub fn msgs_px(&self) -> f32 {
        let (p, r) = (self.msgs.pos(), self.row_px.max(1) as f32);
        if (p / r) as usize == self.scroll { p } else { self.scroll as f32 * r }
    }

    /// Where the list is scrolled, in pixels from the top.
    pub fn list_px(&self) -> f32 {
        let (p, e) = (self.listed.pos(), self.entry_px.max(1) as f32);
        if (p / e) as usize == self.list_top { p } else { self.list_top as f32 * e }
    }

    /// Takes what was assigned to `scroll` and `list_top` into the scrollers.
    pub fn settle_scroll(&mut self) {
        let (r, e) = (self.row_px.max(1) as f32, self.entry_px.max(1) as f32);
        if (self.msgs.pos() / r) as usize != self.scroll {
            self.msgs.set(self.scroll as f32 * r);
        }
        if (self.listed.pos() / e) as usize != self.list_top {
            self.listed.set(self.list_top as f32 * e);
        }
    }

    /// `scroll` and `list_top` as the scrollers have them.
    pub fn mirror_scroll(&mut self) {
        self.scroll = (self.msgs.pos() / self.row_px.max(1) as f32) as usize;
        self.list_top = (self.listed.pos() / self.entry_px.max(1) as f32) as usize;
    }

    /// Moves both glides on by `dt`; true while either still moves.
    pub fn advance(&mut self, dt: Duration) -> bool {
        self.settle_scroll();
        let (a, b) = (self.msgs.step(dt), self.listed.step(dt));
        self.mirror_scroll();
        a || b
    }

    /// Lays out `n` rows of messages in a view `view_h` pixels high (and the
    /// list's `entries` in `list_h`): the ranges, and the view kept still
    /// when messages arrive below it while it is scrolled up.
    pub fn fit_scroll(&mut self, n: usize, view_h: i32, entries: usize, list_h: i32) {
        self.settle_scroll();
        let newest = self.shown().last().map(|m| m.id);
        let same_chat = self.anchor.0 == self.open;
        self.view_h = view_h;
        self.msgs.set_max((n as i32 * self.row_px - view_h).max(0) as f32);
        // A page loaded after the window's own end must not carry the view along.
        let gap = self.open.and_then(|o| self.history.get(&o)).is_some_and(|h| h.gap_below);
        if same_chat && newest != self.anchor.1 && n > self.anchor.2 && self.anchor.2 > 0 && (!self.msgs.at_origin() || self.anchor.3) {
            self.msgs.shift(((n - self.anchor.2) as i32 * self.row_px) as f32);
        }
        self.anchor = (self.open, newest, n, gap);
        self.listed.set_max((entries as i32 * self.entry_px - list_h).max(0) as f32);
        self.mirror_scroll();
    }

    /// Brings the open (or highlighted) chat into the list's view, `view_h`
    /// pixels high, gliding.
    pub fn keep_listed(&mut self, view_h: i32) {
        let at = match self.open {
            Some(o) if self.focus != Focus::Filter => self.visible().iter().position(|i| self.list[*i].id == o),
            _ => Some(self.picked),
        };
        let Some(at) = at else { return };
        let e = self.entry_px as f32;
        let (top, bottom, at_px) = (at as f32 * e, (at + 1) as f32 * e, self.listed.target());
        if top < at_px {
            self.listed.go_to(top);
        } else if view_h > 0 && bottom > at_px + view_h as f32 {
            self.listed.go_to(bottom - view_h as f32);
        }
    }

    /// A message arrived or changed: the history, the list's preview and
    /// order, the unread count.
    fn message_in(&mut self, m: Msg, cmds: &mut Vec<Cmd>) {
        let chat = m.chat;
        let open = self.open == Some(chat);
        // A message from someone who was typing ends it.
        if let Some(list) = self.typing.get_mut(&chat) {
            list.retain(|t| t.who != m.sender_id || m.out);
        }
        // Reading up the history, the messages after a gap are not added to it.
        let reading_up = open && self.history.get(&chat).is_some_and(|h| h.gap_below);
        if let Some(h) = self.history.get_mut(&chat) {
            match h.messages.iter().position(|x| x.id == m.id) {
                Some(i) => h.messages[i] = m.clone(),
                None => {
                    let at = h.messages.partition_point(|x| x.id < m.id);
                    if at < h.messages.len() || !h.gap_below {
                        h.messages.insert(at, m.clone());
                    }
                }
            }
        }
        // Someone sees it at once when the chat is open, has the keyboard and is at its end.
        let seen = open && self.active && !reading_up && self.msgs.at_origin();
        let Some(i) = self.list.iter().position(|c| c.id == chat) else {
            cmds.push(Cmd::Chats);
            return;
        };
        let newer = self.list[i].last.as_ref().is_none_or(|l| m.id >= l.id);
        if newer {
            let is_new = self.list[i].last.as_ref().is_none_or(|l| m.id > l.id);
            self.list[i].last = Some(m.clone());
            if is_new {
                let c = &self.list[i];
                if !m.out && !c.muted && !(open && self.active) {
                    let body = if c.kind == Kind::User || m.sender.is_empty() { m.preview() } else { format!("{}: {}", m.sender, m.preview()) };
                    self.notices.push(Notice { chat, title: c.name.clone(), body });
                }
                if !m.out && !seen {
                    self.list[i].unread += 1;
                }
                // Up to the first chat that is not pinned (or the top, if pinned).
                let c = self.list.remove(i);
                let to = if c.pinned { 0 } else { self.list.iter().position(|x| !x.pinned).unwrap_or(self.list.len()) };
                self.list.insert(to, c);
            }
        }
    }

    /// Applies an event of the logged-in view; returns what it asks the
    /// back end for.
    pub fn apply(&mut self, e: Event) -> Vec<Cmd> {
        let mut cmds = Vec::new();
        match e {
            Event::Chats(list) => self.list = list,
            Event::ReactionList(list) => self.reaction_list = list,
            Event::Stars { balance, history } => self.stars = Some((balance, history)),
            Event::Pinned { chat, msg } => {
                self.pinned.insert(chat, msg);
            }
            Event::Reactions { chat, id, reactions } => self.set_reactions(chat, id, reactions),
            Event::Folders(folders) => {
                let archive = self.folder == Some(self.folders.len());
                let shown = self.folder.and_then(|k| self.folders.get(k)).map(|f| f.id);
                self.folders = folders;
                self.folder = if archive { Some(self.folders.len()) } else { shown.and_then(|id| self.folders.iter().position(|f| f.id == id)) };
                if let Some(k) = self.tab.take() {
                    self.set_folder(k);
                }
            }
            Event::History { chat, messages, older } => {
                let h = self.history.entry(chat).or_default();
                h.loading = false;
                if older {
                    h.complete = messages.is_empty();
                    let first = h.messages.first().map_or(i32::MAX, |m| m.id);
                    let mut page: Vec<Msg> = messages.into_iter().filter(|m| m.id < first).collect();
                    page.append(&mut h.messages);
                    h.messages = page;
                } else {
                    h.complete = messages.len() < 50;
                    h.messages = messages;
                    (h.gap_below, h.newer_loading) = (false, false);
                    self.find_unread(chat);
                }
            }
            Event::Around { chat, messages, at_end } => {
                let h = self.history.entry(chat).or_default();
                h.loading = false;
                h.complete = false;
                h.messages = messages;
                (h.gap_below, h.newer_loading) = (!at_end, false);
                if !self.find_unread(chat) && !at_end {
                    // The first unread is not in what came: the latest is what to show.
                    let h = self.history.entry(chat).or_default();
                    (h.loading, h.gap_below) = (true, false);
                    cmds.push(Cmd::Open(chat));
                }
            }
            Event::Newer { chat, messages, at_end } => {
                let h = self.history.entry(chat).or_default();
                let last = h.messages.last().map_or(0, |m| m.id);
                h.messages.extend(messages.into_iter().filter(|m| m.id > last));
                (h.gap_below, h.newer_loading) = (!at_end, false);
            }
            Event::Message(m) => self.message_in(m, &mut cmds),
            Event::Deleted { chat, ids } => {
                for (id, h) in self.history.iter_mut() {
                    if chat.is_none_or(|c| c == *id) {
                        h.messages.retain(|m| !ids.contains(&m.id));
                    }
                }
                if self.selected.is_some_and(|s| ids.contains(&s)) {
                    self.selected = None;
                    self.focus = Focus::Composer;
                }
            }
            Event::Unread { chat, count } => {
                if let Some(c) = self.chat_mut(chat) {
                    c.unread = count;
                }
            }
            Event::StickerSets(sets) => {
                self.sticker_sets = Some(sets);
                cmds.extend(self.want_stickers());
            }
            Event::Stickers { pack, stickers } => {
                self.sticker_items.insert(pack, stickers);
                cmds.extend(self.want_stickers());
            }
            Event::StickerWebp { id, data } => {
                if let Some(img) = crate::webp::decode(&data, 128) {
                    self.sticker_pics.insert(id, img);
                }
            }
            Event::Webp { chat, id, data } => {
                if let Some(img) = crate::webp::decode(&data, 192) {
                    self.pictures.insert((chat, id), img);
                }
            }
            Event::Picture { chat, id, picture } => {
                self.pictures.insert((chat, id), Image::new(picture.width, picture.height, picture.rgba));
            }
            Event::Note(text) => self.note = (!text.is_empty()).then_some(text),
            Event::Typing { chat, who, doing } => {
                let list = self.typing.entry(chat).or_default();
                list.retain(|t| t.who != who);
                if doing != Doing::Stopped {
                    list.push(Typist { who, doing, until: Instant::now() + TYPING_FOR });
                }
                if list.is_empty() {
                    self.typing.remove(&chat);
                }
            }
            Event::Status { chat, status } => {
                if let Some(c) = self.chat_mut(chat) {
                    c.status = status;
                }
            }
            Event::ReadOutbox { chat, max_id } => {
                if let Some(c) = self.chat_mut(chat) {
                    c.read_outbox = c.read_outbox.max(max_id);
                }
            }
            Event::Avatar { chat, picture } => {
                self.avatars.insert(chat, Image::new(picture.width, picture.height, picture.rgba));
            }
            Event::Found { chat, query, messages } if self.open == Some(chat) => {
                self.note = Some(format!("{} risultati per «{query}»; Esc torna alla chat", messages.len()));
                self.found = Some((query, messages));
                self.selected = None;
                self.scroll = 0;
            }
            _ => {}
        }
        cmds
    }

    /// Plays or pauses the audio of message `id`; another one starts over.
    pub fn toggle_audio(&mut self, id: i32) -> Reaction {
        let Some(m) = self.message(id).cloned() else { return Reaction::default() };
        let Some(a) = &m.audio else { return Reaction::default() };
        if let Some(p) = self.playback.as_mut().filter(|p| p.chat == m.chat && p.id == id) {
            let play = match p.state {
                PlayState::Playing => PlayCmd::Pause,
                PlayState::Paused => PlayCmd::Resume,
                PlayState::Loading => return Reaction::default(),
            };
            p.state = if play == PlayCmd::Pause { PlayState::Paused } else { PlayState::Playing };
            return Reaction { play: Some(play), ..Reaction::default() };
        }
        self.playback = Some(Playback { chat: m.chat, id, state: PlayState::Loading, pos: 0.0, total: a.seconds as f64, path: None });
        Reaction { cmds: vec![Cmd::Download { chat: m.chat, id }], play: Some(PlayCmd::Stop), ..Reaction::default() }
    }

    /// A click on the waveform of message `id`, `frac` of the way along.
    pub fn seek_audio(&mut self, id: i32, frac: f64) -> Reaction {
        match self.playback.as_mut().filter(|p| p.id == id && p.state != PlayState::Loading) {
            Some(p) => {
                p.pos = frac.clamp(0.0, 1.0) * p.total;
                Reaction { play: Some(PlayCmd::Seek(p.pos)), ..Reaction::default() }
            }
            None => self.toggle_audio(id),
        }
    }

    /// The file of an audio message arrived: true if it is to be played.
    pub fn take_loading(&mut self, chat: ChatId, id: i32, path: &std::path::Path) -> bool {
        match self.playback.as_mut().filter(|p| p.chat == chat && p.id == id && p.state == PlayState::Loading) {
            Some(p) => {
                p.path = Some(path.to_path_buf());
                true
            }
            None => false,
        }
    }

    /// What the player reports.
    pub fn player_event(&mut self, e: PlayEvent) -> Reaction {
        match e {
            PlayEvent::Started { total } => {
                if let Some(p) = &mut self.playback {
                    p.state = PlayState::Playing;
                    p.pos = 0.0;
                    if total > 0.0 {
                        p.total = total;
                    }
                }
            }
            PlayEvent::Position(t) => {
                if let Some(p) = &mut self.playback {
                    p.pos = t;
                }
            }
            PlayEvent::Paused(paused) => {
                if let Some(p) = &mut self.playback {
                    p.state = if paused { PlayState::Paused } else { PlayState::Playing };
                }
            }
            PlayEvent::Ended => {
                if let Some(p) = self.playback.take() {
                    // A voice message is followed by the next one, as in the other clients.
                    let next = self.history.get(&p.chat).and_then(|h| {
                        let at = h.messages.iter().position(|m| m.id == p.id)?;
                        h.messages.get(at + 1).filter(|m| !m.out && m.audio.as_ref().is_some_and(|a| a.voice)).map(|m| m.id)
                    });
                    if let Some(id) = next.filter(|_| p.total > 0.0) {
                        return self.toggle_audio(id);
                    }
                }
            }
            PlayEvent::Failed(why) => {
                let path = self.playback.take().and_then(|p| p.path);
                match path.filter(|_| why.starts_with("formato")) {
                    // Not one of ours: the file's own application.
                    Some(path) => return Reaction { open: Some(path.to_string_lossy().into_owned()), ..Reaction::default() },
                    None => self.note = Some(why),
                }
            }
        }
        Reaction::default()
    }

    /// Sends files to the open chat: the composer's text is their caption,
    /// the reply pending is theirs.
    pub fn send_files(&mut self, files: Vec<PathBuf>) -> Vec<Cmd> {
        let Some(chat) = self.open.filter(|_| self.editing.is_none() && self.recording.is_none()) else { return Vec::new() };
        let files: Vec<PathBuf> = files.into_iter().filter(|p| p.is_file()).collect();
        if files.is_empty() {
            self.note = Some("niente da inviare: servono dei file".into());
            return Vec::new();
        }
        let caption = self.composer.text().trim_end().to_string();
        self.composer = Editor::new();
        let mut cmds = self.go_to_bottom();
        cmds.push(Cmd::SendFiles { chat, files, caption, reply_to: self.reply.take() });
        cmds
    }

    /// The button beside the composer: sends the text, else records.
    pub fn action_button(&mut self) -> Reaction {
        if self.recording.is_some() {
            return Reaction { record: Some(RecCmd::Finish), ..Reaction::default() };
        }
        if !self.composer.text().trim().is_empty() {
            return Reaction { cmds: self.submit(), ..Reaction::default() };
        }
        let Some(chat) = self.open.filter(|_| self.editing.is_none()) else { return Reaction::default() };
        self.recording = Some(Recording { chat, reply_to: self.reply.take(), secs: 0.0, levels: Vec::new() });
        Reaction { record: Some(RecCmd::Start), play: Some(PlayCmd::Stop), ..Reaction::default() }
    }

    pub fn record_cancel(&mut self) -> Reaction {
        self.recording = None;
        Reaction { record: Some(RecCmd::Cancel), ..Reaction::default() }
    }

    /// What the recorder reports; a finished recording goes out.
    pub fn record_event(&mut self, e: RecordEvent) -> Vec<Cmd> {
        match e {
            RecordEvent::Level { secs, level } => {
                if let Some(r) = &mut self.recording {
                    r.secs = secs;
                    r.levels.push(level);
                    let extra = r.levels.len().saturating_sub(100);
                    r.levels.drain(..extra);
                }
            }
            RecordEvent::Done { path, seconds, waveform } => match self.recording.take() {
                Some(r) => return vec![Cmd::SendVoice { chat: r.chat, path, seconds, waveform, reply_to: r.reply_to }],
                None => {
                    let _ = std::fs::remove_file(path);
                }
            },
            RecordEvent::Cancelled => self.recording = None,
            RecordEvent::Failed(why) => {
                self.recording = None;
                self.note = Some(why);
            }
        }
        Vec::new()
    }

    /// Moves the message selection by `delta` (up is negative); at the top,
    /// asks for the page before.
    fn select(&mut self, delta: isize) -> Vec<Cmd> {
        let ids: Vec<i32> = self.shown().iter().filter(|m| !m.service).map(|m| m.id).collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let at = self.selected.and_then(|s| ids.iter().position(|i| *i == s)).unwrap_or(ids.len());
        let to = at as isize + delta;
        if to >= ids.len() as isize {
            self.selected = None;
            self.focus = Focus::Composer;
            return Vec::new();
        }
        self.selected = Some(ids[to.max(0) as usize]);
        self.confirm = None;
        if to <= 0 { self.older() } else { Vec::new() }
    }

    /// Asks for the pictures of these messages of the open chat, once.
    pub fn want_pictures(&mut self, ids: impl IntoIterator<Item = i32>) -> Vec<Cmd> {
        let Some(chat) = self.open else { return Vec::new() };
        let mut cmds = Vec::new();
        for id in ids {
            if self.message(id).is_some_and(|m| m.picture.is_some()) && self.wanted.insert((chat, id)) {
                cmds.push(Cmd::Picture { chat, id });
            }
        }
        cmds
    }

    /// Forgets those who stopped typing; true if anything changed.
    pub fn expire_typing(&mut self, now: Instant) -> bool {
        let before: usize = self.typing.values().map(Vec::len).sum();
        for list in self.typing.values_mut() {
            list.retain(|t| t.until > now);
        }
        self.typing.retain(|_, l| !l.is_empty());
        before != self.typing.values().map(Vec::len).sum::<usize>()
    }

    /// A person's name, as their messages in a chat show it.
    pub fn person(&self, chat: ChatId, id: ChatId) -> Option<&str> {
        self.history.get(&chat)?.messages.iter().find(|m| m.sender_id == Some(id) && !m.sender.is_empty()).map(|m| m.sender.as_str())
    }

    /// What is going on in `chat`: "Marco sta scrivendo…".
    pub fn typing_line(&self, chat: ChatId) -> Option<String> {
        let list = self.typing.get(&chat)?;
        let first = list.first()?;
        let what = |d: Doing| match d {
            Doing::Recording => "registrando un vocale",
            Doing::Sending => "inviando un file",
            _ => "scrivendo",
        };
        let private = self.chat(chat).is_some_and(|c| c.kind == Kind::User);
        let names: Vec<&str> = list.iter().filter_map(|t| t.who.and_then(|w| self.person(chat, w))).map(|n| n.split(' ').next().unwrap_or(n)).collect();
        Some(match (private, list.len(), names.as_slice()) {
            (true, _, _) => format!("sta {}…", what(first.doing)),
            (false, 1, [n]) => format!("{n} sta {}…", what(first.doing)),
            (false, 1, _) => format!("qualcuno sta {}…", what(first.doing)),
            (false, 2, [a, b]) => format!("{a} e {b} stanno scrivendo…"),
            (false, n, _) => format!("{n} persone stanno scrivendo…"),
        })
    }

    /// While text is typed in the open chat: the command announcing it,
    /// at most every few seconds.
    pub fn typing_ping(&mut self) -> Option<Cmd> {
        let chat = self.open?;
        if self.composer.text().trim().is_empty() || self.editing.is_some() || self.last_ping.is_some_and(|t| t.elapsed() < TYPING_EVERY) {
            return None;
        }
        self.last_ping = Some(Instant::now());
        Some(Cmd::Typing(chat))
    }

    /// What the open chat and the account need that is not their messages,
    /// each asked for once: the chat's pinned message, the reactions to offer.
    pub fn want_extras(&mut self) -> Vec<Cmd> {
        let mut cmds = Vec::new();
        if let Some(o) = self.open {
            if let std::collections::hash_map::Entry::Vacant(e) = self.pinned.entry(o) {
                e.insert(None);
                cmds.push(Cmd::Pinned(o));
            }
        }
        if !self.list.is_empty() && !std::mem::replace(&mut self.reactions_asked, true) {
            cmds.push(Cmd::ReactionList);
        }
        if !self.list.is_empty() && !std::mem::replace(&mut self.stars_asked, true) {
            cmds.push(Cmd::Stars);
        }
        cmds
    }

    /// Asks for the profile pictures of these chats, once each.
    pub fn want_avatars(&mut self, ids: impl IntoIterator<Item = ChatId>) -> Vec<Cmd> {
        ids.into_iter().filter(|id| self.avatars_wanted.insert(*id)).map(Cmd::Avatar).collect()
    }

    /// What can be done to a message, in the menu's order.
    pub fn acts(m: &Msg) -> Vec<Act> {
        let mut acts = Vec::new();
        if !m.links.is_empty() {
            acts.push(Act::OpenLink);
        }
        if m.audio.is_some() {
            acts.push(Act::Play);
        }
        if !m.service {
            acts.push(Act::React);
        }
        if m.file {
            acts.extend([Act::Open, Act::Save, Act::Show, Act::CopyPath]);
        }
        acts.extend([Act::Reply, Act::Forward]);
        if m.out && !m.service {
            acts.push(Act::Edit);
        }
        if !m.text.is_empty() {
            acts.push(Act::Copy);
        }
        if m.picture.is_some() && (m.sticker || m.media.as_deref() == Some("foto")) {
            acts.push(Act::CopyImage);
        }
        if !m.service {
            acts.push(Act::Select);
        }
        acts.push(Act::Delete);
        acts
    }

    fn set_reactions(&mut self, chat: ChatId, id: i32, reactions: Vec<::tg::Reaction>) {
        for m in self.history.get_mut(&chat).into_iter().flat_map(|h| h.messages.iter_mut()).filter(|m| m.id == id) {
            m.reactions = reactions.clone();
        }
        if let Some((_, found)) = &mut self.found {
            for m in found.iter_mut().filter(|m| m.chat == chat && m.id == id) {
                m.reactions = reactions.clone();
            }
        }
    }

    /// The emoji the picker offers.
    pub fn picker_items(&self) -> Vec<String> {
        if self.reaction_list.is_empty() {
            return ["👍", "👎", "❤", "🔥", "🥰", "👏", "😁", "🤔"].map(str::to_string).to_vec();
        }
        self.reaction_list.iter().take(PICKER_COLS * 3).cloned().collect()
    }

    /// Reacts to message `id` with `emoji`; the same again takes it back.
    /// The message shows it at once, the back end is told.
    pub fn react(&mut self, id: i32, emoji: &str) -> Reaction {
        self.picker = None;
        let Some(m) = self.message(id).cloned() else { return Reaction::default() };
        let mine = m.reactions.iter().find(|r| r.mine).map(|r| r.emoji.clone());
        let remove = mine.as_deref() == Some(emoji);
        let mut next = m.reactions.clone();
        if let Some(prev) = &mine {
            next.iter_mut().filter(|r| &r.emoji == prev).for_each(|r| (r.count, r.mine) = (r.count - 1, false));
        }
        if !remove {
            match next.iter_mut().find(|r| r.emoji == emoji) {
                Some(r) => (r.count, r.mine) = (r.count + 1, true),
                None => next.push(::tg::Reaction { emoji: emoji.to_string(), count: 1, mine: true }),
            }
        }
        next.retain(|r| r.count > 0);
        self.set_reactions(m.chat, id, next);
        Reaction::cmd(Cmd::React { chat: m.chat, id, emoji: (!remove).then(|| emoji.to_string()) })
    }

    /// Shows or hides the Stars page; showing it asks for the latest.
    pub fn toggle_stars(&mut self) -> Vec<Cmd> {
        self.stars_open = !self.stars_open;
        self.menu = None;
        if self.stars_open { vec![Cmd::Stars] } else { Vec::new() }
    }

    /// Opens or closes the emoji panel.
    pub fn toggle_emojis(&mut self) {
        self.stickers = None;
        self.emojis = match self.emojis {
            Some(_) => None,
            None if self.open.is_some() => Some(EmojiPanel { tab: 0, hover: 0 }),
            None => None,
        };
    }

    /// The packs the sticker panel offers: the recent and favourite
    /// stickers, then the installed sets.
    pub fn packs(&self) -> Vec<(Pack, String)> {
        let mut packs = vec![(Pack::Recent, "Recenti".to_string()), (Pack::Faved, "Preferiti".to_string())];
        packs.extend(self.sticker_sets.iter().flatten().cloned());
        packs
    }

    /// The stickers of the pack the panel shows.
    pub fn sticker_view(&self) -> &[Sticker] {
        let Some(p) = &self.stickers else { return &[] };
        let pack = self.packs().get(p.pack).map(|x| x.0);
        pack.and_then(|k| self.sticker_items.get(&k)).map_or(&[], Vec::as_slice)
    }

    /// Opens or closes the sticker panel; opening asks for what it shows.
    pub fn toggle_stickers(&mut self) -> Vec<Cmd> {
        if self.stickers.take().is_some() || self.open.is_none() {
            return Vec::new();
        }
        self.emojis = None;
        // The file references of what is shown stay fresh: ask again each time.
        self.sticker_asked.clear();
        self.stickers = Some(StickerPanel { pack: 0, hover: 0, scroll: 0, list_top: 0 });
        let mut cmds = Vec::new();
        if !std::mem::replace(&mut self.sticker_sets_asked, true) {
            cmds.push(Cmd::StickerSets);
        }
        cmds.extend(self.want_stickers());
        cmds
    }

    /// Asks for the shown pack, once, and for the pictures on screen, once each.
    pub fn want_stickers(&mut self) -> Vec<Cmd> {
        let Some(p) = &self.stickers else { return Vec::new() };
        let Some(pack) = self.packs().get(p.pack).map(|x| x.0) else { return Vec::new() };
        let mut cmds = Vec::new();
        if self.sticker_asked.insert(pack) {
            cmds.push(Cmd::Stickers(pack));
        }
        let from = p.scroll * STICKER_COLS;
        let ids: Vec<i64> = self.sticker_view().iter().skip(from).take(STICKER_COLS * (STICKER_ROWS + 1)).map(|s| s.id).collect();
        for id in ids {
            if !self.sticker_pics.contains_key(&id) && self.sticker_wanted.insert(id) {
                cmds.push(Cmd::StickerPicture(id));
            }
        }
        cmds
    }

    pub fn pick_pack(&mut self, k: usize) -> Vec<Cmd> {
        let n = self.packs().len();
        if let Some(p) = self.stickers.as_mut().filter(|_| k < n) {
            (p.pack, p.scroll, p.hover) = (k, 0, 0);
        }
        self.want_stickers()
    }

    pub fn scroll_stickers(&mut self, rows: isize) -> Vec<Cmd> {
        let total = self.sticker_view().len().div_ceil(STICKER_COLS);
        if let Some(p) = self.stickers.as_mut() {
            p.scroll = (p.scroll as isize + rows).clamp(0, total.saturating_sub(STICKER_ROWS) as isize) as usize;
        }
        self.want_stickers()
    }

    /// Sends sticker number `k` of the shown pack, answering the pending reply.
    pub fn send_sticker(&mut self, k: usize) -> Vec<Cmd> {
        let (Some(chat), Some(s)) = (self.open, self.sticker_view().get(k).map(|s| s.id)) else { return Vec::new() };
        self.stickers = None;
        let mut cmds = self.go_to_bottom();
        // The recent ones now include it.
        self.sticker_asked.remove(&Pack::Recent);
        cmds.push(Cmd::SendSticker { chat, id: s, reply_to: self.reply.take() });
        cmds
    }

    /// An emoji of the panel goes into the composer, which keeps the focus.
    pub fn emoji_insert(&mut self, c: char) {
        self.focus = Focus::Composer;
        self.selected = None;
        self.composer.insert_text(&c.to_string());
    }

    /// Keys while the picker is open: arrows move, Enter picks.
    fn picker_key(&mut self, sym: u32, enter: bool) -> Option<Reaction> {
        let items = self.picker_items();
        let n = items.len();
        let p = self.picker.as_mut()?;
        match sym {
            key::ESCAPE => self.picker = None,
            key::LEFT => p.hover = (p.hover + n - 1) % n,
            key::RIGHT => p.hover = (p.hover + 1) % n,
            key::UP => p.hover = p.hover.checked_sub(PICKER_COLS).unwrap_or(p.hover),
            key::DOWN => p.hover = (p.hover + PICKER_COLS).min(n - 1),
            _ if enter => {
                let (id, emoji) = (p.msg, items.get(p.hover).cloned());
                return Some(emoji.map_or_else(Reaction::default, |e| self.react(id, &e)));
            }
            _ => self.picker = None,
        }
        Some(Reaction::default())
    }

    /// Selects message `id` of the open chat, to be shown; false if it is not loaded.
    pub fn jump_to(&mut self, id: i32) -> bool {
        if self.message(id).is_none() {
            self.note = Some("il messaggio è più in alto: scorri per caricare la cronologia".into());
            return false;
        }
        (self.selected, self.focus, self.confirm) = (Some(id), Focus::Messages, None);
        true
    }

    /// The act pinning message `m`: or unpinning it, if it is the pinned one.
    fn pin_act(&self, m: &Msg) -> Act {
        if self.pinned.get(&m.chat).and_then(Option::as_ref).is_some_and(|p| p.id == m.id) { Act::UnpinMessage } else { Act::PinMessage }
    }

    /// Opens the menu of message `id` at `at`.
    pub fn open_menu(&mut self, id: i32, at: (i32, i32)) {
        let Some(m) = self.message(id) else { return };
        let mut acts = Chats::acts(m);
        if !m.service {
            let before = acts.iter().position(|a| *a == Act::Reply).unwrap_or(0);
            acts.insert(before, self.pin_act(m));
        }
        (self.selected, self.focus, self.confirm) = (Some(id), Focus::Messages, None);
        self.menu = Some(Menu { msg: id, chat: None, at, acts, hover: None });
    }

    /// What can be done to a chat, in the menu's order.
    pub fn chat_acts(&self, chat: ChatId) -> Vec<Act> {
        let Some(c) = self.chat(chat) else { return Vec::new() };
        // A secret chat lives on this device and with this one person: no pinning, muting or archiving.
        if c.secret {
            return vec![Act::MarkRead, Act::CloseSecret];
        }
        let mut acts = vec![
            if c.unread > 0 { Act::MarkRead } else { Act::MarkUnread },
            if c.pinned { Act::Unpin } else { Act::Pin },
            if c.muted { Act::Unmute } else { Act::Mute },
            if c.archived { Act::Unarchive } else { Act::Archive },
        ];
        if c.kind == Kind::User && !c.bot {
            acts.push(Act::StartSecret);
        }
        acts
    }

    /// Opens the menu of `chat` at `at`.
    pub fn open_chat_menu(&mut self, chat: ChatId, at: (i32, i32)) {
        let acts = self.chat_acts(chat);
        if !acts.is_empty() {
            self.menu = Some(Menu { msg: 0, chat: Some(chat), at, acts, hover: None });
        }
    }

    /// The chat the shortcuts act on: the open one, else the highlighted.
    fn target_chat(&self) -> Option<ChatId> {
        self.open.or_else(|| self.visible().get(self.picked).map(|i| self.list[*i].id))
    }

    /// Does `act` to `chat`: the list shows it at once, the back end is told.
    pub fn chat_act(&mut self, chat: ChatId, act: Act) -> Reaction {
        self.menu = None;
        let Some(i) = self.list.iter().position(|c| c.id == chat) else { return Reaction::default() };
        let c = &mut self.list[i];
        let cmd = match act {
            Act::StartSecret => {
                let name = c.name.clone();
                self.note = Some(format!("chiedo a {name} una chat segreta…"));
                return Reaction::cmd(Cmd::SecretStart { user: chat, name });
            }
            Act::CloseSecret => {
                if self.open == Some(chat) {
                    self.close_chat();
                }
                self.list.retain(|x| x.id != chat);
                return Reaction::cmd(Cmd::SecretClose(chat));
            }
            Act::MarkRead => {
                c.unread = 0;
                Cmd::Read(chat)
            }
            Act::MarkUnread => {
                c.unread = c.unread.max(1);
                Cmd::MarkUnread(chat)
            }
            Act::Pin | Act::Unpin => {
                c.pinned = act == Act::Pin;
                let (on, pinned) = (c.pinned, c.pinned);
                // Pinned ones lead the list, the newest pinned first.
                let moved = self.list.remove(i);
                let to = if pinned { 0 } else { self.list.iter().position(|x| !x.pinned).unwrap_or(self.list.len()) };
                self.list.insert(to, moved);
                Cmd::Pin { chat, on }
            }
            Act::Mute | Act::Unmute => {
                c.muted = act == Act::Mute;
                Cmd::Mute { chat, on: c.muted }
            }
            Act::Archive | Act::Unarchive => {
                c.archived = act == Act::Archive;
                Cmd::Archive { chat, on: c.archived }
            }
            _ => return Reaction::default(),
        };
        Reaction::cmd(cmd)
    }

    /// Does `act` to message `id`.
    pub fn act(&mut self, id: i32, act: Act) -> Reaction {
        let menu_at = self.menu.take().map_or((0, 0), |m| m.at);
        let Some(m) = self.message(id).cloned() else { return Reaction::default() };
        let cmds = match act {
            Act::Play => return self.toggle_audio(id),
            Act::React => {
                self.picker = Some(Picker { msg: id, at: menu_at, hover: 0 });
                return Reaction::default();
            }
            Act::PinMessage | Act::UnpinMessage => return Reaction::cmd(Cmd::PinMessage { chat: m.chat, id, on: act == Act::PinMessage }),
            // A chat's, done through its menu or the shortcuts.
            Act::MarkRead | Act::MarkUnread | Act::Pin | Act::Unpin | Act::Mute | Act::Unmute | Act::Archive | Act::Unarchive | Act::StartSecret | Act::CloseSecret => return Reaction::default(),
            Act::Reply => {
                (self.reply, self.editing, self.selected, self.focus) = (Some(id), None, None, Focus::Composer);
                Vec::new()
            }
            Act::Edit if m.out && !m.service => {
                self.composer = Editor::new();
                self.composer.insert_text(&m.text);
                (self.editing, self.reply, self.selected, self.focus) = (Some(id), None, None, Focus::Composer);
                Vec::new()
            }
            Act::Edit => Vec::new(),
            Act::Forward => {
                self.forward = Some((m.chat, vec![id]));
                (self.selected, self.focus, self.filter, self.picked) = (None, Focus::Filter, Editor::new(), 0);
                self.note = Some("inoltra a: scegli la chat, Invio".into());
                Vec::new()
            }
            Act::Copy => {
                if self.sel_touches(id) {
                    if let Some(r) = self.copy_selection() {
                        return r;
                    }
                }
                return Reaction { copy: Some(m.text.clone()), ..Reaction::default() };
            }
            Act::Select => {
                self.sel = Some(Sel { anchor: (id, 0), head: (id, m.text.len()) });
                return Reaction::default();
            }
            Act::CopyImage if m.sticker => {
                let Some(img) = self.pictures.get(&(m.chat, id)) else { return Reaction::default() };
                let png = files::png::encode(img.width, img.height, &img.rgba, &[]);
                return Reaction { image: Some(("image/png", png)), ..Reaction::default() };
            }
            Act::CopyImage | Act::Show | Act::CopyPath if m.file => {
                self.follow.insert((m.chat, id), match act {
                    Act::Show => Follow::Show,
                    Act::CopyPath => Follow::CopyPath,
                    _ => Follow::CopyImage,
                });
                self.note = Some("scarico il file…".into());
                vec![Cmd::Download { chat: m.chat, id }]
            }
            Act::CopyImage | Act::Show | Act::CopyPath => Vec::new(),
            Act::OpenLink => return Reaction { open: m.links.first().map(|l| l.url.clone()), ..Reaction::default() },
            Act::Open if m.file => {
                self.follow.insert((m.chat, id), Follow::Open);
                self.note = Some("scarico il file…".into());
                vec![Cmd::Download { chat: m.chat, id }]
            }
            Act::Open => Vec::new(),
            Act::Save => {
                let Some(name) = m.file_name.clone().filter(|_| m.file) else { return Reaction::default() };
                return Reaction { save: Some((m.chat, id, name)), ..Reaction::default() };
            }
            Act::Delete => {
                if self.confirm == Some(id) {
                    self.confirm = None;
                    vec![Cmd::Delete { chat: m.chat, ids: vec![id] }]
                } else {
                    self.confirm = Some(id);
                    self.note = Some("Canc di nuovo per eliminare il messaggio".into());
                    Vec::new()
                }
            }
        };
        Reaction { cmds, ..Reaction::default() }
    }

    fn menu_key(&mut self, sym: u32, enter: bool) -> Option<Reaction> {
        let menu = self.menu.as_mut()?;
        let n = menu.acts.len();
        match sym {
            key::ESCAPE => self.menu = None,
            key::UP => menu.hover = Some(menu.hover.map_or(n - 1, |h| (h + n - 1) % n)),
            key::DOWN => menu.hover = Some(menu.hover.map_or(0, |h| (h + 1) % n)),
            _ if enter => {
                let (id, act) = (menu.msg, menu.hover.map(|h| menu.acts[h]));
                return Some(match act {
                    Some(a) => self.menu_act(id, a),
                    None => Reaction::default(),
                });
            }
            _ => {
                self.menu = None;
                return None;
            }
        }
        Some(Reaction::default())
    }

    /// An act chosen in the menu: Delete asks to be chosen twice, with the
    /// menu kept open.
    pub fn menu_act(&mut self, id: i32, act: Act) -> Reaction {
        if let Some(chat) = self.menu.as_ref().and_then(|m| m.chat) {
            return self.chat_act(chat, act);
        }
        let armed = self.confirm == Some(id);
        if act == Act::Delete && !armed {
            self.confirm = Some(id);
            return Reaction::default();
        }
        self.act(id, act)
    }

    /// The page before the oldest loaded, unless all is or one is coming.
    pub fn older(&mut self) -> Vec<Cmd> {
        let Some(chat) = self.open else { return Vec::new() };
        if self.found.is_some() {
            return Vec::new();
        }
        let Some(h) = self.history.get_mut(&chat) else { return Vec::new() };
        if h.complete || h.loading {
            return Vec::new();
        }
        let Some(first) = h.messages.first() else { return Vec::new() };
        h.loading = true;
        vec![Cmd::Older { chat, before: first.id }]
    }

    /// Enter in the composer: sends, or saves the edit.
    fn submit(&mut self) -> Vec<Cmd> {
        let Some(chat) = self.open else { return Vec::new() };
        let text = self.composer.text().trim_end().to_string();
        if text.trim().is_empty() {
            return Vec::new();
        }
        self.composer = Editor::new();
        let mut cmds = self.go_to_bottom();
        cmds.push(match self.editing.take() {
            Some(id) => Cmd::Edit { chat, id, text },
            None => Cmd::Send { chat, text, reply_to: self.reply.take() },
        });
        cmds
    }

    /// A key; `sym` with the modifiers `m`, typing `text`.
    pub fn key(&mut self, sym: u32, base: Option<u32>, text: Option<char>, m: u32) -> Reaction {
        let (ctrl, shift, alt) = (m & mods::CTRL != 0, m & mods::SHIFT != 0, m & mods::ALT != 0);
        let enter = matches!(sym, key::RETURN | key::KP_ENTER);
        self.note = None;
        if let Some(r) = self.picker_key(sym, enter) {
            return r;
        }
        if ctrl && !shift && base == Some(0x63) && self.menu.is_none() && matches!(self.focus, Focus::Composer | Focus::Messages) && self.composer.selection().is_none() {
            if let Some(r) = self.copy_selection() {
                return r;
            }
        }
        if sym == key::ESCAPE && self.menu.is_none() && self.cancel_copy() {
            return Reaction::default();
        }
        if sym == key::ESCAPE && self.menu.is_none() && self.sel.take().is_some() {
            return Reaction::default();
        }
        if self.stars_open && sym == key::ESCAPE {
            self.stars_open = false;
            return Reaction::default();
        }
        if ctrl && base == Some(0x2e) {
            self.stickers = None;
            self.toggle_emojis();
            return Reaction::default();
        }
        if ctrl && base == Some(0x2c) {
            return Reaction { cmds: self.toggle_stickers(), ..Reaction::default() };
        }
        if sym == key::ESCAPE && (self.emojis.is_some() || self.stickers.is_some()) {
            (self.emojis, self.stickers) = (None, None);
            return Reaction::default();
        }
        if let Some(r) = self.menu_key(sym, enter) {
            return r;
        }
        if self.recording.is_some() {
            return match sym {
                _ if enter => Reaction { record: Some(RecCmd::Finish), ..Reaction::default() },
                key::ESCAPE => self.record_cancel(),
                _ => Reaction::default(),
            };
        }
        if ctrl && base == Some(0x72) && self.open.is_some() {
            return self.action_button();
        }
        if ctrl && !shift && matches!(base, Some(0x70 | 0x6d | 0x65 | 0x75)) {
            let Some(chat) = self.target_chat() else { return Reaction::default() };
            let Some(c) = self.chat(chat) else { return Reaction::default() };
            // A secret chat has only this one.
            if c.secret && !matches!(base, Some(0x75)) {
                return Reaction::default();
            }
            let act = match base {
                Some(0x70) if c.pinned => Act::Unpin,
                Some(0x70) => Act::Pin,
                Some(0x6d) if c.muted => Act::Unmute,
                Some(0x6d) => Act::Mute,
                Some(0x65) if c.archived => Act::Unarchive,
                Some(0x65) => Act::Archive,
                _ if c.unread > 0 => Act::MarkRead,
                _ => Act::MarkUnread,
            };
            return self.chat_act(chat, act);
        }
        if ctrl && base == Some(0x66) {
            if shift {
                self.focus = Focus::Search;
                self.find = Editor::new();
            } else {
                self.focus_filter();
            }
            return Reaction::default();
        }
        if ctrl && !shift && base == Some(0x6b) {
            self.focus_filter();
            return Reaction::default();
        }
        if (ctrl && matches!(sym, key::TAB | key::LEFT_TAB)) || (alt && matches!(sym, key::LEFT | key::RIGHT)) {
            self.step_folder(if sym == key::LEFT_TAB || shift || sym == key::LEFT { -1 } else { 1 });
            return Reaction::default();
        }
        if (alt && matches!(sym, key::UP | key::DOWN)) || (ctrl && matches!(sym, key::PAGE_UP | key::PAGE_DOWN)) {
            let delta = if matches!(sym, key::UP | key::PAGE_UP) { -1 } else { 1 };
            return Reaction { cmds: self.step_chat(delta), ..Reaction::default() };
        }
        if self.open.is_none() && self.focus == Focus::Composer {
            return self.list_key(sym, text, ctrl || alt, enter);
        }
        match self.focus {
            Focus::Filter => self.filter_key(sym, text, m, enter),
            Focus::Search => self.search_key(sym, text, m, enter),
            Focus::Messages => self.message_key(sym, base, ctrl),
            Focus::Composer => self.composer_key(sym, text, m, enter, shift),
        }
    }

    fn edit(editor: &mut Editor, sym: u32, text: Option<char>, m: u32) -> Reaction {
        match editor.key(sym, text, m) {
            Effect::Unhandled => Reaction { unhandled: true, ..Reaction::default() },
            Effect::Done => Reaction::default(),
            Effect::Copy(t) => Reaction { copy: Some(t), ..Reaction::default() },
            Effect::Paste => Reaction { paste: true, ..Reaction::default() },
        }
    }

    fn filter_key(&mut self, sym: u32, text: Option<char>, m: u32, enter: bool) -> Reaction {
        let shown = self.visible();
        match sym {
            key::ESCAPE => {
                self.focus = Focus::Composer;
                (self.forward, self.filter, self.picked) = (None, Editor::new(), 0);
                return Reaction::default();
            }
            key::UP | key::DOWN => {
                self.picked = if sym == key::UP { self.picked.saturating_sub(1) } else { (self.picked + 1).min(shown.len().saturating_sub(1)) };
                return Reaction::default();
            }
            _ if enter => {
                let Some(&i) = shown.get(self.picked) else { return Reaction::default() };
                let to = self.list[i].id;
                (self.focus, self.filter) = (Focus::Composer, Editor::new());
                if let Some((from, ids)) = self.forward.take() {
                    self.note = Some(format!("inoltrato a {}", self.list[i].name));
                    let mut cmds = vec![Cmd::Forward { from, ids, to }];
                    cmds.extend(self.open_chat(to));
                    return Reaction { cmds, ..Reaction::default() };
                }
                return Reaction { cmds: self.open_chat(to), ..Reaction::default() };
            }
            _ => {}
        }
        let r = Chats::edit(&mut self.filter, sym, text, m);
        self.picked = 0;
        self.list_top = 0;
        r
    }

    fn search_key(&mut self, sym: u32, text: Option<char>, m: u32, enter: bool) -> Reaction {
        if sym == key::ESCAPE {
            self.focus = Focus::Composer;
            return Reaction::default();
        }
        if enter {
            let query = self.find.text().trim().to_string();
            self.focus = Focus::Composer;
            return match (self.open, query.is_empty()) {
                (Some(chat), false) => {
                    self.note = Some(format!("cerco «{query}»…"));
                    Reaction::cmd(Cmd::Search { chat, query })
                }
                _ => Reaction::default(),
            };
        }
        Chats::edit(&mut self.find, sym, text, m)
    }

    fn message_key(&mut self, sym: u32, base: Option<u32>, ctrl: bool) -> Reaction {
        let Some(id) = self.selected else {
            self.focus = Focus::Composer;
            return Reaction::default();
        };
        let Some(m) = self.message(id) else {
            self.focus = Focus::Composer;
            return Reaction::default();
        };
        let (out, service, links, file, audio) = (m.out, m.service, !m.links.is_empty(), m.file, m.audio.is_some());
        let letter = base.map(|b| if (0x41..=0x5a).contains(&b) { b | 0x20 } else { b });
        let cmds = match (sym, letter) {
            (key::UP, _) => self.select(-1),
            (key::DOWN, _) => self.select(1),
            (key::PAGE_UP, _) => self.select(-10),
            (key::PAGE_DOWN, _) => self.select(10),
            (key::HOME, _) => self.select(-(1 << 20)),
            (key::END | key::ESCAPE, _) => {
                (self.selected, self.focus, self.confirm) = (None, Focus::Composer, None);
                Vec::new()
            }
            (key::DELETE, _) => return self.act(id, Act::Delete),
            (0x20, _) if audio => return self.toggle_audio(id),
            (_, Some(0x63)) => return self.act(id, Act::Copy),
            (_, Some(0x72)) if !ctrl => return self.act(id, Act::Reply),
            (_, Some(0x65)) if !ctrl && out && !service => return self.act(id, Act::Edit),
            (_, Some(0x66)) if !ctrl => return self.act(id, Act::Forward),
            (_, Some(0x6f)) if !ctrl && links => return self.act(id, Act::OpenLink),
            (_, Some(0x6f)) if !ctrl && file => return self.act(id, Act::Open),
            (_, Some(0x73)) if !ctrl && file => return self.act(id, Act::Save),
            _ => return Reaction { unhandled: true, ..Reaction::default() },
        };
        Reaction { cmds, ..Reaction::default() }
    }

    /// With no chat open: arrows move the highlight, Enter opens, a letter
    /// starts the filter, Esc leaves the folder.
    fn list_key(&mut self, sym: u32, text: Option<char>, modified: bool, enter: bool) -> Reaction {
        let n = self.visible().len();
        match sym {
            key::UP => self.picked = self.picked.saturating_sub(1),
            key::DOWN => self.picked = (self.picked + 1).min(n.saturating_sub(1)),
            key::PAGE_UP => self.picked = self.picked.saturating_sub(10),
            key::PAGE_DOWN => self.picked = (self.picked + 10).min(n.saturating_sub(1)),
            key::HOME => self.picked = 0,
            key::END => self.picked = n.saturating_sub(1),
            key::ESCAPE if self.folder.is_some() => self.set_folder(0),
            _ if enter => return Reaction { cmds: self.step_chat(0), ..Reaction::default() },
            _ => match text.filter(|c| !modified && !c.is_control() && !c.is_whitespace()) {
                Some(c) => {
                    (self.focus, self.picked) = (Focus::Filter, 0);
                    self.filter.insert_text(&c.to_string());
                }
                None => return Reaction { unhandled: true, ..Reaction::default() },
            },
        }
        Reaction::default()
    }

    fn composer_key(&mut self, sym: u32, text: Option<char>, m: u32, enter: bool, shift: bool) -> Reaction {
        let empty = self.composer.text().is_empty();
        match sym {
            _ if enter && !shift => return Reaction { cmds: self.submit(), ..Reaction::default() },
            key::ESCAPE if self.found.is_some() => {
                self.found = None;
                self.scroll = 0;
                return Reaction::default();
            }
            key::ESCAPE if self.reply.is_some() || self.editing.is_some() => {
                if self.editing.take().is_some() {
                    self.composer = Editor::new();
                }
                self.reply = None;
                return Reaction::default();
            }
            key::UP if empty => {
                self.focus = Focus::Messages;
                return Reaction { cmds: self.select(-1), ..Reaction::default() };
            }
            key::PAGE_UP | key::PAGE_DOWN if empty => {
                self.scroll_by(if sym == key::PAGE_UP { 10 } else { -10 });
                return Reaction { cmds: if sym == key::PAGE_UP { self.older() } else { Vec::new() }, ..Reaction::default() };
            }
            key::BACKSPACE if empty && self.reply.is_some() => {
                self.reply = None;
                return Reaction::default();
            }
            key::ESCAPE => {
                self.close_chat();
                return Reaction::default();
            }
            _ => {}
        }
        if enter {
            // Shift+Enter: a new line.
            return Chats::edit(&mut self.composer, key::RETURN, None, 0);
        }
        Chats::edit(&mut self.composer, sym, text, m)
    }

    /// Scrolls the messages `rows` up (negative: down), gliding.
    pub fn scroll_by(&mut self, rows: isize) {
        self.settle_scroll();
        self.msgs.notch(rows as f32, self.row_px as f32);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn msg(chat: ChatId, id: i32, out: bool, text: &str) -> Msg {
        Msg { chat, id, out, sender: if out { "Tu".into() } else { "Anna".into() }, sender_id: None, date: 1_764_590_400 + id as i64 * 60, edited: false, text: text.into(), spans: Vec::new(), links: Vec::new(), media: None, file: false, file_name: None, picture: None, sticker: false, video: None, reply_to: None, forwarded: None, audio: None, reactions: Vec::new(), service: false }
    }

    pub fn chat(id: i64, name: &str, unread: i32) -> Chat {
        let id = ChatId::user(id).unwrap();
        Chat { id, name: name.into(), kind: ::tg::Kind::User, unread, pinned: false, muted: false, archived: false, contact: true, bot: false, status: ::tg::Status::Unknown, read_outbox: 0, read_inbox: 0, secret: false, last: Some(msg(id, 1, false, "ciao")) }
    }

    fn type_text(c: &mut Chats, s: &str) {
        for ch in s.chars() {
            c.key(ch as u32, Some(ch as u32), Some(ch), 0);
        }
    }

    fn voice(chat: ChatId, id: i32, out: bool) -> Msg {
        let mut m = msg(chat, id, out, "");
        m.audio = Some(::tg::Audio { voice: true, seconds: 5, title: String::new(), waveform: vec![3; 10] });
        m.file = true;
        m
    }

    #[test]
    fn audio_plays_after_its_download_and_goes_on_to_the_next() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: vec![voice(a, 5, false), voice(a, 6, false), voice(a, 7, true)], older: false });
        let r = c.toggle_audio(5);
        assert!(matches!(&r.cmds[..], [Cmd::Download { id: 5, .. }]));
        assert_eq!(c.playback.as_ref().map(|p| p.state), Some(PlayState::Loading));
        // Asking again while it downloads does nothing; another file's arrival is not ours.
        assert!(c.toggle_audio(5).cmds.is_empty());
        assert!(!c.take_loading(a, 6, std::path::Path::new("/x/6.ogg")));
        assert!(c.take_loading(a, 5, std::path::Path::new("/x/5.ogg")));
        c.player_event(PlayEvent::Started { total: 4.5 });
        assert_eq!(c.playback.as_ref().map(|p| (p.state, p.total)), Some((PlayState::Playing, 4.5)));
        assert_eq!(c.toggle_audio(5).play, Some(PlayCmd::Pause));
        assert_eq!(c.toggle_audio(5).play, Some(PlayCmd::Resume));
        assert_eq!(c.seek_audio(5, 0.5).play, Some(PlayCmd::Seek(2.25)));
        // The end starts the next incoming voice message, not one of ours.
        let r = c.player_event(PlayEvent::Ended);
        assert!(matches!(&r.cmds[..], [Cmd::Download { id: 6, .. }]));
        c.take_loading(a, 6, std::path::Path::new("/x/6.ogg"));
        c.player_event(PlayEvent::Started { total: 5.0 });
        assert!(c.player_event(PlayEvent::Ended).cmds.is_empty());
        assert!(c.playback.is_none());
    }

    #[test]
    fn an_unsupported_file_goes_to_its_application() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: vec![voice(a, 5, false)], older: false });
        c.toggle_audio(5);
        c.take_loading(a, 5, std::path::Path::new("/x/5.flac"));
        let r = c.player_event(PlayEvent::Failed("formato non supportato".into()));
        assert_eq!(r.open.as_deref(), Some("/x/5.flac"));
        assert!(c.playback.is_none());
    }

    #[test]
    fn a_secret_chat_is_asked_for_from_a_private_chat_and_closed_from_its_own_menu() {
        let mut c = Chats::new();
        let mut secret = chat(2, "Bruno 🔒", 0);
        secret.secret = true;
        let mut bot = chat(3, "Bot", 0);
        bot.bot = true;
        let mut group = chat(4, "Famiglia", 0);
        group.kind = ::tg::Kind::Group;
        c.apply(Event::Chats(vec![chat(1, "Anna", 0), secret, bot, group]));
        let (anna, bruno, bot, group) = (c.list[0].id, c.list[1].id, c.list[2].id, c.list[3].id);
        assert!(c.chat_acts(anna).contains(&Act::StartSecret));
        assert!(!c.chat_acts(bot).contains(&Act::StartSecret) && !c.chat_acts(group).contains(&Act::StartSecret));
        // A secret chat keeps what makes sense for it: no pinning, muting or archiving.
        assert_eq!(c.chat_acts(bruno), vec![Act::MarkRead, Act::CloseSecret]);
        let r = c.chat_act(anna, Act::StartSecret);
        assert!(matches!(&r.cmds[..], [Cmd::SecretStart { user, name }] if *user == anna && name == "Anna"));
        c.open_chat(bruno);
        let ctrl = |c: &mut Chats, k: u32| c.key(k, Some(k), None, mods::CTRL);
        assert!(ctrl(&mut c, 0x70).cmds.is_empty() && ctrl(&mut c, 0x65).cmds.is_empty());
        let r = c.chat_act(bruno, Act::CloseSecret);
        assert!(matches!(&r.cmds[..], [Cmd::SecretClose(x)] if *x == bruno));
        assert!(c.chat(bruno).is_none() && c.open.is_none());
    }

    #[test]
    fn the_stars_page_asks_once_for_the_balance_and_again_when_opened() {
        let mut c = Chats::new();
        assert!(c.want_extras().is_empty());
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        assert!(c.want_extras().iter().any(|x| matches!(x, Cmd::Stars)));
        assert!(!c.want_extras().iter().any(|x| matches!(x, Cmd::Stars)));
        c.apply(Event::Stars { balance: 1250, history: vec![::tg::StarTx { date: 1_764_590_400, amount: -50, what: "regalo".into(), refund: false, pending: false }] });
        assert_eq!(c.stars.as_ref().map(|s| (s.0, s.1.len())), Some((1250, 1)));
        assert!(matches!(&c.toggle_stars()[..], [Cmd::Stars]) && c.stars_open);
        // Esc and opening a chat both close it.
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert!(!c.stars_open);
        c.toggle_stars();
        c.open_chat(c.list[0].id);
        assert!(!c.stars_open);
    }

    #[test]
    fn the_emoji_panel_opens_with_a_shortcut_and_inserts_into_the_composer() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        // No chat open: nothing to write to.
        c.key(0x2e, Some(0x2e), None, mods::CTRL);
        assert!(c.emojis.is_none());
        c.open_chat(c.list[0].id);
        c.key(0x2e, Some(0x2e), None, mods::CTRL);
        assert!(c.emojis.is_some());
        type_text(&mut c, "ciao ");
        c.emoji_insert('😀');
        assert_eq!(c.composer.text(), "ciao 😀");
        assert!(c.emojis.is_some());
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert!(c.emojis.is_none() && c.open.is_some());
        c.key(0x2e, Some(0x2e), None, mods::CTRL);
        c.key(0x2e, Some(0x2e), None, mods::CTRL);
        assert!(c.emojis.is_none());
    }

    #[test]
    fn reacting_shows_at_once_and_the_same_emoji_takes_it_back() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut m = msg(a, 5, false, "bella");
        m.reactions = vec![::tg::Reaction { emoji: "👍".into(), count: 2, mine: false }];
        c.apply(Event::History { chat: a, messages: vec![m], older: false });
        let r = c.react(5, "👍");
        assert!(matches!(&r.cmds[..], [Cmd::React { id: 5, emoji: Some(e), .. }] if e == "👍"));
        assert_eq!(c.message(5).unwrap().reactions, vec![::tg::Reaction { emoji: "👍".into(), count: 3, mine: true }]);
        // Another emoji replaces ours; the first loses ours and, at zero, goes.
        c.react(5, "🔥");
        let (up, fire) = (c.message(5).unwrap().reactions[0].clone(), c.message(5).unwrap().reactions[1].clone());
        assert_eq!((up.count, up.mine, fire.emoji.as_str(), fire.mine), (2, false, "🔥", true));
        // The same again takes it back.
        let r = c.react(5, "🔥");
        assert!(matches!(&r.cmds[..], [Cmd::React { emoji: None, .. }]));
        assert_eq!(c.message(5).unwrap().reactions.len(), 1);
        // The server's word replaces ours.
        c.apply(Event::Reactions { chat: a, id: 5, reactions: Vec::new() });
        assert!(c.message(5).unwrap().reactions.is_empty());
    }

    #[test]
    fn the_picker_takes_arrows_and_enter() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: vec![msg(a, 5, false, "ciao")], older: false });
        c.open_menu(5, (10, 10));
        assert!(Chats::acts(c.message(5).unwrap()).contains(&Act::React));
        c.menu_act(5, Act::React);
        assert!(c.picker.is_some() && c.menu.is_none());
        c.key(0xff53, None, None, 0);
        c.key(0xff54, None, None, 0);
        assert_eq!(c.picker.as_ref().unwrap().hover, 7);
        let r = c.key(0xff0d, None, None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::React { emoji: Some(_), .. }]));
        assert!(c.picker.is_none());
        c.menu_act(5, Act::React);
        c.key(0xff1b, None, None, 0);
        assert!(c.picker.is_none());
    }

    #[test]
    fn a_message_is_pinned_and_unpinned_and_the_bar_jumps_to_it() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let cmds = c.want_extras();
        assert!(matches!(&cmds[..], [Cmd::Pinned(_), Cmd::ReactionList, Cmd::Stars]));
        assert!(c.want_extras().is_empty());
        c.apply(Event::History { chat: a, messages: vec![msg(a, 5, false, "avviso"), msg(a, 6, false, "altro")], older: false });
        assert!(Chats::acts(c.message(5).unwrap()).contains(&Act::React));
        c.open_menu(5, (0, 0));
        assert!(c.menu.as_ref().unwrap().acts.contains(&Act::PinMessage));
        assert!(matches!(&c.act(5, Act::PinMessage).cmds[..], [Cmd::PinMessage { id: 5, on: true, .. }]));
        c.apply(Event::Pinned { chat: a, msg: Some(msg(a, 5, false, "avviso")) });
        c.open_menu(5, (0, 0));
        assert!(c.menu.as_ref().unwrap().acts.contains(&Act::UnpinMessage));
        assert!(matches!(&c.act(5, Act::UnpinMessage).cmds[..], [Cmd::PinMessage { on: false, .. }]));
        // The bar selects the message when it is loaded, says so when it is not.
        assert!(c.jump_to(5) && c.selected == Some(5));
        assert!(!c.jump_to(99) && c.note.is_some());
    }

    #[test]
    fn chats_are_pinned_muted_archived_and_marked_from_the_menu_or_the_keys() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 2), chat(2, "Bruno", 0), chat(3, "Carla", 0)]));
        let (a, b) = (c.list[0].id, c.list[1].id);
        assert_eq!(c.chat_acts(a), vec![Act::MarkRead, Act::Pin, Act::Mute, Act::Archive, Act::StartSecret]);
        assert_eq!(c.chat_acts(b)[0], Act::MarkUnread);
        // The right button's menu: its acts go to its chat; a pinned chat leads the list.
        c.open_chat_menu(b, (0, 0));
        let r = c.menu_act(0, Act::Pin);
        assert!(matches!(&r.cmds[..], [Cmd::Pin { on: true, chat }] if *chat == b));
        assert_eq!((c.list[0].id, c.list[0].pinned), (b, true));
        assert!(c.menu.is_none());
        // Shortcuts act on the highlighted chat while none is open, then on the open one.
        let ctrl = |c: &mut Chats, k: u32| c.key(k, Some(k), None, mods::CTRL);
        assert!(matches!(&ctrl(&mut c, 0x6d).cmds[..], [Cmd::Mute { on: true, .. }]));
        assert!(c.list[0].muted && c.chat_acts(b).contains(&Act::Unmute));
        c.open_chat(a);
        assert!(matches!(&ctrl(&mut c, 0x65).cmds[..], [Cmd::Archive { on: true, chat }] if *chat == a));
        assert!(!c.visible().iter().any(|i| c.list[*i].id == a));
        assert!(matches!(&ctrl(&mut c, 0x75).cmds[..], [Cmd::Read(x)] if *x == a));
        assert_eq!(c.chat(a).unwrap().unread, 0);
        assert!(matches!(&ctrl(&mut c, 0x75).cmds[..], [Cmd::MarkUnread(x)] if *x == a));
        // Unpinning sends it back below the pinned ones.
        assert!(matches!(&c.chat_act(b, Act::Unpin).cmds[..], [Cmd::Pin { on: false, .. }]));
        assert!(!c.list[0].pinned);
    }

    #[test]
    fn typing_shows_for_a_while_and_ends_with_a_message() {
        let mut c = Chats::new();
        let mut g = chat(1, "Famiglia", 0);
        g.kind = ::tg::Kind::Group;
        c.apply(Event::Chats(vec![g, chat(2, "Anna", 0)]));
        let (g, a) = (c.list[0].id, c.list[1].id);
        let marco = ChatId::user(11).unwrap();
        let mut said = msg(g, 1, false, "ciao");
        (said.sender, said.sender_id) = ("Marco Bianchi".into(), Some(marco));
        c.apply(Event::History { chat: g, messages: vec![said], older: false });
        c.apply(Event::Typing { chat: g, who: Some(marco), doing: Doing::Typing });
        assert_eq!(c.typing_line(g).as_deref(), Some("Marco sta scrivendo…"));
        c.apply(Event::Typing { chat: g, who: Some(marco), doing: Doing::Recording });
        assert_eq!(c.typing_line(g).as_deref(), Some("Marco sta registrando un vocale…"));
        c.apply(Event::Typing { chat: g, who: ChatId::user(12), doing: Doing::Typing });
        assert_eq!(c.typing_line(g).as_deref(), Some("2 persone stanno scrivendo…"));
        // A private chat has no name to give.
        c.apply(Event::Typing { chat: a, who: Some(a), doing: Doing::Typing });
        assert_eq!(c.typing_line(a).as_deref(), Some("sta scrivendo…"));
        assert!(!c.expire_typing(Instant::now()));
        assert!(c.expire_typing(Instant::now() + Duration::from_secs(7)));
        assert!(c.typing.is_empty());
        // Stopping, and a message, both end it.
        c.apply(Event::Typing { chat: a, who: Some(a), doing: Doing::Typing });
        c.apply(Event::Typing { chat: a, who: Some(a), doing: Doing::Stopped });
        assert!(c.typing_line(a).is_none());
        c.apply(Event::Typing { chat: g, who: Some(marco), doing: Doing::Typing });
        let mut next = msg(g, 2, false, "eccomi");
        next.sender_id = Some(marco);
        c.apply(Event::Message(next));
        assert!(c.typing_line(g).is_none());
    }

    #[test]
    fn our_typing_is_announced_every_few_seconds() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        assert!(c.typing_ping().is_none());
        c.open_chat(a);
        assert!(c.typing_ping().is_none());
        type_text(&mut c, "ci");
        assert!(matches!(c.typing_ping(), Some(Cmd::Typing(x)) if x == a));
        assert!(c.typing_ping().is_none());
    }

    #[test]
    fn status_and_read_marks_follow_events() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.apply(Event::Status { chat: a, status: ::tg::Status::Online });
        c.apply(Event::ReadOutbox { chat: a, max_id: 8 });
        c.apply(Event::ReadOutbox { chat: a, max_id: 5 });
        assert_eq!((c.list[0].status, c.list[0].read_outbox), (::tg::Status::Online, 8));
    }

    #[test]
    fn a_file_is_saved_under_its_name() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut doc = msg(a, 9, false, "");
        (doc.file, doc.file_name) = (true, Some("relazione.pdf".into()));
        c.apply(Event::History { chat: a, messages: vec![doc, msg(a, 10, false, "solo testo")], older: false });
        assert!(Chats::acts(c.message(9).unwrap()).contains(&Act::Save));
        assert!(!Chats::acts(c.message(10).unwrap()).contains(&Act::Save));
        let r = c.act(9, Act::Save);
        assert_eq!(r.save, Some((a, 9, "relazione.pdf".into())));
        assert!(c.act(10, Act::Save).save.is_none());
    }

    #[test]
    fn files_go_to_the_open_chat_with_the_text_as_caption() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        // No chat open: nowhere to send.
        assert!(c.send_files(vec!["/etc/hostname".into()]).is_empty());
        let a = c.list[0].id;
        c.open_chat(a);
        type_text(&mut c, "ecco");
        c.reply = Some(3);
        let cmds = c.send_files(vec!["/etc/hostname".into(), "/nonexistent/x".into()]);
        match &cmds[..] {
            [Cmd::SendFiles { files, caption, reply_to: Some(3), .. }] => assert_eq!((files.len(), caption.as_str()), (1, "ecco")),
            other => panic!("{}", other.len()),
        }
        assert!(c.composer.text().is_empty() && c.reply.is_none());
        // Directories and missing files are not files.
        assert!(c.send_files(vec!["/etc".into()]).is_empty());
        assert!(c.note.is_some());
        c.apply(Event::Note("invio di x…".into()));
        assert_eq!(c.note.as_deref(), Some("invio di x…"));
        c.apply(Event::Note(String::new()));
        assert!(c.note.is_none());
    }

    #[test]
    fn the_button_sends_text_else_records_a_voice_message() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        type_text(&mut c, "ciao");
        assert!(matches!(&c.action_button().cmds[..], [Cmd::Send { text, .. }] if text == "ciao"));
        // Empty: it records, and the keys now end it.
        let r = c.action_button();
        assert_eq!((r.record, c.recording.is_some()), (Some(RecCmd::Start), true));
        assert_eq!(c.key(0x61, Some(0x61), Some('a'), 0).record, None);
        assert!(c.composer.text().is_empty());
        assert_eq!(c.key(key::RETURN, Some(key::RETURN), None, 0).record, Some(RecCmd::Finish));
        let done = RecordEvent::Done { path: "/x/v.ogg".into(), seconds: 3, waveform: vec![1, 2] };
        assert!(matches!(&c.record_event(done)[..], [Cmd::SendVoice { seconds: 3, .. }]));
        assert!(c.recording.is_none());
        // Esc drops it.
        c.action_button();
        assert_eq!(c.key(key::ESCAPE, Some(key::ESCAPE), None, 0).record, Some(RecCmd::Cancel));
        assert!(c.recording.is_none());
    }

    #[test]
    fn opening_loads_once_and_reads_nothing_yet() {
        let mut c = Chats::new();
        c.active = true;
        assert!(c.apply(Event::Chats(vec![chat(1, "Anna", 2), chat(2, "Bruno", 0)])).is_empty());
        assert_eq!(c.open, None);
        let a = c.list[0].id;
        let cmds = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(cmds.cmds[..], [Cmd::Open(x)] if x == a));
        assert_eq!(c.list[0].unread, 2);
        let cmds = c.step_chat(1);
        assert!(matches!(cmds[..], [Cmd::Open(_)]));
        assert!(c.step_chat(-1).is_empty());
    }

    /// Ids 1..=n from others, 16 pixels a row; the unread ones counted from the end.
    fn conversation(unread: i32, read_inbox: i32) -> (Chats, ChatId) {
        let mut c = Chats::new();
        let mut anna = chat(1, "Anna", unread);
        anna.read_inbox = read_inbox;
        c.apply(Event::Chats(vec![anna]));
        c.active = true;
        c.row_px = 16;
        let a = c.list[0].id;
        (c, a)
    }

    fn lay_out(c: &mut Chats, view_h: i32) -> Vec<super::super::draw::Row> {
        let rows = super::super::draw::rows(c, 60, (8, 16));
        c.fit_scroll(rows.len(), view_h, 1, 400);
        c.jump_to_unread(&rows, view_h, 16);
        rows
    }

    /// The incoming messages in view: their newest id.
    fn newest_in_view(c: &Chats, rows: &[super::super::draw::Row], view_h: i32) -> Option<i32> {
        use super::super::draw;
        let pos = draw::scroll_offset(c, rows.len(), view_h, 16);
        let (from, to) = draw::visible_rows(rows.len(), pos, view_h, 16);
        rows[from..to].iter().filter_map(|r| r.msg).filter(|id| c.message(*id).is_some_and(|m| !m.out)).max()
    }

    #[test]
    fn a_chat_with_unread_opens_at_the_first_one() {
        use super::super::draw;
        let (mut c, a) = conversation(40, 260);
        let cmds = c.open_chat(a);
        assert!(matches!(cmds[..], [Cmd::Open(_)]));
        c.apply(Event::History { chat: a, messages: (251..=300).map(|id| msg(a, id, false, "x")).collect(), older: false });
        let view_h = 160;
        let rows = lay_out(&mut c, view_h);
        // The divider is the top row; message 261 follows it after one blank row.
        let k = draw::divider_row(&rows, 261).unwrap();
        let pos = draw::scroll_offset(&c, rows.len(), view_h, 16);
        assert_eq!(draw::row_top(rows.len(), k, pos, (0, view_h), 16), 0);
        assert_eq!(rows[k].pieces[0].0, "40 messaggi non letti");
        assert_eq!(rows[k + 2].msg, Some(261));
        assert!(c.away_from_bottom() && !c.jump_unread);
        // Nothing is read by opening: only what is in view, and only the newest of it, in time.
        assert_eq!(c.list[0].unread, 40);
        let seen = newest_in_view(&c, &rows, view_h).unwrap();
        assert!((261..280).contains(&seen), "{seen}");
        let now = Instant::now();
        let cmds = c.read_visible(Some(seen), now);
        assert!(matches!(cmds[..], [Cmd::ReadUpTo { max_id, .. }] if max_id == seen));
        assert_eq!((c.list[0].read_inbox, c.list[0].unread), (seen, 300 - seen));
        // Scrolling on within the same moment only waits; its turn comes.
        assert!(c.read_visible(Some(seen + 5), now).is_empty() && c.read_waiting());
        assert!(c.flush_read(now + Duration::from_millis(100)).is_empty());
        let cmds = c.flush_read(now + Duration::from_millis(500));
        assert!(matches!(cmds[..], [Cmd::ReadUpTo { max_id, .. }] if max_id == seen + 5));
        // Not what is below the view, and not without the keyboard.
        assert!(c.read_visible(Some(seen), now + Duration::from_secs(5)).is_empty());
        c.active = false;
        assert!(c.read_visible(Some(seen + 9), now + Duration::from_secs(9)).is_empty());
        // The divider stays while reading, and goes with the chat.
        c.apply(Event::Message(msg(a, 301, false, "nuovo")));
        assert_eq!(c.history[&a].unread_from, Some(261));
        assert_eq!(c.list[0].unread, 300 - seen - 5 + 1);
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert_eq!(c.history[&a].unread_from, None);
    }

    #[test]
    fn a_chat_with_nothing_unread_opens_at_the_bottom() {
        let (mut c, a) = conversation(0, 300);
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: (251..=300).map(|id| msg(a, id, false, "x")).collect(), older: false });
        let rows = lay_out(&mut c, 160);
        assert!(c.msgs.at_origin() && !c.away_from_bottom() && !c.jump_unread);
        assert_eq!(c.history[&a].unread_from, None);
        // What is in view is already read: no mark for it.
        let seen = newest_in_view(&c, &rows, 160);
        assert_eq!(seen, Some(300));
        assert!(c.read_visible(seen, Instant::now()).is_empty());
    }

    #[test]
    fn far_unread_messages_are_looked_for_where_they_are() {
        use super::super::draw;
        let (mut c, a) = conversation(200, 100);
        let cmds = c.open_chat(a);
        assert!(matches!(cmds[..], [Cmd::OpenAt { after: 100, .. }]));
        c.apply(Event::Around { chat: a, messages: (76..=150).map(|id| msg(a, id, false, "x")).collect(), at_end: false });
        assert_eq!(c.history[&a].unread_from, Some(101));
        assert!(c.history[&a].gap_below);
        let rows = lay_out(&mut c, 160);
        let k = draw::divider_row(&rows, 101).unwrap();
        let pos = draw::scroll_offset(&c, rows.len(), 160, 16);
        assert_eq!(draw::row_top(rows.len(), k, pos, (0, 160), 16), 0);
        // Reading down, the window grows at its end: once, and the view stays on what it shows.
        let cmds = c.newer();
        assert!(matches!(cmds[..], [Cmd::Newer { after: 150, .. }]));
        assert!(c.newer().is_empty());
        // What arrives live after the gap is not put in the middle of the history.
        c.apply(Event::Message(msg(a, 301, false, "nuovo")));
        assert_eq!(c.history[&a].messages.last().map(|m| m.id), Some(150));
        assert_eq!(c.list[0].unread, 201);
        c.apply(Event::Newer { chat: a, messages: (151..=200).map(|id| msg(a, id, false, "x")).collect(), at_end: false });
        let (before, rows_before) = (c.msgs.pos(), rows.len());
        let rows = lay_out(&mut c, 160);
        assert_eq!(c.msgs.pos(), before + ((rows.len() - rows_before) * 16) as f32, "anchored");
        assert!(c.history[&a].gap_below && c.away_from_bottom());
        // Back to the bottom loads the latest page.
        assert!(matches!(c.jump_bottom()[..], [Cmd::Open(_)]));
        assert!(!c.history[&a].gap_below);
    }

    #[test]
    fn sending_brings_the_view_to_the_bottom() {
        let (mut c, a) = conversation(0, 60);
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: (1..=60).map(|id| msg(a, id, false, "x")).collect(), older: false });
        lay_out(&mut c, 160);
        c.msgs.set(300.0);
        c.mirror_scroll();
        assert!(c.away_from_bottom());
        type_text(&mut c, "ciao");
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Send { .. }]));
        assert_eq!((c.msgs.pos(), c.scroll), (0.0, 0));
        // Even a couple of pixels up counts, and from a window in the middle the latest page is loaded first.
        c.msgs.set(5.0);
        c.mirror_scroll();
        type_text(&mut c, "ancora");
        c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert_eq!(c.msgs.pos(), 0.0);
        c.history.get_mut(&a).unwrap().gap_below = true;
        type_text(&mut c, "e poi");
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Open(_), Cmd::Send { .. }]));
    }

    #[test]
    fn unread_counts_while_the_view_is_away_from_the_bottom() {
        let (mut c, a) = conversation(0, 60);
        c.open_chat(a);
        c.apply(Event::History { chat: a, messages: (1..=60).map(|id| msg(a, id, false, "x")).collect(), older: false });
        lay_out(&mut c, 160);
        c.apply(Event::Message(msg(a, 61, false, "visto subito")));
        assert_eq!(c.list[0].unread, 0);
        lay_out(&mut c, 160);
        c.msgs.set(400.0);
        c.mirror_scroll();
        c.apply(Event::Message(msg(a, 62, false, "non ancora visto")));
        assert_eq!(c.list[0].unread, 1);
    }

    #[test]
    fn new_messages_reorder_and_count() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0), chat(2, "Bruno", 0)]));
        c.open_chat(c.list[0].id);
        let b = c.list[1].id;
        let cmds = c.apply(Event::Message(msg(b, 5, false, "nuovo")));
        assert!(cmds.is_empty());
        assert_eq!(c.list[0].id, b);
        assert_eq!(c.list[0].unread, 1);
        // An edit of an older message changes nothing in the list.
        c.apply(Event::Message(msg(b, 3, false, "vecchio")));
        assert_eq!(c.list[0].last.as_ref().unwrap().id, 5);
    }

    #[test]
    fn send_reply_edit() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        c.apply(Event::History { chat: a, messages: vec![msg(a, 1, false, "ciao"), msg(a, 2, true, "ehi")], older: false });
        // Up selects the last message, r replies to it.
        c.key(key::UP, Some(key::UP), None, 0);
        assert_eq!(c.selected, Some(2));
        c.key(key::UP, Some(key::UP), None, 0);
        c.key(0x72, Some(0x72), Some('r'), 0);
        type_text(&mut c, "va bene");
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Send { reply_to: Some(1), text, .. }] if text == "va bene"));
        // e on one's own message edits it.
        c.key(key::UP, Some(key::UP), None, 0);
        c.key(0x65, Some(0x65), Some('e'), 0);
        assert_eq!(c.composer.text(), "ehi");
        type_text(&mut c, "!");
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Edit { id: 2, text, .. }] if text == "ehi!"));
    }

    #[test]
    fn filter_and_forward() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0), chat(2, "Bruno", 0)]));
        c.open_chat(c.list[0].id);
        let (a, b) = (c.list[0].id, c.list[1].id);
        c.apply(Event::History { chat: a, messages: vec![msg(a, 7, false, "da inoltrare")], older: false });
        c.key(key::UP, Some(key::UP), None, 0);
        c.key(0x66, Some(0x66), Some('f'), 0);
        assert_eq!(c.focus, Focus::Filter);
        type_text(&mut c, "bru");
        assert_eq!(c.visible(), vec![1]);
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Forward { from, ids, to }, Cmd::Open(_)] if *from == a && ids == &[7] && *to == b));
        assert_eq!(c.open, Some(b));
    }

    #[test]
    fn list_search_with_a_chat_open() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0), chat(2, "Bruno", 0), chat(3, "Brando", 0)]));
        c.open_chat(c.list[0].id);
        let (a, b) = (c.list[0].id, c.list[2].id);
        // With a chat open, typing goes to the composer; Ctrl+K to the search.
        type_text(&mut c, "ciao");
        assert_eq!(c.composer.text(), "ciao");
        c.key(0x6b, Some(0x6b), None, mods::CTRL);
        assert_eq!(c.focus, Focus::Filter);
        type_text(&mut c, "br");
        assert_eq!(c.visible(), vec![1, 2]);
        c.key(key::DOWN, Some(key::DOWN), None, 0);
        // Esc clears the search and gives the composer its keys back.
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert_eq!((c.focus, c.open, c.filter.text()), (Focus::Composer, Some(a), ""));
        assert_eq!(c.composer.text(), "ciao");
        // Enter opens the chosen match and empties the search.
        c.key(0x6b, Some(0x6b), None, mods::CTRL);
        type_text(&mut c, "br");
        c.key(key::DOWN, Some(key::DOWN), None, 0);
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(matches!(&r.cmds[..], [Cmd::Open(_)]));
        assert_eq!((c.open, c.focus, c.filter.text()), (Some(b), Focus::Composer, ""));
        // The in-chat search keeps its own query.
        c.key(0x66, Some(0x66), None, mods::CTRL | mods::SHIFT);
        type_text(&mut c, "x");
        assert_eq!((c.focus, c.find.text(), c.filter.text()), (Focus::Search, "x", ""));
    }

    #[test]
    fn sticker_panel_asks_lazily_and_sends() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        assert!(c.toggle_stickers().is_empty());
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        let cmds = c.toggle_stickers();
        assert!(matches!(&cmds[..], [Cmd::StickerSets, Cmd::Stickers(Pack::Recent)]));
        // Nothing is asked twice while the panel stays.
        assert!(c.want_stickers().is_empty());
        let stickers: Vec<Sticker> = (1..=9).map(|id| Sticker { id, emoji: "😀".into() }).collect();
        let cmds = c.apply(Event::Stickers { pack: Pack::Recent, stickers });
        assert_eq!(cmds.len(), 9);
        c.apply(Event::StickerSets(vec![(Pack::Set { id: 5, access_hash: 6 }, "Gatti".into())]));
        assert_eq!(c.packs().len(), 3);
        assert!(matches!(&c.pick_pack(2)[..], [Cmd::Stickers(Pack::Set { id: 5, .. })]));
        c.pick_pack(0);
        c.reply = Some(3);
        let sent = c.send_sticker(4);
        assert!(matches!(&sent[..], [Cmd::SendSticker { chat, id: 5, reply_to: Some(3) }] if *chat == a));
        assert!(c.stickers.is_none() && c.reply.is_none());
        // Reopening asks for the recent ones again, but not for the list.
        assert!(matches!(&c.toggle_stickers()[..], [Cmd::Stickers(Pack::Recent)]));
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert!(c.stickers.is_none());
    }

    #[test]
    fn selecting_text_across_messages_and_copying_it() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        c.apply(Event::History { chat: a, messages: vec![msg(a, 1, false, "uno due tre"), msg(a, 2, true, "quattro"), msg(a, 3, false, "cinque sei")], older: false });
        // Inside one message: the plain text.
        c.sel = Some(Sel { anchor: (1, 4), head: (1, 7) });
        assert_eq!(c.sel_text().as_deref(), Some("due"));
        assert_eq!(c.word_at(1, 5), (4, 7));
        assert_eq!(c.word_at(1, 3), (3, 4));
        // Across several, from the end backwards too: sender and time lines.
        c.sel = Some(Sel { anchor: (3, 6), head: (1, 8) });
        let text = c.sel_text().unwrap();
        let (t1, t2, t3) = (crate::chatui::hm(msg(a, 1, false, "").date), crate::chatui::hm(msg(a, 2, false, "").date), crate::chatui::hm(msg(a, 3, false, "").date));
        assert_eq!(text, format!("Anna, {t1}\ntre\n\nTu, {t2}\nquattro\n\nAnna, {t3}\ncinque"));
        // Ctrl+C copies it; Esc drops it.
        let r = c.key(0x63, Some(0x63), Some('c'), mods::CTRL);
        assert_eq!(r.copy.as_deref(), Some(text.as_str()));
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert!(c.sel.is_none() && c.open.is_some());
        // "Seleziona" takes the whole message.
        c.act(2, Act::Select);
        assert_eq!(c.sel_text().as_deref(), Some("quattro"));
        assert_eq!(c.sel_spans().get(&2), Some(&(0, 7)));
    }

    #[test]
    fn copying_a_selection_with_attachments_gives_their_paths() {
        let dir = std::env::temp_dir().join(format!("tg-copy-{}", std::process::id())).join("una cartella");
        std::fs::create_dir_all(&dir).unwrap();
        let on_disk = |name: &str| {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            p
        };
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        let attach = |id: i32, name: &str, media: &str| {
            let mut m = msg(a, id, false, "");
            (m.file, m.file_name, m.media) = (true, Some(name.into()), Some(media.into()));
            m
        };
        let messages = vec![msg(a, 1, false, "guarda qua"), attach(2, "foto-2.jpg", "foto"), attach(3, "relazione finale.pdf", "relazione finale.pdf"), attach(4, "vocale-4.ogg", "messaggio vocale"), msg(a, 5, true, "grazie")];
        c.apply(Event::History { chat: a, messages, older: false });
        let t = |id: i32| crate::chatui::hm(msg(a, id, false, "").date);
        c.sel = Some(Sel { anchor: (1, 0), head: (5, 6) });
        let r = c.copy_selection().unwrap();
        assert!(r.copy.is_none() && matches!(&r.cmds[..], [Cmd::Download { id: 2, .. }]));
        assert_eq!(c.note.as_deref(), Some("scarico 3 file…"));
        let (p2, p3) = (on_disk("foto-2.jpg"), on_disk("relazione finale.pdf"));
        assert!(matches!(&c.copy_progress(Some((a, 2)), Ok(p2.clone())).unwrap().cmds[..], [Cmd::Download { id: 3, .. }]));
        // A download of something else does not count; a failed one leaves a note line.
        assert!(c.copy_progress(Some((a, 9)), Ok(p3.clone())).is_none());
        assert!(matches!(&c.copy_progress(Some((a, 3)), Ok(p3.clone())).unwrap().cmds[..], [Cmd::Download { id: 4, .. }]));
        let done = c.copy_progress(None, Err("rete".into())).unwrap();
        let text = done.copy.unwrap();
        assert_eq!(text, format!("Anna, {}\nguarda qua\n\nAnna, {}\n{}\n\nAnna, {}\n{}\n\nAnna, {}\n[non scaricato: vocale-4.ogg]\n\nTu, {}\ngrazie", t(1), t(2), p2.display(), t(3), p3.display(), t(4), t(5)));
        assert!(done.uris.is_none() && c.copying.is_none() && c.note.is_none());
        // Attachments alone: paths on lines, and a uri-list for a file manager.
        c.sel = Some(Sel { anchor: (2, 0), head: (3, 0) });
        c.copy_selection().unwrap();
        c.copy_progress(Some((a, 2)), Ok(p2.clone()));
        let done = c.copy_progress(Some((a, 3)), Ok(p3.clone())).unwrap();
        assert_eq!(done.copy.unwrap(), format!("Anna, {}\n{}\n\nAnna, {}\n{}", t(2), p2.display(), t(3), p3.display()));
        let uris = done.uris.unwrap();
        assert!(uris.contains("file://") && uris.contains("una%20cartella") && uris.contains("relazione%20finale.pdf"), "{uris}");
        // One attachment: its path alone. Esc drops a copy that waits, and its late file is ignored.
        c.act(2, Act::Select);
        c.copy_selection().unwrap();
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert!(c.copying.is_none() && c.dropped.contains(&(a, 2)));
        assert!(c.copy_progress(Some((a, 2)), Ok(p2.clone())).is_none());
        c.sel = Some(Sel { anchor: (2, 0), head: (2, 0) });
        c.copy_selection().unwrap();
        assert_eq!(c.copy_progress(Some((a, 2)), Ok(p2.clone())).unwrap().copy.unwrap(), p2.display().to_string());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn file_actions_download_and_follow() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        let mut m = msg(a, 9, false, "");
        (m.file, m.file_name, m.media) = (true, Some("relazione.pdf".into()), Some("relazione.pdf".into()));
        c.apply(Event::History { chat: a, messages: vec![m], older: false });
        let acts = Chats::acts(c.message(9).unwrap());
        assert!(acts.contains(&Act::Show) && acts.contains(&Act::CopyPath) && !acts.contains(&Act::CopyImage) && !acts.contains(&Act::Copy));
        let r = c.act(9, Act::Show);
        assert!(matches!(&r.cmds[..], [Cmd::Download { id: 9, .. }]) && c.note.is_some());
        assert_eq!(c.follow.get(&(a, 9)), Some(&Follow::Show));
    }

    #[test]
    fn the_view_keeps_still_unless_it_is_at_the_bottom() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        let say = |c: &mut Chats, ids: std::ops::RangeInclusive<i32>| {
            for id in ids {
                c.apply(Event::Message(msg(a, id, false, "x")));
            }
        };
        say(&mut c, 1..=30);
        // 3 rows a message; a view 100 px high.
        c.row_px = 16;
        c.fit_scroll(60, 100, 1, 400);
        assert!(c.msgs.at_origin());
        say(&mut c, 31..=31);
        c.fit_scroll(62, 100, 1, 400);
        assert!(c.msgs.at_origin(), "at the bottom it follows");
        c.msgs.set(200.0);
        c.mirror_scroll();
        say(&mut c, 32..=32);
        c.fit_scroll(64, 100, 1, 400);
        assert_eq!(c.msgs.pos(), 232.0, "scrolled up it stays on what it showed");
        // Older messages come in at the top: nothing moves.
        c.apply(Event::History { chat: a, messages: (-9..=0).map(|id| msg(a, id, false, "old")).collect(), older: true });
        c.fit_scroll(100, 100, 1, 400);
        assert_eq!(c.msgs.pos(), 232.0);
    }

    #[test]
    fn page_keys_glide_and_whole_row_assignments_jump() {
        let mut c = Chats::new();
        c.row_px = 16;
        c.msgs.set_max(1000.0);
        c.scroll_by(10);
        assert_eq!((c.msgs.pos(), c.msgs.target()), (0.0, 160.0));
        assert!(c.scrolling());
        c.advance(Duration::from_millis(500));
        assert_eq!((c.msgs.pos(), c.scroll), (160.0, 10));
        // Code that sets `scroll` (a message sent: back to the bottom) is obeyed at once.
        c.scroll = 0;
        c.settle_scroll();
        assert_eq!((c.msgs.pos(), c.msgs_px()), (0.0, 0.0));
    }

    #[test]
    fn menu_and_notices() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0), chat(2, "Bruno", 0)]));
        c.open_chat(c.list[0].id);
        let (a, b) = (c.list[0].id, c.list[1].id);
        let mut m = msg(a, 7, true, "vedi https://example.org");
        m.links = vec![::tg::Anchor { start: 5, end: 24, url: "https://example.org".into() }];
        c.apply(Event::History { chat: a, messages: vec![m], older: false });
        c.open_menu(7, (10, 10));
        assert_eq!(c.menu.as_ref().unwrap().acts, [Act::OpenLink, Act::React, Act::PinMessage, Act::Reply, Act::Forward, Act::Edit, Act::Copy, Act::Select, Act::Delete]);
        // Delete asks twice, the menu staying open.
        assert!(c.menu_act(7, Act::Delete).cmds.is_empty());
        assert!(c.menu.is_some());
        assert!(matches!(c.menu_act(7, Act::Delete).cmds[..], [Cmd::Delete { .. }]));
        assert!(c.menu.is_none());
        c.open_menu(7, (10, 10));
        let r = c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert!(c.menu.is_some() && r.open.is_none());
        c.key(key::DOWN, Some(key::DOWN), None, 0);
        assert_eq!(c.key(key::RETURN, Some(key::RETURN), None, 0).open.as_deref(), Some("https://example.org"));
        // Only what arrives elsewhere, or with no keyboard, notifies.
        c.active = true;
        c.apply(Event::Message(msg(a, 8, false, "qui")));
        c.apply(Event::Message(msg(b, 9, false, "altrove")));
        assert_eq!(c.notices.len(), 1);
        assert_eq!((c.notices[0].title.as_str(), c.notices[0].body.as_str()), ("Bruno", "altrove"));
    }

    #[test]
    fn folders_and_escape() {
        let mut c = Chats::new();
        let mut list = vec![chat(1, "Anna", 0), chat(2, "Gruppo", 1), chat(3, "Vecchia", 0), chat(4, "Bruno", 0)];
        list[1].kind = Kind::Group;
        list[2].archived = true;
        c.apply(Event::Chats(list));
        let bruno = c.list[3].id;
        let groups = Folder { id: 7, title: "Gruppi".into(), groups: true, pinned: vec![bruno], ..Folder::default() };
        c.apply(Event::Folders(vec![groups]));
        assert_eq!(c.visible(), [0, 1, 3]);
        assert_eq!(c.tabs(), [("Tutte".to_string(), 1), ("Gruppi".to_string(), 1), ("Archivio".to_string(), 0)]);
        c.key(key::TAB, Some(key::TAB), None, mods::CTRL);
        assert_eq!(c.visible(), [3, 1]);
        // Down, Enter: the group; Esc closes it, Esc again leaves the folder.
        c.key(key::DOWN, Some(key::DOWN), None, 0);
        c.key(key::RETURN, Some(key::RETURN), None, 0);
        assert_eq!(c.open, Some(c.list[1].id));
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert_eq!((c.open, c.picked, c.folder), (None, 1, Some(0)));
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        assert_eq!(c.folder, None);
        c.key(key::LEFT_TAB, Some(key::TAB), None, mods::CTRL | mods::SHIFT);
        assert_eq!(c.visible(), [2]);
        c.key(key::ESCAPE, Some(key::ESCAPE), None, 0);
        // A letter with no chat open starts the filter, over all the chats.
        c.key(0x76, Some(0x76), Some('v'), 0);
        assert_eq!((c.focus, c.visible()), (Focus::Filter, vec![2]));
    }

    #[test]
    fn older_pages_go_before() {
        let mut c = Chats::new();
        c.apply(Event::Chats(vec![chat(1, "Anna", 0)]));
        c.open_chat(c.list[0].id);
        let a = c.list[0].id;
        let page: Vec<Msg> = (51..=100).map(|i| msg(a, i, false, "x")).collect();
        c.apply(Event::History { chat: a, messages: page, older: false });
        assert!(matches!(c.older()[..], [Cmd::Older { before: 51, .. }]));
        assert!(c.older().is_empty());
        c.apply(Event::History { chat: a, messages: (1..=50).map(|i| msg(a, i, false, "x")).collect(), older: true });
        let ids: Vec<i32> = c.shown().iter().map(|m| m.id).collect();
        assert_eq!(ids, (1..=100).collect::<Vec<_>>());
    }
}

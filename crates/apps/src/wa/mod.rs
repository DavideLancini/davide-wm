//! wa, the WhatsApp client. One window: the QR code to pair the first time,
//! then the chat list and the open chat (`draw.rs`). The connection is the
//! `wa` crate's, behind its governor: this window only asks for what the
//! person does (open a chat, write, look at the new messages).

mod draw;
pub mod service;

pub use ::wa::autostart;

/// What `davide-wm msg wa-check` prints: whether the store is whole.
pub fn check_report() -> String {
    ::wa::check::report(&::wa::dir())
}

use std::time::{Duration, Instant};

use ::wa::{note, Chat, ChatAct, Cmd, Event, Msg as Message};
use wire::*;

use crate::canvas::Canvas;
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
const SLOW_SEND: Duration = Duration::from_secs(3);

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

/// What can be done to a chat from its entry; the labels are tg's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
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
    pub fn label(self) -> &'static str {
        match self {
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
            Act::MarkRead | Act::MarkUnread => "Ctrl+U",
            Act::Pin | Act::Unpin => "Ctrl+P",
            Act::Mute | Act::Unmute => "Ctrl+M",
            Act::Archive | Act::Unarchive => "Ctrl+E",
        }
    }

    fn cmd(self, chat: String) -> Cmd {
        let act = match self {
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
    pub at: (i32, i32),
    pub acts: Vec<Act>,
    pub hover: Option<usize>,
}

/// What wa asks the bus to show.
pub enum Notice {
    Show { key: u64, title: String, body: String },
    Withdraw(u64),
}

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
    list_top: usize,
    /// The folder shown: all, unread, groups, archived.
    folder: usize,
    filter: Editor,
    /// The chat the arrows have chosen in the list.
    picked: usize,
    focus: Focus,
    /// Rows of the messages hidden below the view.
    scroll: usize,
    /// How many messages were shown when older ones were last asked for.
    asked: Option<usize>,
    composer: Editor,
    /// The window has the keyboard.
    active: bool,
    typing: Option<Instant>,
    menu: Option<Menu>,
    notices: Vec<Notice>,
    /// The chats with a notification, by key (their place here).
    notified: Vec<String>,
}

impl Default for Wa {
    fn default() -> Wa {
        Wa { windows: Vec::new(), backend: None, step: Step::Starting, notice: None, failure: None, drafts: Vec::new(), held: None, ban: None, sending: Vec::new(), chats: Vec::new(), open: None, msgs: Vec::new(), list_top: 0, folder: 0, filter: Editor::new(), picked: 0, focus: Focus::Filter, scroll: 0, asked: None, composer: Editor::new(), active: false, typing: None, menu: None, notices: Vec::new(), notified: Vec::new() }
    }
}

/// A JID's number, for a name we were not given.
pub(crate) fn name_of(jid: &str) -> String {
    ::wa::store::user_of(jid).to_string()
}

impl Wa {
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
        (oldest > SLOW_SEND).then(|| (Level::Limit, format!("invio in corso da {} s", oldest.as_secs())))
    }

    /// Something in the indicator changes with time.
    fn timed(&self) -> bool {
        self.held.is_some() || self.ban.is_some() || self.failure.is_some() || !self.sending.is_empty()
    }

    /// Forgets what ran out.
    fn expire(&mut self, now: Instant) {
        self.held = self.held.take().filter(|h| h.shown > now);
        self.ban = self.ban.filter(|t| *t > now);
        self.failure = self.failure.take().filter(|(_, t)| *t > now);
    }

    /// Opens a chat: its messages are asked for, the view goes to the end.
    fn open_chat(&mut self, id: &str) -> Vec<Cmd> {
        self.open = Some(id.to_string());
        self.msgs.clear();
        self.scroll = 0;
        self.asked = None;
        self.composer = Editor::new();
        if let Some(k) = self.drafts.iter().position(|(c, _)| c == id) {
            let (_, text) = self.drafts.remove(k);
            self.composer.insert_text(&text);
        }
        self.focus = Focus::Composer;
        vec![Cmd::Open(id.to_string())]
    }

    fn set_folder(&mut self, k: usize) {
        self.folder = k;
        self.list_top = 0;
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
        c.wa_wheel(s, i, steps);
    }

    fn pointer_left(c: &mut Client<Wa>) {
        c.wa_editor().release();
    }

    fn draw(c: &Client<Wa>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_wa(canvas, surface, focused);
    }

    fn active(c: &mut Client<Wa>, _i: usize, active: bool) {
        c.app.active = active;
        // Looking at the chat again: what came meanwhile is read.
        if active {
            if let Some(chat) = c.app.open.clone() {
                c.wa_send(Cmd::Read(chat));
            }
        }
    }

    /// Once a second while the indicator counts something down.
    fn tick_every(&self) -> Option<Duration> {
        self.timed().then_some(Duration::from_secs(1))
    }

    fn tick(c: &mut Client<Wa>, s: &mut State) {
        c.app.expire(Instant::now());
        if !c.app.windows.is_empty() {
            c.wa_damage(s, 0);
        }
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::wa::WhatsApp::fd).into_iter().collect()
    }

    fn fd_ready(c: &mut Client<Wa>, s: &mut State, _fd: std::os::fd::RawFd) {
        c.wa_ready(s);
    }

    fn pasted(c: &mut Client<Wa>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        if let (PasteKind::Text, Some(i)) = (kind, c.app.index(surface)) {
            c.wa_editor().insert_text(&String::from_utf8_lossy(data));
            c.wa_damage(s, i);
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

    /// The list scrolled so the chosen or open chat shows.
    fn wa_follow(&mut self, i: usize) {
        let l = self.wa_layout(i);
        let shown = (l.list.3 / l.entry_h).max(1) as usize;
        let ids: Vec<String> = self.app.visible().iter().map(|c| c.id.clone()).collect();
        let t = &mut self.app;
        t.picked = t.picked.min(ids.len().saturating_sub(1));
        t.list_top = t.list_top.min(ids.len().saturating_sub(1));
        let at = match (&t.open, t.focus) {
            (Some(o), Focus::Composer) => ids.iter().position(|i| i == o),
            _ => Some(t.picked),
        };
        if let Some(at) = at {
            if at < t.list_top {
                t.list_top = at;
            } else if at >= t.list_top + shown {
                t.list_top = at + 1 - shown;
            }
        }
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
        self.app.expire(Instant::now());
        let mut reads = Vec::new();
        let mut more = Vec::new();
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
                Event::Limit { what, wait_ms, refused } => {
                    let (now, wait) = (Instant::now(), Duration::from_millis(wait_ms));
                    note!("window: limit shown: {what}, {wait_ms} ms, refused {refused}");
                    t.held = Some(Held { what, refused, ready: now + wait, shown: now + wait.max(SHOWN) });
                }
                Event::Fresh(chat) => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        t.asked = None;
                        more.push(Cmd::Older { chat, have: t.msgs.len() });
                    }
                }
                Event::Sent => {
                    if !t.sending.is_empty() {
                        t.sending.remove(0);
                    }
                }
                Event::SendFailed { chat, text, reason } => {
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
                Event::Chats(list) => {
                    t.chats = list;
                    if !matches!(t.step, Step::Offline | Step::LoggedOut) {
                        t.step = Step::Ready;
                    }
                }
                Event::History { chat, msgs } => {
                    if t.open.as_deref() == Some(chat.as_str()) {
                        // Older ones came in above: the view stays where it was.
                        if t.msgs.is_empty() {
                            t.scroll = 0;
                        }
                        t.msgs = msgs;
                        // A chat the phone never sent messages for: ask it, once.
                        if t.msgs.is_empty() && t.asked.is_none() {
                            t.asked = Some(0);
                            more.push(Cmd::Older { chat: chat.clone(), have: 0 });
                        }
                        if t.active {
                            reads.push(chat);
                        }
                    }
                }
                Event::Message(m) => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
                    t.announce(&m, now);
                    if t.open.as_deref() == Some(m.chat.as_str()) {
                        if t.scroll > 0 {
                            t.scroll += 1;
                        }
                        let chat = m.chat.clone();
                        t.msgs.push(m);
                        if t.active {
                            reads.push(chat);
                        }
                    }
                }
            }
        }
        for chat in reads {
            self.wa_send(Cmd::Read(chat));
        }
        for cmd in more {
            self.wa_send(cmd);
        }
        self.arm();
        if let Some(i) = (!self.app.windows.is_empty()).then_some(0) {
            self.wa_resize_editor(i);
            self.wa_follow(i);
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
            return self.wa_close(s, i);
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
        let rows = (self.wa_layout(i).view.3 / self.cell().1).max(1) as usize;
        let t = &mut self.app;
        let mut cmds = Vec::new();
        let mut older = false;
        // Ctrl+Tab: the next folder (Ctrl+Shift+Tab: the one before).
        if t.menu.is_some() && sym == key::ESCAPE {
            t.menu = None;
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
                        cmds = t.open_chat(&id);
                    }
                }
                key::ESCAPE => {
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
                key::ESCAPE => {
                    t.open = None;
                    t.msgs.clear();
                    t.focus = Focus::Filter;
                }
                key::PAGE_UP => {
                    t.scroll += rows.saturating_sub(1);
                    older = true;
                }
                key::PAGE_DOWN => t.scroll = t.scroll.saturating_sub(rows.saturating_sub(1)),
                key::RETURN | key::KP_ENTER if !shift => {
                    let text = t.composer.text().trim().to_string();
                    if let (Some(chat), false) = (t.open.clone(), text.is_empty()) {
                        cmds.push(Cmd::Send { chat, text });
                        t.composer = Editor::new();
                        t.scroll = 0;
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
        let l = self.wa_layout(i);
        let (cw, ch) = self.cell();
        let t = &self.app;
        let Some(chat) = t.open.clone() else { return };
        let group = t.chats.iter().find(|c| c.id == chat).is_some_and(|c| c.group);
        let all = draw::rows(&t.msgs, group, (l.view.2 / cw).max(1) as usize, (cw, ch)).len();
        let view = (l.view.3 / ch).max(1) as usize;
        let max = all.saturating_sub(view);
        let t = &mut self.app;
        t.scroll = t.scroll.min(max);
        if t.scroll >= max && t.asked != Some(t.msgs.len()) {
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
        if let Some(mime) = TEXT_TYPES.into_iter().find(|m| mimes.iter().any(|x| x == m)) {
            self.receive(offer, mime, surface, PasteKind::Text);
        }
    }

    pub(crate) fn wa_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        let (x, y) = self.mouse.pos;
        if button == 0x111 && pressed && matches!(self.app.step, Step::Ready | Step::Offline) {
            self.app.menu = None;
            let l = self.wa_layout(i);
            if crate::chatui::contains(l.list, x, y) {
                let k = self.app.list_top + ((y - l.list.1 as f64) / l.entry_h as f64) as usize;
                let chat = self.app.visible().get(k).map(|c| c.id.clone());
                if let Some(chat) = chat {
                    let acts = self.app.chat_acts(&chat);
                    self.app.menu = Some(Menu { chat, at: (x as i32, y as i32), acts, hover: None });
                }
            }
            return self.wa_damage(s, i);
        }
        if button != 0x110 {
            return;
        }
        if pressed && self.app.menu.is_some() {
            let size = self.app.windows[i].size;
            let cell = self.cell();
            let m = self.app.menu.take().unwrap();
            if let Some(k) = draw::menu_item(&m, size, cell, x, y) {
                self.wa_send(m.acts[k].cmd(m.chat));
            }
            return self.wa_damage(s, i);
        }
        if !pressed {
            return self.wa_editor().release();
        }
        let l = self.wa_layout(i);
        let browsing = matches!(self.app.step, Step::Ready | Step::Offline);
        if browsing {
            if let Some(k) = l.rail_items.iter().position(|r| crate::chatui::contains(*r, x, y)) {
                self.app.set_folder(k);
                return self.wa_damage(s, i);
            }
            if crate::chatui::contains(l.list, x, y) {
                let k = self.app.list_top + ((y - l.list.1 as f64) / l.entry_h as f64) as usize;
                let id = self.app.visible().get(k).map(|c| c.id.clone());
                if let Some(id) = id {
                    for cmd in self.app.open_chat(&id) {
                        self.wa_send(cmd);
                    }
                    self.wa_resize_editor(i);
                }
                return self.wa_damage(s, i);
            }
            if self.app.open.is_some() && (crate::chatui::contains(l.attach, x, y) || crate::chatui::contains(l.action, x, y)) {
                let send = !self.app.composer.text().trim().is_empty() && crate::chatui::contains(l.action, x, y);
                if send {
                    let text = self.app.composer.text().trim().to_string();
                    let chat = self.app.open.clone().unwrap_or_default();
                    self.wa_send(Cmd::Send { chat, text });
                    self.app.composer = Editor::new();
                    self.app.scroll = 0;
                    self.wa_resize_editor(i);
                } else {
                    self.app.failure = Some(("file e vocali: non ancora".into(), Instant::now() + Duration::from_secs(5)));
                    self.arm();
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

    pub(crate) fn wa_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        let (x, y) = self.mouse.pos;
        let l = self.wa_layout(i);
        if crate::chatui::contains(l.list, x, y) {
            let max = self.app.visible().len().saturating_sub(1);
            self.app.list_top = (self.app.list_top as isize + steps as isize * 3).clamp(0, max as isize) as usize;
        } else if crate::chatui::contains(l.view, x, y) {
            let t = &mut self.app;
            t.scroll = (t.scroll as isize - steps as isize * 3).max(0) as usize;
            self.wa_older(i);
        } else {
            return;
        }
        self.wa_damage(s, i);
    }

    pub(crate) fn draw_wa(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::new();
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
        Message { id: id.into(), chat: chat.into(), from: from.into(), name: name.into(), text: text.into(), time, mine, media: String::new() }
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
        let msgs = vec![
            msg("1", group, "39333111@s.whatsapp.net", "Anna", now - 90000, "Ciao a tutti!", false),
            msg("2", group, "39333444@s.whatsapp.net", "Marco", now - 3700, "domenica pranzo da me? Porto io il dolce, voi pensate al resto, ma sappiate che il forno è rotto", false),
            msg("3", group, "39333000@s.whatsapp.net", "", now - 3650, "Io ci sono 👍", true),
            msg("4", group, "39333111@s.whatsapp.net", "Anna", now - 3600, "Anch'io", false),
        ];
        let shots = [("wa-qr", Step::Qr("2@abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ,kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk,yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy,1".into())), ("wa-chats", Step::Ready), ("wa-group", Step::Ready), ("wa-limit", Step::Ready), ("wa-fault", Step::Ready), ("wa-menu", Step::Ready)];
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for (name, step) in shots {
            a.app.step = step;
            a.app.chats = chats.clone();
            a.app.menu = (name == "wa-menu").then(|| Menu { chat: "1203@g.us".into(), at: (260, 150), acts: a.app.chat_acts("1203@g.us"), hover: Some(1) });
            let now = Instant::now();
            a.app.held = (name == "wa-limit").then(|| Held { what: "messaggi".into(), refused: true, ready: now + Duration::from_secs(40), shown: now + Duration::from_secs(40) });
            a.app.failure = (name == "wa-fault").then(|| ("limite messaggi: riprova tra 41 s".to_string(), now + Duration::from_secs(30)));
            if name.starts_with("wa-") && name != "wa-qr" && name != "wa-chats" {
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

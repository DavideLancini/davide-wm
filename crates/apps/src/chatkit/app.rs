//! The chat window: one implementation for every chat service. `ChatApp<E>` is
//! the `Program` (Wayland side, clipboard, files, sound) around a `Store` (what
//! the window holds, no Wayland) and an `Engine` (the service).

use std::time::{Duration, Instant};

use wire::*;

use super::engine::*;
use super::model::*;
use super::store::{self, Focus, PlayCmd, RecCmd, Effects, Store};
use super::view as draw;
use crate::audio::{Player, Recorder};
use crate::canvas::Canvas;
use crate::theme;
use crate::chatui;
use crate::client::{quote, Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

/// Padding around a window's content.
const PAD: i32 = 8;
/// Clipboard types read as text, best first.
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// Width of the login column, in cells.
const LOGIN_COLS: i32 = crate::chatui::sc(56);

mod key {
    pub const RETURN: u32 = 0xff0d;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const ESCAPE: u32 = 0xff1b;
}

pub struct Window {
    pub surface: u32,
    xdg: u32,
    toplevel: u32,
    size: (i32, i32),
    pending: (i32, i32),
}

impl Window {
    pub fn toplevel(&self) -> u32 {
        self.toplevel
    }
}

/// A desktop notification to show or take back; the key stands for a chat.
pub enum Notice {
    Show { key: u64, app: &'static str, entry: &'static str, title: String, body: String },
    Withdraw(u64),
}

/// What the file chooser is wanted for.
#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    /// Files to send to the open chat.
    Send,
    /// A destination for a message's file: chat, message, the name to offer.
    Save { chat: ChatId, id: MsgId, name: String },
}

/// The chat window, asked for, or only the connection (the start of the session).
pub struct Open {
    pub window: bool,
}

pub struct ChatApp<E: Engine> {
    pub windows: Vec<Window>,
    pub engine: E,
    pub(crate) step: Session,
    /// The login step's field.
    pub(crate) field: Editor,
    /// The last command's failure, until the next one.
    pub(crate) error: Option<String>,
    pub chats: Store,
    /// Chats notified about; a notification's key is the index.
    notified: Vec<ChatId>,
    notices: Vec<Notice>,
    /// Plays audio messages; started the first time one does.
    player: Option<Player>,
    /// Records a voice message, while one is.
    recorder: Option<Recorder>,
    /// The file chooser is wanted: the bus service asks it.
    chooser: Option<Want>,
    /// The drag over the window that carries files: its offer.
    drop: Option<u32>,
    /// When the glides last moved, for the next frame's time step.
    frame: Option<Instant>,
}

impl<E: Engine + Default> Default for ChatApp<E> {
    fn default() -> ChatApp<E> {
        ChatApp::new(E::default())
    }
}

impl<E: Engine> ChatApp<E> {
    pub fn new(engine: E) -> ChatApp<E> {
        let mut chats = Store::new();
        chats.skin = E::SKIN;
        chats.caps = engine.caps().clone();
        ChatApp { windows: Vec::new(), engine, step: Session::Starting, field: Editor::new(), error: None, chats, notified: Vec::new(), notices: Vec::new(), player: None, recorder: None, chooser: None, drop: None, frame: None }
    }

    #[cfg(test)]
    pub fn fresh_store_for_test(&self) -> Store {
        self.fresh_store()
    }

    fn fresh_store(&self) -> Store {
        let mut chats = Store::new();
        chats.skin = E::SKIN;
        chats.caps = self.engine.caps().clone();
        chats.reaction_list = chats.caps.reactions.clone().unwrap_or_default();
        chats
    }

    /// What the file chooser is wanted for, since last asked.
    pub fn take_chooser(&mut self) -> Option<Want> {
        self.chooser.take()
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    fn key_of(&mut self, chat: ChatId) -> u64 {
        let k = self.notified.iter().position(|c| *c == chat).unwrap_or_else(|| {
            self.notified.push(chat);
            self.notified.len() - 1
        });
        k as u64
    }
}

impl<E: Engine> Program for ChatApp<E> {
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

    /// A window is open, or the account stays connected.
    fn busy(&self) -> bool {
        !self.windows.is_empty() || (self.engine.running() && matches!(self.step, Session::Ready { .. } | Session::Offline | Session::Starting | Session::Screen { restart: false, .. }))
    }

    fn request(c: &mut Client<ChatApp<E>>, open: Open) {
        if open.window {
            c.open_chat_window();
        } else {
            c.chat_connect();
        }
    }

    /// The folder tab and the open chat.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("v2\n{}\n{}", self.chats.folders.get(self.chats.folder).map_or("", |f| f.id.as_str()), self.chats.open.map_or_else(String::new, |c| c.to_string())))
    }

    fn restore(c: &mut Client<ChatApp<E>>, state: &str) {
        // `v2`, the folder's id, the chat; or the old form: the folder's index, the chat.
        let (tab, tab_id, chat) = match state.strip_prefix("v2\n") {
            Some(rest) => {
                let (f, chat) = rest.split_once('\n').unwrap_or((rest, ""));
                (None, Some(f.to_string()).filter(|f| !f.is_empty()), chat)
            }
            None => {
                let (tab, chat) = state.split_once('\n').unwrap_or((state, ""));
                (tab.parse().ok().filter(|k| *k > 0), None, chat)
            }
        };
        c.open_chat_window();
        c.app.chats.tab = tab;
        c.app.chats.tab_id = tab_id;
        if !chat.is_empty() && chat != "0" {
            for cmd in c.app.chats.open_chat(ChatId::new(chat)) {
                c.chat_send(cmd);
            }
        }
    }

    fn configure(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize, serial: u32) {
        c.chat_configure(s, i, serial);
    }

    fn close(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize) {
        c.chat_close(s, i);
    }

    fn key(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize, code: u32) {
        c.chat_key(s, i, code);
    }

    fn button(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.chat_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize) {
        c.chat_motion(s, i);
    }

    fn wheel(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize, steps: i32) {
        c.chat_wheel(s, i, steps);
    }

    fn wheel_px(c: &mut Client<ChatApp<E>>, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        c.chat_wheel_px(s, i, dy, precise)
    }

    fn pointer_left(c: &mut Client<ChatApp<E>>) {
        if !c.app.windows.is_empty() {
            c.app.editor().release();
        }
    }

    fn draw(c: &Client<ChatApp<E>>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_chat(canvas, surface, focused);
    }

    fn active(c: &mut Client<ChatApp<E>>, _i: usize, active: bool) {
        c.chat_active(active);
    }

    /// Once a second while someone is typing, to forget them in time.
    fn tick_every(&self) -> Option<Duration> {
        if self.chats.scrolling() {
            return Some(chatui::FRAME);
        }
        if self.chats.read_waiting() {
            return Some(Duration::from_millis(250));
        }
        if self.chats.timed() || self.engine.tick_due().is_some() {
            return Some(Duration::from_millis(250));
        }
        (!self.chats.typing.is_empty()).then_some(Duration::from_secs(1))
    }

    fn tick(c: &mut Client<ChatApp<E>>, s: &mut State) {
        if c.app.chats.scrolling() {
            c.chat_glide(s);
        }
        for cmd in c.app.chats.flush_read(Instant::now()) {
            c.chat_send(cmd);
        }
        c.app.chats.expire(Instant::now());
        if c.app.engine.tick_due().is_some() {
            c.chat_ready(s);
        }
        if c.app.chats.timed() && !c.app.windows.is_empty() {
            c.chat_damage(s, 0);
        }
        if c.app.chats.expire_typing(Instant::now()) && !c.app.windows.is_empty() {
            c.chat_damage(s, 0);
        }
    }

    /// The wake-up pipes of the back end, the player and the recorder.
    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        let sound = self.player.as_ref().map(Player::fd).into_iter().chain(self.recorder.as_ref().map(Recorder::fd));
        self.engine.fds().into_iter().chain(sound).collect()
    }

    fn fd_ready(c: &mut Client<ChatApp<E>>, s: &mut State, fd: std::os::fd::RawFd) {
        if c.app.player.as_ref().is_some_and(|p| p.fd() == fd) || c.app.recorder.as_ref().is_some_and(|r| r.fd() == fd) {
            return c.chat_sound(s);
        }
        c.chat_ready(s);
    }

    fn pasted(c: &mut Client<ChatApp<E>>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        match kind {
            PasteKind::Text => c.chat_pasted(s, surface, data),
            PasteKind::Drop { offer, .. } => {
                c.send(Msg::new(offer, wl_data_offer::req::FINISH));
                c.send(Msg::new(offer, wl_data_offer::req::DESTROY));
                c.offers.remove(&offer);
                c.flush();
                c.chat_files(s, "text/uri-list", data);
            }
            PasteKind::Files(mime) => c.chat_files(s, &mime, data),
        }
    }

    fn drag_enter(c: &mut Client<ChatApp<E>>, s: &mut State, serial: u32, _surface: u32, _pos: (f64, f64), offer: u32) {
        c.chat_drag_enter(s, serial, offer);
    }

    fn drag_leave(c: &mut Client<ChatApp<E>>, s: &mut State) {
        c.chat_drag_leave(s);
    }

    fn drag_drop(c: &mut Client<ChatApp<E>>, s: &mut State) {
        c.chat_drag_drop(s);
    }
}

impl<E: Engine> ChatApp<E> {
    pub(crate) fn ready(&self) -> bool {
        matches!(self.step, Session::Ready { .. } | Session::Offline)
    }

    pub(crate) fn editor(&mut self) -> &mut Editor {
        match self.step {
            Session::Ready { .. } | Session::Offline => self.chats.editor(),
            _ => &mut self.field,
        }
    }

    pub(crate) fn set_step(&mut self, step: Session) {
        if step == self.step {
            return;
        }
        self.field = if matches!(&step, Session::Login(s) if s.secret) { Editor::secret() } else { Editor::new() };
        if matches!(step, Session::Ready { .. }) {
            self.error = None;
        }
        self.chats.offline = step == Session::Offline;
        self.step = step;
    }

    /// The line asking for the step's field, and the one under it.
    fn prompt(&self) -> (String, String) {
        match &self.step {
            Session::Login(s) => (s.prompt.clone(), s.hint.clone()),
            Session::Starting => (format!("Connessione a {}…", E::SKIN.title), String::new()),
            _ => (String::new(), String::new()),
        }
    }

    /// Enter in the login's field: the engine checks it and goes on, or says why not.
    fn submit(&mut self) -> Result<(), String> {
        let Session::Login(step) = self.step.clone() else { return Ok(()) };
        let text = self.field.text().to_string();
        self.engine.login_submit(&step, &text)
    }
}

impl<E: Engine> Client<ChatApp<E>> {
    /// The connection, with no window: started if it is not running.
    pub fn chat_connect(&mut self) {
        if !self.app.engine.running() {
            self.app.error = self.app.engine.start().err().map(|e| format!("non parte: {e}"));
            self.app.step = Session::Starting;
        }
    }

    /// The chat window; there is only ever one.
    pub fn open_chat_window(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(E::SKIN.app_id, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(E::SKIN.title));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if !self.app.engine.running() {
            self.app.error = self.app.engine.start().err().map(|e| format!("non parte: {e}"));
            self.app.step = Session::Starting;
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    /// The login field's box: one line, in a column centred in the window.
    fn chat_login_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        let (cw, ch) = self.cell();
        let (w, h) = self.app.windows[i].size;
        let width = (LOGIN_COLS * cw).min(w - 2 * PAD);
        let top = (h / 3).max(PAD + 3 * ch);
        ((w - width) / 2, top, width, ch + 4)
    }

    fn chat_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app.chats, self.app.windows[i].size, self.cell())
    }

    /// The box of the editor the keys type into.
    fn chat_editor_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        if !self.app.ready() {
            return self.chat_login_rect(i);
        }
        let l = self.chat_layout(i);
        match self.app.chats.focus {
            Focus::Filter => l.filter,
            Focus::Search => l.search.unwrap_or(l.composer),
            _ => l.composer,
        }
    }

    fn chat_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.chat_layout(i);
        let c = &mut self.app.chats;
        let (cols, rows) = Editor::cells_in(cell, l.composer.2, l.composer.3);
        c.composer.set_size(cols, rows);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        c.filter.set_size(cols, rows);
        if let Some(f) = l.search {
            let (cols, rows) = Editor::cells_in(cell, f.2, f.3);
            c.find.set_size(cols, rows);
        }
        let (_, _, lw, lh) = self.chat_login_rect(i);
        let (cols, rows) = Editor::cells_in(cell, lw, lh);
        self.app.field.set_size(cols, rows);
    }

    /// After a change of the chats: the selection and the open chat kept in
    /// view, the scroll within bounds, the page before asked for when the
    /// top shows, the pictures on screen asked for.
    fn chat_follow(&mut self, i: usize) {
        if self.app.windows[i].size.0 <= 0 {
            return;
        }
        let cell @ (cw, ch) = self.cell();
        let l = self.chat_layout(i);
        let c = &mut self.app.chats;
        (c.row_px, c.entry_px) = (ch, l.entry_h);
        let rows = draw::rows(c, (l.view.2 / cw).max(1) as usize, cell);
        let n = rows.len();
        let listed = c.visible();
        c.fit_scroll(n, l.view.3, listed.len(), l.list.3);
        c.keep_listed(l.list.3);
        c.jump_to_unread(&rows, l.view.3, ch);
        if let Some(sel) = c.selected {
            let at = rows.iter().position(|r| r.msg == Some(sel));
            let end = rows.iter().rposition(|r| r.msg == Some(sel));
            if let (Some(a), Some(e)) = (at, end) {
                // The selected message between the view's edges, gliding there.
                let from_bottom = |k: usize| ((n - 1 - k) as i32 * ch) as f32;
                let (low, high) = (from_bottom(e), from_bottom(a.saturating_sub(1)) + ch as f32);
                let at_px = c.msgs.target();
                if high > at_px + l.view.3 as f32 {
                    c.msgs.go_to(high - l.view.3 as f32);
                } else if low < at_px {
                    c.msgs.go_to(low);
                }
            }
        }
        let pos = draw::scroll_offset(c, n, l.view.3, ch);
        let (first, end) = draw::visible_rows(n, pos, l.view.3, ch);
        let visible = &rows[first..end];
        let shown: Vec<MsgId> = visible.iter().filter(|r| r.picture.is_some()).filter_map(|r| r.msg).collect();
        let mut cmds = c.want_pictures(shown);
        // What is in view is read; the end of a window in the middle of the chat is near.
        let newest_seen = visible.iter().filter_map(|r| r.msg).filter(|id| c.message(*id).is_some_and(|m| !m.from.mine && !m.service)).max();
        cmds.extend(c.read_visible(newest_seen, Instant::now()));
        if pos <= 2 * l.view.3 {
            cmds.extend(c.newer());
        }
        cmds.extend(c.want_extras());
        let top = c.list_top.min(listed.len().saturating_sub(1));
        let entries = (l.list.3 / l.entry_h).max(1) as usize + 2;
        let mut faces: Vec<PersonId> = listed.iter().skip(top).take(entries).map(|i| draw::chat_person(c.list[*i].id)).collect();
        faces.extend(c.open.map(draw::chat_person));
        faces.extend(visible.iter().filter_map(|r| r.avatar));
        cmds.extend(c.want_avatars(faces));
        if first == 0 && pos + ch >= (n as i32 * ch - l.view.3).max(0) {
            cmds.extend(c.older());
        }
        for cmd in cmds {
            self.chat_send(cmd);
        }
        if self.app.chats.scrolling() {
            self.arm();
        }
    }

    pub(crate) fn chat_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (80 * cell.0, 30 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.chat_resize_editors(i);
        if self.app.ready() {
            self.chat_follow(i);
        }
        self.ack_configure(s, xdg, surface, serial);
    }

    /// Closes the window; once logged in, the connection stays.
    pub(crate) fn chat_close(&mut self, s: &mut State, i: usize) {
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        let c = &mut self.app.chats;
        (c.active, c.menu) = (false, None);
        if c.recording.is_some() {
            let r = c.record_cancel();
            self.chat_react(0, r);
        }
        if !self.app.ready() {
            self.chat_disconnect();
        }
    }

    /// Ends the connection; the next window starts from the login.
    fn chat_disconnect(&mut self) {
        let keys = 0..self.app.notified.len() as u64;
        self.app.notices.extend(keys.map(Notice::Withdraw));
        self.app.engine.stop();
        let chats = self.app.fresh_store();
        let a = &mut self.app;
        (a.step, a.field, a.error, a.chats, a.notified, a.player, a.recorder, a.chooser, a.drop, a.frame) = (Session::Starting, Editor::new(), None, chats, Vec::new(), None, None, None, None, None);
    }

    fn chat_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    /// The engine's news: each step replaces the window's; the chats'
    /// updates go to them.
    pub(crate) fn chat_ready(&mut self, s: &mut State) {
        let mut ups = Vec::new();
        self.app.engine.poll(&mut ups);
        self.chat_updates(s, ups);
    }

    fn chat_updates(&mut self, s: &mut State, ups: Vec<Update>) {
        for u in ups {
            self.chat_update(u);
        }
        for n in std::mem::take(&mut self.app.chats.notices) {
            let key = self.app.key_of(n.chat);
            self.app.notices.push(Notice::Show { key, app: E::SKIN.notify_name, entry: E::SKIN.app_id, title: n.title, body: n.body });
        }
        if !self.app.chats.typing.is_empty() {
            self.arm();
        }
        if self.app.windows.is_empty() {
            return;
        }
        self.chat_resize_editors(0);
        if self.app.ready() {
            self.chat_follow(0);
        }
        self.chat_damage(s, 0);
    }

    fn chat_update(&mut self, e: Update) {
        let t = &mut self.app;
        match e {
            Update::Session(step) => {
                if let (Session::Ready { .. } | Session::Offline, false) = (&step, t.ready()) {
                    let active = t.chats.active;
                    t.chats = t.fresh_store();
                    t.chats.active = active;
                }
                t.set_step(step);
            }
            Update::Error(e) => {
                let copy = t.chats.copy_progress(None, Err(e.clone()));
                t.error = Some(e);
                if let Some(r) = copy {
                    self.chat_react(0, r);
                }
            }
            Update::Transfer { chat, msg, state: Transfer::Failed(reason) } => {
                t.chats.apply(Update::Transfer { chat, msg, state: Transfer::Failed(reason.clone()) });
                t.chats.follow.remove(&(chat, msg));
                t.chats.note = None;
                if let Some(r) = t.chats.copy_progress(Some((chat, msg)), Err(reason.clone())) {
                    return self.chat_react(0, r);
                }
                if reason != "annullato" {
                    t.chats.failure = Some((reason, Instant::now() + store::FAILURE_SHOWN));
                }
            }
            Update::Transfer { chat, msg, state: Transfer::Ready(path) } => {
                let id = msg;
                t.chats.apply(Update::Transfer { chat, msg, state: Transfer::Ready(path.clone()) });
                if t.chats.dropped.remove(&(chat, id)) {
                    return;
                }
                if let Some(r) = t.chats.copy_progress(Some((chat, id)), Ok(path.clone())) {
                    return self.chat_react(0, r);
                }
                let follow = t.chats.follow.remove(&(chat, id));
                if t.chats.take_loading(chat, id, &path) {
                    return self.chat_play(PlayCmd::Play(path));
                }
                t.chats.note = None;
                let shown = quote(&path.to_string_lossy());
                let Some(follow) = follow else { return };
                match follow {
                    store::Follow::Open => self.spawn(&format!("xdg-open {shown}")),
                    store::Follow::Show => self.spawn(&format!("davide-wm msg files {shown}")),
                    store::Follow::CopyPath => {
                        self.set_text_clipboard(path.to_string_lossy().into_owned());
                        self.app.chats.note = Some("percorso copiato".into());
                    }
                    store::Follow::CopyImage => {
                        let mime = if path.extension().is_some_and(|e| e == "png") { "image/png" } else { "image/jpeg" };
                        match std::fs::read(&path) {
                            Ok(data) => self.set_blob_clipboard(&[mime], data),
                            Err(e) => self.app.error = Some(format!("{}: {e}", path.display())),
                        }
                    }
                }
            }
            e => {
                let chats = matches!(e, Update::Chats(_));
                for cmd in t.chats.apply(e) {
                    self.chat_send(cmd);
                }
                if chats {
                    let acts: Vec<_> = self.app.chats.list.iter().map(|c| (c.id, self.app.engine.extra_acts(&Target::Chat(c.id)).into_iter().map(|a| a.id).collect::<Vec<_>>())).filter(|(_, a)| !a.is_empty()).collect();
                    self.app.chats.extra_acts = acts.into_iter().collect();
                }
            }
        }
    }

    pub(crate) fn chat_active(&mut self, active: bool) {
        for cmd in self.app.chats.set_active(active) {
            self.chat_send(cmd);
        }
        if active && !self.app.windows.is_empty() && self.app.ready() {
            self.chat_follow(0);
        }
    }

    /// A chat read takes its notification back.
    fn chat_send(&mut self, cmd: Command) {
        let read = match &cmd {
            Command::ReadTo { chat, .. } | Command::ChatAct { chat, act: ChatAct::Read(true) } => Some(*chat),
            _ => None,
        };
        if let Some(k) = read.and_then(|chat| self.app.notified.iter().position(|c| *c == chat)) {
            self.app.notices.push(Notice::Withdraw(k as u64));
        }
        self.app.engine.send(cmd);
        let mut ups = Vec::new();
        self.app.engine.local(&mut ups);
        for u in ups {
            self.chat_update(u);
        }
    }

    /// A notification was clicked: its chat, in the window.
    pub fn chat_notice(&mut self, s: &mut State, key: u64) {
        let Some(&chat) = self.app.notified.get(key as usize) else { return };
        self.request(Open { window: true });
        let c = &mut self.app.chats;
        (c.focus, c.selected, c.menu) = (Focus::Composer, None, None);
        for cmd in c.open_chat(chat) {
            self.chat_send(cmd);
        }
        if !self.app.windows.is_empty() {
            self.chat_follow(0);
            self.chat_damage(s, 0);
        }
    }

    /// What a key or a click did: commands, the clipboard, the browser.
    fn chat_react(&mut self, i: usize, r: Effects) {
        for cmd in r.cmds {
            self.chat_send(cmd);
        }
        if let Some(t) = r.copy {
            match r.uris {
                Some(u) => self.set_files_clipboard(t, u.into_bytes()),
                None => self.set_text_clipboard(t),
            }
        }
        if let Some((mime, data)) = r.image {
            self.set_blob_clipboard(&[mime], data);
        }
        if let Some(url) = r.open {
            self.spawn(&format!("xdg-open {}", quote(&url)));
        }
        if r.paste {
            self.chat_paste(i);
        }
        if r.attach {
            self.app.chooser = Some(Want::Send);
        }
        if let Some((chat, id, name)) = r.save {
            self.app.chooser = Some(Want::Save { chat, id, name });
        }
        if let Some(p) = r.play {
            self.chat_play(p);
        }
        if let Some(rec) = r.record {
            self.chat_record(rec);
        }
    }

    /// A destination chosen for a message's file: it is saved there.
    pub(crate) fn chat_saved(&mut self, s: &mut State, chat: ChatId, id: MsgId, to: std::path::PathBuf) {
        self.chat_send(Command::SaveTo { chat, msg: id, to });
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    /// Files chosen, dropped or pasted: sent to the open chat.
    pub(crate) fn chat_attached(&mut self, s: &mut State, paths: Vec<std::path::PathBuf>) {
        for cmd in self.app.chats.send_files(paths) {
            self.chat_send(cmd);
        }
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    /// A paste or drop of `mime` data: a list of files, or an image.
    fn chat_files(&mut self, s: &mut State, mime: &str, data: &[u8]) {
        let files = match mime {
            "image/png" | "image/jpeg" => {
                let ext = if mime == "image/png" { "png" } else { "jpg" };
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let path = self.app.engine.cache_dir().join("paste").join(format!("immagine-{stamp}.{ext}"));
                match path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| std::fs::write(&path, data)) {
                    Ok(()) => vec![path],
                    Err(e) => return self.app.chats.note = Some(format!("immagine: {e}")),
                }
            }
            _ => {
                let text = String::from_utf8_lossy(data);
                let uris: Vec<String> = text.lines().map(str::trim).filter(|l| l.starts_with("file://")).map(str::to_string).collect();
                crate::bus::paths(&uris)
            }
        };
        self.chat_attached(s, files);
    }

    fn chat_drag_enter(&mut self, s: &mut State, serial: u32, offer: u32) {
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let files = self.app.ready() && self.app.chats.open.is_some() && mimes.iter().any(|m| m == "text/uri-list");
        self.send(Msg::new(offer, wl_data_offer::req::ACCEPT).uint(serial).opt_str(files.then_some("text/uri-list")));
        if files {
            self.send(Msg::new(offer, wl_data_offer::req::SET_ACTIONS).uint(1).uint(1));
        }
        self.flush();
        self.app.drop = files.then_some(offer);
        self.app.chats.dropping = files;
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    fn chat_drag_leave(&mut self, s: &mut State) {
        if let Some(offer) = self.app.drop.take() {
            self.offers.remove(&offer);
            self.send(Msg::new(offer, wl_data_offer::req::DESTROY));
            self.flush();
        }
        self.app.chats.dropping = false;
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    fn chat_drag_drop(&mut self, s: &mut State) {
        self.app.chats.dropping = false;
        if let (Some(offer), Some(w)) = (self.app.drop.take(), self.app.windows.first()) {
            let surface = w.surface;
            self.receive(offer, "text/uri-list", surface, PasteKind::Drop { dest: std::path::PathBuf::new(), action: 1, offer });
        }
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    fn chat_play(&mut self, cmd: PlayCmd) {
        if self.app.player.is_none() {
            if cmd == PlayCmd::Stop {
                return;
            }
            match Player::new() {
                Ok(p) => self.app.player = Some(p),
                Err(e) => return self.app.chats.note = Some(format!("audio: {e}")),
            }
        }
        let Some(p) = self.app.player.as_mut() else { return };
        match cmd {
            PlayCmd::Play(path) => p.play(path),
            PlayCmd::Pause => p.pause(),
            PlayCmd::Resume => p.resume(),
            PlayCmd::Seek(t) => p.seek(t),
            PlayCmd::Stop => p.stop(),
        }
    }

    fn chat_record(&mut self, cmd: RecCmd) {
        match cmd {
            RecCmd::Start => match Recorder::start(&self.app.engine.cache_dir().join("voice")) {
                Ok(r) => self.app.recorder = Some(r),
                Err(e) => {
                    self.app.chats.recording = None;
                    self.app.chats.note = Some(format!("registrazione: {e}"));
                }
            },
            RecCmd::Finish => self.app.recorder.iter().for_each(Recorder::finish),
            RecCmd::Cancel => self.app.recorder.iter().for_each(Recorder::cancel),
        }
    }

    /// The player's and the recorder's news.
    pub(crate) fn chat_sound(&mut self, s: &mut State) {
        let played = self.app.player.as_ref().map(Player::take).unwrap_or_default();
        for e in played {
            let r = self.app.chats.player_event(e);
            self.chat_react(0, r);
        }
        let recorded = self.app.recorder.as_ref().map(Recorder::take).unwrap_or_default();
        for e in recorded {
            let over = !matches!(e, crate::audio::RecordEvent::Level { .. });
            for cmd in self.app.chats.record_event(e) {
                self.chat_send(cmd);
            }
            if over {
                self.app.recorder = None;
            }
        }
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    pub(crate) fn chat_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let ctrl = m & mods::CTRL != 0;
        if ctrl && base == Some(0x77) {
            return self.chat_close(s, i);
        }
        if ctrl && base == Some(0x71) {
            self.chat_close(s, i);
            return self.chat_disconnect();
        }
        let t = &mut self.app;
        if ctrl && m & mods::SHIFT != 0 {
            if let Some((_, id)) = t.chats.caps.maintenance.iter().find(|(ch, _)| base == Some(*ch as u32)) {
                let id = *id;
                self.chat_send(Command::Custom { id, target: None });
                return;
            }
        }
        if let (Session::Screen { restart: true, .. }, true) = (&t.step, matches!(sym, key::RETURN | key::KP_ENTER)) {
            // Asked for by the person, once: a new connection.
            t.engine.stop();
            t.step = Session::Starting;
            t.error = t.engine.start().err().map(|e| format!("non parte: {e}"));
            return self.chat_damage(s, i);
        }
        if t.ready() {
            t.error = None;
            let r = t.chats.key(sym, base, text, m);
            if r.unhandled {
                return;
            }
            if let Some(cmd) = self.app.chats.typing_ping() {
                self.chat_send(cmd);
            }
            self.chat_react(i, r);
            self.chat_resize_editors(i);
            self.chat_follow(i);
            return self.chat_damage(s, i);
        }
        if matches!(sym, key::RETURN | key::KP_ENTER) {
            t.error = None;
            if let Err(e) = t.submit() {
                t.error = Some(e);
            }
            self.chat_ready(s);
            self.chat_resize_editors(i);
            return self.chat_damage(s, i);
        }
        if sym == key::ESCAPE {
            if matches!(t.step, Session::Login(_)) {
                t.error = None;
                self.chat_send(Command::Custom { id: "login-back", target: None });
                self.chat_ready(s);
            } else {
                return;
            }
            self.chat_resize_editors(i);
            return self.chat_damage(s, i);
        }
        match self.app.editor().key(sym, text, m) {
            Effect::Unhandled => return,
            Effect::Done => {}
            Effect::Copy(t) => self.set_text_clipboard(t),
            Effect::Paste => self.chat_paste(i),
        }
        self.chat_damage(s, i);
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn chat_paste(&mut self, i: usize) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            return self.app.editor().insert_text(&t);
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let has = |m: &str| mimes.iter().any(|x| x == m);
        let surface = self.app.windows[i].surface;
        let chat = self.app.ready() && self.app.chats.open.is_some();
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

    pub(crate) fn chat_pasted(&mut self, s: &mut State, surface: u32, data: &[u8]) {
        let Some(i) = self.app.index(surface) else { return };
        let text = String::from_utf8_lossy(data);
        let t = &mut self.app;
        let multiline = t.ready() && matches!(t.chats.focus, Focus::Composer | Focus::Messages);
        // The login's and the filter's fields hold one line.
        t.editor().insert_text(if multiline { &text } else { text.trim() });
        self.chat_damage(s, i);
    }

    pub(crate) fn chat_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        let ready = self.app.ready();
        if button == 0x111 && pressed && ready {
            let (x, y) = self.mouse.pos;
            self.app.chats.menu = None;
            self.app.chats.picker = None;
            let l = self.chat_layout(i);
            if let Some((id, _)) = self.chat_message_at(i, x, y) {
                self.app.chats.open_menu(id, (x as i32, y as i32));
            } else if draw::contains(l.list, x, y) {
                let c = &mut self.app.chats;
                let k = draw::list_entry_at(l.list, l.entry_h, c.list_px().round() as i32, y);
                if let Some(&at) = c.visible().get(k) {
                    let chat = c.list[at].id;
                    c.open_chat_menu(chat, (x as i32, y as i32));
                }
            }
            return self.chat_damage(s, i);
        }
        if button != 0x110 {
            return;
        }
        if !pressed {
            self.app.chats.drag_from = None;
            return self.app.editor().release();
        }
        let (x, y) = self.mouse.pos;
        if ready && !self.app.chats.caps.pages.is_empty() && draw::contains(self.chat_layout(i).stars, x, y) {
            for cmd in self.app.chats.toggle_stars() {
                self.chat_send(cmd);
            }
            return self.chat_damage(s, i);
        }
        if ready && self.app.chats.stickers.is_some() {
            let (l, ch) = (self.chat_layout(i), self.cell().1);
            let hit = self.app.chats.stickers.as_ref().and_then(|p| draw::sticker_hit(p, l.composer, ch, x, y));
            let c = &mut self.app.chats;
            let cmds = match hit {
                Some(draw::StickerHit::Pack(k)) => c.pick_pack(k),
                Some(draw::StickerHit::Item(k)) => c.send_sticker(k),
                // A click elsewhere closes the panel and then does what it would have done.
                None => {
                    c.stickers = None;
                    if draw::contains(l.sticker, x, y) {
                        return self.chat_damage(s, i);
                    }
                    Vec::new()
                }
            };
            if hit.is_some() {
                for cmd in cmds {
                    self.chat_send(cmd);
                }
                return self.chat_damage(s, i);
            }
        }
        if ready && self.app.chats.emojis.is_some() {
            let l = self.chat_layout(i);
            let hit = self.app.chats.emojis.as_ref().and_then(|p| draw::emoji_hit(p, l.composer, x, y));
            let c = &mut self.app.chats;
            match hit {
                Some(draw::EmojiHit::Tab(k)) => {
                    c.emojis = Some(crate::chatkit::draw::panels::EmojiPanel { tab: k, hover: 0 });
                    return self.chat_damage(s, i);
                }
                Some(draw::EmojiHit::Item(ch, _)) => {
                    c.emoji_insert(ch);
                    self.chat_resize_editors(i);
                    return self.chat_damage(s, i);
                }
                // A click elsewhere closes the panel and then does what it would have done.
                None => {
                    c.emojis = None;
                    if draw::contains(l.smile, x, y) {
                        return self.chat_damage(s, i);
                    }
                }
            }
        }
        if ready && self.app.chats.open.is_some() && self.app.chats.recording.is_none() && draw::contains(self.chat_layout(i).sticker, x, y) {
            for cmd in self.app.chats.toggle_stickers() {
                self.chat_send(cmd);
            }
            return self.chat_damage(s, i);
        }
        if ready && self.app.chats.open.is_some() && self.app.chats.recording.is_none() && draw::contains(self.chat_layout(i).smile, x, y) {
            self.app.chats.toggle_emojis();
            return self.chat_damage(s, i);
        }
        if ready && self.app.chats.picker.is_some() {
            let (cell, size) = (self.cell(), self.app.windows[i].size);
            let c = &mut self.app.chats;
            let items = c.picker_items();
            let p = c.picker.as_ref().unwrap();
            let r = match draw::picker_item(p.at, items.len(), size, cell, x, y) {
                Some(k) => {
                    let id = p.msg;
                    c.react(id, &items[k])
                }
                None => {
                    c.picker = None;
                    Effects::default()
                }
            };
            self.chat_react(i, r);
            return self.chat_damage(s, i);
        }
        if ready && self.app.chats.menu.is_some() {
            let (cell, size) = (self.cell(), self.app.windows[i].size);
            let c = &mut self.app.chats;
            let m = c.menu.as_ref().unwrap();
            let r = match draw::menu_item(m, size, cell, x, y) {
                Some(k) => {
                    let (id, act) = (m.msg, m.acts[k]);
                    c.menu_act(id, act)
                }
                None => {
                    c.menu = None;
                    Effects::default()
                }
            };
            self.chat_react(i, r);
            self.chat_resize_editors(i);
            self.chat_follow(i);
            return self.chat_damage(s, i);
        }
        if ready {
            // Shift extends the selection to here; any other click drops it.
            let shift = s.mods() & mods::SHIFT != 0;
            let in_view = draw::contains(self.chat_layout(i).view, x, y);
            if shift && in_view && self.app.chats.open.is_some() {
                if let Some(at) = self.chat_text_pos(i, x, y) {
                    let c = &mut self.app.chats;
                    let anchor = c.sel.map(|s| s.anchor).or(c.selected.map(|id| (id, 0))).unwrap_or(at);
                    (c.sel, c.selected, c.focus) = (Some(store::Sel { anchor, head: at }), None, Focus::Composer);
                    return self.chat_damage(s, i);
                }
            }
            self.app.chats.sel = None;
        }
        if ready && self.chat_click(i, x, y) {
            self.chat_resize_editors(i);
            self.chat_follow(i);
            return self.chat_damage(s, i);
        }
        let (rx, ry, rw, rh) = self.chat_editor_rect(i);
        if !draw::contains((rx, ry, rw, rh), x, y) {
            return;
        }
        let now = Instant::now();
        let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
        let shift = s.mods() & mods::SHIFT != 0;
        let cell = self.cell();
        self.app.editor().press(cell, x - rx as f64, y - ry as f64, shift, double);
        self.chat_damage(s, i);
    }

    /// Whether (x, y) is on the line at the top of the chat.
    fn chat_top_at(&self, i: usize, x: f64, y: f64) -> bool {
        let cell @ (cw, ch) = self.cell();
        let l = self.chat_layout(i);
        let c = &self.app.chats;
        if !draw::contains(l.view, x, y) || c.top_line().is_none() {
            return false;
        }
        let rows = draw::rows(c, (l.view.2 / cw).max(1) as usize, cell);
        let pos = draw::scroll_offset(c, rows.len(), l.view.3, ch);
        draw::row_at(rows.len(), pos, l.view, ch, y, false).is_some_and(|k| rows[k].top)
    }

    /// The message under (x, y) in the view, and its row there.
    fn chat_message_at(&self, i: usize, x: f64, y: f64) -> Option<(MsgId, draw::Row)> {
        let cell @ (cw, ch) = self.cell();
        let l = self.chat_layout(i);
        if !draw::contains(l.view, x, y) {
            return None;
        }
        let c = &self.app.chats;
        let mut rows = draw::rows(c, (l.view.2 / cw).max(1) as usize, cell);
        let pos = draw::scroll_offset(c, rows.len(), l.view.3, ch);
        let k = draw::row_at(rows.len(), pos, l.view, ch, y, false)?;
        let row = rows.swap_remove(k);
        Some((row.msg?, row))
    }

    /// The message and the byte of its text nearest (x, y), the point kept
    /// inside the view: where a selection begins or reaches.
    fn chat_text_pos(&self, i: usize, x: f64, y: f64) -> Option<(MsgId, usize)> {
        let cell @ (cw, ch) = self.cell();
        let l = self.chat_layout(i);
        let c = &self.app.chats;
        let rows = draw::rows(c, (l.view.2 / cw).max(1) as usize, cell);
        if rows.is_empty() {
            return None;
        }
        let pos = draw::scroll_offset(c, rows.len(), l.view.3, ch);
        let k = draw::row_at(rows.len(), pos, l.view, ch, y, true)?;
        let at = (k..rows.len()).find(|j| rows[*j].msg.is_some()).or_else(|| (0..k).rev().find(|j| rows[*j].msg.is_some()))?;
        let (row, id) = (&rows[at], rows[at].msg?);
        let len = c.message(id)?.body.text.len();
        let col = (x - (l.view.0 + row.indent as i32 * cw) as f64) / cw as f64;
        let before_text = rows.iter().position(|r| r.msg == Some(id) && r.text.is_some()).is_none_or(|t| at < t);
        Some((id, if at < k { len } else { row.offset_at(col.max(0.0)).unwrap_or(if before_text { 0 } else { len }) }))
    }

    /// A click on the chat list or the messages; false when it is for an
    /// editor (the composer gets the focus first).
    fn chat_click(&mut self, i: usize, x: f64, y: f64) -> bool {
        let cw = self.cell().0;
        let l = self.chat_layout(i);
        if let Some(k) = l.rail_items.iter().position(|r| draw::contains(*r, x, y)) {
            self.app.chats.set_folder(k);
            return true;
        }
        if self.app.chats.open.is_some() && self.app.chats.found.is_none() && self.app.chats.away_from_bottom() && draw::contains(draw::jump_rect(l.view), x, y) {
            for cmd in self.app.chats.jump_bottom() {
                self.chat_send(cmd);
            }
            return true;
        }
        if draw::contains(l.list, x, y) {
            let c = &mut self.app.chats;
            let k = draw::list_entry_at(l.list, l.entry_h, c.list_px().round() as i32, y);
            let shown = c.visible();
            if let Some(&at) = shown.get(k) {
                let to = c.list[at].id;
                let mut cmds = Vec::new();
                if let Some((from, ids)) = c.forward.take() {
                    c.note = Some(format!("inoltrato a {}", c.list[at].title));
                    cmds.push(Command::Forward { from, msgs: ids, to });
                }
                (c.focus, c.filter) = (Focus::Composer, Editor::new());
                cmds.extend(c.open_chat(to));
                for cmd in cmds {
                    self.chat_send(cmd);
                }
            }
            return true;
        }
        if draw::contains(l.filter, x, y) {
            if self.app.chats.focus != Focus::Filter {
                self.app.chats.focus_filter();
            }
            return false;
        }
        if l.search.is_some_and(|r| draw::contains(r, x, y)) {
            self.app.chats.focus = Focus::Search;
            return false;
        }
        if self.app.chats.open.is_some() && draw::contains(l.attach, x, y) {
            self.app.chooser = Some(Want::Send);
            return true;
        }
        if self.app.chats.open.is_some() && draw::contains(l.action, x, y) {
            let r = self.app.chats.action_button();
            self.chat_react(i, r);
            return true;
        }
        if l.cancel.is_some_and(|r| draw::contains(r, x, y)) {
            let r = self.app.chats.record_cancel();
            self.chat_react(i, r);
            return true;
        }
        if l.pinned.is_some_and(|r| draw::contains(r, x, y)) {
            let c = &mut self.app.chats;
            if let Some(id) = c.open.and_then(|o| c.pinned.get(&o)?.as_ref().map(|m| m.id)) {
                c.jump_to(id);
            }
            return true;
        }
        if draw::contains(l.view, x, y) {
            if self.chat_top_at(i, x, y) {
                if let Some((_, Some(id))) = self.app.chats.top_line() {
                    let target = self.app.chats.open.map(Target::Chat);
                    self.chat_send(Command::Custom { id, target });
                }
                return true;
            }
            let pos = self.chat_text_pos(i, x, y);
            if let Some((id, row)) = self.chat_message_at(i, x, y) {
                let col = ((x - l.view.0 as f64) / cw as f64).max(0.0) as usize;
                let rel = (x - (l.view.0 + row.indent as i32 * cw) as f64) as i32;
                if let Some(chip) = col.checked_sub(row.indent).and_then(|col| row.chip_at(col)) {
                    let r = self.app.chats.react(id, &chip.emoji);
                    self.chat_react(i, r);
                    return true;
                }
                let cell = self.cell();
                let c = &mut self.app.chats;
                if row.audio {
                    let r = match draw::audio_hit(&row, rel, cell) {
                        Some(draw::AudioHit::Seek(f)) => c.seek_audio(id, f),
                        Some(draw::AudioHit::Button) => c.toggle_audio(id),
                        None => Effects::default(),
                    };
                    self.chat_react(i, r);
                    return true;
                }
                if row.top {
                    return true;
                }
                let url = col.checked_sub(row.indent).and_then(|col| row.link_at(col)).and_then(|k| c.message(id)?.body.links.get(k)).map(|a| a.url.clone());
                let r = match (url, row.picture) {
                    (Some(url), _) => Effects { open: Some(url), ..Effects::default() },
                    (None, Some(_)) => c.act(id, store::Act::Open),
                    (None, None) if row.file => c.act(id, store::Act::Open),
                    _ => {
                        (c.selected, c.focus, c.confirm) = (Some(id), Focus::Messages, None);
                        if let Some(at) = pos.filter(|_| row.text.is_some()) {
                            let now = Instant::now();
                            let n = if self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400)) { self.mouse.clicks.0 % 3 + 1 } else { 1 };
                            self.mouse.clicks = (n, Some(now));
                            let c = &mut self.app.chats;
                            match n {
                                1 => c.drag_from = Some(at),
                                _ => {
                                    let span = if n == 2 { c.word_at(id, at.1) } else { (0, c.message(id).map_or(0, |m| m.body.text.len())) };
                                    (c.sel, c.selected, c.focus) = (Some(store::Sel { anchor: (id, span.0), head: (id, span.1) }), None, Focus::Composer);
                                }
                            }
                        }
                        Effects::default()
                    }
                };
                self.chat_react(i, r);
            }
            return true;
        }
        let c = &mut self.app.chats;
        if draw::contains(l.composer, x, y) && c.focus != Focus::Composer {
            (c.focus, c.selected) = (Focus::Composer, None);
        }
        false
    }

    pub(crate) fn chat_motion(&mut self, s: &mut State, i: usize) {
        let (x, y) = self.mouse.pos;
        if let Some(p) = &self.app.chats.stickers {
            let (composer, ch) = (self.chat_layout(i).composer, self.cell().1);
            if let Some(draw::StickerHit::Item(k)) = draw::sticker_hit(p, composer, ch, x, y) {
                if p.hover != k {
                    self.app.chats.stickers.as_mut().unwrap().hover = k;
                    self.chat_damage(s, i);
                }
            }
            return;
        }
        if self.app.chats.emojis.is_some() {
            let composer = self.chat_layout(i).composer;
            let hit = self.app.chats.emojis.as_ref().and_then(|p| draw::emoji_hit(p, composer, x, y));
            if let (Some(draw::EmojiHit::Item(_, k)), Some(p)) = (hit, self.app.chats.emojis.as_mut()) {
                if p.hover != k {
                    p.hover = k;
                    self.chat_damage(s, i);
                }
            }
            return;
        }
        if let Some(p) = &self.app.chats.picker {
            let n = self.app.chats.picker_items().len();
            if let Some(k) = draw::picker_item(p.at, n, self.app.windows[i].size, self.cell(), x, y) {
                if k != p.hover {
                    self.app.chats.picker.as_mut().unwrap().hover = k;
                    self.chat_damage(s, i);
                }
            }
            return;
        }
        if let Some(m) = &self.app.chats.menu {
            let hover = draw::menu_item(m, self.app.windows[i].size, self.cell(), x, y);
            if hover != m.hover {
                self.app.chats.menu.as_mut().unwrap().hover = hover;
                self.chat_damage(s, i);
            }
            return;
        }
        if let Some(from) = self.app.chats.drag_from.filter(|_| self.mouse.buttons & 1 != 0) {
            let view = self.chat_layout(i).view;
            if y < view.1 as f64 {
                self.app.chats.scroll_by(1);
            } else if y > (view.1 + view.3) as f64 {
                self.app.chats.scroll_by(-1);
            }
            if let Some(at) = self.chat_text_pos(i, x, y) {
                let c = &mut self.app.chats;
                c.sel = (at != from).then_some(store::Sel { anchor: from, head: at });
                if c.sel.is_some() {
                    (c.selected, c.focus) = (None, Focus::Composer);
                }
            }
            return self.chat_damage(s, i);
        }
        if self.mouse.buttons & 1 == 0 {
            return;
        }
        let (rx, ry, _, _) = self.chat_editor_rect(i);
        let cell = self.cell();
        if self.app.editor().drag(cell, x - rx as f64, y - ry as f64) {
            self.chat_damage(s, i);
        }
    }

    /// The wheel over the list or the messages moves their glides (`dy`
    /// positive: down; pixels when `precise`, else notches). False when the
    /// pointer is over something else.
    fn chat_scroll(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        let (x, y) = self.mouse.pos;
        let (l, ch) = (self.chat_layout(i), self.cell().1);
        let (over_list, over_view) = (draw::contains(l.list, x, y), draw::contains(l.view, x, y));
        if !over_list && !over_view {
            return false;
        }
        let c = &mut self.app.chats;
        c.menu = None;
        c.settle_scroll();
        let before = c.scroll;
        if over_list {
            c.listed.wheel(dy, precise, (2 * l.entry_h) as f32);
        } else {
            c.msgs.wheel(-dy, precise, (3 * ch) as f32);
        }
        c.mirror_scroll();
        let moved = c.scroll != before;
        let now = Instant::now();
        if self.app.frame.is_none_or(|t| now.duration_since(t) > Duration::from_millis(50)) {
            self.app.frame = Some(now);
        }
        if moved {
            self.chat_scrolled(i);
        }
        self.chat_damage(s, i);
        self.arm();
        true
    }

    /// The messages' rows in view changed by scrolling: what came into view
    /// is asked for (the selection stays where it was put, not pulled back).
    fn chat_scrolled(&mut self, i: usize) {
        let selected = self.app.chats.selected.take();
        self.chat_follow(i);
        self.app.chats.selected = selected;
    }

    /// One frame of the glides, from the timer.
    fn chat_glide(&mut self, s: &mut State) {
        let now = Instant::now();
        let dt = self.app.frame.map_or(chatui::FRAME, |t| now.duration_since(t)).min(Duration::from_millis(50));
        self.app.frame = Some(now);
        let before = self.app.chats.scroll;
        self.app.chats.advance(dt);
        if self.app.chats.scroll != before && !self.app.windows.is_empty() {
            self.chat_scrolled(0);
        }
        if !self.app.windows.is_empty() {
            self.chat_damage(s, 0);
        }
    }

    pub(crate) fn chat_wheel_px(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        self.app.ready() && self.chat_scroll(s, i, dy, precise)
    }

    pub(crate) fn chat_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        let (x, y) = self.mouse.pos;
        if self.app.ready() {
            let (l, ch) = (self.chat_layout(i), self.cell().1);
            let c = &mut self.app.chats;
            c.menu = None;
            if c.stickers.is_some() {
                let ((px, py, pw, ph), _, shown) = draw::sticker_rect(l.composer, ch);
                if draw::contains((px, py, pw, ph), x, y) {
                    let cmds = if x < (px + draw::PACKS_W + PAD) as f64 {
                        let max = c.packs().len().saturating_sub(shown);
                        let p = c.stickers.as_mut().unwrap();
                        p.list_top = (p.list_top as isize + steps as isize * 2).clamp(0, max as isize) as usize;
                        Vec::new()
                    } else {
                        c.scroll_stickers(steps as isize)
                    };
                    for cmd in cmds {
                        self.chat_send(cmd);
                    }
                    return self.chat_damage(s, i);
                }
            }
            if self.chat_scroll(s, i, steps as f64, false) {
                return;
            }
            if !draw::contains(l.composer, x, y) {
                return;
            }
            self.app.chats.composer.wheel(steps);
            return self.chat_damage(s, i);
        }
        self.app.editor().wheel(steps);
        self.chat_damage(s, i);
    }

    pub(crate) fn draw_chat(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let login = self.chat_login_rect(i);
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::sized(crate::chatui::SMALL_POINTS);
        }
        let Some(g) = g.as_mut() else { return };
        let t = &self.app;
        let size = t.windows[i].size;
        let ch = g.cell.1;
        c.fill(0, 0, size.0, size.1, theme::BG);
        if t.ready() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            return draw::draw(c, g, &t.chats, size, t.error.as_deref(), focused, now);
        }
        match &t.step {
            Session::Qr(code) => return super::draw::login::pairing(c, g, code, E::SKIN.pairing, size),
            Session::Screen { lines, .. } => return super::draw::login::say(c, g, lines, size),
            _ => {}
        }
        let (x, y, fw, fh) = login;
        let room = (fw / g.cell.0.max(1)) as usize;
        let (ask, help) = t.prompt();
        g.draw_text(c, (x, y - 2 * ch - 12), E::SKIN.title, room, theme::FG, true);
        g.draw_text(c, (x, y - ch - 4), &ask, room, theme::FG, false);
        if matches!(t.step, Session::Starting) {
            if let Some(e) = &t.error {
                g.draw_text(c, (x, y), e, room, theme::ERROR, false);
            }
            return;
        }
        t.field.draw(c, g, (x, y, fw, fh), focused, "");
        g.draw_text(c, (x, y + fh + 4), &help, room, theme::DIM, false);
        if let Some(e) = &t.error {
            g.draw_text(c, (x, y + fh + ch + 8), e, room, theme::ERROR, false);
        }
    }
}

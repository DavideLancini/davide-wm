//! tg, the Telegram client. Its one window walks through the login (the
//! app's api_id and api_hash once, then phone, code, password), then shows
//! the chats (`chats.rs` for the state and keys, `draw.rs` for the view).
//! The connection is the `tg` crate's: once logged in it outlives the
//! window, keeping the chats and notifying what arrives, until Ctrl+Q.
//! `davide-tg` runs it, with its bus service in `service.rs`.

mod chats;
pub mod engine;
pub(crate) mod draw;
pub(crate) use crate::chatkit::emojis;
pub mod service;

use std::time::{Duration, Instant};

use ::tg::{ChatId, Cmd, Event};
use wire::*;

use crate::audio::{Player, Recorder};
use crate::client::{quote, Client, PasteKind, Program, State};
use crate::canvas::Canvas;
use crate::chatui;
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};
use crate::theme;
use chats::{Chats, Focus, PlayCmd, Reaction, RecCmd};

const APP_ID: &str = "davide-tg";
const TITLE: &str = "Telegram";
/// The notifications' app name.
const APP_NAME: &str = "Telegram Beta";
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

/// Where the window is in the login.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The back end has not said yet.
    Starting,
    ApiId,
    /// The api_hash, after this api_id.
    ApiHash(i32),
    Connecting,
    Phone,
    Code,
    Password(Option<String>),
    /// Logged in as this name: the chats.
    Ready(String),
}

pub struct Window {
    pub surface: u32,
    xdg: u32,
    toplevel: u32,
    size: (i32, i32),
    pending: (i32, i32),
}

/// A desktop notification to show or take back; the key stands for a chat.
pub enum Notice {
    Show { key: u64, app: &'static str, entry: &'static str, title: String, body: String },
    Withdraw(u64),
}

pub struct Tg {
    pub windows: Vec<Window>,
    backend: Option<::tg::Tg>,
    step: Step,
    /// The login step's field.
    field: Editor,
    /// The last command's failure, until the next one.
    error: Option<String>,
    chats: Chats,
    /// When the glides last moved, for the next frame's time step.
    frame: Option<Instant>,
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
}

impl Default for Tg {
    fn default() -> Tg {
        Tg { windows: Vec::new(), backend: None, step: Step::Starting, field: Editor::new(), error: None, chats: Chats::new(), frame: None, notified: Vec::new(), notices: Vec::new(), player: None, recorder: None, chooser: None, drop: None }
    }
}

impl Tg {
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

/// What the file chooser is wanted for.
#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    /// Files to send to the open chat.
    Send,
    /// A destination for a message's file: chat, message, the name to offer.
    Save { chat: ChatId, id: i32, name: String },
}

/// The tg window, asked for.
pub struct Open;

impl Program for Tg {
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
        !self.windows.is_empty() || (self.backend.is_some() && matches!(self.step, Step::Ready(_)))
    }

    fn request(c: &mut Client<Tg>, _: Open) {
        c.open_tg();
    }

    /// The folder tab and the open chat.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}", self.chats.folder.map_or(0, |f| f + 1), self.chats.open.map_or(0, |c| c.bot_api_dialog_id_unchecked())))
    }

    fn restore(c: &mut Client<Tg>, state: &str) {
        let (tab, chat) = state.split_once('\n').unwrap_or((state, "0"));
        c.open_tg();
        c.app.chats.tab = tab.parse().ok().filter(|k| *k > 0);
        if let Some(chat) = chat.parse().ok().and_then(ChatId::from_bot_api_dialog_id) {
            for cmd in c.app.chats.open_chat(chat) {
                c.tg_send(cmd);
            }
        }
    }

    fn configure(c: &mut Client<Tg>, s: &mut State, i: usize, serial: u32) {
        c.tg_configure(s, i, serial);
    }

    fn close(c: &mut Client<Tg>, s: &mut State, i: usize) {
        c.tg_close(s, i);
    }

    fn key(c: &mut Client<Tg>, s: &mut State, i: usize, code: u32) {
        c.tg_key(s, i, code);
    }

    fn button(c: &mut Client<Tg>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.tg_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Tg>, s: &mut State, i: usize) {
        c.tg_motion(s, i);
    }

    fn wheel(c: &mut Client<Tg>, s: &mut State, i: usize, steps: i32) {
        c.tg_wheel(s, i, steps);
    }

    fn wheel_px(c: &mut Client<Tg>, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        c.tg_wheel_px(s, i, dy, precise)
    }

    fn pointer_left(c: &mut Client<Tg>) {
        if !c.app.windows.is_empty() {
            c.app.editor().release();
        }
    }

    fn draw(c: &Client<Tg>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_tg(canvas, surface, focused);
    }

    fn active(c: &mut Client<Tg>, _i: usize, active: bool) {
        c.tg_active(active);
    }

    /// Once a second while someone is typing, to forget them in time.
    fn tick_every(&self) -> Option<Duration> {
        if self.chats.scrolling() {
            return Some(chatui::FRAME);
        }
        if self.chats.read_waiting() {
            return Some(Duration::from_millis(250));
        }
        (!self.chats.typing.is_empty()).then_some(Duration::from_secs(1))
    }

    fn tick(c: &mut Client<Tg>, s: &mut State) {
        if c.app.chats.scrolling() {
            c.tg_glide(s);
        }
        for cmd in c.app.chats.flush_read(Instant::now()) {
            c.tg_send(cmd);
        }
        if c.app.chats.expire_typing(Instant::now()) && !c.app.windows.is_empty() {
            c.tg_damage(s, 0);
        }
    }

    /// The wake-up pipes of the back end, the player and the recorder.
    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        let sound = self.player.as_ref().map(Player::fd).into_iter().chain(self.recorder.as_ref().map(Recorder::fd));
        self.backend.as_ref().map(::tg::Tg::fd).into_iter().chain(sound).collect()
    }

    fn fd_ready(c: &mut Client<Tg>, s: &mut State, fd: std::os::fd::RawFd) {
        if c.app.player.as_ref().is_some_and(|p| p.fd() == fd) || c.app.recorder.as_ref().is_some_and(|r| r.fd() == fd) {
            return c.tg_sound(s);
        }
        c.tg_ready(s);
    }

    fn pasted(c: &mut Client<Tg>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        match kind {
            PasteKind::Text => c.tg_pasted(s, surface, data),
            PasteKind::Drop { offer, .. } => {
                c.send(Msg::new(offer, wl_data_offer::req::FINISH));
                c.send(Msg::new(offer, wl_data_offer::req::DESTROY));
                c.offers.remove(&offer);
                c.flush();
                c.tg_files(s, "text/uri-list", data);
            }
            PasteKind::Files(mime) => c.tg_files(s, &mime, data),
        }
    }

    fn drag_enter(c: &mut Client<Tg>, s: &mut State, serial: u32, _surface: u32, _pos: (f64, f64), offer: u32) {
        c.tg_drag_enter(s, serial, offer);
    }

    fn drag_leave(c: &mut Client<Tg>, s: &mut State) {
        c.tg_drag_leave(s);
    }

    fn drag_drop(c: &mut Client<Tg>, s: &mut State) {
        c.tg_drag_drop(s);
    }
}

impl Tg {
    fn editor(&mut self) -> &mut Editor {
        match self.step {
            Step::Ready(_) => self.chats.editor(),
            _ => &mut self.field,
        }
    }

    fn set_step(&mut self, step: Step) {
        if step == self.step {
            return;
        }
        self.field = if matches!(step, Step::Password(_)) { Editor::secret() } else { Editor::new() };
        if matches!(step, Step::Ready(_)) {
            self.error = None;
        }
        self.step = step;
    }

    /// The line asking for the step's field, and the one under it.
    fn prompt(&self) -> (String, String) {
        let (ask, help) = match &self.step {
            Step::Starting | Step::Connecting => ("Connessione a Telegram…", ""),
            Step::ApiId => ("api_id dell'app", "da my.telegram.org → API development tools, una volta sola"),
            Step::ApiHash(_) => ("api_hash dell'app", "Esc per tornare all'api_id"),
            Step::Phone => ("Numero di telefono", "con il prefisso, es. +39 333 1234567"),
            Step::Code => ("Codice di accesso", "arrivato su Telegram (o per SMS); Esc per cambiare numero"),
            Step::Password(_) => ("Password della verifica in due passaggi", "Esc per cambiare numero"),
            Step::Ready(_) => ("", ""),
        };
        let help = match &self.step {
            Step::Password(Some(hint)) => format!("suggerimento: {hint}; {help}"),
            _ => help.to_string(),
        };
        (ask.to_string(), help)
    }

    /// The command for the step's field, or why it is not one yet.
    fn submit(&mut self) -> Result<Option<Cmd>, String> {
        let text = self.field.text().trim().to_string();
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some(match self.step {
            Step::ApiId => {
                let id = text.parse().map_err(|_| "l'api_id è un numero".to_string())?;
                self.set_step(Step::ApiHash(id));
                return Ok(None);
            }
            Step::ApiHash(id) => {
                if text.len() != 32 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err("l'api_hash ha 32 cifre esadecimali".into());
                }
                Cmd::Api { id, hash: text }
            }
            Step::Phone => {
                let phone: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
                if !phone.starts_with('+') || phone.len() < 6 || !phone[1..].chars().all(|c| c.is_ascii_digit()) {
                    return Err("il numero va scritto con il prefisso, es. +39…".into());
                }
                Cmd::Phone(phone)
            }
            Step::Code => Cmd::Code(text.chars().filter(char::is_ascii_digit).collect()),
            // Spaces may be part of a password: not trimmed.
            Step::Password(_) => Cmd::Password(self.field.text().to_string()),
            _ => return Ok(None),
        }))
    }
}

impl Client<Tg> {
    /// The tg window; there is only ever one.
    pub fn open_tg(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if self.app.backend.is_none() {
            self.app.error = self.start_tg().err().map(|e| format!("non parte: {e}"));
            self.app.step = if self.app.error.is_some() { Step::Connecting } else { Step::Starting };
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    #[cfg(not(test))]
    fn start_tg(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::tg::Tg::start(::tg::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_tg(&mut self) -> std::io::Result<()> {
        Ok(())
    }


    /// The login field's box: one line, in a column centred in the window.
    fn tg_login_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        let (cw, ch) = self.cell();
        let (w, h) = self.app.windows[i].size;
        let width = (LOGIN_COLS * cw).min(w - 2 * PAD);
        let top = (h / 3).max(PAD + 3 * ch);
        ((w - width) / 2, top, width, ch + 4)
    }

    fn tg_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app.chats, self.app.windows[i].size, self.cell())
    }

    /// The box of the editor the keys type into.
    fn tg_editor_rect(&self, i: usize) -> (i32, i32, i32, i32) {
        if !matches!(self.app.step, Step::Ready(_)) {
            return self.tg_login_rect(i);
        }
        let l = self.tg_layout(i);
        match self.app.chats.focus {
            Focus::Filter => l.filter,
            Focus::Search => l.search.unwrap_or(l.composer),
            _ => l.composer,
        }
    }

    fn tg_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.tg_layout(i);
        let c = &mut self.app.chats;
        let (cols, rows) = Editor::cells_in(cell, l.composer.2, l.composer.3);
        c.composer.set_size(cols, rows);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        c.filter.set_size(cols, rows);
        if let Some(f) = l.search {
            let (cols, rows) = Editor::cells_in(cell, f.2, f.3);
            c.find.set_size(cols, rows);
        }
        let (_, _, lw, lh) = self.tg_login_rect(i);
        let (cols, rows) = Editor::cells_in(cell, lw, lh);
        self.app.field.set_size(cols, rows);
    }

    /// After a change of the chats: the selection and the open chat kept in
    /// view, the scroll within bounds, the page before asked for when the
    /// top shows, the pictures on screen asked for.
    fn tg_follow(&mut self, i: usize) {
        if self.app.windows[i].size.0 <= 0 {
            return;
        }
        let cell @ (cw, ch) = self.cell();
        let l = self.tg_layout(i);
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
        let shown: Vec<i32> = visible.iter().filter(|r| r.picture.is_some()).filter_map(|r| r.msg).collect();
        let mut cmds = c.want_pictures(shown);
        // What is in view is read; the end of a window in the middle of the chat is near.
        let newest_seen = visible.iter().filter_map(|r| r.msg).filter(|id| c.message(*id).is_some_and(|m| !m.out && !m.service)).max();
        cmds.extend(c.read_visible(newest_seen, Instant::now()));
        if pos <= 2 * l.view.3 {
            cmds.extend(c.newer());
        }
        cmds.extend(c.want_extras());
        let top = c.list_top.min(listed.len().saturating_sub(1));
        let entries = (l.list.3 / l.entry_h).max(1) as usize + 2;
        let mut faces: Vec<::tg::ChatId> = listed.iter().skip(top).take(entries).map(|i| c.list[*i].id).collect();
        faces.extend(c.open);
        faces.extend(visible.iter().filter_map(|r| r.avatar));
        cmds.extend(c.want_avatars(faces));
        if first == 0 && pos + ch >= (n as i32 * ch - l.view.3).max(0) {
            cmds.extend(c.older());
        }
        for cmd in cmds {
            self.tg_send(cmd);
        }
        if self.app.chats.scrolling() {
            self.arm();
        }
    }

    pub(crate) fn tg_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (80 * cell.0, 30 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.tg_resize_editors(i);
        if matches!(self.app.step, Step::Ready(_)) {
            self.tg_follow(i);
        }
        self.ack_configure(s, xdg, surface, serial);
    }

    /// Closes the window; once logged in, the connection stays.
    pub(crate) fn tg_close(&mut self, s: &mut State, i: usize) {
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        let c = &mut self.app.chats;
        (c.active, c.menu) = (false, None);
        if c.recording.is_some() {
            let r = c.record_cancel();
            self.tg_react(0, r);
        }
        if !matches!(self.app.step, Step::Ready(_)) {
            self.tg_disconnect();
        }
    }

    /// Ends the connection; the next window starts from the login.
    fn tg_disconnect(&mut self) {
        let keys = 0..self.app.notified.len() as u64;
        self.app.notices.extend(keys.map(Notice::Withdraw));
        self.app = Tg { windows: std::mem::take(&mut self.app.windows), notices: std::mem::take(&mut self.app.notices), ..Tg::default() };
    }

    fn tg_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    /// The back end's news: each step replaces the window's; the chats'
    /// events go to them.
    pub(crate) fn tg_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        for e in b.take() {
            self.tg_event(e);
        }
        for n in std::mem::take(&mut self.app.chats.notices) {
            let key = self.app.key_of(n.chat);
            self.app.notices.push(Notice::Show { key, app: APP_NAME, entry: APP_ID, title: n.title, body: n.body });
        }
        if !self.app.chats.typing.is_empty() {
            self.arm();
        }
        if self.app.windows.is_empty() {
            return;
        }
        self.tg_resize_editors(0);
        if matches!(self.app.step, Step::Ready(_)) {
            self.tg_follow(0);
        }
        self.tg_damage(s, 0);
    }

    fn tg_event(&mut self, e: Event) {
        let t = &mut self.app;
        match e {
            Event::NeedApi => t.set_step(Step::ApiId),
            Event::Connecting => t.set_step(Step::Connecting),
            Event::NeedPhone => t.set_step(Step::Phone),
            Event::NeedCode => t.set_step(Step::Code),
            Event::NeedPassword { hint } => t.set_step(Step::Password(hint)),
            Event::Ready { name } => {
                if !matches!(t.step, Step::Ready(_)) {
                    let active = t.chats.active;
                    t.chats = Chats::new();
                    t.chats.active = active;
                }
                t.set_step(Step::Ready(name));
            }
            Event::Error(e) => {
                let copy = t.chats.copy_progress(None, Err(e.clone()));
                t.error = Some(e);
                if let Some(r) = copy {
                    self.tg_react(0, r);
                }
            }
            Event::Downloaded { chat, id, path } => {
                if t.chats.dropped.remove(&(chat, id)) {
                    return;
                }
                if let Some(r) = t.chats.copy_progress(Some((chat, id)), Ok(path.clone())) {
                    return self.tg_react(0, r);
                }
                let follow = t.chats.follow.remove(&(chat, id));
                if t.chats.take_loading(chat, id, &path) {
                    return self.tg_play(PlayCmd::Play(path));
                }
                t.chats.note = None;
                let shown = quote(&path.to_string_lossy());
                match follow.unwrap_or(chats::Follow::Open) {
                    chats::Follow::Open => self.spawn(&format!("xdg-open {shown}")),
                    chats::Follow::Show => self.spawn(&format!("davide-wm msg files {shown}")),
                    chats::Follow::CopyPath => {
                        self.set_text_clipboard(path.to_string_lossy().into_owned());
                        self.app.chats.note = Some("percorso copiato".into());
                    }
                    chats::Follow::CopyImage => {
                        let mime = if path.extension().is_some_and(|e| e == "png") { "image/png" } else { "image/jpeg" };
                        match std::fs::read(&path) {
                            Ok(data) => self.set_blob_clipboard(&[mime], data),
                            Err(e) => self.app.error = Some(format!("{}: {e}", path.display())),
                        }
                    }
                }
            }
            e => {
                for cmd in t.chats.apply(e) {
                    self.tg_send(cmd);
                }
            }
        }
    }

    pub(crate) fn tg_active(&mut self, active: bool) {
        for cmd in self.app.chats.set_active(active) {
            self.tg_send(cmd);
        }
        if active && !self.app.windows.is_empty() && matches!(self.app.step, Step::Ready(_)) {
            self.tg_follow(0);
        }
    }

    /// A chat read takes its notification back.
    fn tg_send(&mut self, cmd: Cmd) {
        if let Cmd::Read(chat) = &cmd {
            if let Some(k) = self.app.notified.iter().position(|c| c == chat) {
                self.app.notices.push(Notice::Withdraw(k as u64));
            }
        }
        if let Some(b) = &self.app.backend {
            b.send(cmd);
        }
    }

    /// A notification was clicked: its chat, in the window.
    pub fn tg_notice(&mut self, s: &mut State, key: u64) {
        let Some(&chat) = self.app.notified.get(key as usize) else { return };
        self.request(Open);
        let c = &mut self.app.chats;
        (c.focus, c.selected, c.menu) = (Focus::Composer, None, None);
        for cmd in c.open_chat(chat) {
            self.tg_send(cmd);
        }
        if !self.app.windows.is_empty() {
            self.tg_follow(0);
            self.tg_damage(s, 0);
        }
    }

    /// What a key or a click did: commands, the clipboard, the browser.
    fn tg_react(&mut self, i: usize, r: Reaction) {
        for cmd in r.cmds {
            self.tg_send(cmd);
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
            self.tg_paste(i);
        }
        if r.attach {
            self.app.chooser = Some(Want::Send);
        }
        if let Some((chat, id, name)) = r.save {
            self.app.chooser = Some(Want::Save { chat, id, name });
        }
        if let Some(p) = r.play {
            self.tg_play(p);
        }
        if let Some(rec) = r.record {
            self.tg_record(rec);
        }
    }

    /// A destination chosen for a message's file: it is saved there.
    pub(crate) fn tg_saved(&mut self, s: &mut State, chat: ChatId, id: i32, to: std::path::PathBuf) {
        self.tg_send(Cmd::Save { chat, id, to });
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    /// Files chosen, dropped or pasted: sent to the open chat.
    pub(crate) fn tg_attached(&mut self, s: &mut State, paths: Vec<std::path::PathBuf>) {
        for cmd in self.app.chats.send_files(paths) {
            self.tg_send(cmd);
        }
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    /// A paste or drop of `mime` data: a list of files, or an image.
    fn tg_files(&mut self, s: &mut State, mime: &str, data: &[u8]) {
        let files = match mime {
            "image/png" | "image/jpeg" => {
                let ext = if mime == "image/png" { "png" } else { "jpg" };
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let path = ::tg::cache().join("paste").join(format!("immagine-{stamp}.{ext}"));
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
        self.tg_attached(s, files);
    }

    fn tg_drag_enter(&mut self, s: &mut State, serial: u32, offer: u32) {
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let files = matches!(self.app.step, Step::Ready(_)) && self.app.chats.open.is_some() && mimes.iter().any(|m| m == "text/uri-list");
        self.send(Msg::new(offer, wl_data_offer::req::ACCEPT).uint(serial).opt_str(files.then_some("text/uri-list")));
        if files {
            self.send(Msg::new(offer, wl_data_offer::req::SET_ACTIONS).uint(1).uint(1));
        }
        self.flush();
        self.app.drop = files.then_some(offer);
        self.app.chats.dropping = files;
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    fn tg_drag_leave(&mut self, s: &mut State) {
        if let Some(offer) = self.app.drop.take() {
            self.offers.remove(&offer);
            self.send(Msg::new(offer, wl_data_offer::req::DESTROY));
            self.flush();
        }
        self.app.chats.dropping = false;
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    fn tg_drag_drop(&mut self, s: &mut State) {
        self.app.chats.dropping = false;
        if let (Some(offer), Some(w)) = (self.app.drop.take(), self.app.windows.first()) {
            let surface = w.surface;
            self.receive(offer, "text/uri-list", surface, PasteKind::Drop { dest: std::path::PathBuf::new(), action: 1, offer });
        }
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    fn tg_play(&mut self, cmd: PlayCmd) {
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

    fn tg_record(&mut self, cmd: RecCmd) {
        match cmd {
            RecCmd::Start => match Recorder::start(&::tg::cache().join("voice")) {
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
    pub(crate) fn tg_sound(&mut self, s: &mut State) {
        let played = self.app.player.as_ref().map(Player::take).unwrap_or_default();
        for e in played {
            let r = self.app.chats.player_event(e);
            self.tg_react(0, r);
        }
        let recorded = self.app.recorder.as_ref().map(Recorder::take).unwrap_or_default();
        for e in recorded {
            let over = !matches!(e, crate::audio::RecordEvent::Level { .. });
            for cmd in self.app.chats.record_event(e) {
                self.tg_send(cmd);
            }
            if over {
                self.app.recorder = None;
            }
        }
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    pub(crate) fn tg_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let ctrl = m & mods::CTRL != 0;
        if ctrl && base == Some(0x77) {
            return self.tg_close(s, i);
        }
        if ctrl && base == Some(0x71) {
            self.tg_close(s, i);
            return self.tg_disconnect();
        }
        let t = &mut self.app;
        if matches!(t.step, Step::Ready(_)) {
            if ctrl && m & mods::SHIFT != 0 && base == Some(0x6c) {
                self.tg_send(Cmd::LogOut);
                return;
            }
            t.error = None;
            let r = t.chats.key(sym, base, text, m);
            if r.unhandled {
                return;
            }
            if let Some(cmd) = self.app.chats.typing_ping() {
                self.tg_send(cmd);
            }
            self.tg_react(i, r);
            self.tg_resize_editors(i);
            self.tg_follow(i);
            return self.tg_damage(s, i);
        }
        if matches!(sym, key::RETURN | key::KP_ENTER) {
            t.error = None;
            match t.submit() {
                Ok(Some(cmd)) => self.tg_send(cmd),
                Ok(None) => {}
                Err(e) => t.error = Some(e),
            }
            self.tg_resize_editors(i);
            return self.tg_damage(s, i);
        }
        if sym == key::ESCAPE {
            match t.step {
                Step::ApiHash(_) => t.set_step(Step::ApiId),
                Step::Code | Step::Password(_) => {
                    t.error = None;
                    self.tg_send(Cmd::Restart);
                }
                _ => return,
            }
            self.tg_resize_editors(i);
            return self.tg_damage(s, i);
        }
        match self.app.editor().key(sym, text, m) {
            Effect::Unhandled => return,
            Effect::Done => {}
            Effect::Copy(t) => self.set_text_clipboard(t),
            Effect::Paste => self.tg_paste(i),
        }
        self.tg_damage(s, i);
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn tg_paste(&mut self, i: usize) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            return self.app.editor().insert_text(&t);
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let has = |m: &str| mimes.iter().any(|x| x == m);
        let surface = self.app.windows[i].surface;
        let chat = matches!(self.app.step, Step::Ready(_)) && self.app.chats.open.is_some();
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

    pub(crate) fn tg_pasted(&mut self, s: &mut State, surface: u32, data: &[u8]) {
        let Some(i) = self.app.index(surface) else { return };
        let text = String::from_utf8_lossy(data);
        let t = &mut self.app;
        let multiline = matches!(t.step, Step::Ready(_)) && matches!(t.chats.focus, Focus::Composer | Focus::Messages);
        // The login's and the filter's fields hold one line.
        t.editor().insert_text(if multiline { &text } else { text.trim() });
        self.tg_damage(s, i);
    }

    pub(crate) fn tg_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        let ready = matches!(self.app.step, Step::Ready(_));
        if button == 0x111 && pressed && ready {
            let (x, y) = self.mouse.pos;
            self.app.chats.menu = None;
            self.app.chats.picker = None;
            let l = self.tg_layout(i);
            if let Some((id, _)) = self.tg_message_at(i, x, y) {
                self.app.chats.open_menu(id, (x as i32, y as i32));
            } else if draw::contains(l.list, x, y) {
                let c = &mut self.app.chats;
                let k = draw::list_entry_at(l.list, l.entry_h, c.list_px().round() as i32, y);
                if let Some(&at) = c.visible().get(k) {
                    let chat = c.list[at].id;
                    c.open_chat_menu(chat, (x as i32, y as i32));
                }
            }
            return self.tg_damage(s, i);
        }
        if button != 0x110 {
            return;
        }
        if !pressed {
            self.app.chats.drag_from = None;
            return self.app.editor().release();
        }
        let (x, y) = self.mouse.pos;
        if ready && draw::contains(self.tg_layout(i).stars, x, y) {
            for cmd in self.app.chats.toggle_stars() {
                self.tg_send(cmd);
            }
            return self.tg_damage(s, i);
        }
        if ready && self.app.chats.stickers.is_some() {
            let (l, ch) = (self.tg_layout(i), self.cell().1);
            let hit = self.app.chats.stickers.as_ref().and_then(|p| draw::sticker_hit(p, l.composer, ch, x, y));
            let c = &mut self.app.chats;
            let cmds = match hit {
                Some(draw::StickerHit::Pack(k)) => c.pick_pack(k),
                Some(draw::StickerHit::Item(k)) => c.send_sticker(k),
                // A click elsewhere closes the panel and then does what it would have done.
                None => {
                    c.stickers = None;
                    if draw::contains(l.sticker, x, y) {
                        return self.tg_damage(s, i);
                    }
                    Vec::new()
                }
            };
            if hit.is_some() {
                for cmd in cmds {
                    self.tg_send(cmd);
                }
                return self.tg_damage(s, i);
            }
        }
        if ready && self.app.chats.emojis.is_some() {
            let l = self.tg_layout(i);
            let hit = self.app.chats.emojis.as_ref().and_then(|p| draw::emoji_hit(p, l.composer, x, y));
            let c = &mut self.app.chats;
            match hit {
                Some(draw::EmojiHit::Tab(k)) => {
                    c.emojis = Some(crate::chatkit::draw::panels::EmojiPanel { tab: k, hover: 0 });
                    return self.tg_damage(s, i);
                }
                Some(draw::EmojiHit::Item(ch, _)) => {
                    c.emoji_insert(ch);
                    self.tg_resize_editors(i);
                    return self.tg_damage(s, i);
                }
                // A click elsewhere closes the panel and then does what it would have done.
                None => {
                    c.emojis = None;
                    if draw::contains(l.smile, x, y) {
                        return self.tg_damage(s, i);
                    }
                }
            }
        }
        if ready && self.app.chats.open.is_some() && self.app.chats.recording.is_none() && draw::contains(self.tg_layout(i).sticker, x, y) {
            for cmd in self.app.chats.toggle_stickers() {
                self.tg_send(cmd);
            }
            return self.tg_damage(s, i);
        }
        if ready && self.app.chats.open.is_some() && self.app.chats.recording.is_none() && draw::contains(self.tg_layout(i).smile, x, y) {
            self.app.chats.toggle_emojis();
            return self.tg_damage(s, i);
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
                    Reaction::default()
                }
            };
            self.tg_react(i, r);
            return self.tg_damage(s, i);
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
                    Reaction::default()
                }
            };
            self.tg_react(i, r);
            self.tg_resize_editors(i);
            self.tg_follow(i);
            return self.tg_damage(s, i);
        }
        if ready {
            // Shift extends the selection to here; any other click drops it.
            let shift = s.mods() & mods::SHIFT != 0;
            let in_view = draw::contains(self.tg_layout(i).view, x, y);
            if shift && in_view && self.app.chats.open.is_some() {
                if let Some(at) = self.tg_text_pos(i, x, y) {
                    let c = &mut self.app.chats;
                    let anchor = c.sel.map(|s| s.anchor).or(c.selected.map(|id| (id, 0))).unwrap_or(at);
                    (c.sel, c.selected, c.focus) = (Some(chats::Sel { anchor, head: at }), None, Focus::Composer);
                    return self.tg_damage(s, i);
                }
            }
            self.app.chats.sel = None;
        }
        if ready && self.tg_click(i, x, y) {
            self.tg_resize_editors(i);
            self.tg_follow(i);
            return self.tg_damage(s, i);
        }
        let (rx, ry, rw, rh) = self.tg_editor_rect(i);
        if !draw::contains((rx, ry, rw, rh), x, y) {
            return;
        }
        let now = Instant::now();
        let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
        let shift = s.mods() & mods::SHIFT != 0;
        let cell = self.cell();
        self.app.editor().press(cell, x - rx as f64, y - ry as f64, shift, double);
        self.tg_damage(s, i);
    }

    /// The message under (x, y) in the view, and its row there.
    fn tg_message_at(&self, i: usize, x: f64, y: f64) -> Option<(i32, draw::Row)> {
        let cell @ (cw, ch) = self.cell();
        let l = self.tg_layout(i);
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
    fn tg_text_pos(&self, i: usize, x: f64, y: f64) -> Option<(i32, usize)> {
        let cell @ (cw, ch) = self.cell();
        let l = self.tg_layout(i);
        let c = &self.app.chats;
        let rows = draw::rows(c, (l.view.2 / cw).max(1) as usize, cell);
        if rows.is_empty() {
            return None;
        }
        let pos = draw::scroll_offset(c, rows.len(), l.view.3, ch);
        let k = draw::row_at(rows.len(), pos, l.view, ch, y, true)?;
        let at = (k..rows.len()).find(|j| rows[*j].msg.is_some()).or_else(|| (0..k).rev().find(|j| rows[*j].msg.is_some()))?;
        let (row, id) = (&rows[at], rows[at].msg?);
        let len = c.message(id)?.text.len();
        let col = (x - (l.view.0 + row.indent as i32 * cw) as f64) / cw as f64;
        let before_text = rows.iter().position(|r| r.msg == Some(id) && r.text.is_some()).is_none_or(|t| at < t);
        Some((id, if at < k { len } else { row.offset_at(col.max(0.0)).unwrap_or(if before_text { 0 } else { len }) }))
    }

    /// A click on the chat list or the messages; false when it is for an
    /// editor (the composer gets the focus first).
    fn tg_click(&mut self, i: usize, x: f64, y: f64) -> bool {
        let cw = self.cell().0;
        let l = self.tg_layout(i);
        if let Some(k) = l.rail_items.iter().position(|r| draw::contains(*r, x, y)) {
            self.app.chats.set_folder(k);
            return true;
        }
        if self.app.chats.open.is_some() && self.app.chats.found.is_none() && self.app.chats.away_from_bottom() && draw::contains(draw::jump_rect(l.view), x, y) {
            for cmd in self.app.chats.jump_bottom() {
                self.tg_send(cmd);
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
                    c.note = Some(format!("inoltrato a {}", c.list[at].name));
                    cmds.push(Cmd::Forward { from, ids, to });
                }
                (c.focus, c.filter) = (Focus::Composer, Editor::new());
                cmds.extend(c.open_chat(to));
                for cmd in cmds {
                    self.tg_send(cmd);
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
            self.tg_react(i, r);
            return true;
        }
        if l.cancel.is_some_and(|r| draw::contains(r, x, y)) {
            let r = self.app.chats.record_cancel();
            self.tg_react(i, r);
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
            let pos = self.tg_text_pos(i, x, y);
            if let Some((id, row)) = self.tg_message_at(i, x, y) {
                let col = ((x - l.view.0 as f64) / cw as f64).max(0.0) as usize;
                let rel = (x - (l.view.0 + row.indent as i32 * cw) as f64) as i32;
                if let Some(chip) = col.checked_sub(row.indent).and_then(|col| row.chip_at(col)) {
                    let r = self.app.chats.react(id, &chip.emoji);
                    self.tg_react(i, r);
                    return true;
                }
                let cell = self.cell();
                let c = &mut self.app.chats;
                if row.audio {
                    let r = match draw::audio_hit(&row, rel, cell) {
                        Some(draw::AudioHit::Seek(f)) => c.seek_audio(id, f),
                        Some(draw::AudioHit::Button) => c.toggle_audio(id),
                        None => Reaction::default(),
                    };
                    self.tg_react(i, r);
                    return true;
                }
                let url = col.checked_sub(row.indent).and_then(|col| row.link_at(col)).and_then(|k| c.message(id)?.links.get(k)).map(|a| a.url.clone());
                let r = match (url, row.picture) {
                    (Some(url), _) => Reaction { open: Some(url), ..Reaction::default() },
                    (None, Some(_)) => c.act(id, chats::Act::Open),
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
                                    let span = if n == 2 { c.word_at(id, at.1) } else { (0, c.message(id).map_or(0, |m| m.text.len())) };
                                    (c.sel, c.selected, c.focus) = (Some(chats::Sel { anchor: (id, span.0), head: (id, span.1) }), None, Focus::Composer);
                                }
                            }
                        }
                        Reaction::default()
                    }
                };
                self.tg_react(i, r);
            }
            return true;
        }
        let c = &mut self.app.chats;
        if draw::contains(l.composer, x, y) && c.focus != Focus::Composer {
            (c.focus, c.selected) = (Focus::Composer, None);
        }
        false
    }

    pub(crate) fn tg_motion(&mut self, s: &mut State, i: usize) {
        let (x, y) = self.mouse.pos;
        if let Some(p) = &self.app.chats.stickers {
            let (composer, ch) = (self.tg_layout(i).composer, self.cell().1);
            if let Some(draw::StickerHit::Item(k)) = draw::sticker_hit(p, composer, ch, x, y) {
                if p.hover != k {
                    self.app.chats.stickers.as_mut().unwrap().hover = k;
                    self.tg_damage(s, i);
                }
            }
            return;
        }
        if self.app.chats.emojis.is_some() {
            let composer = self.tg_layout(i).composer;
            let hit = self.app.chats.emojis.as_ref().and_then(|p| draw::emoji_hit(p, composer, x, y));
            if let (Some(draw::EmojiHit::Item(_, k)), Some(p)) = (hit, self.app.chats.emojis.as_mut()) {
                if p.hover != k {
                    p.hover = k;
                    self.tg_damage(s, i);
                }
            }
            return;
        }
        if let Some(p) = &self.app.chats.picker {
            let n = self.app.chats.picker_items().len();
            if let Some(k) = draw::picker_item(p.at, n, self.app.windows[i].size, self.cell(), x, y) {
                if k != p.hover {
                    self.app.chats.picker.as_mut().unwrap().hover = k;
                    self.tg_damage(s, i);
                }
            }
            return;
        }
        if let Some(m) = &self.app.chats.menu {
            let hover = draw::menu_item(m, self.app.windows[i].size, self.cell(), x, y);
            if hover != m.hover {
                self.app.chats.menu.as_mut().unwrap().hover = hover;
                self.tg_damage(s, i);
            }
            return;
        }
        if let Some(from) = self.app.chats.drag_from.filter(|_| self.mouse.buttons & 1 != 0) {
            let view = self.tg_layout(i).view;
            if y < view.1 as f64 {
                self.app.chats.scroll_by(1);
            } else if y > (view.1 + view.3) as f64 {
                self.app.chats.scroll_by(-1);
            }
            if let Some(at) = self.tg_text_pos(i, x, y) {
                let c = &mut self.app.chats;
                c.sel = (at != from).then_some(chats::Sel { anchor: from, head: at });
                if c.sel.is_some() {
                    (c.selected, c.focus) = (None, Focus::Composer);
                }
            }
            return self.tg_damage(s, i);
        }
        if self.mouse.buttons & 1 == 0 {
            return;
        }
        let (rx, ry, _, _) = self.tg_editor_rect(i);
        let cell = self.cell();
        if self.app.editor().drag(cell, x - rx as f64, y - ry as f64) {
            self.tg_damage(s, i);
        }
    }

    /// The wheel over the list or the messages moves their glides (`dy`
    /// positive: down; pixels when `precise`, else notches). False when the
    /// pointer is over something else.
    fn tg_scroll(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        let (x, y) = self.mouse.pos;
        let (l, ch) = (self.tg_layout(i), self.cell().1);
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
            self.tg_scrolled(i);
        }
        self.tg_damage(s, i);
        self.arm();
        true
    }

    /// The messages' rows in view changed by scrolling: what came into view
    /// is asked for (the selection stays where it was put, not pulled back).
    fn tg_scrolled(&mut self, i: usize) {
        let selected = self.app.chats.selected.take();
        self.tg_follow(i);
        self.app.chats.selected = selected;
    }

    /// One frame of the glides, from the timer.
    fn tg_glide(&mut self, s: &mut State) {
        let now = Instant::now();
        let dt = self.app.frame.map_or(chatui::FRAME, |t| now.duration_since(t)).min(Duration::from_millis(50));
        self.app.frame = Some(now);
        let before = self.app.chats.scroll;
        self.app.chats.advance(dt);
        if self.app.chats.scroll != before && !self.app.windows.is_empty() {
            self.tg_scrolled(0);
        }
        if !self.app.windows.is_empty() {
            self.tg_damage(s, 0);
        }
    }

    pub(crate) fn tg_wheel_px(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        matches!(self.app.step, Step::Ready(_)) && self.tg_scroll(s, i, dy, precise)
    }

    pub(crate) fn tg_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        let (x, y) = self.mouse.pos;
        if matches!(self.app.step, Step::Ready(_)) {
            let (l, ch) = (self.tg_layout(i), self.cell().1);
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
                        self.tg_send(cmd);
                    }
                    return self.tg_damage(s, i);
                }
            }
            if self.tg_scroll(s, i, steps as f64, false) {
                return;
            }
            if !draw::contains(l.composer, x, y) {
                return;
            }
            self.app.chats.composer.wheel(steps);
            return self.tg_damage(s, i);
        }
        self.app.editor().wheel(steps);
        self.tg_damage(s, i);
    }

    pub(crate) fn draw_tg(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let login = self.tg_login_rect(i);
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::sized(crate::chatui::SMALL_POINTS);
        }
        let Some(g) = g.as_mut() else { return };
        let t = &self.app;
        let size = t.windows[i].size;
        let ch = g.cell.1;
        c.fill(0, 0, size.0, size.1, theme::BG);
        if let Step::Ready(_) = &t.step {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            return draw::draw(c, g, &t.chats, size, t.error.as_deref(), focused, now);
        }
        let (x, y, fw, fh) = login;
        let room = (fw / g.cell.0.max(1)) as usize;
        let (ask, help) = t.prompt();
        g.draw_text(c, (x, y - 2 * ch - 12), TITLE, room, theme::FG, true);
        g.draw_text(c, (x, y - ch - 4), &ask, room, theme::FG, false);
        if matches!(t.step, Step::Starting | Step::Connecting) {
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

#[cfg(test)]
impl Window {
    pub fn toplevel(&self) -> u32 {
        self.toplevel
    }
}

#[cfg(test)]
impl Tg {
    /// Types `text`, then selects its last word.
    pub fn test_type(&mut self, text: &str) {
        let e = self.editor();
        e.insert_text(text);
        e.key(0xff51, None, mods::CTRL | mods::SHIFT);
    }

    /// A few chats, the first open with a conversation, a reply pending,
    /// a message's menu open.
    pub fn test_chats(&mut self) {
        use ::tg::{Anchor, Span, Style};
        use chats::tests::{chat, msg};
        let mut list = vec![chat(1, "Anna Rossi", 0), chat(2, "Famiglia", 3), chat(3, "Notizie tech", 12), chat(4, "Bruno", 0)];
        list[1].kind = ::tg::Kind::Group;
        list[2].kind = ::tg::Kind::Channel;
        list[2].muted = true;
        list[2].last.as_mut().unwrap().text = "Nuova versione del kernel con il supporto a…".into();
        let a = list[0].id;
        self.chats.apply(Event::Chats(list));
        let work = ::tg::Folder { id: 2, title: "Lavoro".into(), groups: true, ..Default::default() };
        let news = ::tg::Folder { id: 3, title: "Notizie".into(), broadcasts: true, ..Default::default() };
        self.chats.apply(Event::Folders(vec![work, news]));
        self.chats.open_chat(a);
        let mut m1 = msg(a, 1, false, "Ciao! Hai visto il documento che ti ho mandato ieri sera? C'è un passaggio in **grassetto** e del codice.");
        let b = m1.text.find("**").unwrap();
        m1.text = m1.text.replace("**", "");
        m1.spans = vec![Span { start: b, end: b + 9, style: Style::Bold }, Span { start: m1.text.find("codice").unwrap(), end: m1.text.find("codice").unwrap() + 6, style: Style::Code }];
        let mut m2 = msg(a, 2, true, "Sì, l'ho letto: va bene così. Lo giro anche a Bruno.");
        m2.reply_to = Some(1);
        m2.edited = true;
        let mut m3 = msg(a, 3, false, "");
        (m3.media, m3.file, m3.picture) = (Some("foto".into()), true, Some((640, 360)));
        let mut m4 = msg(a, 4, false, "Link: https://example.org");
        m4.spans = vec![Span { start: 6, end: 25, style: Style::Link }];
        m4.links = vec![Anchor { start: 6, end: 25, url: "https://example.org".into() }];
        self.chats.apply(Event::History { chat: a, messages: vec![m1, m2, m3, m4], older: false });
        let rgba = (0..160 * 90).flat_map(|p| [(p % 160) as u8, 120, (p / 160 * 2) as u8, 255]).collect();
        self.chats.apply(Event::Picture { chat: a, id: 3, picture: ::tg::Picture { width: 160, height: 90, rgba } });
        self.chats.apply(Event::Status { chat: a, status: ::tg::Status::Online });
        self.chats.apply(Event::ReadOutbox { chat: a, max_id: 1 });
        self.chats.apply(Event::Typing { chat: ::tg::ChatId::user(2).unwrap(), who: None, doing: ::tg::Doing::Typing });
        self.chats.reply = Some(4);
        self.chats.open_menu(4, (700, 420));
        self.chats.menu.as_mut().unwrap().hover = Some(0);
    }

    /// A group's conversation: runs of messages from three people, one with
    /// a photo, a day change, a service message, a long one.
    pub fn test_group(&mut self) {
        use chats::tests::{chat, msg};
        let mut list = vec![chat(1, "Anna Rossi", 0), chat(2, "Famiglia", 3), chat(3, "Notizie tech", 12)];
        list[1].kind = ::tg::Kind::Group;
        (list[0].pinned, list[2].muted, list[2].unread) = (true, true, 0);
        let mut secret = chat(5, "Bruno", 1);
        secret.secret = true;
        list.push(secret);
        let g = list[1].id;
        self.chats.apply(Event::Chats(list));
        self.chats.open_chat(g);
        let people = [(11, "Marco Bianchi"), (12, "Giulia"), (13, "Zio Piero")];
        let said = |id: i32, who: Option<usize>, text: &str, t: i64| {
            let mut m = msg(g, id, who.is_none(), text);
            if let Some(w) = who {
                m.sender = people[w].1.into();
                m.sender_id = ::tg::ChatId::user(people[w].0);
            }
            m.date = 1_764_590_400 + t;
            m
        };
        let mut lunch = said(5, Some(2), "Va bene, porto il vino", 90_000);
        lunch.reactions = [("👍", 3, false), ("🔥", 1, true), ("😁", 12, false)].map(|(e, count, mine)| ::tg::Reaction { emoji: e.into(), count, mine }).to_vec();
        let mut messages = vec![
            said(1, Some(0), "Ciao a tutti, domenica pranzo da me?", 0),
            said(2, Some(0), "Porto io il dolce", 30),
            said(3, Some(1), "Io ci sono! A che ora? 😀🎉", 120),
            said(4, None, "Alle 13 va bene per tutti? Così abbiamo il tempo di fare con calma, senza correre.", 400),
            lunch,
        ];
        let mut svc = said(6, None, "ha fissato un messaggio", 90_100);
        (svc.service, svc.sender) = (true, "Giulia".into());
        messages.push(svc);
        let mut voice = said(7, Some(1), "", 90_200);
        voice.media = Some("messaggio vocale".into());
        voice.audio = Some(::tg::Audio { voice: true, seconds: 23, title: String::new(), waveform: (0..63).map(|i| ((i as f32 * 0.7).sin().abs() * 28.0) as u8 + 2).collect() });
        let mut mine = said(8, None, "", 90_260);
        mine.media = Some("messaggio vocale".into());
        mine.audio = Some(::tg::Audio { voice: true, seconds: 8, title: String::new(), waveform: (0..63).map(|i| ((i as f32 * 0.3).cos().abs() * 20.0) as u8 + 4).collect() });
        let mut song = said(9, Some(0), "", 90_300);
        song.media = Some("audio".into());
        song.audio = Some(::tg::Audio { voice: false, seconds: 213, title: "Nuvole — Quartetto".into(), waveform: Vec::new() });
        let mut sticker = said(10, Some(1), "", 90_400);
        (sticker.media, sticker.picture, sticker.sticker) = (Some("sticker 😀".into()), Some((512, 512)), true);
        let mut clip = said(12, Some(0), "Guarda che bel posto!", 90_500);
        (clip.media, clip.picture, clip.file, clip.video) = (Some("video".into()), Some((640, 360)), true, Some((47, false)));
        let mut mine_sticker = said(11, None, "", 90_450);
        (mine_sticker.media, mine_sticker.picture, mine_sticker.sticker) = (Some("sticker 👍".into()), Some((512, 512)), true);
        messages.extend([voice, mine, song, sticker, mine_sticker, clip]);
        self.chats.apply(Event::History { chat: g, messages, older: false });
        let face = |hue: u8| ::tg::Picture { width: 80, height: 80, rgba: (0..80 * 80).flat_map(|p| [hue, (p % 80 * 3) as u8, (p / 80 * 3) as u8, 255]).collect() };
        let blob = |hue: u8| ::tg::Picture { width: 96, height: 96, rgba: (0..96 * 96).flat_map(|p| { let (x, y) = (p % 96 - 48, p / 96 - 48); if x * x + y * y < 2000 { [hue, 180, 90, 255] } else { [0, 0, 0, 0] } }).collect() };
        self.chats.apply(Event::Picture { chat: g, id: 10, picture: blob(240) });
        self.chats.apply(Event::Picture { chat: g, id: 11, picture: blob(60) });
        let scene = ::tg::Picture { width: 160, height: 90, rgba: (0..160 * 90).flat_map(|p| [40, (p / 160 * 2) as u8, 150 + (p % 160 / 3) as u8, 255]).collect() };
        self.chats.apply(Event::Picture { chat: g, id: 12, picture: scene });
        self.chats.apply(Event::Pinned { chat: g, msg: Some(said(1, Some(0), "Ciao a tutti, domenica pranzo da me?", 0)) });
        self.chats.toggle_audio(7);
        self.chats.player_event(crate::audio::PlayEvent::Started { total: 23.0 });
        self.chats.player_event(crate::audio::PlayEvent::Position(9.0));
        self.chats.apply(Event::Avatar { chat: ::tg::ChatId::user(11).unwrap(), picture: face(200) });
        self.chats.apply(Event::Avatar { chat: g, picture: face(40) });
    }

    /// A recording under way in the open chat.
    pub fn test_recording(&mut self) {
        let chat = self.chats.open.unwrap();
        let levels = (0..60).map(|i| ((i as f32 * 0.4).sin().abs() * 0.8).max(0.05)).collect();
        self.chats.recording = Some(chats::Recording { chat, reply_to: None, secs: 7.3, levels });
    }

    /// Esc until no chat is open.
    pub fn test_close(&mut self) {
        while self.chats.open.is_some() {
            self.chats.key(0xff1b, Some(0xff1b), None, 0);
        }
    }

    pub fn test_step(&mut self, step: Step, error: Option<&str>) {
        self.set_step(step);
        self.error = error.map(str::to_string);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws the tg window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the login, the chats, no chat open.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Tg::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        a.request(Open);
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.tg_configure(&mut s, 0, 1);
        let shots = [
            ("tg-login", Step::Password(Some("il gatto".into())), Some("password errata"), "segreta 123"),
            ("tg", Step::Ready("Davide Lancini".into()), None, "Perfetto, ci vediamo"),
            ("tg-none", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-group", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-rec", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-drop", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-react", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-emoji", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-stars", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-search", Step::Ready("Davide Lancini".into()), None, "a"),
            ("tg-stickers", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-select", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-menu", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-scrolled", Step::Ready("Davide Lancini".into()), None, ""),
            ("tg-unread", Step::Ready("Davide Lancini".into()), None, ""),
        ];
        for (name, step, error, text) in shots {
            a.app.test_step(step, error);
            if name == "tg" {
                a.app.test_chats();
            }
            if name == "tg-none" {
                a.app.test_close();
            }
            if name == "tg-group" || name == "tg-rec" || name == "tg-drop" || name == "tg-react" || name == "tg-emoji" || name == "tg-stars" || name == "tg-search" || name == "tg-stickers" || name == "tg-select" || name == "tg-menu" || name == "tg-scrolled" || name == "tg-unread" {
                a.app.test_close();
                a.app.test_group();
            }
            if name == "tg-rec" {
                a.app.test_recording();
            }
            if name == "tg-react" {
                a.app.chats.picker = Some(chats::Picker { msg: 5, at: (640, 330), hover: 1 });
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.scroll = 4;
            }
            if name == "tg-search" {
                a.app.chats.stars_open = false;
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.focus_filter();
            }
            if name == "tg-select" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers) = (false, false, None, Focus::Composer, Editor::new(), None);
                c.sel = Some(chats::Sel { anchor: (1, 9), head: (4, 21) });
                c.scroll = 999;
            }
            if name == "tg-unread" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel, c.menu) = (false, false, None, Focus::Composer, Editor::new(), None, None, None);
                let g = c.open.unwrap();
                if let Some(h) = c.history.get_mut(&g) {
                    (h.unread_from, h.unread_n) = (Some(3), 3);
                }
                if let Some(x) = c.list.iter_mut().find(|x| x.id == g) {
                    x.unread = 3;
                }
                c.jump_unread = true;
            }
            if name == "tg-scrolled" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel, c.menu) = (false, false, None, Focus::Composer, Editor::new(), None, None, None);
                c.list.extend((10..24).map(|k| chats::tests::chat(k, &format!("Chat {k}"), 0)));
                c.scroll = 3;
                c.list_top = 1;
            }
            if name == "tg-menu" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel) = (false, false, None, Focus::Composer, Editor::new(), None, None);
                let g = c.open.unwrap();
                if let Some(m) = c.history.get_mut(&g).and_then(|h| h.messages.iter_mut().find(|m| m.id == 12)) {
                    (m.file, m.file_name) = (true, Some("foto-12.jpg".into()));
                    m.media = Some("foto".into());
                }
                c.open_menu(12, (560, 250));
                c.menu.as_mut().unwrap().hover = Some(4);
            }
            if name == "tg-stickers" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter) = (false, false, None, Focus::Composer, Editor::new());
                c.apply(Event::StickerSets(vec![(::tg::Pack::Set { id: 1, access_hash: 1 }, "Gatti buffi".into()), (::tg::Pack::Set { id: 2, access_hash: 2 }, "Pepe the Frog".into())]));
                c.toggle_stickers();
                let stickers: Vec<::tg::Sticker> = (0..11).map(|id| ::tg::Sticker { id, emoji: ["😀", "👍", "🔥"][id as usize % 3].into() }).collect();
                c.apply(Event::Stickers { pack: ::tg::Pack::Recent, stickers });
                for id in 0..8 {
                    let (w, h) = (96u32, 96u32);
                    let rgba = (0..w * h).flat_map(|p| { let (x, y) = ((p % w) as i32 - 48, (p / w) as i32 - 48); if x * x + y * y < 2000 { [(id * 30) as u8, 180, 90, 255] } else { [0, 0, 0, 0] } }).collect();
                    c.sticker_pics.insert(id, files::png::Image::new(w, h, rgba));
                }
            }
            if name == "tg-stars" {
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                let tx = |days: i64, amount: i64, what: &str, refund: bool| ::tg::StarTx { date: 1_764_590_400 - days * 86_400, amount, what: what.into(), refund, pending: false };
                let history = vec![tx(0, 500, "Acquisto · @PremiumBot", false), tx(1, -25, "reazione · Notizie tech", false), tx(3, -100, "regalo · Anna Rossi", false), tx(4, 100, "regalo · Anna Rossi", true), tx(9, 1000, "Acquisto · App Store", false)];
                a.app.chats.apply(Event::Stars { balance: 1250, history });
                a.app.chats.stars_open = true;
            }
            if name == "tg-emoji" {
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.emojis = Some(crate::chatkit::draw::panels::EmojiPanel { tab: 2, hover: 5 });
            }
            if name == "tg-drop" {
                a.app.chats.dropping = true;
                a.app.chats.note = Some("invio di relazione.pdf…".into());
            }
            a.tg_configure(&mut s, 0, 1);
            a.app.test_type(text);
            if name == "tg-scrolled" {
                // Half a row (and half an entry) past a whole one: both views cut a row at their edges.
                let c = &mut a.app.chats;
                let (h, e) = ((c.row_px / 2) as f32, (c.entry_px / 2) as f32);
                c.msgs.set(c.msgs.pos() + h);
                c.listed.set(c.listed.pos() + e);
                c.mirror_scroll();
                assert!(c.msgs_px().fract() == 0.0 && c.msgs_px() as i32 % c.row_px != 0, "scrolled by a part of a row");
            }
            let mut px = vec![0u32; 1100 * 760];
            a.draw_tg(&mut Canvas::new(&mut px, 1100, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
            // The GPU draws the same window: close to the CPU's, edge for edge.
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1100, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_tg(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                let shot: Vec<u8> = on_gpu.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                std::fs::write(out.join(format!("{name}-gpu.png")), files::png::encode(1100, 760, &shot, &[])).unwrap();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }

    /// The cost of one frame of a glide: the whole window drawn, CPU target
    /// (the GPU's is batched shapes, cheaper still). Prints the mean.
    #[test]
    fn a_scrolling_frame_is_cheap() {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Tg::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open);
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.tg_configure(&mut s, 0, 1);
        a.app.test_step(Step::Ready("Davide Lancini".into()), None);
        a.app.test_group();
        a.tg_configure(&mut s, 0, 1);
        let mut px = vec![0u32; 1100 * 760];
        let frames = 60;
        let start = Instant::now();
        for f in 0..frames {
            a.app.chats.msgs.set((f * 3) as f32);
            a.app.chats.mirror_scroll();
            a.draw_tg(&mut Canvas::new(&mut px, 1100, 760), surface, true);
        }
        let mean = start.elapsed() / frames;
        let t = Instant::now();
        for _ in 0..frames {
            let _ = draw::rows(&a.app.chats, 60, a.cell());
        }
        eprintln!("tg: of which laying the rows out {:?}", t.elapsed() / frames);
        eprintln!("tg: a frame of a scroll takes {mean:?} on the CPU");
        assert!(mean < Duration::from_millis(250), "{mean:?} a frame");
    }

    fn tg(step: Step, text: &str) -> Tg {
        let mut t = Tg::default();
        t.set_step(step);
        t.field.insert_text(text);
        t
    }

    #[test]
    fn api_id_then_hash() {
        let mut t = tg(Step::ApiId, "12x");
        assert!(t.submit().is_err());
        let mut t = tg(Step::ApiId, " 12345 ");
        assert!(matches!(t.submit(), Ok(None)));
        assert_eq!(t.step, Step::ApiHash(12345));
        t.field.insert_text("0123456789abcdef0123456789abcdef");
        assert!(matches!(t.submit(), Ok(Some(Cmd::Api { id: 12345, .. }))));
    }

    #[test]
    fn phone_needs_the_prefix() {
        assert!(tg(Step::Phone, "333 1234567").submit().is_err());
        match tg(Step::Phone, "+39 333-123 4567").submit() {
            Ok(Some(Cmd::Phone(p))) => assert_eq!(p, "+393331234567"),
            _ => panic!(),
        }
    }

    #[test]
    fn password_keeps_its_spaces() {
        match tg(Step::Password(None), " a b ").submit() {
            Ok(Some(Cmd::Password(p))) => assert_eq!(p, " a b "),
            _ => panic!(),
        }
    }
}

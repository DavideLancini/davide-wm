//! mail, the mail client. One window: the folders' rail, the message list
//! with its search, and the chosen message or the editor to write one
//! (`draw.rs`). The accounts, the servers and the cache are the `mail`
//! crate's, on a thread of its own: this window shows what it says and sends
//! what the person does.

mod draw;

use std::time::{Duration, Instant};

use ::mail::compose::{complete, last_token};
use ::mail::model::{rows, Row};
use ::mail::{AccountInfo, Addr, Cmd, Draft, Event, Flags, Folder, Header, Kind, Need, Shown, To};
use wire::*;

use crate::canvas::Canvas;
use crate::chatui::Scroller;
use crate::client::{Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

const APP_ID: &str = "davide-mail";
const TITLE: &str = "Posta";
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// A message chosen with the arrows is fetched when the choice rests this long.
const SETTLE: Duration = Duration::from_millis(220);
const SUGGESTIONS: usize = 5;
/// Spacing of the rail, as in `chatui::PAD`.
const PAD_RAIL: i32 = crate::chatui::PAD;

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
    pub const DELETE: u32 = 0xffff;
    pub const F5: u32 = 0xffc2;
    pub const HOME: u32 = 0xff50;
    pub const END: u32 = 0xff57;
}

pub struct Window {
    pub surface: u32,
    xdg: u32,
    toplevel: u32,
    size: (i32, i32),
    pending: (i32, i32),
}

/// A window to open (`import`: look for the accounts of other clients first).
pub struct Open {
    pub import: bool,
}

/// Which messages the list shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    All,
    Unread,
    Starred,
}

/// A line of the rail: an account's name, or one of its folders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Entry {
    Account(usize),
    Folder(usize, usize),
}

/// A message being written: To, Cc, Subject, body.
pub struct Compose {
    pub account: usize,
    pub editors: [Editor; 4],
    pub field: usize,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub resume: Option<u32>,
    /// Sent to the back end, not answered yet.
    pub sending: bool,
    /// What the address book offers for the address being typed.
    pub suggest: Vec<Addr>,
    pub suggest_at: usize,
    /// "Discard it?" is on.
    pub discard: bool,
    /// What was last saved or loaded, to tell if there is anything to lose.
    pub saved: Draft,
}

#[allow(clippy::large_enum_variant)]
pub enum Mode {
    Browse,
    Compose(Compose),
    Password { account: usize, editor: Editor, wrong: bool },
    SignIn { account: usize },
    /// The account's OAuth client is not in the accounts file.
    NoClient { account: usize },
    /// The sign-in's address, to open in a browser.
    Auth(String),
    /// "Delete for good?" for the chosen message of a trash.
    Confirm,
}

pub struct Mail {
    pub windows: Vec<Window>,
    backend: Option<::mail::Mail>,
    notice: Option<(String, Instant)>,
    busy: bool,
    accounts: Vec<AccountInfo>,
    needs: Vec<(String, Need)>,
    folders: Vec<Vec<Folder>>,
    account: usize,
    folder: String,
    headers: Vec<Header>,
    rows: Vec<Row>,
    show: Show,
    threaded: bool,
    filter: Editor,
    /// The chosen message of the open folder.
    sel: Option<u32>,
    /// The three columns' scroll positions, in pixels.
    list_scroll: Scroller,
    rail_scroll: Scroller,
    /// What the columns last scrolled to show (so that wheeling away is not undone).
    followed: (Option<u32>, Option<(usize, String)>),
    last_tick: Option<Instant>,
    /// A list row's height, from the last layout.
    row_h: i32,
    /// The text cell's height, from the last layout.
    cell_h: i32,
    shown: Option<(u32, Shown)>,
    body_scroll: Scroller,
    /// A message to fetch once the choice rests: when, and which.
    settle: Option<(Instant, u32)>,
    mode: Mode,
    addresses: Vec<Addr>,
    /// The folder to open once the accounts are known.
    start: bool,
    sending: bool,
    active: bool,
    /// Where to be once the accounts and the folder's headers are in (after an upgrade of the compositor): account id, folder, message.
    back: Option<(String, String, u32)>,
}

impl Default for Mail {
    fn default() -> Mail {
        Mail {
            windows: Vec::new(),
            backend: None,
            notice: None,
            busy: false,
            accounts: Vec::new(),
            needs: Vec::new(),
            folders: Vec::new(),
            account: 0,
            folder: "INBOX".into(),
            headers: Vec::new(),
            rows: Vec::new(),
            show: Show::All,
            threaded: true,
            filter: Editor::new(),
            sel: None,
            list_scroll: Scroller::new(),
            rail_scroll: Scroller::new(),
            followed: (None, None),
            last_tick: None,
            row_h: 40,
            cell_h: 20,
            shown: None,
            body_scroll: Scroller::new(),
            settle: None,
            mode: Mode::Browse,
            addresses: Vec::new(),
            start: false,
            sending: false,
            active: false,
            back: None,
        }
    }
}

/// Where the downloads go.
fn downloads() -> std::path::PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/tmp".into(), |h| std::path::PathBuf::from(h).join("Downloads"))
}

impl Mail {
    pub(crate) fn account_id(&self) -> Option<String> {
        self.accounts.get(self.account).map(|a| a.id.clone())
    }

    /// The accounts in the order the rail shows them: those without a
    /// problem first, then those with one (the warning triangle), each group
    /// by the whole address, compared as plain lowercase text. The order of
    /// `accounts` (the file's) is not touched: an account keeps its index.
    pub(crate) fn display_order(&self) -> Vec<usize> {
        let mut o: Vec<usize> = (0..self.accounts.len()).collect();
        o.sort_by_cached_key(|&a| (self.need(a) != Need::Ready, self.accounts[a].address.to_lowercase()));
        o
    }

    pub(crate) fn rail(&self) -> Vec<Entry> {
        let mut v = Vec::new();
        for a in self.display_order() {
            v.push(Entry::Account(a));
            v.extend((0..self.folders.get(a).map_or(0, Vec::len)).map(|f| Entry::Folder(a, f)));
        }
        v
    }

    pub(crate) fn need(&self, a: usize) -> Need {
        let id = self.accounts.get(a).map(|a| a.id.as_str());
        self.needs.iter().find(|(i, _)| Some(i.as_str()) == id).map_or(Need::Ready, |(_, n)| *n)
    }

    /// The prompt for what an account lacks, if it lacks anything.
    fn prompt(&mut self, a: usize) -> bool {
        match self.need(a) {
            Need::Ready => return false,
            Need::Password => self.mode = Mode::Password { account: a, editor: Editor::secret(), wrong: false },
            Need::SignIn => self.mode = Mode::SignIn { account: a },
            Need::Client => self.mode = Mode::NoClient { account: a },
        }
        true
    }

    pub(crate) fn current_folder(&self) -> Option<&Folder> {
        self.folders.get(self.account)?.iter().find(|f| f.name == self.folder)
    }

    fn role(&self) -> ::mail::Role {
        self.current_folder().map_or(::mail::Role::Other, |f| f.role)
    }

    fn matches(&self, h: &Header) -> bool {
        let kept = match self.show {
            Show::All => true,
            Show::Unread => h.unread(),
            Show::Starred => h.flags.has(Flags::FLAGGED),
        };
        let needle = self.filter.text().trim().to_lowercase();
        kept && (needle.is_empty() || [&h.subject, &h.from, &h.to].iter().any(|s| s.to_lowercase().contains(&needle)))
    }

    /// The list's rows again, after the headers, the filter or the search changed.
    pub(crate) fn rebuild(&mut self) {
        let shown: Vec<usize> = (0..self.headers.len()).filter(|&i| self.matches(&self.headers[i])).collect();
        self.rows = rows(&self.headers, &shown, self.threaded);
    }

    pub(crate) fn current(&self) -> Option<&Header> {
        let uid = self.sel?;
        self.headers.iter().find(|h| h.uid == uid)
    }

    fn position(&self) -> Option<usize> {
        let uid = self.sel?;
        self.rows.iter().position(|r| self.headers[r.at].uid == uid)
    }

    /// Chooses the message `delta` rows away (the first or the last if none is chosen).
    fn pick(&mut self, delta: isize) -> Option<u32> {
        if self.rows.is_empty() {
            return None;
        }
        let at = match self.position() {
            Some(p) => (p as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize,
            None => {
                if delta == isize::MIN / 2 {
                    0
                } else if delta < 0 || delta == isize::MAX / 2 {
                    self.rows.len() - 1
                } else {
                    0
                }
            }
        };
        let uid = self.headers[self.rows[at].at].uid;
        (self.sel != Some(uid)).then(|| {
            self.sel = Some(uid);
            uid
        })
    }

    fn set_folder(&mut self, account: usize, folder: &str) {
        self.account = account;
        self.folder = folder.to_string();
        self.headers.clear();
        self.rows.clear();
        self.sel = None;
        self.shown = None;
        self.list_scroll.set(0.0);
        self.body_scroll.set(0.0);
        self.followed.0 = None;
        self.settle = None;
        self.filter = Editor::new();
        self.show = Show::All;
    }

    fn apply(&mut self, e: Event) {
        match e {
            Event::Accounts(a) => {
                self.folders = vec![Vec::new(); a.len()];
                self.start = !a.is_empty() && self.accounts.is_empty();
                self.accounts = a;
                if let Some((id, folder, _)) = &self.back {
                    if let Some(k) = self.accounts.iter().position(|a| a.id == *id) {
                        (self.account, self.folder) = (k, folder.clone());
                    }
                }
            }
            Event::Folders { account, folders } => {
                if let Some(a) = self.accounts.iter().position(|a| a.id == account) {
                    self.folders[a] = folders;
                }
            }
            Event::Headers { account, folder, headers } => {
                if Some(account) == self.account_id() && folder == self.folder {
                    let was = self.position();
                    // What the view shows stays where it is when rows come or go above it.
                    let rh = self.row_h.max(1) as f32;
                    let first = (self.list_scroll.pos() / rh) as usize;
                    let anchor = self.rows.get(first).map(|r| (self.headers[r.at].uid, self.list_scroll.pos() - first as f32 * rh));
                    self.headers = headers;
                    self.rebuild();
                    if let Some((uid, frac)) = anchor.filter(|_| self.list_scroll.pos() > 0.0) {
                        if let Some(k) = self.rows.iter().position(|r| self.headers[r.at].uid == uid) {
                            let moved = k as f32 * rh + frac - self.list_scroll.pos();
                            self.list_scroll.shift(moved);
                        }
                    }
                    if self.sel.is_some_and(|u| !self.headers.iter().any(|h| h.uid == u)) {
                        // The chosen message left the folder: the one that took its place.
                        self.sel = was.and_then(|p| self.rows.get(p.min(self.rows.len().saturating_sub(1)))).map(|r| self.headers[r.at].uid);
                        self.shown = None;
                        self.settle = self.sel.map(|u| (Instant::now(), u));
                    }
                    if matches!(self.mode, Mode::Auth(_) | Mode::SignIn { .. } | Mode::Password { .. }) {
                        self.mode = Mode::Browse;
                    }
                }
            }
            Event::Shown { account, folder, uid, shown } => {
                if Some(account) == self.account_id() && folder == self.folder && self.sel == Some(uid) {
                    self.shown = Some((uid, *shown));
                    self.body_scroll.set(0.0);
                }
            }
            Event::Draft { account, draft } => {
                if let Some(a) = self.accounts.iter().position(|x| x.id == account) {
                    let draft = self.signed(a, draft);
                    self.mode = Mode::Compose(Mail::open_compose(a, &draft));
                }
            }
            Event::DraftSaved { uid, .. } => {
                if let Mode::Compose(c) = &mut self.mode {
                    c.resume = uid.or(c.resume);
                    c.saved = Mail::draft_of(c);
                }
                self.notice("Bozza salvata");
            }
            Event::Sent { .. } => {
                self.sending = false;
                if matches!(self.mode, Mode::Compose(_)) {
                    self.mode = Mode::Browse;
                }
                self.notice("Messaggio inviato");
            }
            Event::SendFailed { why, .. } => {
                self.sending = false;
                if let Mode::Compose(c) = &mut self.mode {
                    c.sending = false;
                }
                self.notice(&format!("Non inviato: {why}"));
            }
            Event::Saved(p) => self.notice(&format!("Salvato in {}", p.display())),
            Event::Notice(n) => self.notice(&n),
            Event::Busy(b) => self.busy = b,
            Event::NeedPassword { account, wrong } => {
                if let Some(a) = self.accounts.iter().position(|x| x.id == account).filter(|a| *a == self.account) {
                    if !matches!(self.mode, Mode::Compose(_)) {
                        self.mode = Mode::Password { account: a, editor: Editor::secret(), wrong };
                    }
                }
            }
            Event::NeedSignIn { account, .. } => {
                if let Some(a) = self.accounts.iter().position(|x| x.id == account).filter(|a| *a == self.account) {
                    if !matches!(self.mode, Mode::Compose(_) | Mode::Auth(_)) {
                        self.mode = Mode::SignIn { account: a };
                    }
                }
            }
            Event::Auth { url, .. } => self.mode = Mode::Auth(url),
            Event::Addresses(a) => self.addresses = a,
            Event::Needs(n) => {
                // An account that recovers or fails changes place: the view keeps
                // what it shows where it is.
                let before = self.selected_y();
                self.needs = n;
                if let (Some(b), Some(a)) = (before, self.selected_y()) {
                    self.rail_scroll.shift((a - b) as f32);
                }
                if let Mode::NoClient { account } | Mode::SignIn { account } | Mode::Password { account, .. } = &self.mode {
                    if self.need(*account) == Need::Ready {
                        self.mode = Mode::Browse;
                    }
                }
            }
        }
    }

    /// A new draft, a reply or a forward with the account's signature under the caret.
    fn signed(&self, a: usize, mut d: Draft) -> Draft {
        let sig = self.accounts.get(a).map_or("", |a| a.signature.as_str());
        if !sig.is_empty() && d.resume.is_none() {
            d.body = format!("\n\n-- \n{sig}{}", if d.body.is_empty() { String::new() } else { d.body.clone() });
        }
        d
    }

    fn notice(&mut self, text: &str) {
        self.notice = Some((text.to_string(), Instant::now()));
    }

    /// An editor with the text, the caret at its end.
    fn editor(text: &str) -> Editor {
        let mut e = Editor::new();
        e.insert_text(text);
        e
    }

    fn open_compose(account: usize, d: &Draft) -> Compose {
        let body = d.body.clone();
        let mut c = Compose {
            account,
            editors: [Mail::editor(&d.to), Mail::editor(&d.cc), Mail::editor(&d.subject), Editor::new()],
            field: 0,
            in_reply_to: d.in_reply_to.clone(),
            references: d.references.clone(),
            resume: d.resume,
            sending: false,
            suggest: Vec::new(),
            suggest_at: 0,
            discard: false,
            saved: Draft::default(),
        };
        c.editors[3].insert_text(&body);
        // A reply starts at the top of the quote, to type above it; a new message on the first empty field.
        c.editors[3].key(0xff50, None, mods::CTRL);
        c.field = if d.to.is_empty() { 0 } else if d.subject.is_empty() { 2 } else { 3 };
        c.saved = Mail::draft_of(&c);
        c
    }

    pub(crate) fn draft_of(c: &Compose) -> Draft {
        Draft {
            to: c.editors[0].text().trim().to_string(),
            cc: c.editors[1].text().trim().to_string(),
            subject: c.editors[2].text().trim().to_string(),
            body: c.editors[3].text().to_string(),
            in_reply_to: c.in_reply_to.clone(),
            references: c.references.clone(),
            resume: c.resume,
            ..Default::default()
        }
    }

    fn suggestions(&self, c: &Compose) -> Vec<Addr> {
        if c.field > 1 {
            return Vec::new();
        }
        let token = last_token(c.editors[c.field].text()).to_lowercase();
        if token.len() < 2 || token.contains('<') {
            return Vec::new();
        }
        let words = |s: &str| s.to_lowercase().split(|ch: char| !ch.is_alphanumeric() && ch != '@' && ch != '.').filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
        let mut hits: Vec<&Addr> = self.addresses.iter().filter(|a| words(&a.name).iter().chain(words(&a.email).iter()).any(|w| w.starts_with(&token)) || a.email.to_lowercase().starts_with(&token)).collect();
        hits.dedup_by(|a, b| a.email.eq_ignore_ascii_case(&b.email));
        hits.into_iter().take(SUGGESTIONS).cloned().collect()
    }

    /// Where the open folder's entry is in the rail's content, without the scroll.
    fn selected_y(&self) -> Option<i32> {
        let ch = self.cell_h;
        let mut y = crate::chatui::PAD;
        for e in self.rail() {
            let here = matches!(e, Entry::Folder(a, f) if a == self.account && self.folders[a][f].name == self.folder);
            if here {
                return Some(y);
            }
            y += draw::rail_height(&e, ch) + 4;
        }
        None
    }

    fn scrolling(&self) -> bool {
        self.list_scroll.moving() || self.rail_scroll.moving() || self.body_scroll.moving()
    }

    fn timed(&self) -> bool {
        self.settle.is_some() || self.notice.is_some()
    }
}

impl Program for Mail {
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

    fn busy(&self) -> bool {
        !self.windows.is_empty() || self.sending
    }

    /// An unsent message is work an upgrade must not cut off.
    fn working(&self) -> bool {
        self.sending
    }

    /// The account, the folder and the chosen message.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}\n{}", self.account_id().unwrap_or_default(), self.folder, self.sel.unwrap_or(0)))
    }

    fn restore(c: &mut Client<Mail>, state: &str) {
        let mut parts = state.splitn(3, '\n');
        if let (Some(account), Some(folder), Some(uid)) = (parts.next(), parts.next(), parts.next()) {
            if !account.is_empty() {
                c.app.back = Some((account.to_string(), folder.to_string(), uid.parse().unwrap_or(0)));
            }
        }
        c.open_mail();
    }

    fn request(c: &mut Client<Mail>, r: Open) {
        c.open_mail();
        if r.import {
            c.mail_send(Cmd::Import);
        }
    }

    fn configure(c: &mut Client<Mail>, s: &mut State, i: usize, serial: u32) {
        c.mail_configure(s, i, serial);
    }

    fn close(c: &mut Client<Mail>, s: &mut State, i: usize) {
        c.mail_close(s, i);
    }

    fn key(c: &mut Client<Mail>, s: &mut State, i: usize, code: u32) {
        c.mail_key(s, i, code);
    }

    fn button(c: &mut Client<Mail>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.mail_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Mail>, s: &mut State, i: usize) {
        c.mail_motion(s, i);
    }

    fn wheel(c: &mut Client<Mail>, s: &mut State, i: usize, steps: i32) {
        c.mail_wheel(s, i, steps);
    }

    fn pointer_left(c: &mut Client<Mail>) {
        c.mail_editor().release();
    }

    fn draw(c: &Client<Mail>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_mail(canvas, surface, focused);
    }

    fn active(c: &mut Client<Mail>, _i: usize, active: bool) {
        c.app.active = active;
    }

    fn tick_every(&self) -> Option<Duration> {
        if self.scrolling() {
            Some(crate::chatui::FRAME)
        } else {
            self.timed().then_some(Duration::from_millis(100))
        }
    }

    fn wheel_px(c: &mut Client<Mail>, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        c.mail_wheel_px(s, i, dy, precise)
    }

    fn tick(c: &mut Client<Mail>, s: &mut State) {
        c.mail_tick(s);
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::mail::Mail::fd).into_iter().collect()
    }

    fn fd_ready(c: &mut Client<Mail>, s: &mut State, _fd: std::os::fd::RawFd) {
        c.mail_ready(s);
    }

    fn pasted(c: &mut Client<Mail>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        if let (PasteKind::Text, Some(i)) = (kind, c.app.index(surface)) {
            c.mail_editor().insert_text(&String::from_utf8_lossy(data));
            c.mail_suggest();
            c.mail_damage(s, i);
        }
    }
}

impl Client<Mail> {
    /// The window; there is only ever one.
    pub fn open_mail(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if self.app.backend.is_none() {
            if let Err(e) = self.start_mail() {
                self.app.notice(&format!("non parte: {e}"));
            }
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.mail_send(Cmd::Live(true));
        self.flush();
    }

    #[cfg(not(test))]
    fn start_mail(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::mail::Mail::start(::mail::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_mail(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn mail_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app, self.app.windows[i].size, self.cell())
    }

    fn mail_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.mail_layout(i);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        self.app.filter.set_size(cols, rows);
        match &mut self.app.mode {
            Mode::Compose(c) => {
                for (e, r) in c.editors.iter_mut().zip(l.fields) {
                    let (cols, rows) = Editor::cells_in(cell, r.2, r.3);
                    e.set_size(cols, rows);
                }
            }
            Mode::Password { editor, .. } => {
                let (cols, rows) = Editor::cells_in(cell, l.fields[0].2, l.fields[0].3);
                editor.set_size(cols, rows);
            }
            _ => {}
        }
    }

    fn mail_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    fn mail_send(&mut self, cmd: Cmd) {
        if let Some(b) = &self.app.backend {
            b.send(cmd);
        }
    }

    /// Opens a folder: its cache, then the server's news.
    fn mail_open_folder(&mut self, account: usize, folder: &str) {
        let Some(id) = self.app.accounts.get(account).map(|a| a.id.clone()) else { return };
        // The folder already open stays as it is (messages, choice, scroll): the
        // server is only asked again, and what it says is merged into the list.
        if account != self.app.account || folder != self.app.folder {
            self.app.set_folder(account, folder);
        }
        if !matches!(self.app.mode, Mode::Compose(_)) && self.app.prompt(account) {
            return;
        }
        if !matches!(self.app.mode, Mode::Compose(_)) {
            self.app.mode = Mode::Browse;
        }
        self.mail_send(Cmd::Open { account: id, folder: folder.to_string() });
    }

    fn mail_select_entry(&mut self, e: Entry) {
        match e {
            Entry::Account(a) => {
                let folder = self.app.folders.get(a).and_then(|f| f.first()).map_or("INBOX".to_string(), |f| f.name.clone());
                self.mail_open_folder(a, &folder);
            }
            Entry::Folder(a, f) => {
                if let Some(name) = self.app.folders.get(a).and_then(|v| v.get(f)).map(|f| f.name.clone()) {
                    self.mail_open_folder(a, &name);
                }
            }
        }
    }

    /// The next (or previous) folder of the rail.
    fn mail_step_folder(&mut self, back: bool) {
        let stops: Vec<Entry> = self.app.rail().into_iter().filter(|e| match e {
            Entry::Folder(..) => true,
            Entry::Account(a) => self.app.folders.get(*a).is_none_or(Vec::is_empty),
        }).collect();
        if stops.is_empty() {
            return;
        }
        let here = stops.iter().position(|e| match e {
            Entry::Folder(a, f) => *a == self.app.account && self.app.folders[*a][*f].name == self.app.folder,
            Entry::Account(a) => *a == self.app.account,
        }).unwrap_or(0);
        let n = stops.len();
        self.mail_select_entry(stops[if back { (here + n - 1) % n } else { (here + 1) % n }]);
    }

    /// Asks for the message to show: at once, or when the choice rests.
    fn mail_want(&mut self, uid: u32, at_once: bool) {
        if self.app.shown.as_ref().is_some_and(|(u, _)| *u != uid) {
            self.app.shown = None;
        }
        self.app.body_scroll.set(0.0);
        let cached = self.app.headers.iter().find(|h| h.uid == uid).is_some_and(|h| h.cached);
        if at_once || cached {
            self.app.settle = None;
            self.mail_fetch(uid);
        } else {
            self.app.settle = Some((Instant::now() + SETTLE, uid));
        }
    }

    fn mail_fetch(&mut self, uid: u32) {
        if let Some(id) = self.app.account_id() {
            let folder = self.app.folder.clone();
            self.mail_send(Cmd::Show { account: id, folder, uid });
        }
    }

    fn mail_tick(&mut self, s: &mut State) {
        if let Some((at, uid)) = self.app.settle {
            if Instant::now() >= at {
                self.app.settle = None;
                self.mail_fetch(uid);
            }
        }
        if self.app.notice.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(8)) {
            self.app.notice = None;
        }
        let now = Instant::now();
        let dt = self.app.last_tick.map_or(crate::chatui::FRAME, |t| now.duration_since(t)).min(Duration::from_millis(100));
        self.app.last_tick = Some(now);
        let a = &mut self.app;
        let moved = [a.rail_scroll.step(dt), a.list_scroll.step(dt), a.body_scroll.step(dt)];
        if !moved.contains(&true) {
            a.last_tick = None;
        }
        if !self.app.windows.is_empty() {
            self.mail_damage(s, 0);
        }
    }

    /// The list scrolled so the chosen message shows.
    fn mail_follow(&mut self, i: usize) {
        let l = self.mail_layout(i);
        let cell = self.cell();
        let body_total = draw::body_total(&self.app, &l, cell);
        let rail = self.app.rail();
        let cur = rail.iter().position(|e| match e {
            Entry::Folder(a, f) => *a == self.app.account && self.app.folders[*a][*f].name == self.app.folder,
            Entry::Account(a) => *a == self.app.account && self.app.folders.get(*a).is_none_or(Vec::is_empty),
        });
        let at = self.app.position();
        let t = &mut self.app;
        t.row_h = l.entry_h;
        t.cell_h = cell.1;
        let view = l.rail_clip.3 as f32;
        t.rail_scroll.set_max(l.rail_total as f32 - view);
        t.list_scroll.set_max(l.list_total as f32 - l.list.3 as f32);
        t.body_scroll.set_max(body_total as f32 - l.body.3 as f32);
        // Only a new choice brings itself into view: wheeling away stays away.
        let key = cur.map(|_| (t.account, t.folder.clone()));
        if let (Some(cur), true) = (cur, key != t.followed.1) {
            let off = t.rail_scroll.pos().round() as i32;
            let r = l.rail_items[cur].1;
            let (top, bottom) = (r.1 + off, r.1 + off + r.3);
            let margin = draw::rail_height(&Entry::Account(0), cell.1) + 2 * PAD_RAIL;
            if (top as f32) < t.rail_scroll.target() + margin as f32 {
                t.rail_scroll.go_to((top - margin) as f32);
            } else if bottom as f32 > t.rail_scroll.target() + view - PAD_RAIL as f32 {
                t.rail_scroll.go_to((bottom as f32) - view + PAD_RAIL as f32);
            }
            t.followed.1 = key;
        }
        let sel = t.sel;
        if sel != t.followed.0 {
            if let Some(at) = at {
                let (top, bottom) = ((at as i32 * l.entry_h) as f32, ((at as i32 + 1) * l.entry_h) as f32);
                let lh = l.list.3 as f32;
                if top < t.list_scroll.target() {
                    t.list_scroll.go_to(top);
                } else if bottom > t.list_scroll.target() + lh {
                    t.list_scroll.go_to(bottom - lh);
                }
            }
            t.followed.0 = sel;
        }
    }

    pub(crate) fn mail_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (120 * cell.0, 36 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.mail_resize_editors(i);
        self.ack_configure(s, xdg, surface, serial);
    }

    pub(crate) fn mail_close(&mut self, s: &mut State, i: usize) {
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        if self.app.windows.is_empty() {
            self.app = Mail::default();
        }
    }

    /// The back end's news.
    pub(crate) fn mail_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        let mut address = None;
        for e in b.take() {
            if let Event::Auth { url, .. } = &e {
                address = Some(url.clone());
            }
            self.app.apply(e);
        }
        if self.app.back.as_ref().is_some_and(|(a, f, _)| self.app.account_id().as_ref() == Some(a) && *f == self.app.folder && !self.app.headers.is_empty()) {
            if let Some((_, _, uid)) = self.app.back.take().filter(|(_, _, u)| self.app.headers.iter().any(|h| h.uid == *u)) {
                self.app.sel = Some(uid);
                self.mail_want(uid, true);
            }
        }
        if std::mem::take(&mut self.app.start) {
            let (a, f) = (self.app.account.min(self.app.accounts.len().saturating_sub(1)), self.app.folder.clone());
            self.mail_open_folder(a, &f);
        }
        if let Some(url) = address {
            self.set_text_clipboard(url);
        }
        if !self.app.windows.is_empty() {
            self.mail_resize_editors(0);
            self.mail_follow(0);
            self.mail_damage(s, 0);
        }
    }

    /// The editor the keys type into.
    fn mail_editor(&mut self) -> &mut Editor {
        match &mut self.app.mode {
            Mode::Compose(c) => &mut c.editors[c.field],
            Mode::Password { editor, .. } => editor,
            _ => &mut self.app.filter,
        }
    }

    fn mail_suggest(&mut self) {
        let list = match &self.app.mode {
            Mode::Compose(c) => self.app.suggestions(c),
            _ => return,
        };
        if let Mode::Compose(c) = &mut self.app.mode {
            c.suggest = list;
            c.suggest_at = 0;
        }
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn mail_paste(&mut self) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            self.mail_editor().insert_text(&t);
            return self.mail_suggest();
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let Some(surface) = self.app.windows.first().map(|w| w.surface) else { return };
        if let Some(mime) = TEXT_TYPES.into_iter().find(|m| mimes.iter().any(|x| x == m)) {
            self.receive(offer, mime, surface, PasteKind::Text);
        }
    }

    fn mail_flag(&mut self, flag: u8) {
        let (Some(id), Some(h)) = (self.app.account_id(), self.app.current().cloned()) else { return };
        let on = !h.flags.has(flag);
        self.mail_send(Cmd::Flag { account: id, folder: self.app.folder.clone(), uid: h.uid, flag, on });
    }

    fn mail_move(&mut self, to: To) {
        let (Some(id), Some(uid)) = (self.app.account_id(), self.app.sel) else { return };
        self.mail_send(Cmd::Move { account: id, folder: self.app.folder.clone(), uid, to });
    }

    fn mail_trash(&mut self) {
        if self.app.sel.is_none() {
            return;
        }
        match self.app.role() {
            ::mail::Role::Trash => self.app.mode = Mode::Confirm,
            _ => self.mail_move(To::Trash),
        }
    }

    fn mail_delete(&mut self) {
        if let (Some(id), Some(uid)) = (self.app.account_id(), self.app.sel) {
            self.mail_send(Cmd::Delete { account: id, folder: self.app.folder.clone(), uid });
        }
        self.app.mode = Mode::Browse;
    }

    fn mail_compose(&mut self, kind: Option<Kind>) {
        let Some(id) = self.app.account_id() else { return };
        self.mail_send(Cmd::Addresses);
        match (kind, self.app.sel) {
            (Some(kind), Some(uid)) => self.mail_send(Cmd::Compose { account: id, folder: self.app.folder.clone(), uid, kind }),
            (Some(_), None) => {}
            (None, _) => {
                let d = self.app.signed(self.app.account, Draft::default());
                self.app.mode = Mode::Compose(Mail::open_compose(self.app.account, &d));
            }
        }
    }

    fn mail_save_attachment(&mut self, index: usize) {
        let (Some(id), Some(uid)) = (self.app.account_id(), self.app.sel) else { return };
        if self.app.shown.as_ref().is_some_and(|(u, s)| *u == uid && index < s.attachments.len()) {
            self.mail_send(Cmd::Save { account: id, folder: self.app.folder.clone(), uid, index, dir: downloads() });
        }
    }

    fn mail_send_draft(&mut self, send: bool) {
        let Mode::Compose(c) = &mut self.app.mode else { return };
        if c.sending {
            return;
        }
        let draft = Mail::draft_of(c);
        let Some(id) = self.app.accounts.get(c.account).map(|a| a.id.clone()) else { return };
        if send {
            if ::mail::compose::recipients(&draft).is_empty() {
                self.app.notice("manca il destinatario");
                return;
            }
            c.sending = true;
            self.app.sending = true;
            self.app.notice = None;
            self.mail_send(Cmd::Send { account: id, draft });
        } else {
            self.mail_send(Cmd::SaveDraft { account: id, draft });
        }
    }

    pub(crate) fn mail_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let (ctrl, shift, alt) = (m & mods::CTRL != 0, m & mods::SHIFT != 0, m & mods::ALT != 0);
        if ctrl && matches!(base, Some(0x77 | 0x71)) {
            return self.mail_close(s, i);
        }
        let body_view = self.mail_layout(i).body.3 as f32;
        let line = self.cell().1 as f32;
        let t = &mut self.app;
        match &mut t.mode {
            Mode::Auth(_) | Mode::SignIn { .. } | Mode::NoClient { .. } if sym == key::ESCAPE => t.mode = Mode::Browse,
            Mode::NoClient { .. } => return,
            Mode::Auth(_) => return,
            Mode::SignIn { account } => match sym {
                key::RETURN | key::KP_ENTER => {
                    let id = t.accounts.get(*account).map(|a| a.id.clone());
                    if let Some(id) = id {
                        self.mail_send(Cmd::SignIn { account: id });
                    }
                }
                _ => return,
            },
            Mode::Confirm => match sym {
                key::RETURN | key::KP_ENTER => self.mail_delete(),
                key::ESCAPE => t.mode = Mode::Browse,
                _ => return,
            },
            Mode::Password { account, editor, .. } => match sym {
                key::ESCAPE => t.mode = Mode::Browse,
                key::RETURN | key::KP_ENTER => {
                    let (a, pw) = (*account, editor.text().to_string());
                    if let (false, Some(id)) = (pw.is_empty(), t.accounts.get(a).map(|a| a.id.clone())) {
                        t.mode = Mode::Browse;
                        t.notice("accedo…");
                        self.mail_send(Cmd::Password { account: id, password: pw });
                    }
                }
                _ => match editor.key(sym, text, m) {
                    Effect::Unhandled => return,
                    Effect::Done => {}
                    Effect::Copy(_) => {}
                    Effect::Paste => self.mail_paste(),
                },
            },
            Mode::Compose(c) => {
                if c.discard {
                    match sym {
                        key::RETURN | key::KP_ENTER => t.mode = Mode::Browse,
                        key::ESCAPE => c.discard = false,
                        _ => return,
                    }
                } else if ctrl && matches!(sym, key::RETURN | key::KP_ENTER) {
                    self.mail_send_draft(true);
                } else if ctrl && base == Some(0x73) {
                    self.mail_send_draft(false);
                } else if sym == key::ESCAPE {
                    if !c.suggest.is_empty() {
                        c.suggest.clear();
                    } else if Mail::draft_of(c) == c.saved || c.sending {
                        t.mode = Mode::Browse;
                    } else {
                        c.discard = true;
                    }
                } else if c.sending {
                    return;
                } else if !c.suggest.is_empty() && matches!(sym, key::UP | key::DOWN) {
                    let n = c.suggest.len();
                    c.suggest_at = if sym == key::UP { (c.suggest_at + n - 1) % n } else { (c.suggest_at + 1) % n };
                } else if !c.suggest.is_empty() && matches!(sym, key::TAB | key::RETURN | key::KP_ENTER) {
                    let a = c.suggest[c.suggest_at.min(c.suggest.len() - 1)].clone();
                    let text = complete(c.editors[c.field].text(), &a);
                    c.editors[c.field] = Mail::editor(&text);
                    c.suggest.clear();
                } else if matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
                    let n = c.editors.len();
                    c.field = if shift || sym == key::ISO_LEFT_TAB { (c.field + n - 1) % n } else { (c.field + 1) % n };
                    c.suggest.clear();
                } else if matches!(sym, key::RETURN | key::KP_ENTER) && c.field < 3 {
                    c.field += 1;
                    c.suggest.clear();
                } else {
                    match c.editors[c.field].key(sym, text, m) {
                        Effect::Unhandled => return,
                        Effect::Done => {}
                        Effect::Copy(text) => self.set_text_clipboard(text),
                        Effect::Paste => self.mail_paste(),
                    }
                    self.mail_suggest();
                }
            }
            Mode::Browse => {
                let base = base.unwrap_or(0);
                if ctrl && base == 0x69 {
                    self.mail_send(Cmd::Import);
                } else if ctrl && base == 0x6e {
                    self.mail_compose(None);
                } else if ctrl && base == 0x72 {
                    self.mail_compose(Some(if shift { Kind::ReplyAll } else { Kind::Reply }));
                } else if ctrl && base == 0x66 {
                    self.mail_compose(Some(Kind::Forward));
                } else if sym == key::F5 {
                    t.notice = None;
                    if let Some(id) = t.account_id() {
                        let folder = t.folder.clone();
                        self.mail_send(Cmd::Refresh { account: id, folder });
                    }
                } else if ctrl && base == 0x75 {
                    self.mail_flag(Flags::SEEN);
                } else if ctrl && base == 0x73 {
                    self.mail_flag(Flags::FLAGGED);
                } else if ctrl && base == 0x62 {
                    self.mail_move(To::Archive);
                } else if ctrl && base == 0x6a {
                    self.mail_move(To::Junk);
                } else if sym == key::DELETE {
                    self.mail_trash();
                } else if ctrl && base == 0x74 {
                    t.threaded = !t.threaded;
                    t.rebuild();
                } else if ctrl && base == 0x6c {
                    t.show = match t.show {
                        Show::All => Show::Unread,
                        Show::Unread => Show::Starred,
                        Show::Starred => Show::All,
                    };
                    t.rebuild();
                } else if ctrl && base == 0x67 {
                    if let Some(id) = t.account_id() {
                        t.notice = None;
                        self.mail_send(if shift { Cmd::SignOut { account: id } } else { Cmd::SignIn { account: id } });
                    }
                } else if ctrl && matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
                    self.mail_step_folder(shift || sym == key::ISO_LEFT_TAB);
                } else if alt && (0x31..=0x39).contains(&base) {
                    self.mail_save_attachment((base - 0x31) as usize);
                } else if matches!(sym, key::RETURN | key::KP_ENTER) && t.role() == ::mail::Role::Drafts {
                    self.mail_compose(Some(Kind::Edit));
                } else {
                    match sym {
                        key::UP | key::DOWN => {
                            if let Some(uid) = t.pick(if sym == key::UP { -1 } else { 1 }) {
                                self.mail_want(uid, false);
                            }
                        }
                        key::PAGE_UP => t.body_scroll.go_to(t.body_scroll.target() - (body_view - line).max(line)),
                        key::PAGE_DOWN => t.body_scroll.go_to(t.body_scroll.target() + (body_view - line).max(line)),
                        key::HOME if ctrl => {
                            if let Some(uid) = t.pick(isize::MIN / 2) {
                                self.mail_want(uid, false);
                            }
                        }
                        key::END if ctrl => {
                            if let Some(uid) = t.pick(isize::MAX / 2) {
                                self.mail_want(uid, false);
                            }
                        }
                        key::HOME if t.filter.text().is_empty() => t.body_scroll.go_to(0.0),
                        key::END if t.filter.text().is_empty() => t.body_scroll.go_to(t.body_scroll.max()),
                        key::ESCAPE => {
                            t.filter = Editor::new();
                            t.rebuild();
                        }
                        _ => match t.filter.key(sym, text, m) {
                            Effect::Unhandled => return,
                            Effect::Done => {
                                t.list_scroll.go_to(0.0);
                                t.rebuild();
                            }
                            Effect::Copy(text) => self.set_text_clipboard(text),
                            Effect::Paste => self.mail_paste(),
                        },
                    }
                }
            }
        }
        self.mail_resize_editors(i);
        self.mail_follow(i);
        self.mail_damage(s, i);
    }

    pub(crate) fn mail_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        use crate::chatui::contains;
        if button != 0x110 {
            return;
        }
        if !pressed {
            return self.mail_editor().release();
        }
        let (x, y) = self.mouse.pos;
        let l = self.mail_layout(i);
        let rail = self.app.rail();
        let editing = matches!(self.app.mode, Mode::Compose(_));
        let in_rail = |r: crate::chatui::Rect| contains(r, x, y) && contains(l.rail_clip, x, y);
        if let Some((k, _)) = l.rail_pin.filter(|(_, r)| in_rail(*r)).or_else(|| l.rail_items.iter().find(|(_, r)| in_rail(*r)).copied()) {
            self.mail_select_entry(rail[k]);
        } else if contains(l.compose, x, y) {
            self.mail_compose(None);
        } else if let Some(k) = l.chips.iter().position(|r| contains(*r, x, y)) {
            self.app.show = [Show::All, Show::Unread, Show::Starred][k];
            self.app.rebuild();
        } else if contains(l.list, x, y) {
            let k = ((y - l.list.1 as f64 + self.app.list_scroll.pos().round() as f64) / l.entry_h as f64) as usize;
            if let Some(uid) = self.app.rows.get(k).map(|r| self.app.headers[r.at].uid) {
                self.app.sel = Some(uid);
                if matches!(self.app.mode, Mode::Confirm) {
                    self.app.mode = Mode::Browse;
                }
                self.mail_want(uid, true);
            }
        } else if let Mode::Compose(c) = &mut self.app.mode {
            if c.discard {
                if contains(l.send, x, y) {
                    self.app.mode = Mode::Browse;
                } else if contains(l.cancel, x, y) {
                    c.discard = false;
                }
            } else if !c.suggest.is_empty() && l.suggest.iter().any(|r| contains(*r, x, y)) {
                let k = l.suggest.iter().position(|r| contains(*r, x, y)).unwrap_or(0).min(c.suggest.len() - 1);
                let text = complete(c.editors[c.field].text(), &c.suggest[k]);
                c.editors[c.field] = Mail::editor(&text);
                c.suggest.clear();
            } else if contains(l.send, x, y) {
                self.mail_send_draft(true);
            } else if contains(l.draft, x, y) {
                self.mail_send_draft(false);
            } else if contains(l.cancel, x, y) {
                if Mail::draft_of(c) == c.saved {
                    self.app.mode = Mode::Browse;
                } else {
                    c.discard = true;
                }
            } else if let Some(k) = l.fields.iter().position(|r| contains(*r, x, y)) {
                let r = l.fields[k];
                c.field = k;
                c.suggest.clear();
                let now = Instant::now();
                let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
                self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
                let shift = s.mods() & mods::SHIFT != 0;
                let cell = self.cell();
                self.mail_editor().press(cell, x - r.0 as f64, y - r.1 as f64, shift, double);
            }
        } else if matches!(self.app.mode, Mode::Confirm) {
            if contains(l.send, x, y) {
                self.mail_delete();
            } else if contains(l.cancel, x, y) {
                self.app.mode = Mode::Browse;
            }
        } else if let (Mode::Password { .. }, true) = (&self.app.mode, contains(l.fields[0], x, y)) {
            let cell = self.cell();
            self.mail_editor().press(cell, x - l.fields[0].0 as f64, y - l.fields[0].1 as f64, false, false);
        } else if let Some(k) = l.buttons.iter().position(|r| contains(*r, x, y)).filter(|_| self.app.current().is_some() && !editing) {
            match k {
                0 => self.mail_compose(Some(Kind::Reply)),
                1 => self.mail_compose(Some(Kind::ReplyAll)),
                2 => self.mail_compose(Some(Kind::Forward)),
                3 => self.mail_flag(Flags::FLAGGED),
                4 => self.mail_move(To::Archive),
                _ => self.mail_trash(),
            }
        } else if let Some(k) = l.attach.iter().position(|r| contains(*r, x, y)) {
            self.mail_save_attachment(k);
        } else if contains(l.filter, x, y) {
            let now = Instant::now();
            let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
            self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
            let shift = s.mods() & mods::SHIFT != 0;
            let cell = self.cell();
            self.app.filter.press(cell, x - l.filter.0 as f64, y - l.filter.1 as f64, shift, double);
        } else if contains(l.link, x, y) {
            if let Mode::SignIn { account } = self.app.mode {
                if let Some(id) = self.app.accounts.get(account).map(|a| a.id.clone()) {
                    self.mail_send(Cmd::SignIn { account: id });
                }
            }
        }
        self.mail_resize_editors(i);
        self.mail_follow(i);
        self.mail_damage(s, i);
    }

    pub(crate) fn mail_motion(&mut self, s: &mut State, i: usize) {
        if self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.mail_layout(i);
            let cell = self.cell();
            let (bx, by) = match &self.app.mode {
                Mode::Compose(c) => (l.fields[c.field].0, l.fields[c.field].1),
                Mode::Password { .. } => (l.fields[0].0, l.fields[0].1),
                _ => (l.filter.0, l.filter.1),
            };
            if self.mail_editor().drag(cell, x - bx as f64, y - by as f64) {
                self.mail_damage(s, i);
            }
        }
    }

    /// The wheel, in whole steps: only the editor's body takes it (the
    /// columns scroll by pixels, in `mail_wheel_px`).
    pub(crate) fn mail_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        use crate::chatui::contains;
        let (x, y) = self.mouse.pos;
        let l = self.mail_layout(i);
        if let (Mode::Compose(c), true) = (&mut self.app.mode, contains(l.body, x, y)) {
            c.editors[3].wheel(steps);
            self.mail_damage(s, i);
        }
    }

    /// The wheel or a touchpad over a column: scrolls it by pixels.
    pub(crate) fn mail_wheel_px(&mut self, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        use crate::chatui::contains;
        let (x, y) = self.mouse.pos;
        let l = self.mail_layout(i);
        let ch = self.cell().1 as f32;
        let a = &mut self.app;
        if contains(l.rail, x, y) && x < l.list.0 as f64 {
            a.rail_scroll.wheel(dy, precise, 3.0 * ch);
        } else if contains(l.list, x, y) {
            a.list_scroll.wheel(dy, precise, l.entry_h as f32);
        } else if contains(l.body, x, y) && !matches!(a.mode, Mode::Compose(_)) {
            a.body_scroll.wheel(dy, precise, 3.0 * ch);
        } else {
            return false;
        }
        self.mail_damage(s, i);
        true
    }

    pub(crate) fn draw_mail(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::sized(crate::chatui::SMALL_POINTS);
        }
        let Some(g) = g.as_mut() else { return };
        let size = self.app.windows[i].size;
        draw::draw(c, g, &self.app, size, focused, ::mail::util::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mail::Role;

    const NOW: i64 = 1_797_498_000;

    fn msg(uid: u32, from: &str, subject: &str, id: &str, reply_to: &str, flags: u8, ago: i64) -> Header {
        Header { uid, flags: Flags(flags), date: NOW - ago, size: 2048, message_id: id.into(), in_reply_to: reply_to.into(), references: if reply_to.is_empty() { vec![] } else { vec![reply_to.into()] }, from: from.into(), to: "me@example.org".into(), subject: subject.into(), cached: true, ..Default::default() }
    }

    fn headers() -> Vec<Header> {
        let mut h = vec![
            msg(1, "Anna Rossi <anna@example.com>", "Pranzo domenica?", "<1@x>", "", Flags::SEEN, 5 * 86400),
            msg(2, "Davide <me@example.org>", "Re: Pranzo domenica?", "<2@x>", "<1@x>", Flags::SEEN, 4 * 86400),
            msg(3, "Anna Rossi <anna@example.com>", "Re: Pranzo domenica?", "<3@x>", "<2@x>", 0, 3600),
            msg(4, "Banca Esempio <noreply@banca.example>", "Il tuo estratto conto di dicembre", "<4@x>", "", 0, 7200),
            msg(5, "Bruno Bianchi <bruno@example.com>", "Foto della gita", "<5@x>", "", Flags::SEEN | Flags::FLAGGED, 2 * 86400),
            msg(6, "Carla <carla@example.com>", "", "<6@x>", "", Flags::SEEN, 40 * 86400),
        ];
        h[4].attach = true;
        h
    }

    fn folders(unread: u32) -> Vec<Folder> {
        vec![
            Folder { name: "INBOX".into(), role: Role::Inbox, unread, total: 120 },
            Folder { name: "Drafts".into(), role: Role::Drafts, unread: 0, total: 1 },
            Folder { name: "Sent".into(), role: Role::Sent, unread: 0, total: 40 },
            Folder { name: "Archive".into(), role: Role::Archive, unread: 0, total: 900 },
            Folder { name: "Trash".into(), role: Role::Trash, unread: 0, total: 3 },
            Folder { name: "Lavoro/Clienti".into(), role: Role::Other, unread: 12, total: 80 },
        ]
    }

    #[allow(clippy::field_reassign_with_default)]
    fn app() -> Mail {
        let mut a = Mail::default();
        a.accounts = vec![
            AccountInfo { id: "personale".into(), label: "Personale".into(), address: "me@gmail.com".into(), oauth: true, signature: "Davide Lancini\nlancini.net".into(), gmail: true },
            AccountInfo { id: "icloud".into(), label: "iCloud".into(), address: "me@icloud.com".into(), oauth: false, signature: String::new(), gmail: false },
        ];
        a.folders = vec![folders(2), folders(0)[..3].to_vec()];
        a.needs = vec![("personale".into(), Need::Ready), ("icloud".into(), Need::Password)];
        a.headers = headers();
        a.rebuild();
        a.addresses = vec![Addr { name: "Anna Rossi".into(), email: "anna@example.com".into() }, Addr { name: "Annalisa Verdi".into(), email: "annalisa@example.net".into() }, Addr { name: "Bruno Bianchi".into(), email: "bruno@example.com".into() }];
        a
    }

    #[test]
    fn the_rail_lists_each_account_with_its_folders() {
        let a = app();
        let r = a.rail();
        assert_eq!((r.len(), r[0], r[1], r[7]), (6 + 3 + 2, Entry::Account(0), Entry::Folder(0, 0), Entry::Account(1)));
    }

    #[test]
    fn the_list_threads_filters_and_searches() {
        let mut a = app();
        let uids = |a: &Mail| a.rows.iter().map(|r| (a.headers[r.at].uid, r.depth)).collect::<Vec<_>>();
        assert_eq!(uids(&a), vec![(1, 0), (2, 1), (3, 1), (4, 0), (5, 0), (6, 0)]);
        assert_eq!(a.rows[0].count, 3, "the thread's first row counts it");
        a.show = Show::Unread;
        a.rebuild();
        assert_eq!(uids(&a).iter().map(|u| u.0).collect::<Vec<_>>(), vec![3, 4], "unread: the reply and the bank");
        a.show = Show::Starred;
        a.rebuild();
        assert_eq!(uids(&a).iter().map(|u| u.0).collect::<Vec<_>>(), vec![5]);
        a.show = Show::All;
        a.filter.insert_text("ESTRATTO");
        a.rebuild();
        assert_eq!(uids(&a).iter().map(|u| u.0).collect::<Vec<_>>(), vec![4]);
        a.filter = Editor::new();
        a.threaded = false;
        a.rebuild();
        assert_eq!(uids(&a).iter().map(|u| u.0).collect::<Vec<_>>(), vec![3, 4, 5, 2, 1, 6]);
    }

    #[test]
    fn the_arrows_move_the_choice_and_a_gone_message_hands_it_to_a_neighbour() {
        let mut a = app();
        a.account = 0;
        assert_eq!(a.pick(1), Some(a.headers[a.rows[0].at].uid));
        let second = a.pick(1).unwrap();
        assert_eq!(a.position(), Some(1));
        assert_eq!(a.pick(-5), Some(a.headers[a.rows[0].at].uid));
        assert_eq!(a.pick(-1), None, "already at the top");
        a.sel = Some(second);
        let mut after = headers();
        after.retain(|h| h.uid != second);
        a.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: after });
        assert!(a.sel.is_some_and(|u| u != second) && a.settle.is_some(), "the next message is chosen and will be asked for");
    }

    #[test]
    fn a_reply_opens_the_editor_ready_to_type_and_the_book_completes_addresses() {
        let mut a = app();
        a.apply(Event::Draft { account: "personale".into(), draft: Draft { to: "Anna Rossi <anna@example.com>".into(), subject: "Re: Pranzo".into(), body: "\n\nIl giorno, Anna ha scritto:\n> ciao\n".into(), in_reply_to: "<1@x>".into(), ..Default::default() } });
        let Mode::Compose(c) = &mut a.mode else { panic!() };
        assert_eq!((c.field, c.editors[3].text().starts_with("\n\n-- \nDavide Lancini")), (3, true));
        assert_eq!(Mail::draft_of(c), c.saved, "nothing to lose yet");
        c.editors[0] = Mail::editor("anna@example.com, ann");
        c.field = 0;
        let c = match &a.mode { Mode::Compose(c) => c, _ => unreachable!() };
        let hits = a.suggestions(c);
        assert_eq!(hits.iter().map(|h| h.email.as_str()).collect::<Vec<_>>(), vec!["anna@example.com", "annalisa@example.net"]);
        let Mode::Compose(c) = &mut a.mode else { panic!() };
        c.editors[0] = Mail::editor("br");
        assert_eq!(a.suggestions(match &a.mode { Mode::Compose(c) => c, _ => unreachable!() }).len(), 1);
    }

    #[test]
    fn an_account_that_lacks_something_says_so_and_opens_on_its_prompt() {
        let mut a = app();
        assert_eq!(a.rail().len(), 11, "addresses and folders only, no status lines");
        assert!(a.prompt(1) && matches!(a.mode, Mode::Password { account: 1, wrong: false, .. }));
        a.apply(Event::Needs(vec![("personale".into(), Need::Client), ("icloud".into(), Need::Ready)]));
        assert!(matches!(a.mode, Mode::Browse), "the password prompt ends when the account is ready");
        assert!(a.prompt(0) && matches!(a.mode, Mode::NoClient { .. }));
        a.apply(Event::Needs(vec![("personale".into(), Need::SignIn), ("icloud".into(), Need::Ready)]));
        assert!(matches!(a.mode, Mode::NoClient { .. }) && a.prompt(0) && matches!(a.mode, Mode::SignIn { .. }));
        let d = a.signed(0, Draft { body: "\n\nIl giorno, X ha scritto:\n> y\n".into(), ..Default::default() });
        assert!(d.body.starts_with("\n\n-- \nDavide Lancini\nlancini.net\n\nIl giorno"), "{:?}", d.body);
        assert_eq!(a.signed(1, Draft::default()).body, "", "no signature, nothing added");
        assert_eq!(a.signed(0, Draft { resume: Some(3), body: "x".into(), ..Default::default() }).body, "x", "a draft keeps what it had");
    }

    #[test]
    fn the_list_keeps_what_it_shows_when_rows_come_above_it() {
        let mut a = app();
        a.account = 0;
        a.row_h = 40;
        a.list_scroll.set_max(10_000.0);
        a.list_scroll.set(2.0 * 40.0 + 10.0);
        let mut more = headers();
        more.push(msg(7, "Nuovo <n@example.com>", "Appena arrivato", "<7@x>", "", 0, 10));
        a.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: more });
        assert_eq!(a.list_scroll.pos(), 3.0 * 40.0 + 10.0, "one row more above: the view moved down by a row, to the same message and offset");
        assert!(!a.list_scroll.moving());
    }

    /// A window with the sample mailbox, no back end.
    fn open_window(a: Mail) -> (Client<Mail>, State) {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut c = Client::with_stream(ours, Mail::default()).unwrap();
        (c.compositor, c.wm_base, c.shm) = (100, 101, 102);
        let mut s = State::default();
        c.request(Open { import: false });
        c.app.set_pending(c.app.windows[0].toplevel, (1200, 760));
        c.mail_configure(&mut s, 0, 1);
        let w = c.app.windows.remove(0);
        c.app = a;
        c.app.windows.push(w);
        c.mail_follow(0);
        (c, s)
    }

    #[test]
    fn choosing_the_open_folder_again_keeps_its_messages_and_scroll() {
        let mut a = app();
        a.sel = Some(3);
        let (mut c, _s) = open_window(a);
        c.app.list_scroll.set_max(500.0);
        c.app.list_scroll.set(37.0);
        let (rows, scroll) = (c.app.rows.len(), c.app.list_scroll.pos());
        // Two clicks, a double click: every selection of the same folder.
        for _ in 0..3 {
            c.mail_select_entry(Entry::Folder(0, 0));
            assert_eq!((c.app.rows.len(), c.app.sel, c.app.list_scroll.pos(), c.app.headers.len()), (rows, Some(3), scroll, 6));
        }
        // The heading of the account opens its first folder: the same one.
        c.mail_select_entry(Entry::Account(0));
        c.mail_select_entry(Entry::Account(0));
        assert_eq!((c.app.rows.len(), c.app.sel), (rows, Some(3)));
        // What the server says meanwhile is merged without a flicker.
        c.app.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: headers() });
        assert_eq!((c.app.rows.len(), c.app.list_scroll.pos()), (rows, scroll));
    }

    #[test]
    fn a_late_answer_for_the_folder_left_does_not_replace_the_current_list() {
        let (mut c, _s) = open_window(app());
        c.mail_select_entry(Entry::Folder(0, 2));
        assert_eq!((c.app.folder.as_str(), c.app.headers.len()), ("Sent", 0), "another folder starts empty");
        c.app.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: headers() });
        assert!(c.app.headers.is_empty(), "the old folder's answer is ignored");
        c.mail_select_entry(Entry::Folder(0, 0));
        c.mail_select_entry(Entry::Folder(0, 2));
        c.app.apply(Event::Headers { account: "personale".into(), folder: "Sent".into(), headers: headers()[..2].to_vec() });
        assert_eq!((c.app.folder.as_str(), c.app.headers.len()), ("Sent", 2));
        c.app.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: headers() });
        assert_eq!(c.app.headers.len(), 2);
    }

    #[test]
    fn mailboxes_are_ordered_by_address_with_the_ones_in_trouble_last() {
        let mut a = app();
        let acc = |id: &str, addr: &str| AccountInfo { id: id.into(), label: id.into(), address: addr.into(), oauth: false, signature: String::new(), gmail: false };
        a.accounts = vec![acc("z", "Zeta@example.com"), acc("b", "bruno@example.com"), acc("a", "Anna@Example.com"), acc("c", "carla@example.com"), acc("y", "anna@example.org")];
        a.folders = vec![folders(0)[..2].to_vec(); 5];
        a.needs = vec![("b".into(), Need::Password), ("y".into(), Need::Client)];
        let names = |a: &Mail| a.display_order().iter().map(|&i| a.accounts[i].id.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a), vec!["a", "c", "z", "y", "b"], "healthy ones by address (any case), then the ones with the triangle");
        assert_eq!(a.accounts[0].id, "z", "the file's order is untouched");
        let rail = a.rail();
        assert_eq!(rail[0], Entry::Account(2));
        assert_eq!(rail.iter().filter(|e| matches!(e, Entry::Account(_))).count(), 5);

        // Selection and scroll survive a change of state: by identity, not by place.
        a.account = 1;
        a.folder = "INBOX".into();
        a.cell_h = 20;
        a.rail_scroll.set_max(1000.0);
        a.rail_scroll.set(600.0);
        let before = a.selected_y().unwrap();
        a.apply(Event::Needs(vec![("b".into(), Need::Ready), ("y".into(), Need::Client)]));
        assert_eq!(names(&a), vec!["a", "b", "c", "z", "y"], "bruno recovered and moved up");
        assert_eq!((a.account, a.folder.as_str()), (1, "INBOX"));
        let after = a.selected_y().unwrap();
        assert!(after < before);
        assert_eq!(a.rail_scroll.pos() as i32, 600 + after - before, "the open folder stays where it was on screen");
        a.apply(Event::Needs(vec![("a".into(), Need::SignIn), ("y".into(), Need::Client)]));
        assert_eq!(names(&a), vec!["b", "c", "z", "a", "y"], "anna fails and moves down");
        assert_eq!(a.accounts[a.account].id, "b");
    }

    #[test]
    fn events_drive_the_prompts() {
        let mut a = app();
        a.apply(Event::NeedPassword { account: "personale".into(), wrong: true });
        assert!(matches!(a.mode, Mode::Password { wrong: true, .. }));
        a.apply(Event::Headers { account: "personale".into(), folder: "INBOX".into(), headers: headers() });
        assert!(matches!(a.mode, Mode::Browse), "a folder that opens ends the prompt");
        a.apply(Event::NeedSignIn { account: "icloud".into(), why: String::new() });
        assert!(matches!(a.mode, Mode::Browse), "another account's prompt waits");
        a.apply(Event::NeedSignIn { account: "personale".into(), why: String::new() });
        a.apply(Event::Auth { account: "personale".into(), url: "https://x".into() });
        assert!(matches!(a.mode, Mode::Auth(_)));
        a.apply(Event::Sent { account: "personale".into() });
        assert!(a.notice.is_some());
    }

    fn shown() -> Shown {
        Shown {
            from: "Bruno Bianchi <bruno@example.com>".into(),
            to: "me@example.org".into(),
            cc: "anna@example.com".into(),
            subject: "Foto della gita".into(),
            date: NOW - 2 * 86400,
            text: "Ciao!\n\nTi mando le foto della gita di sabato, sono venute bene. Il sentiero era più lungo del previsto ma la vista dalla cima valeva tutta la fatica; la prossima volta portiamo anche i panini.\n\nQuesta è una riga abbastanza lunga da andare a capo nella finestra del messaggio quando la colonna è stretta.\n\n> Il giorno sabato, Anna ha scritto:\n> Com'è andata?\n\nUn abbraccio,\nBruno".into(),
            from_html: false,
            attachments: vec![("gita-1.jpg".into(), "image/jpeg".into(), 2_400_000), ("percorso.gpx".into(), "application/gpx+xml".into(), 48_000)],
        }
    }

    /// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the three panes, the editor with the
    /// address book's suggestions, the password and sign-in prompts, no account.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Mail::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { import: false });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel, (1200, 760));
        a.mail_configure(&mut s, 0, 1);
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for name in ["mail-list", "mail-compose", "mail-password", "mail-signin", "mail-noclient", "mail-none", "mail-confirm", "mail-small", "mail-small-scrolled", "mail-half", "mail-small-half", "mail-order"] {
            let (sw, sh) = if name.starts_with("mail-small") { (700, 400) } else { (1200, 760) };
            a.app.set_pending(a.app.windows[0].toplevel, (sw, sh));
            let w = a.app.windows.remove(0);
            a.app = if name == "mail-none" { Mail::default() } else { app() };
            a.app.windows.push(w);
            if name != "mail-none" {
                a.app.sel = Some(5);
                a.app.shown = Some((5, shown()));
                a.app.notice = Some(("Messaggio inviato".into(), Instant::now()));
                a.app.threaded = true;
            }
            match name {
                "mail-compose" => {
                    a.app.mode = Mode::Compose(Mail::open_compose(0, &Draft { to: "ann".into(), subject: "Re: Pranzo domenica?".into(), body: "\n\nIl 12 dicembre, Anna Rossi ha scritto:\n> Domenica a pranzo da noi?\n".into(), in_reply_to: "<1@x>".into(), ..Default::default() }));
                    if let Mode::Compose(c) = &mut a.app.mode {
                        c.field = 0;
                        c.suggest = a.app.addresses[..2].to_vec();
                    }
                }
                "mail-password" => a.app.mode = Mode::Password { account: 1, editor: Mail::editor(""), wrong: true },
                "mail-order" => {
                    let acc = |id: &str, addr: &str, g: bool| AccountInfo { id: id.into(), label: id.into(), address: addr.into(), oauth: g, signature: String::new(), gmail: g };
                    a.app.accounts = vec![acc("z", "zeta@work.example", false), acc("b", "Bruno@gmail.com", true), acc("a", "anna@gmail.com", true), acc("c", "carla@icloud.com", false)];
                    a.app.folders = vec![folders(1)[..3].to_vec(); 4];
                    a.app.needs = vec![("b".into(), Need::Client), ("z".into(), Need::Password)];
                    a.app.account = 2;
                    a.app.folder = "INBOX".into();
                }
                "mail-signin" => a.app.mode = Mode::SignIn { account: 0 },
                "mail-noclient" => {
                    a.app.needs[0].1 = Need::Client;
                    a.app.mode = Mode::NoClient { account: 0 };
                }
                "mail-confirm" => {
                    a.app.account = 0;
                    a.app.folder = "Trash".into();
                    a.app.mode = Mode::Confirm;
                }
                _ => {}
            }
            if name == "mail-password" {
                a.app.account = 1;
            }
            if name == "mail-small-scrolled" {
                let ch = a.cell().1;
                a.app.needs[1].1 = Need::Ready;
                a.app.sel = Some(1);
                a.app.account = 1;
                a.app.folder = "Sent".into();
                let _ = ch;
            }
            a.mail_configure(&mut s, 0, 1);
            if name.ends_with("half") || name.ends_with("scrolled") {
                // Scrolled by half a row in each column: partial rows at the edges.
                a.mail_follow(0);
                let ch = a.cell().1 as f32;
                a.app.rail_scroll.set(if name.ends_with("scrolled") { 3.5 * (ch + 16.0) } else { (ch + 16.0) / 2.0 });
                a.app.list_scroll.set(a.app.row_h as f32 * 0.5);
                a.app.body_scroll.set(ch / 2.0);
            }
            if let Mode::Password { editor, .. } = &mut a.app.mode {
                editor.insert_text("abc");
            }
            let mut px = vec![0u32; sw as usize * sh as usize];
            a.draw_mail(&mut Canvas::new(&mut px, sw, sh), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(sw as u32, sh as u32, &rgba, &[])).unwrap();
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(sw, sh, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_mail(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, sw, sh), sw, sh), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }
}

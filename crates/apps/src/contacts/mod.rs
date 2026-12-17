//! contacts, the address book. One window: the sources' rail, the list with
//! its search, and the chosen contact or the form to change it (`draw.rs`).
//! The book is the `contacts` crate's, on a thread of its own: this window
//! only shows it and sends what the person does (save, delete).

mod draw;

use std::time::{Duration, Instant};

use ::contacts::{Cmd, Contact, Event, Fields, GoogleState};
use wire::*;

use crate::canvas::Canvas;
use crate::client::{Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

const APP_ID: &str = "davide-contacts";
const TITLE: &str = "Contatti";
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// Rows of the form's editors: name, phones, emails, notes.
pub(crate) const FIELDS: [i32; 4] = [1, 3, 3, 4];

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

pub struct Window {
    pub surface: u32,
    xdg: u32,
    toplevel: u32,
    size: (i32, i32),
    pending: (i32, i32),
}

/// A window to open.
pub struct Open;

/// The form to add or change a contact.
pub struct Form {
    /// The contact changed; `None` for a new one.
    pub id: Option<String>,
    pub editors: [Editor; 4],
    pub field: usize,
}

#[allow(clippy::large_enum_variant)]
pub enum Mode {
    /// The keys type into the search.
    Browse,
    Form(Form),
    /// "Delete this one?" for the chosen contact.
    Confirm,
    /// Google's sign-in address, to open in a browser.
    Auth(String),
}

/// The rail: everything, then what each source gave, then what is the
/// person's own.
const TABS: [(&str, &str); 6] = [("Tutti", ""), ("Google", "google"), ("WhatsApp", "wa"), ("Telegram", "tg"), ("Mail", "mail"), ("Miei", "local")];

pub struct Contacts {
    pub windows: Vec<Window>,
    backend: Option<::contacts::Contacts>,
    notice: Option<String>,
    book: Vec<Contact>,
    synced: Vec<(String, i64)>,
    busy: bool,
    google: GoogleState,
    source: usize,
    filter: Editor,
    /// The chosen contact.
    sel: Option<String>,
    list_top: usize,
    detail_scroll: usize,
    mode: Mode,
    active: bool,
}

impl Default for Contacts {
    fn default() -> Contacts {
        Contacts { windows: Vec::new(), backend: None, notice: None, book: Vec::new(), synced: Vec::new(), busy: false, google: GoogleState::NoClient, source: 0, filter: Editor::new(), sel: None, list_top: 0, detail_scroll: 0, mode: Mode::Browse, active: false }
    }
}

impl Contacts {
    fn in_tab(&self, k: usize, p: &Contact) -> bool {
        match TABS[k].1 {
            "" => true,
            "local" => p.edited || p.links.is_empty(),
            s => p.has(s),
        }
    }

    /// The rail's names and how many contacts each holds.
    pub(crate) fn tabs(&self) -> Vec<(String, u32)> {
        (0..TABS.len()).map(|k| (TABS[k].0.to_string(), self.book.iter().filter(|p| self.in_tab(k, p)).count() as u32)).collect()
    }

    /// The contacts of the tab matching the search.
    pub(crate) fn visible(&self) -> Vec<&Contact> {
        let needle = self.filter.text();
        self.book.iter().filter(|p| self.in_tab(self.source, p) && p.matches(needle)).collect()
    }

    /// The contact the detail shows: the chosen one if it is listed, else the first.
    pub(crate) fn current(&self) -> Option<&Contact> {
        let v = self.visible();
        v.iter().find(|p| Some(&p.id) == self.sel.as_ref()).or(v.first()).copied()
    }

    pub(crate) fn current_id(&self) -> Option<String> {
        self.current().map(|p| p.id.clone())
    }

    fn pick(&mut self, delta: isize) {
        let ids: Vec<String> = self.visible().iter().map(|p| p.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.current_id().and_then(|c| ids.iter().position(|i| *i == c)).unwrap_or(0);
        self.sel = Some(ids[(at as isize + delta).clamp(0, ids.len() as isize - 1) as usize].clone());
        self.detail_scroll = 0;
    }

    fn set_source(&mut self, k: usize) {
        self.source = k;
        self.list_top = 0;
        self.detail_scroll = 0;
    }

    /// A form over `p`, or an empty one.
    fn open_form(p: Option<&Contact>) -> Form {
        let f = p.map(Contact::fields).unwrap_or_default();
        let texts = [f.name, f.phones.join("\n"), f.emails.join("\n"), f.notes];
        let editors = texts.map(|t| {
            let mut e = Editor::new();
            e.insert_text(&t);
            e
        });
        Form { id: p.map(|p| p.id.clone()), editors, field: 0 }
    }

    fn form_fields(f: &Form) -> Fields {
        let lines = |e: &Editor| e.text().split(['\n', ';']).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        Fields { name: f.editors[0].text().trim().to_string(), phones: lines(&f.editors[1]), emails: lines(&f.editors[2]), notes: f.editors[3].text().trim().to_string() }
    }

    fn apply(&mut self, e: Event) {
        match e {
            Event::Book { contacts, synced } => {
                self.book = contacts;
                self.synced = synced;
            }
            Event::Saved(id) => self.sel = Some(id),
            Event::Notice(n) => self.notice = Some(n),
            Event::Busy(b) => self.busy = b,
            Event::Google(g) => {
                self.google = g;
                if g != GoogleState::Waiting && matches!(self.mode, Mode::Auth(_)) {
                    self.mode = Mode::Browse;
                }
            }
            Event::Auth(url) => self.mode = Mode::Auth(url),
        }
    }
}

impl Program for Contacts {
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

    fn busy(&self) -> bool {
        !self.windows.is_empty()
    }

    fn request(c: &mut Client<Contacts>, _: Open) {
        c.open_contacts();
    }

    /// The tab and the chosen contact.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}", self.source, self.sel.as_deref().unwrap_or("")))
    }

    fn restore(c: &mut Client<Contacts>, state: &str) {
        let (tab, id) = state.split_once('\n').unwrap_or((state, ""));
        c.open_contacts();
        c.app.source = tab.parse().ok().filter(|k| *k < TABS.len()).unwrap_or(0);
        c.app.sel = (!id.is_empty()).then(|| id.to_string());
    }

    fn configure(c: &mut Client<Contacts>, s: &mut State, i: usize, serial: u32) {
        c.contacts_configure(s, i, serial);
    }

    fn close(c: &mut Client<Contacts>, s: &mut State, i: usize) {
        c.contacts_close(s, i);
    }

    fn key(c: &mut Client<Contacts>, s: &mut State, i: usize, code: u32) {
        c.contacts_key(s, i, code);
    }

    fn button(c: &mut Client<Contacts>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.contacts_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Contacts>, s: &mut State, i: usize) {
        c.contacts_motion(s, i);
    }

    fn wheel(c: &mut Client<Contacts>, s: &mut State, i: usize, steps: i32) {
        c.contacts_wheel(s, i, steps);
    }

    fn pointer_left(c: &mut Client<Contacts>) {
        c.contacts_editor().release();
    }

    fn draw(c: &Client<Contacts>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_contacts(canvas, surface, focused);
    }

    fn active(c: &mut Client<Contacts>, _i: usize, active: bool) {
        c.app.active = active;
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::contacts::Contacts::fd).into_iter().collect()
    }

    fn fd_ready(c: &mut Client<Contacts>, s: &mut State, _fd: std::os::fd::RawFd) {
        c.contacts_ready(s);
    }

    fn pasted(c: &mut Client<Contacts>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        if let (PasteKind::Text, Some(i)) = (kind, c.app.index(surface)) {
            c.contacts_editor().insert_text(&String::from_utf8_lossy(data));
            c.contacts_damage(s, i);
        }
    }
}

impl Client<Contacts> {
    /// The window; there is only ever one.
    pub fn open_contacts(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if self.app.backend.is_none() {
            if let Err(e) = self.start_contacts() {
                self.app.notice = Some(format!("non parte: {e}"));
            }
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    #[cfg(not(test))]
    fn start_contacts(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::contacts::Contacts::start(::contacts::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_contacts(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn contacts_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app, self.app.windows[i].size, self.cell())
    }

    fn contacts_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.contacts_layout(i);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        self.app.filter.set_size(cols, rows);
        if let Mode::Form(f) = &mut self.app.mode {
            for (e, r) in f.editors.iter_mut().zip(l.fields) {
                let (cols, rows) = Editor::cells_in(cell, r.2, r.3);
                e.set_size(cols, rows);
            }
        }
    }

    fn contacts_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    fn contacts_send(&mut self, cmd: Cmd) {
        if let Some(b) = &self.app.backend {
            b.send(cmd);
        }
    }

    /// The list scrolled so the chosen contact shows.
    fn contacts_follow(&mut self, i: usize) {
        let l = self.contacts_layout(i);
        let shown = (l.list.3 / l.entry_h).max(1) as usize;
        let ids: Vec<String> = self.app.visible().iter().map(|p| p.id.clone()).collect();
        let cur = self.app.current_id();
        let t = &mut self.app;
        t.list_top = t.list_top.min(ids.len().saturating_sub(1));
        if let Some(at) = cur.and_then(|c| ids.iter().position(|i| *i == c)) {
            if at < t.list_top {
                t.list_top = at;
            } else if at >= t.list_top + shown {
                t.list_top = at + 1 - shown;
            }
        }
    }

    pub(crate) fn contacts_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (110 * cell.0, 34 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.contacts_resize_editors(i);
        self.ack_configure(s, xdg, surface, serial);
    }

    pub(crate) fn contacts_close(&mut self, s: &mut State, i: usize) {
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        if self.app.windows.is_empty() {
            self.app = Contacts::default();
        }
    }

    /// The back end's news.
    pub(crate) fn contacts_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        let mut address = None;
        for e in b.take() {
            if let Event::Auth(url) = &e {
                address = Some(url.clone());
            }
            self.app.apply(e);
        }
        if let Some(url) = address {
            self.set_text_clipboard(url);
        }
        if !self.app.windows.is_empty() {
            self.contacts_resize_editors(0);
            self.contacts_follow(0);
            self.contacts_damage(s, 0);
        }
    }

    fn contacts_save(&mut self) {
        let Mode::Form(f) = &self.app.mode else { return };
        let form = Contacts::form_fields(f);
        let id = f.id.clone();
        if form.is_empty() {
            self.app.notice = Some("manca un nome, un numero o un'email".into());
            return;
        }
        self.app.notice = None;
        self.app.mode = Mode::Browse;
        self.contacts_send(Cmd::Save { id, form });
    }

    fn contacts_delete(&mut self) {
        if let Some(id) = self.app.current_id() {
            self.contacts_send(Cmd::Delete(id));
            self.app.sel = None;
        }
        self.app.mode = Mode::Browse;
    }

    pub(crate) fn contacts_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let (ctrl, shift) = (m & mods::CTRL != 0, m & mods::SHIFT != 0);
        if ctrl && matches!(base, Some(0x77 | 0x71)) {
            return self.contacts_close(s, i);
        }
        let rows = (self.contacts_layout(i).list.3 / self.cell().1).max(1) as isize;
        let t = &mut self.app;
        match &mut t.mode {
            Mode::Auth(_) => match sym {
                key::ESCAPE | key::RETURN | key::KP_ENTER => t.mode = Mode::Browse,
                _ => return,
            },
            Mode::Confirm => match sym {
                key::RETURN | key::KP_ENTER => self.contacts_delete(),
                key::ESCAPE => t.mode = Mode::Browse,
                _ => return,
            },
            Mode::Form(f) => {
                let n = f.editors.len();
                if ctrl && base == Some(0x73) || ctrl && matches!(sym, key::RETURN | key::KP_ENTER) {
                    self.contacts_save();
                } else if sym == key::ESCAPE {
                    t.mode = Mode::Browse;
                } else if matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
                    f.field = if shift || sym == key::ISO_LEFT_TAB { (f.field + n - 1) % n } else { (f.field + 1) % n };
                } else if sym == key::RETURN && f.field == 0 {
                    f.field = 1;
                } else {
                    match f.editors[f.field].key(sym, text, m) {
                        Effect::Unhandled => return,
                        Effect::Done => {}
                        Effect::Copy(text) => self.set_text_clipboard(text),
                        Effect::Paste => self.contacts_paste(),
                    }
                }
            }
            Mode::Browse => {
                if ctrl && base == Some(0x6e) {
                    t.mode = Mode::Form(Contacts::open_form(None));
                } else if ctrl && base == Some(0x72) {
                    t.notice = None;
                    self.contacts_send(Cmd::Sync);
                } else if ctrl && base == Some(0x67) {
                    t.notice = None;
                    self.contacts_send(if shift { Cmd::GoogleDisconnect } else { Cmd::GoogleConnect });
                } else if ctrl && base == Some(0x64) {
                    if t.current().is_some() {
                        t.mode = Mode::Confirm;
                    }
                } else if (ctrl && base == Some(0x65)) || matches!(sym, key::RETURN | key::KP_ENTER) {
                    if let Some(p) = t.current().cloned() {
                        t.mode = Mode::Form(Contacts::open_form(Some(&p)));
                    }
                } else if ctrl && matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
                    let n = TABS.len();
                    let k = if shift || sym == key::ISO_LEFT_TAB { (t.source + n - 1) % n } else { (t.source + 1) % n };
                    t.set_source(k);
                } else {
                    match sym {
                        key::UP => t.pick(-1),
                        key::DOWN => t.pick(1),
                        key::PAGE_UP => t.pick(-rows),
                        key::PAGE_DOWN => t.pick(rows),
                        key::ESCAPE => t.filter = Editor::new(),
                        _ => match t.filter.key(sym, text, m) {
                            Effect::Unhandled => return,
                            Effect::Done => {
                                t.list_top = 0;
                                t.sel = None;
                            }
                            Effect::Copy(text) => self.set_text_clipboard(text),
                            Effect::Paste => self.contacts_paste(),
                        },
                    }
                }
            }
        }
        self.contacts_resize_editors(i);
        self.contacts_follow(i);
        self.contacts_damage(s, i);
    }

    /// The editor the keys type into.
    fn contacts_editor(&mut self) -> &mut Editor {
        match &mut self.app.mode {
            Mode::Form(f) => &mut f.editors[f.field],
            _ => &mut self.app.filter,
        }
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn contacts_paste(&mut self) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            return self.contacts_editor().insert_text(&t);
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let Some(surface) = self.app.windows.first().map(|w| w.surface) else { return };
        if let Some(mime) = TEXT_TYPES.into_iter().find(|m| mimes.iter().any(|x| x == m)) {
            self.receive(offer, mime, surface, PasteKind::Text);
        }
    }

    pub(crate) fn contacts_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        use crate::chatui::contains;
        if button != 0x110 {
            return;
        }
        if !pressed {
            return self.contacts_editor().release();
        }
        let (x, y) = self.mouse.pos;
        let l = self.contacts_layout(i);
        if let Some(k) = l.rail_items.iter().position(|r| contains(*r, x, y)) {
            self.app.set_source(k);
        } else if contains(l.plus, x, y) {
            self.app.mode = Mode::Form(Contacts::open_form(None));
        } else if contains(l.list, x, y) {
            let k = self.app.list_top + ((y - l.list.1 as f64) / l.entry_h as f64) as usize;
            let id = self.app.visible().get(k).map(|p| p.id.clone());
            if id.is_some() {
                self.app.sel = id;
                self.app.detail_scroll = 0;
                if matches!(self.app.mode, Mode::Confirm) {
                    self.app.mode = Mode::Browse;
                }
            }
        } else if matches!(self.app.mode, Mode::Form(_)) {
            if contains(l.save, x, y) {
                self.contacts_save();
            } else if contains(l.cancel, x, y) {
                self.app.mode = Mode::Browse;
            } else if let Some(k) = l.fields.iter().position(|r| contains(*r, x, y)) {
                let r = l.fields[k];
                if let Mode::Form(f) = &mut self.app.mode {
                    f.field = k;
                }
                let now = Instant::now();
                let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
                self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
                let shift = s.mods() & mods::SHIFT != 0;
                let cell = self.cell();
                self.contacts_editor().press(cell, x - r.0 as f64, y - r.1 as f64, shift, double);
            }
        } else if matches!(self.app.mode, Mode::Confirm) {
            if contains(l.save, x, y) {
                self.contacts_delete();
            } else if contains(l.cancel, x, y) {
                self.app.mode = Mode::Browse;
            }
        } else if contains(l.edit, x, y) {
            if let Some(p) = self.app.current().cloned() {
                self.app.mode = Mode::Form(Contacts::open_form(Some(&p)));
            }
        } else if contains(l.delete, x, y) {
            if self.app.current().is_some() {
                self.app.mode = Mode::Confirm;
            }
        } else if contains(l.filter, x, y) {
            let now = Instant::now();
            let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
            self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
            let shift = s.mods() & mods::SHIFT != 0;
            let cell = self.cell();
            self.app.filter.press(cell, x - l.filter.0 as f64, y - l.filter.1 as f64, shift, double);
        }
        self.contacts_resize_editors(i);
        self.contacts_follow(i);
        self.contacts_damage(s, i);
    }

    pub(crate) fn contacts_motion(&mut self, s: &mut State, i: usize) {
        if self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.contacts_layout(i);
            let cell = self.cell();
            let (bx, by) = match &self.app.mode {
                Mode::Form(f) => (l.fields[f.field].0, l.fields[f.field].1),
                _ => (l.filter.0, l.filter.1),
            };
            if self.contacts_editor().drag(cell, x - bx as f64, y - by as f64) {
                self.contacts_damage(s, i);
            }
        }
    }

    pub(crate) fn contacts_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        use crate::chatui::contains;
        let (x, y) = self.mouse.pos;
        let l = self.contacts_layout(i);
        if contains(l.list, x, y) {
            let max = self.app.visible().len().saturating_sub(1);
            self.app.list_top = (self.app.list_top as isize + steps as isize * 3).clamp(0, max as isize) as usize;
        } else if contains(l.body, x, y) {
            self.app.detail_scroll = (self.app.detail_scroll as isize + steps as isize).max(0) as usize;
        } else {
            return;
        }
        self.contacts_damage(s, i);
    }

    pub(crate) fn draw_contacts(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::new();
        }
        let Some(g) = g.as_mut() else { return };
        let size = self.app.windows[i].size;
        draw::draw(c, g, &self.app, size, focused, ::contacts::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, name: &str, phones: &[&str], emails: &[&str], sources: &[&str]) -> Contact {
        Contact { id: id.into(), name: name.into(), phones: phones.iter().map(|s| s.to_string()).collect(), emails: emails.iter().map(|s| s.to_string()).collect(), links: sources.iter().map(|s| (format!("{s}:{id}"), 1_764_500_000)).collect(), ..Default::default() }
    }

    fn people() -> Vec<Contact> {
        vec![
            person("a", "Anna Rossi", &["+393331112222"], &["anna@example.com"], &["google", "wa", "mail"]),
            person("b", "Bruno Bianchi", &["+390612345678"], &[], &["google"]),
            person("c", "", &["+393339998888"], &[], &["wa"]),
            Contact { id: "d".into(), name: "Dino".into(), notes: "il vicino\nsuona il sax".into(), edited: true, ..Default::default() },
        ]
    }

    #[test]
    fn the_rail_filters_by_source_and_the_search_by_what_is_typed() {
        let mut a = Contacts { book: people(), ..Default::default() };
        assert_eq!(a.tabs().iter().map(|t| t.1).collect::<Vec<_>>(), vec![4, 2, 2, 0, 1, 1]);
        a.set_source(2);
        assert_eq!(a.visible().len(), 2);
        a.set_source(0);
        a.filter.insert_text("333111");
        assert_eq!(a.visible().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
    }

    #[test]
    fn a_form_gives_the_fields_and_back() {
        let p = people().remove(0);
        let f = Contacts::open_form(Some(&p));
        assert_eq!(Contacts::form_fields(&f), p.fields());
        let mut f = Contacts::open_form(None);
        f.editors[1].insert_text("333 1\n\n 340 2; ");
        assert_eq!(Contacts::form_fields(&f).phones, vec!["333 1", "340 2"]);
    }

    #[test]
    fn the_arrows_move_the_choice() {
        let mut a = Contacts { book: people(), ..Default::default() };
        assert_eq!(a.current_id().as_deref(), Some("a"));
        a.pick(2);
        assert_eq!(a.current_id().as_deref(), Some("c"));
        a.pick(10);
        assert_eq!(a.current_id().as_deref(), Some("d"));
        a.apply(Event::Saved("b".into()));
        assert_eq!(a.current_id().as_deref(), Some("b"));
    }

    /// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the list, the form, the deletion.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Contacts::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open);
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel, (1100, 760));
        a.contacts_configure(&mut s, 0, 1);
        a.app.book = people();
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for name in ["contacts-list", "contacts-form", "contacts-confirm", "contacts-auth"] {
            a.app.mode = match name {
                "contacts-form" => Mode::Form(Contacts::open_form(a.app.current().cloned().as_ref())),
                "contacts-confirm" => Mode::Confirm,
                "contacts-auth" => Mode::Auth("https://accounts.google.com/o/oauth2/v2/auth?client_id=1234567890-abcdefghijklmnop.apps.googleusercontent.com&redirect_uri=http%3A%2F%2F127.0.0.1%3A40123&response_type=code&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcontacts&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&state=abc".into()),
                _ => Mode::Browse,
            };
            a.contacts_configure(&mut s, 0, 1);
            let mut px = vec![0u32; 1100 * 760];
            a.draw_contacts(&mut Canvas::new(&mut px, 1100, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1100, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_contacts(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }
}

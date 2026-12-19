//! notes, the notebook app. One window: the rail (notebooks, tags, the
//! trash), the list with its search, and the chosen note, to read (Markdown
//! drawn lightly) or to edit (`draw.rs`). The folder of files is the
//! `notes` crate's, on a thread of its own: this window shows it, sends what
//! the person writes a moment after typing stops, and finds out what other
//! programs change.

mod draw;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ::notes::markdown::{self, Marker};
use ::notes::model::{self, clean_notebook, Note};
use ::notes::search::Index;
use ::notes::{Cmd, Event};
use wire::*;

use crate::canvas::Canvas;
use crate::client::{quote, Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

const APP_ID: &str = "davide-notes";
const TITLE: &str = "Note";
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// How long after the last key a note is written.
const AUTOSAVE: Duration = Duration::from_millis(800);

mod key {
    pub const RETURN: u32 = 0xff0d;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const UP: u32 = 0xff52;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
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

/// What the rail picks out.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    All,
    Book(String),
    Tag(String),
    Trash,
}

impl Filter {
    fn encode(&self) -> String {
        match self {
            Filter::All => "all".into(),
            Filter::Book(b) => format!("book:{b}"),
            Filter::Tag(t) => format!("tag:{t}"),
            Filter::Trash => "trash".into(),
        }
    }

    fn decode(s: &str) -> Filter {
        match s.split_once(':') {
            Some(("book", b)) => Filter::Book(b.into()),
            Some(("tag", t)) => Filter::Tag(t.into()),
            _ if s == "trash" => Filter::Trash,
            _ => Filter::All,
        }
    }
}

/// A line of the rail.
#[derive(Clone)]
pub struct RailItem {
    /// `None`: a heading.
    pub filter: Option<Filter>,
    pub label: String,
    pub depth: usize,
    pub count: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Focus {
    Search,
    Body,
}

/// What waits for the note to be written.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    Trash,
    Move(String),
}

/// The note in the right pane.
pub struct Doc {
    /// `None` until a new note is first written.
    pub path: Option<String>,
    pub notebook: String,
    pub front: String,
    pub editor: Editor,
    /// Hash of the file the text was made from.
    pub base: Option<u64>,
    /// The editor's text as last looked at, to tell an edit.
    seen: u64,
    pub dirty: bool,
    edited: Instant,
    /// The `id` of the save in flight.
    saving: Option<u64>,
    /// A move is in flight.
    moving: bool,
    after: Option<After>,
    pub edit: bool,
    /// In the trash: only to read.
    pub trashed: bool,
    pub scroll: usize,
    /// Title, tags and so on of the text as it is now.
    pub meta: Note,
}

impl Doc {
    fn new(path: Option<String>, notebook: &str, front: &str, body: &str, base: Option<u64>, meta: Note) -> Doc {
        let mut editor = Editor::new();
        editor.insert_text(body);
        editor.key(key::HOME, None, mods::CTRL);
        Doc { path, notebook: notebook.into(), front: front.into(), seen: model::hash(editor.text().as_bytes()), editor, base, dirty: false, edited: Instant::now(), saving: None, moving: false, after: None, edit: false, trashed: false, scroll: 0, meta }
    }

    fn of(n: &Note, trashed: bool) -> Doc {
        let mut d = Doc::new(Some(n.path.clone()), n.notebook(), &n.front, &n.body, Some(n.hash), n.clone());
        d.trashed = trashed;
        d
    }

    fn blank(notebook: &str) -> Doc {
        let mut d = Doc::new(None, notebook, "", "", None, Note::parse("", "", 0, 0));
        d.edit = true;
        d
    }

    pub fn text(&self) -> String {
        format!("{}{}", self.front, self.editor.text())
    }

    /// Looks at the editor's text: an edit makes the note dirty and its title
    /// and tags new.
    fn touched(&mut self) {
        let h = model::hash(self.editor.text().as_bytes());
        if h != self.seen {
            self.seen = h;
            self.dirty = true;
            self.edited = Instant::now();
            self.refresh_meta();
        }
    }

    fn refresh_meta(&mut self) {
        let path = self.path.clone().unwrap_or_default();
        let mut meta = Note::parse(&path, &self.text(), self.meta.created, self.meta.modified);
        meta.hash = self.meta.hash;
        self.meta = meta;
    }

    /// Replaces the text with `body`, as an edit.
    fn set_body(&mut self, front: Option<String>, body: &str) {
        if let Some(f) = front {
            self.front = f;
        }
        let mut e = Editor::new();
        e.insert_text(body);
        e.key(key::HOME, None, mods::CTRL);
        self.editor = e;
        self.touched();
        self.dirty = true;
        self.refresh_meta();
    }

    fn blank_text(&self) -> bool {
        self.editor.text().trim().is_empty()
    }
}

#[derive(Default)]
pub enum Mode {
    #[default]
    Browse,
    Rename(Editor),
    Move(Editor),
    /// "Delete for good?" for a note in the trash.
    Confirm,
}

pub struct Notes {
    pub windows: Vec<Window>,
    backend: Option<::notes::Notes>,
    pub notice: Option<String>,
    pub notes: Vec<Arc<Note>>,
    pub trash: Vec<Arc<Note>>,
    pub books: Vec<String>,
    index: Index,
    trash_index: Index,
    pub rail: Vec<RailItem>,
    pub filter: Filter,
    pub rail_top: usize,
    pub search: Editor,
    /// What the rail and the search let through, in order.
    pub shown: Vec<Arc<Note>>,
    pub focus: Focus,
    pub doc: Option<Doc>,
    pub list_top: usize,
    pub mode: Mode,
    /// A note to open when the list arrives (after an upgrade).
    want: Option<String>,
    /// The first list has come.
    pub loaded: bool,
    next_id: u64,
    active: bool,
}

impl Default for Notes {
    fn default() -> Notes {
        Notes {
            windows: Vec::new(),
            backend: None,
            notice: None,
            notes: Vec::new(),
            trash: Vec::new(),
            books: Vec::new(),
            index: Index::build(&[]),
            trash_index: Index::build(&[]),
            rail: Vec::new(),
            filter: Filter::All,
            rail_top: 0,
            search: Editor::new(),
            shown: Vec::new(),
            focus: Focus::Search,
            doc: None,
            list_top: 0,
            mode: Mode::Browse,
            want: None,
            loaded: false,
            next_id: 1,
            active: false,
        }
    }
}

impl Notes {
    fn in_filter(&self, n: &Note) -> bool {
        match &self.filter {
            Filter::All | Filter::Trash => true,
            Filter::Book(b) => n.notebook() == b || n.path.strip_prefix(b.as_str()).is_some_and(|r| r.starts_with('/')),
            Filter::Tag(t) => n.tags.contains(t),
        }
    }

    fn refresh_rail(&mut self) {
        let mut rail = vec![RailItem { filter: Some(Filter::All), label: "Tutte le note".into(), depth: 0, count: self.notes.len() }];
        let mut books = self.books.clone();
        for n in &self.notes {
            let mut p = n.notebook();
            while !p.is_empty() {
                if !books.iter().any(|b| b == p) {
                    books.push(p.to_string());
                }
                p = p.rsplit_once('/').map_or("", |(d, _)| d);
            }
        }
        books.sort();
        for b in books {
            let count = self.notes.iter().filter(|n| n.notebook() == b || n.path.strip_prefix(b.as_str()).is_some_and(|r| r.starts_with('/'))).count();
            rail.push(RailItem { depth: b.matches('/').count(), label: b.rsplit('/').next().unwrap_or(&b).to_string(), count, filter: Some(Filter::Book(b)) });
        }
        let mut tags: Vec<(String, usize)> = Vec::new();
        for n in &self.notes {
            for t in &n.tags {
                match tags.iter_mut().find(|(x, _)| x == t) {
                    Some((_, c)) => *c += 1,
                    None => tags.push((t.clone(), 1)),
                }
            }
        }
        tags.sort();
        if !tags.is_empty() {
            rail.push(RailItem { filter: None, label: "TAG".into(), depth: 0, count: 0 });
            rail.extend(tags.into_iter().map(|(t, count)| RailItem { label: format!("#{t}"), depth: 0, count, filter: Some(Filter::Tag(t)) }));
        }
        rail.push(RailItem { filter: Some(Filter::Trash), label: "Cestino".into(), depth: 0, count: self.trash.len() });
        self.rail = rail;
        if !self.rail.iter().any(|r| r.filter.as_ref() == Some(&self.filter)) {
            self.filter = Filter::All;
        }
    }

    /// The list for the rail's choice and the search.
    fn refresh(&mut self) {
        let (list, index) = if self.filter == Filter::Trash { (&self.trash, &self.trash_index) } else { (&self.notes, &self.index) };
        let hits = index.query(self.search.text());
        self.shown = hits.into_iter().map(|i| list[i].clone()).filter(|n| self.in_filter(n)).collect();
        self.list_top = self.list_top.min(self.shown.len().saturating_sub(1));
    }

    fn shown_at(&self) -> Option<usize> {
        let path = self.doc.as_ref()?.path.as_ref()?;
        self.shown.iter().position(|n| n.path == *path)
    }

    fn set_filter(&mut self, f: Filter) {
        if self.filter != f {
            self.flush();
            self.filter = f;
            self.list_top = 0;
            self.refresh();
            self.ensure_doc();
        }
    }

    fn cycle_filter(&mut self, back: bool) {
        let items: Vec<&Filter> = self.rail.iter().filter_map(|r| r.filter.as_ref()).collect();
        let at = items.iter().position(|f| **f == self.filter).unwrap_or(0);
        let n = items.len();
        let to = items[if back { (at + n - 1) % n } else { (at + 1) % n }].clone();
        self.set_filter(to);
    }

    /// The right pane shows a note the list has, if it can.
    fn ensure_doc(&mut self) {
        let trash = self.filter == Filter::Trash;
        if let Some(want) = self.want.take() {
            if let Some(n) = self.shown.iter().find(|n| n.path == want).cloned() {
                self.doc = Some(Doc::of(&n, trash));
                return;
            }
            if !self.loaded {
                self.want = Some(want);
                return;
            }
        }
        let keep = match &self.doc {
            None => false,
            Some(d) if d.trashed != trash => false,
            Some(d) if d.path.is_none() => !trash,
            Some(d) => d.dirty || d.saving.is_some() || d.moving || self.shown.iter().any(|n| Some(&n.path) == d.path.as_ref()),
        };
        if !keep {
            self.doc = self.shown.first().map(|n| Doc::of(n, trash));
        }
    }

    /// What the folder's new list means for the open note.
    fn sync_doc(&mut self) {
        let trashed = self.filter == Filter::Trash;
        let Some(d) = &mut self.doc else { return };
        let Some(path) = d.path.clone() else { return };
        if d.saving.is_some() || d.moving {
            return;
        }
        let list = if d.trashed { &self.trash } else { &self.notes };
        match list.iter().find(|n| n.path == path) {
            Some(n) if Some(n.hash) != d.base && !d.dirty => {
                let (edit, scroll) = (d.edit, d.scroll);
                let mut fresh = Doc::of(n, d.trashed);
                (fresh.edit, fresh.scroll) = (edit, scroll);
                *d = fresh;
            }
            Some(_) => {}
            None if d.dirty && !d.trashed => {
                d.path = None;
                d.base = None;
            }
            None => self.doc = None,
        }
        let _ = trashed;
    }

    fn apply(&mut self, e: Event) {
        match e {
            Event::Notes { notes, trash, books } => {
                self.index = Index::build(&notes);
                self.trash_index = Index::build(&trash);
                (self.notes, self.trash, self.books) = (notes, trash, books);
                self.loaded = true;
                self.refresh_rail();
                self.refresh();
                self.sync_doc();
                self.ensure_doc();
            }
            Event::Saved { id, result } => self.saved(id, result),
            Event::Moved { from, to } => {
                if let Some(d) = &mut self.doc {
                    if d.moving && d.path.as_deref() == Some(from.as_str()) {
                        d.moving = false;
                        if let Some(to) = to {
                            d.notebook = to.rsplit_once('/').map_or("", |(b, _)| b).to_string();
                            d.path = Some(to);
                        }
                    }
                }
            }
            Event::Notice(n) => self.notice = Some(n),
        }
    }

    fn saved(&mut self, id: u64, result: Result<::notes::Saved, String>) {
        let Some(d) = self.doc.as_mut().filter(|d| d.saving == Some(id)) else { return };
        d.saving = None;
        match result {
            Ok(s) => {
                if s.conflict {
                    self.notice = Some("Il file era cambiato fuori: la tua versione è in un file a parte, accanto all'altra".into());
                }
                d.notebook = s.path.rsplit_once('/').map_or("", |(b, _)| b).to_string();
                d.path = Some(s.path);
                d.base = Some(s.hash);
                d.meta.hash = s.hash;
            }
            Err(e) => {
                d.edited = Instant::now();
                d.after = None;
                self.notice = Some(format!("non salvata: {e}"));
                return;
            }
        }
        if d.dirty {
            return self.flush();
        }
        if let Some(a) = d.after.take() {
            self.perform(a);
        }
    }

    /// Writes the open note if it has changes and no write is in flight.
    fn flush(&mut self) {
        let Some(d) = &mut self.doc else { return };
        if d.trashed || !d.dirty || d.saving.is_some() || d.moving || (d.path.is_none() && d.blank_text()) {
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        d.saving = Some(id);
        d.dirty = false;
        let cmd = Cmd::Save { id, path: d.path.clone(), notebook: d.notebook.clone(), text: d.text(), base: d.base };
        self.send(cmd);
    }

    fn send(&self, cmd: Cmd) {
        if let Some(b) = &self.backend {
            b.send(cmd);
        }
    }

    /// Does `a` to the open note once what it holds is written.
    fn then(&mut self, a: After) {
        let Some(d) = &mut self.doc else { return };
        if d.dirty || d.saving.is_some() {
            d.after = Some(a);
            self.flush();
        } else {
            self.perform(a);
        }
    }

    fn perform(&mut self, a: After) {
        let Some(d) = &mut self.doc else { return };
        let Some(path) = d.path.clone() else { return };
        match a {
            After::Trash => {
                self.doc = None;
                self.notice = Some("Nel cestino: si ripristina da lì".into());
                self.send(Cmd::Trash(path));
            }
            After::Move(nb) => {
                d.moving = true;
                self.send(Cmd::Move { path, notebook: nb });
            }
        }
    }

    /// Opens the note at `i` of the list (writing the one that was open).
    fn open_at(&mut self, i: usize) {
        let Some(n) = self.shown.get(i).cloned() else { return };
        if self.doc.as_ref().and_then(|d| d.path.as_ref()) == Some(&n.path) {
            return;
        }
        self.flush();
        let edit = self.doc.as_ref().is_some_and(|d| d.edit && self.focus == Focus::Body);
        let mut d = Doc::of(&n, self.filter == Filter::Trash);
        d.edit = edit && !d.trashed;
        self.doc = Some(d);
    }

    fn pick(&mut self, delta: isize) {
        if self.shown.is_empty() {
            return;
        }
        let at = self.shown_at().map_or(if delta > 0 { -1 } else { 0 }, |i| i as isize);
        let to = (at + delta).clamp(0, self.shown.len() as isize - 1) as usize;
        self.open_at(to);
    }

    fn new_note(&mut self) {
        if self.filter == Filter::Trash {
            self.set_filter(Filter::All);
        }
        if self.doc.as_ref().is_some_and(|d| d.path.is_none() && d.blank_text()) {
            self.focus = Focus::Body;
            return;
        }
        self.flush();
        let nb = match &self.filter {
            Filter::Book(b) => b.clone(),
            _ => String::new(),
        };
        self.doc = Some(Doc::blank(&nb));
        self.focus = Focus::Body;
        self.mode = Mode::Browse;
    }

    fn toggle_pin(&mut self) {
        if let Some(d) = self.doc.as_mut().filter(|d| !d.trashed) {
            d.front = model::set_pinned(&d.front, !d.meta.pinned);
            d.dirty = true;
            d.edited = Instant::now() - AUTOSAVE;
            d.refresh_meta();
        }
    }

    fn toggle_edit(&mut self) {
        if let Some(d) = self.doc.as_mut().filter(|d| !d.trashed) {
            d.edit = !d.edit;
            self.focus = if d.edit { Focus::Body } else { self.focus };
            if !d.edit {
                d.scroll = 0;
            }
        }
    }

    fn rename_to(&mut self, title: &str) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }
        if let Some(d) = self.doc.as_mut().filter(|d| !d.trashed) {
            let (front, body) = model::set_title(&d.front, d.editor.text(), title);
            d.set_body(Some(front), &body);
            d.edited = Instant::now() - AUTOSAVE;
        }
    }

    /// The editor the keys type into.
    fn editor(&mut self) -> &mut Editor {
        match &mut self.mode {
            Mode::Rename(e) | Mode::Move(e) => e,
            _ => match (&mut self.doc, self.focus) {
                (Some(d), Focus::Body) if d.edit && !d.trashed => &mut d.editor,
                _ => &mut self.search,
            },
        }
    }

    /// The notebooks that match `typed`, for the move prompt.
    pub fn suggestions(&self, typed: &str) -> Vec<String> {
        let mut all: Vec<String> = self.books.clone();
        for n in &self.notes {
            if !all.iter().any(|b| b == n.notebook()) && !n.notebook().is_empty() {
                all.push(n.notebook().to_string());
            }
        }
        all.sort();
        let t = typed.trim().to_lowercase();
        all.into_iter().filter(|b| b.to_lowercase().contains(&t) && b.to_lowercase() != t).take(6).collect()
    }

    fn timed(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty || d.saving.is_some())
    }
}

impl Program for Notes {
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

    /// An upgrade waits for what is not written yet.
    fn working(&self) -> bool {
        self.timed() || self.doc.as_ref().is_some_and(|d| d.moving)
    }

    fn request(c: &mut Client<Notes>, _: Open) {
        c.open_notes();
    }

    /// The rail's choice and the open note.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}", self.filter.encode(), self.doc.as_ref().and_then(|d| d.path.as_deref()).unwrap_or("")))
    }

    fn restore(c: &mut Client<Notes>, state: &str) {
        let (filter, path) = state.split_once('\n').unwrap_or((state, ""));
        c.open_notes();
        c.app.filter = Filter::decode(filter);
        c.app.want = (!path.is_empty()).then(|| path.to_string());
    }

    fn configure(c: &mut Client<Notes>, s: &mut State, i: usize, serial: u32) {
        c.notes_configure(s, i, serial);
    }

    fn close(c: &mut Client<Notes>, s: &mut State, i: usize) {
        c.notes_close(s, i);
    }

    fn key(c: &mut Client<Notes>, s: &mut State, i: usize, code: u32) {
        c.notes_key(s, i, code);
    }

    fn button(c: &mut Client<Notes>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.notes_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Notes>, s: &mut State, i: usize) {
        c.notes_motion(s, i);
    }

    fn wheel(c: &mut Client<Notes>, s: &mut State, i: usize, steps: i32) {
        c.notes_wheel(s, i, steps);
    }

    fn pointer_left(c: &mut Client<Notes>) {
        c.app.editor().release();
    }

    fn draw(c: &Client<Notes>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_notes(canvas, surface, focused);
    }

    fn active(c: &mut Client<Notes>, _i: usize, active: bool) {
        c.app.active = active;
        if !active {
            c.app.flush();
        }
    }

    fn tick_every(&self) -> Option<Duration> {
        self.timed().then_some(Duration::from_millis(250))
    }

    fn tick(c: &mut Client<Notes>, s: &mut State) {
        if c.app.doc.as_ref().is_some_and(|d| d.dirty && d.edited.elapsed() >= AUTOSAVE) {
            c.app.flush();
        }
        if let Some(i) = c.app.windows.first().map(|_| 0) {
            c.notes_damage(s, i);
        }
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::notes::Notes::fd).into_iter().collect()
    }

    fn fd_ready(c: &mut Client<Notes>, s: &mut State, _fd: std::os::fd::RawFd) {
        c.notes_ready(s);
    }

    fn pasted(c: &mut Client<Notes>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        if let (PasteKind::Text, Some(i)) = (kind, c.app.index(surface)) {
            c.app.editor().insert_text(&String::from_utf8_lossy(data));
            c.notes_edited(s, i);
        }
    }
}

impl Client<Notes> {
    /// The window; there is only ever one.
    pub fn open_notes(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if self.app.backend.is_none() {
            if let Err(e) = self.start_notes() {
                self.app.notice = Some(format!("non parte: {e}"));
            }
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    #[cfg(not(test))]
    fn start_notes(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::notes::Notes::start(::notes::folder(), ::notes::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_notes(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn notes_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app, self.app.windows[i].size, self.cell())
    }

    fn notes_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.notes_layout(i);
        let (cols, rows) = Editor::cells_in(cell, l.filter.2, l.filter.3);
        self.app.search.set_size(cols, rows);
        let (cols, rows) = Editor::cells_in(cell, l.body.2, l.body.3);
        if let Some(d) = &mut self.app.doc {
            d.editor.set_size(cols, rows);
        }
        let (cols, rows) = Editor::cells_in(cell, l.prompt_field.2, l.prompt_field.3);
        if let Mode::Rename(e) | Mode::Move(e) = &mut self.app.mode {
            e.set_size(cols, rows);
        }
    }

    pub(crate) fn notes_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    /// The list scrolled so the open note shows, the rail so the filter does.
    fn notes_follow(&mut self, i: usize) {
        let l = self.notes_layout(i);
        let shown = (l.list.3 / l.entry_h).max(1) as usize;
        let at = self.app.shown_at();
        let rows = (l.rail.3 / (self.cell().1 + 16)).max(1) as usize;
        let t = &mut self.app;
        t.list_top = t.list_top.min(t.shown.len().saturating_sub(1));
        if let Some(at) = at {
            if at < t.list_top {
                t.list_top = at;
            } else if at >= t.list_top + shown {
                t.list_top = at + 1 - shown;
            }
        }
        if let Some(k) = t.rail.iter().position(|r| r.filter.as_ref() == Some(&t.filter)) {
            if k < t.rail_top {
                t.rail_top = k;
            } else if k >= t.rail_top + rows {
                t.rail_top = k + 1 - rows;
            }
        }
    }

    pub(crate) fn notes_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (120 * cell.0, 36 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.notes_resize_editors(i);
        self.ack_configure(s, xdg, surface, serial);
    }

    pub(crate) fn notes_close(&mut self, s: &mut State, i: usize) {
        self.app.flush();
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        if self.app.windows.is_empty() {
            self.app = Notes::default();
        }
    }

    /// The back end's news.
    pub(crate) fn notes_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        for e in b.take() {
            self.app.apply(e);
        }
        if !self.app.windows.is_empty() {
            self.notes_resize_editors(0);
            self.notes_follow(0);
            self.notes_damage(s, 0);
        }
    }

    /// The text may have changed: the note is dirty, the list follows a
    /// search.
    pub(crate) fn notes_edited(&mut self, s: &mut State, i: usize) {
        let before = self.app.search.text().to_string();
        if let Some(d) = &mut self.app.doc {
            d.touched();
        }
        if self.app.search.text() != before {
            self.app.refresh();
            self.app.ensure_doc();
        }
        self.notes_resize_editors(i);
        self.notes_follow(i);
        self.notes_damage(s, i);
    }

    /// The lines of the open note as read, for the width of the body.
    fn notes_lines(&self, i: usize) -> Vec<markdown::Line> {
        let l = self.notes_layout(i);
        match &self.app.doc {
            Some(d) => markdown::layout(d.editor.text(), (l.body.2 / self.cell().0).max(8) as usize),
            None => Vec::new(),
        }
    }

    fn notes_scroll(&mut self, i: usize, delta: isize) {
        let rows = (self.notes_layout(i).body.3 / self.cell().1).max(1) as usize;
        let max = self.notes_lines(i).len().saturating_sub(rows);
        if let Some(d) = &mut self.app.doc {
            d.scroll = (d.scroll as isize + delta).clamp(0, max as isize) as usize;
        }
    }

    fn notes_copy_plain(&mut self) {
        if let Some(d) = &self.app.doc {
            let text = markdown::plain(d.editor.text());
            self.set_text_clipboard(text);
            self.app.notice = Some("Copiata come testo semplice".into());
        }
    }

    fn notes_restore(&mut self) {
        if let Some(d) = self.app.doc.take().filter(|d| d.trashed) {
            if let Some(p) = d.path {
                self.app.send(Cmd::Restore(p));
                self.app.notice = Some("Ripristinata".into());
            }
        }
    }

    fn notes_purge(&mut self) {
        if let Some(d) = self.app.doc.take().filter(|d| d.trashed) {
            if let Some(p) = d.path {
                self.app.send(Cmd::Purge(p));
            }
        }
        self.app.mode = Mode::Browse;
    }

    fn notes_open_link(&self, url: &str) {
        if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
            self.spawn(&format!("xdg-open {}", quote(url)));
        }
    }

    pub(crate) fn notes_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let (ctrl, shift) = (m & mods::CTRL != 0, m & mods::SHIFT != 0);
        let letter = |c: char| ctrl && base == Some(c as u32);
        if letter('w') || letter('q') {
            return self.notes_close(s, i);
        }
        self.app.notice = None;
        let rows = (self.notes_layout(i).list.3 / self.cell().1).max(1) as isize;
        let enter = matches!(sym, key::RETURN | key::KP_ENTER);
        match &self.app.mode {
            Mode::Confirm => match sym {
                key::RETURN | key::KP_ENTER => self.notes_purge(),
                key::ESCAPE => self.app.mode = Mode::Browse,
                _ => return,
            },
            Mode::Rename(_) | Mode::Move(_) => {
                let renaming = matches!(self.app.mode, Mode::Rename(_));
                if enter {
                    let typed = self.app.editor().text().to_string();
                    self.app.mode = Mode::Browse;
                    if renaming {
                        self.app.rename_to(&typed);
                    } else if let Some(nb) = clean_notebook(&typed) {
                        self.app.then(After::Move(nb));
                    } else {
                        self.app.notice = Some("nome del quaderno non valido".into());
                    }
                } else if sym == key::ESCAPE {
                    self.app.mode = Mode::Browse;
                } else if sym == key::TAB && !renaming {
                    let typed = self.app.editor().text().to_string();
                    if let Some(first) = self.app.suggestions(&typed).into_iter().next() {
                        let mut e = Editor::new();
                        e.insert_text(&first);
                        self.app.mode = Mode::Move(e);
                    }
                } else {
                    match self.app.editor().key(sym, text, m) {
                        Effect::Unhandled => return,
                        Effect::Done => {}
                        Effect::Copy(t) => self.set_text_clipboard(t),
                        Effect::Paste => self.notes_paste(),
                    }
                }
            }
            Mode::Browse => {
                let trash = self.app.filter == Filter::Trash;
                if letter('n') {
                    self.app.new_note();
                } else if letter('f') || letter('k') {
                    self.app.focus = Focus::Search;
                } else if letter('e') {
                    self.app.toggle_edit();
                } else if letter('p') {
                    self.app.toggle_pin();
                } else if letter('s') {
                    if let Some(d) = &mut self.app.doc {
                        d.edited = Instant::now() - AUTOSAVE;
                    }
                    self.app.flush();
                } else if ctrl && shift && base == Some('c' as u32) {
                    self.notes_copy_plain();
                } else if ctrl && shift && base == Some('r' as u32) {
                    self.app.send(Cmd::Sync);
                } else if letter('r') {
                    if let Some(d) = self.app.doc.as_ref().filter(|d| !d.trashed) {
                        let mut e = Editor::new();
                        e.insert_text(&d.meta.title);
                        self.app.mode = Mode::Rename(e);
                    }
                } else if letter('m') {
                    if let Some(d) = self.app.doc.as_ref().filter(|d| !d.trashed && d.path.is_some()) {
                        let mut e = Editor::new();
                        e.insert_text(&d.notebook);
                        self.app.mode = Mode::Move(e);
                    }
                } else if letter('d') {
                    if trash {
                        if self.app.doc.is_some() {
                            self.app.mode = Mode::Confirm;
                        }
                    } else {
                        self.app.then(After::Trash);
                    }
                } else if letter('z') && trash {
                    self.notes_restore();
                } else if ctrl && matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
                    self.app.cycle_filter(shift || sym == key::ISO_LEFT_TAB);
                } else if self.app.focus == Focus::Search {
                    match sym {
                        key::UP => self.app.pick(-1),
                        key::DOWN => self.app.pick(1),
                        key::PAGE_UP => self.app.pick(-rows),
                        key::PAGE_DOWN => self.app.pick(rows),
                        _ if enter => {
                            if let Some(d) = self.app.doc.as_mut() {
                                d.edit = !d.trashed;
                                self.app.focus = Focus::Body;
                            }
                        }
                        key::ESCAPE => {
                            self.app.search = Editor::new();
                            self.app.refresh();
                            self.app.ensure_doc();
                        }
                        _ => match self.app.search.key(sym, text, m) {
                            Effect::Unhandled => return,
                            Effect::Done => {
                                self.app.list_top = 0;
                                self.app.refresh();
                                self.app.ensure_doc();
                            }
                            Effect::Copy(t) => self.set_text_clipboard(t),
                            Effect::Paste => self.notes_paste(),
                        },
                    }
                } else if sym == key::ESCAPE {
                    self.app.focus = Focus::Search;
                    self.app.flush();
                } else if self.app.doc.as_ref().is_some_and(|d| d.edit && !d.trashed) {
                    let d = self.app.doc.as_mut().expect("doc");
                    match d.editor.key(sym, text, m) {
                        Effect::Unhandled => return,
                        Effect::Done => {}
                        Effect::Copy(t) => self.set_text_clipboard(t),
                        Effect::Paste => self.notes_paste(),
                    }
                    self.app.doc.as_mut().expect("doc").touched();
                } else {
                    match sym {
                        key::UP => self.notes_scroll(i, -1),
                        key::DOWN => self.notes_scroll(i, 1),
                        key::PAGE_UP => self.notes_scroll(i, -rows),
                        key::PAGE_DOWN => self.notes_scroll(i, rows),
                        key::HOME => self.notes_scroll(i, isize::MIN / 2),
                        key::END => self.notes_scroll(i, isize::MAX / 2),
                        _ if enter => self.app.toggle_edit(),
                        _ => return,
                    }
                }
            }
        }
        self.notes_resize_editors(i);
        self.notes_follow(i);
        self.notes_damage(s, i);
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn notes_paste(&mut self) {
        if let Some((_, t)) = &self.text_clip {
            let t = t.clone();
            return self.app.editor().insert_text(&t);
        }
        let Some(offer) = self.clipboard else { return };
        let mimes = self.offers.get(&offer).cloned().unwrap_or_default();
        let Some(surface) = self.app.windows.first().map(|w| w.surface) else { return };
        if let Some(mime) = TEXT_TYPES.into_iter().find(|m| mimes.iter().any(|x| x == m)) {
            self.receive(offer, mime, surface, PasteKind::Text);
        }
    }

    fn notes_click_count(&mut self) -> bool {
        let now = Instant::now();
        let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
        double
    }

    pub(crate) fn notes_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        use crate::chatui::contains;
        if button != 0x110 {
            return;
        }
        if !pressed {
            return self.app.editor().release();
        }
        let (x, y) = self.mouse.pos;
        let l = self.notes_layout(i);
        let cell = self.cell();
        let shift = s.mods() & mods::SHIFT != 0;
        if !matches!(self.app.mode, Mode::Browse) {
            let confirm = matches!(self.app.mode, Mode::Confirm);
            if confirm && contains(l.ok, x, y) {
                self.notes_purge();
            } else if contains(l.cancel, x, y) || (!contains(l.prompt, x, y) && !confirm) {
                self.app.mode = Mode::Browse;
            } else if contains(l.prompt_field, x, y) {
                let double = self.notes_click_count();
                self.app.editor().press(cell, x - l.prompt_field.0 as f64, y - l.prompt_field.1 as f64, shift, double);
            } else if let Some(k) = l.suggestions.iter().position(|r| contains(*r, x, y)) {
                let typed = self.app.editor().text().to_string();
                if let Some(b) = self.app.suggestions(&typed).get(k).cloned() {
                    if let Mode::Move(e) = &mut self.app.mode {
                        *e = Editor::new();
                        e.insert_text(&b);
                    }
                }
            }
            self.notes_resize_editors(i);
            return self.notes_damage(s, i);
        }
        if let Some(k) = l.rail_items.iter().position(|r| contains(*r, x, y) && contains(l.rail, x, y)) {
            if let Some(f) = self.app.rail.get(k).and_then(|r| r.filter.clone()) {
                self.app.set_filter(f);
            }
        } else if contains(l.plus, x, y) {
            self.app.new_note();
        } else if contains(l.list, x, y) {
            let k = self.app.list_top + ((y - l.list.1 as f64) / l.entry_h as f64) as usize;
            self.app.open_at(k);
        } else if let Some((b, _)) = l.buttons.iter().find(|(_, r)| contains(*r, x, y)) {
            match b {
                draw::Btn::Pin => self.app.toggle_pin(),
                draw::Btn::Edit => self.app.toggle_edit(),
                draw::Btn::Move => {
                    if let Some(d) = self.app.doc.as_ref().filter(|d| d.path.is_some()) {
                        let mut e = Editor::new();
                        e.insert_text(&d.notebook);
                        self.app.mode = Mode::Move(e);
                    }
                }
                draw::Btn::Copy => self.notes_copy_plain(),
                draw::Btn::Trash => self.app.then(After::Trash),
                draw::Btn::Restore => self.notes_restore(),
                draw::Btn::Purge => self.app.mode = Mode::Confirm,
            }
        } else if contains(l.filter, x, y) {
            self.app.focus = Focus::Search;
            let double = self.notes_click_count();
            self.app.search.press(cell, x - l.filter.0 as f64, y - l.filter.1 as f64, shift, double);
        } else if contains(l.body, x, y) && self.app.doc.is_some() {
            self.app.focus = Focus::Body;
            if self.app.doc.as_ref().is_some_and(|d| d.edit && !d.trashed) {
                let double = self.notes_click_count();
                self.app.editor().press(cell, x - l.body.0 as f64, y - l.body.1 as f64, shift, double);
            } else {
                self.notes_read_click(i, x, y);
            }
        }
        self.notes_resize_editors(i);
        self.notes_follow(i);
        self.notes_damage(s, i);
    }

    /// A click in the read view: a checkbox flips, a link opens.
    fn notes_read_click(&mut self, i: usize, x: f64, y: f64) {
        let l = self.notes_layout(i);
        let (cw, ch) = self.cell();
        let Some(d) = &self.app.doc else { return };
        let lines = self.notes_lines(i);
        let row = ((y - l.body.1 as f64) / ch as f64) as usize + d.scroll;
        let col = ((x - l.body.0 as f64) / cw as f64) as usize;
        let Some(line) = lines.get(row) else { return };
        if let Some(Marker::Check(_)) = line.marker {
            if (line.indent..line.indent + 3).contains(&col) {
                let body = markdown::toggle_check(d.editor.text(), line.src);
                if let Some(d) = self.app.doc.as_mut().filter(|d| !d.trashed) {
                    d.set_body(None, &body);
                    d.edited = Instant::now() - AUTOSAVE;
                }
                return;
            }
        }
        let mut at = line.text_at;
        for r in &line.runs {
            let w = crate::textedit::cells(&r.text);
            if (at..at + w).contains(&col) {
                if let Some(url) = r.link.clone() {
                    self.notes_open_link(&url);
                }
                return;
            }
            at += w;
        }
    }

    pub(crate) fn notes_motion(&mut self, s: &mut State, i: usize) {
        if self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.notes_layout(i);
            let cell = self.cell();
            let (bx, by) = match (&self.app.mode, self.app.focus) {
                (Mode::Rename(_) | Mode::Move(_), _) => (l.prompt_field.0, l.prompt_field.1),
                (_, Focus::Body) => (l.body.0, l.body.1),
                _ => (l.filter.0, l.filter.1),
            };
            if self.app.editor().drag(cell, x - bx as f64, y - by as f64) {
                self.notes_damage(s, i);
            }
        }
    }

    pub(crate) fn notes_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        use crate::chatui::contains;
        let (x, y) = self.mouse.pos;
        let l = self.notes_layout(i);
        if contains(l.list, x, y) {
            let max = self.app.shown.len().saturating_sub(1);
            self.app.list_top = (self.app.list_top as isize + steps as isize * 3).clamp(0, max as isize) as usize;
        } else if contains(l.rail, x, y) {
            let max = self.app.rail.len().saturating_sub(1);
            self.app.rail_top = (self.app.rail_top as isize + steps as isize).clamp(0, max as isize) as usize;
        } else if contains(l.body, x, y) {
            if self.app.doc.as_ref().is_some_and(|d| d.edit && !d.trashed) {
                if let Some(d) = &mut self.app.doc {
                    d.editor.wheel(steps);
                }
            } else {
                self.notes_scroll(i, steps as isize * 3);
            }
        } else {
            return;
        }
        self.notes_damage(s, i);
    }

    pub(crate) fn draw_notes(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::new();
        }
        let Some(g) = g.as_mut() else { return };
        let size = self.app.windows[i].size;
        draw::draw(c, g, &self.app, size, focused, ::notes::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::notes::Saved;

    fn note(path: &str, text: &str, age_days: i64) -> Arc<Note> {
        let t = ::notes::now() - age_days * 86_400 - 600;
        Arc::new(Note::parse(path, text, t, t))
    }

    fn fixtures() -> (Vec<Arc<Note>>, Vec<Arc<Note>>, Vec<String>) {
        let notes = vec![
            note("Idee app.md", "---\npinned: true\n---\n# Idee per l'app\n\nUna **nota** con *corsivo*, `codice` e un [link](https://lancini.net).\n\n## Da fare\n\n- [x] disegnare la lista\n- [ ] scrivere la ricerca\n- [ ] provare la sincronizzazione con Syncthing, che è la cosa più semplice\n\n1. primo\n2. secondo\n\n> Le note sono file di testo.\n\n---\n\n```\nlet nota = \"markdown\";\n```\n\n#app #idee\n", 0),
            note("Spesa.md", "# Spesa\n\nlatte\npane\ncaffè #casa\n", 1),
            note("Lavoro/Riunione.md", "# Riunione con Elisabetta\n\nParlare della spesa del progetto e delle date. #lavoro\n", 2),
            note("Lavoro/Clienti/Contratto.md", "# Contratto\nda rivedere entro venerdì #lavoro #clienti\n", 9),
            note("Viaggi/Lisbona.md", "# Lisbona\n\nPasteis de nata, tram 28, Alfama.\n", 40),
        ];
        let trash = vec![note("Vecchia.md", "# Vecchia nota\n\nNon serve più.\n", 3)];
        (notes, trash, vec!["Lavoro".into(), "Lavoro/Clienti".into(), "Viaggi".into(), "Vuoto".into()])
    }

    fn loaded() -> Notes {
        let mut a = Notes::default();
        let (notes, trash, books) = fixtures();
        a.apply(Event::Notes { notes, trash, books });
        a
    }

    #[test]
    fn the_rail_counts_notebooks_and_tags_and_the_search_narrows_the_list() {
        let mut a = loaded();
        let rail: Vec<_> = a.rail.iter().map(|r| (r.label.clone(), r.count)).collect();
        assert_eq!(&rail[..5], &[("Tutte le note".to_string(), 5), ("Lavoro".into(), 2), ("Clienti".into(), 1), ("Viaggi".into(), 1), ("Vuoto".into(), 0)]);
        assert!(rail.contains(&("#lavoro".to_string(), 2)) && rail.last() == Some(&("Cestino".to_string(), 1)));
        assert_eq!(a.shown.len(), 5);
        a.set_filter(Filter::Book("Lavoro".into()));
        assert_eq!(a.shown.len(), 2);
        a.set_filter(Filter::Tag("lavoro".into()));
        assert_eq!(a.shown.len(), 2);
        a.set_filter(Filter::All);
        a.search.insert_text("spesa");
        a.refresh();
        assert_eq!(a.shown.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), vec!["Spesa", "Riunione con Elisabetta"]);
        a.set_filter(Filter::Trash);
        assert_eq!(a.shown.len(), 0);
    }

    #[test]
    fn the_first_note_opens_and_the_arrows_move_between_notes() {
        let mut a = loaded();
        assert_eq!(a.doc.as_ref().unwrap().meta.title, "Idee per l'app");
        a.pick(1);
        assert_eq!(a.doc.as_ref().unwrap().path.as_deref(), Some("Spesa.md"));
        a.pick(100);
        assert_eq!(a.doc.as_ref().unwrap().path.as_deref(), Some("Viaggi/Lisbona.md"));
        a.pick(-100);
        assert_eq!(a.doc.as_ref().unwrap().path.as_deref(), Some("Idee app.md"));
    }

    #[test]
    fn typing_is_written_once_and_the_answer_gives_the_note_its_path() {
        let mut a = loaded();
        a.new_note();
        assert!(a.doc.as_ref().unwrap().edit);
        a.flush();
        assert!(a.doc.as_ref().unwrap().saving.is_none(), "an empty draft is not written");
        let d = a.doc.as_mut().unwrap();
        d.editor.insert_text("# Nuova idea\ncorpo");
        d.touched();
        assert!(d.dirty && d.meta.title == "Nuova idea");
        a.flush();
        let id = a.doc.as_ref().unwrap().saving.expect("save in flight");
        assert!(!a.doc.as_ref().unwrap().dirty);
        a.apply(Event::Saved { id, result: Ok(Saved { path: "Nuova idea.md".into(), hash: 7, conflict: false }) });
        let d = a.doc.as_ref().unwrap();
        assert_eq!((d.path.as_deref(), d.base, d.saving), (Some("Nuova idea.md"), Some(7), None));
        // An answer to some other save changes nothing.
        a.apply(Event::Saved { id: id + 99, result: Err("boom".into()) });
        assert!(a.notice.is_none());
    }

    #[test]
    fn what_changes_outside_shows_up_unless_the_person_is_typing() {
        let mut a = loaded();
        let (mut notes, trash, books) = fixtures();
        notes[0] = note("Idee app.md", "# Idee per l'app\nmodificata da fuori\n", 0);
        a.apply(Event::Notes { notes: notes.clone(), trash: trash.clone(), books: books.clone() });
        assert!(a.doc.as_ref().unwrap().editor.text().contains("da fuori"));
        let d = a.doc.as_mut().unwrap();
        d.editor.insert_text("mio ");
        d.touched();
        notes[0] = note("Idee app.md", "# Idee per l'app\nancora da fuori\n", 0);
        a.apply(Event::Notes { notes, trash, books });
        let d = a.doc.as_ref().unwrap();
        assert!(d.editor.text().contains("mio ") && d.dirty, "the typed text stays; the save will keep both versions");
        // The file removed outside while typing: the note is written again.
        let (notes, trash, books) = fixtures();
        a.apply(Event::Notes { notes: notes[1..].to_vec(), trash, books });
        assert!(a.doc.as_ref().unwrap().path.is_none());
    }

    #[test]
    fn checkboxes_pin_rename_and_trash_edit_the_text() {
        let mut a = loaded();
        let l = ::notes::markdown::layout(a.doc.as_ref().unwrap().editor.text(), 80);
        let todo = l.iter().find(|l| l.marker == Some(Marker::Check(false))).unwrap().src;
        let body = markdown::toggle_check(a.doc.as_ref().unwrap().editor.text(), todo);
        a.doc.as_mut().unwrap().set_body(None, &body);
        assert!(a.doc.as_ref().unwrap().dirty && a.doc.as_ref().unwrap().editor.text().contains("- [x] scrivere la ricerca"));
        a.toggle_pin();
        assert!(!a.doc.as_ref().unwrap().meta.pinned && !a.doc.as_ref().unwrap().text().contains("pinned"));
        a.rename_to("Idee nuove");
        assert_eq!(a.doc.as_ref().unwrap().meta.title, "Idee nuove");
        assert!(a.doc.as_ref().unwrap().text().starts_with("# Idee nuove\n"));
        a.doc.as_mut().unwrap().dirty = false;
        a.then(After::Trash);
        assert_eq!(a.doc.as_ref().map(|d| d.meta.title.clone()), None);
    }

    #[test]
    fn the_snapshot_brings_back_the_rail_and_the_note() {
        let mut a = loaded();
        a.windows.push(Window { surface: 1, xdg: 2, toplevel: 3, size: (0, 0), pending: (0, 0) });
        a.set_filter(Filter::Book("Lavoro".into()));
        a.pick(1);
        let state = a.snapshot(0).unwrap();
        assert_eq!(state, "book:Lavoro\nLavoro/Clienti/Contratto.md");
        let mut b = Notes { filter: Filter::decode("book:Lavoro"), want: Some("Lavoro/Clienti/Contratto.md".into()), ..Default::default() };
        let (notes, trash, books) = fixtures();
        b.apply(Event::Notes { notes, trash, books });
        assert_eq!(b.doc.as_ref().unwrap().path.as_deref(), Some("Lavoro/Clienti/Contratto.md"));
    }

    /// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): reading, editing, a search, the move
    /// prompt, the trash.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Notes::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open);
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel, (1200, 760));
        a.notes_configure(&mut s, 0, 1);
        let (notes, trash, books) = fixtures();
        a.app.apply(Event::Notes { notes, trash, books });
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for name in ["notes-read", "notes-edit", "notes-search", "notes-move", "notes-trash", "notes-confirm", "notes-empty"] {
            a.app = Notes { windows: std::mem::take(&mut a.app.windows), ..Notes::default() };
            let (notes, trash, books) = fixtures();
            a.app.apply(Event::Notes { notes, trash, books });
            match name {
                "notes-edit" => {
                    a.app.toggle_edit();
                    a.app.focus = Focus::Body;
                    a.app.doc.as_mut().unwrap().editor.insert_text("più ");
                    a.app.doc.as_mut().unwrap().touched();
                }
                "notes-search" => {
                    a.app.search.insert_text("spesa");
                    a.app.refresh();
                    a.app.ensure_doc();
                }
                "notes-move" => {
                    a.app.pick(2);
                    let mut e = Editor::new();
                    e.insert_text("Lav");
                    a.app.mode = Mode::Move(e);
                }
                "notes-trash" => a.app.set_filter(Filter::Trash),
                "notes-confirm" => {
                    a.app.set_filter(Filter::Trash);
                    a.app.mode = Mode::Confirm;
                }
                "notes-empty" => a.app.apply(Event::Notes { notes: Vec::new(), trash: Vec::new(), books: Vec::new() }),
                _ => {}
            }
            a.notes_configure(&mut s, 0, 1);
            let mut px = vec![0u32; 1200 * 760];
            a.draw_notes(&mut Canvas::new(&mut px, 1200, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1200, 760, &rgba, &[])).unwrap();
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1200, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_notes(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1200, 760), 1200, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }
}

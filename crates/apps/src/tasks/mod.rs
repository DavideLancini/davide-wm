//! tasks, the to-do lists. One window: the views and lists in a rail, the
//! tasks with a quick-add line and a search, and the chosen task's details
//! to edit (`draw.rs`). The lists are the `tasks` crate's, on a thread of its
//! own: this window only shows them and sends what the person does.

mod draw;

use std::time::{Duration, Instant};

use ::tasks::quick::{self, Bad};
use ::tasks::{date, Cmd, Date, Due, Event, List, Snapshot, Task};
use wire::*;

use crate::canvas::Canvas;
use crate::client::{Client, PasteKind, Program, State};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::textedit::{Editor, Effect};

const APP_ID: &str = "davide-tasks";
const TITLE: &str = "Attività";
const TEXT_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// Rows of the notes' editor.
pub(crate) const NOTES_ROWS: i32 = 5;
pub(crate) const LABELS: [&str; 8] = ["Titolo", "Note", "Scadenza", "Ripeti", "Priorità", "Promemoria", "Tag", "Lista"];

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
    pub const F2: u32 = 0xffbf;
    pub const SPACE: u32 = 0x20;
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

#[derive(Clone, PartialEq, Debug)]
pub enum View {
    Today,
    Upcoming,
    All,
    Done,
    Trash,
    List(String),
}

impl View {
    fn code(&self) -> String {
        match self {
            View::Today => "today".into(),
            View::Upcoming => "upcoming".into(),
            View::All => "all".into(),
            View::Done => "done".into(),
            View::Trash => "trash".into(),
            View::List(id) => format!("list:{id}"),
        }
    }

    fn from_code(s: &str) -> View {
        match s {
            "today" => View::Today,
            "upcoming" => View::Upcoming,
            "done" => View::Done,
            "trash" => View::Trash,
            _ => s.strip_prefix("list:").map_or(View::All, |id| View::List(id.to_string())),
        }
    }
}

/// Where the keys go.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Focus {
    /// The quick-add line; the arrows still move the choice.
    Quick,
    Search,
    /// One of the details' editors.
    Form(usize),
}

/// The details of a task, or of a new one (`uid` is `None`), as text.
pub struct Form {
    pub uid: Option<String>,
    /// The parent of a new subtask.
    pub parent: Option<String>,
    pub editors: [Editor; 8],
    /// What the editors held when the form was made or last saved.
    pub loaded: [String; 8],
}

/// A list's name being typed in the rail: a new one, or `rename` of this id.
pub struct Input {
    pub editor: Editor,
    pub rename: Option<String>,
}

/// A task in the list and how deep it is (subtasks are one level in).
pub struct Row<'a> {
    pub task: &'a Task,
    pub depth: u8,
}

pub struct Tasks {
    pub windows: Vec<Window>,
    backend: Option<::tasks::Tasks>,
    /// What to tell: the text, and whether it is an error.
    notice: Option<(String, bool)>,
    busy: bool,
    snap: Snapshot,
    view: View,
    focus: Focus,
    quick: Editor,
    search: Editor,
    /// The chosen task.
    sel: Option<String>,
    list_top: usize,
    form: Option<Form>,
    input: Option<Input>,
    active: bool,
    /// A fixed "now" for tests.
    clock: Option<(Date, u16)>,
    #[cfg(test)]
    sent: Vec<Cmd>,
}

impl Default for Tasks {
    fn default() -> Tasks {
        Tasks {
            windows: Vec::new(),
            backend: None,
            notice: None,
            busy: false,
            snap: Snapshot::default(),
            view: View::Today,
            focus: Focus::Quick,
            quick: Editor::new(),
            search: Editor::new(),
            sel: None,
            list_top: 0,
            form: None,
            input: None,
            active: false,
            clock: None,
            #[cfg(test)]
            sent: Vec::new(),
        }
    }
}

impl Form {
    fn new(task: Option<&Task>, lists: &[List], list: &str, parent: Option<String>) -> Form {
        let texts = match task {
            Some(t) => texts_of(t, lists),
            None => {
                let mut v: [String; 8] = Default::default();
                v[7] = lists.iter().find(|l| l.id == list).map(|l| l.name.clone()).unwrap_or_default();
                v
            }
        };
        let editors = std::array::from_fn(|k| {
            let mut e = Editor::new();
            e.insert_text(&texts[k]);
            e
        });
        Form { uid: task.map(|t| t.uid.clone()), parent, editors, loaded: texts }
    }

    fn texts(&self) -> [String; 8] {
        std::array::from_fn(|k| self.editors[k].text().to_string())
    }

    fn dirty(&self) -> bool {
        self.texts() != self.loaded
    }
}

fn texts_of(t: &Task, lists: &[List]) -> [String; 8] {
    [
        t.title.clone(),
        t.notes.clone(),
        t.due.map(quick::format_due).unwrap_or_default(),
        t.repeat.map(|r| r.describe()).unwrap_or_default(),
        if t.priority == ::tasks::Priority::None { String::new() } else { t.priority.name().to_string() },
        t.remind.map(quick::format_remind).unwrap_or_default(),
        t.tags.join(", "),
        lists.iter().find(|l| l.id == t.list).map(|l| l.name.clone()).unwrap_or_default(),
    ]
}

/// The task a form says: what changed from `old` is read from its text;
/// what did not stays as it was.
fn build(f: &Form, old: Option<&Task>, lists: &[List], (today, now_min): (Date, u16)) -> Result<Task, String> {
    let now = f.texts();
    let changed = |k: usize| now[k] != f.loaded[k];
    let bad = |k: usize| format!("{} non capita: «{}»", LABELS[k].to_lowercase(), now[k].trim());
    let mut t = old.cloned().unwrap_or_default();
    if old.is_none() {
        t.parent = f.parent.clone();
    }
    if changed(0) || old.is_none() {
        t.title = now[0].trim().to_string();
        if t.title.is_empty() {
            return Err("manca il titolo".into());
        }
    }
    if changed(1) {
        t.notes = now[1].trim_end().to_string();
    }
    if changed(2) {
        t.due = quick::parse_due(&now[2], today, now_min).map_err(|_: Bad| bad(2))?;
    }
    if changed(3) {
        t.repeat = quick::parse_repeat(&now[3], t.due.map(|d| d.date), today).map_err(|_: Bad| bad(3))?;
    }
    if changed(4) {
        t.priority = quick::parse_priority(&now[4]).map_err(|_: Bad| bad(4))?;
    }
    if changed(5) {
        t.remind = quick::parse_remind(&now[5]).map_err(|_: Bad| bad(5))?;
    }
    if changed(6) {
        let mut tags: Vec<String> = Vec::new();
        for g in now[6].split(|c: char| c == ',' || c.is_whitespace()).map(|g| g.trim_start_matches('#')).filter(|g| !g.is_empty()) {
            if !tags.iter().any(|x| x == g) {
                tags.push(g.to_string());
            }
        }
        t.tags = tags;
    }
    if changed(7) || old.is_none() {
        let name = now[7].trim().to_lowercase();
        t.list = match lists.iter().find(|l| l.name.to_lowercase() == name || l.id == name) {
            Some(l) => l.id.clone(),
            None if name.is_empty() => lists.first().map(|l| l.id.clone()).unwrap_or_default(),
            None => return Err(format!("la lista «{}» non esiste: Ctrl+L per farla", now[7].trim())),
        };
    }
    Ok(t)
}

impl Tasks {
    fn clock(&self) -> (Date, u16) {
        self.clock.unwrap_or_else(::tasks::local_now)
    }

    fn open(&self) -> impl Iterator<Item = &Task> {
        self.snap.tasks.iter().filter(|t| t.done.is_none())
    }

    /// The rail: the views, then the lists, with how many tasks each holds.
    pub(crate) fn rail(&self) -> Vec<(View, String, u32)> {
        let today = self.clock().0;
        let n = |f: &dyn Fn(&Task) -> bool| self.snap.tasks.iter().filter(|t| f(t)).count() as u32;
        let mut v = vec![
            (View::Today, "Oggi".to_string(), n(&|t| t.done.is_none() && t.due.is_some_and(|d| d.date <= today))),
            (View::Upcoming, "Prossimi".to_string(), n(&|t| t.done.is_none() && t.due.is_some_and(|d| d.date > today))),
            (View::All, "Tutte".to_string(), n(&|t| t.done.is_none())),
            (View::Done, "Completate".to_string(), n(&|t| t.done.is_some())),
            (View::Trash, "Cestino".to_string(), self.snap.trash.len() as u32),
        ];
        for l in &self.snap.lists {
            v.push((View::List(l.id.clone()), l.name.clone(), n(&|t| t.done.is_none() && t.list == l.id)));
        }
        v
    }

    pub(crate) fn view_name(&self) -> String {
        if !self.search.text().trim().is_empty() {
            return "Ricerca".into();
        }
        self.rail().into_iter().find(|e| e.0 == self.view).map_or_else(|| "Attività".to_string(), |e| e.1)
    }

    pub(crate) fn empty_text(&self) -> &'static str {
        if !self.search.text().trim().is_empty() {
            return "nessun risultato";
        }
        match self.view {
            View::Today => "niente per oggi",
            View::Upcoming => "niente in programma",
            View::Done => "niente di completato",
            View::Trash => "il cestino è vuoto",
            _ => "nessuna attività: scrivine una qui sopra",
        }
    }

    /// The tasks the view shows (or the search finds), in their order.
    fn pool(&self) -> Vec<&Task> {
        let today = self.clock().0;
        let needle = self.search.text().trim();
        if !needle.is_empty() {
            let mut v: Vec<&Task> = self.snap.tasks.iter().filter(|t| t.matches(needle)).collect();
            if self.view == View::Trash {
                v = self.snap.trash.iter().filter(|t| t.matches(needle)).collect();
            }
            return v;
        }
        let mut v: Vec<&Task> = match &self.view {
            View::Today => self.open().filter(|t| t.due.is_some_and(|d| d.date <= today)).collect(),
            View::Upcoming => self.open().filter(|t| t.due.is_some_and(|d| d.date > today)).collect(),
            View::All => self.open().collect(),
            View::Done => self.snap.tasks.iter().filter(|t| t.done.is_some()).collect(),
            View::Trash => self.snap.trash.iter().collect(),
            View::List(id) => self.open().filter(|t| &t.list == id).collect(),
        };
        match self.view {
            View::Today | View::Upcoming => v.sort_by_key(|t| (t.due, std::cmp::Reverse(t.priority))),
            View::Done => v.sort_by_key(|t| std::cmp::Reverse(t.done)),
            _ => {}
        }
        v
    }

    /// The rows of the list: subtasks under their parent when it is shown.
    pub(crate) fn rows(&self) -> Vec<Row<'_>> {
        let pool = self.pool();
        let shown = |uid: &str| pool.iter().any(|t| t.uid == uid);
        let mut rows = Vec::new();
        for t in &pool {
            if t.parent.as_deref().is_none_or(|p| !shown(p)) {
                rows.push(Row { task: t, depth: 0 });
                rows.extend(pool.iter().filter(|c| c.parent.as_deref() == Some(t.uid.as_str())).map(|c| Row { task: c, depth: 1 }));
            }
        }
        rows
    }

    /// The task the details show: the chosen one if it is listed, else the first.
    pub(crate) fn current_task(&self) -> Option<&Task> {
        let rows = self.rows();
        rows.iter().find(|r| Some(&r.task.uid) == self.sel.as_ref()).or(rows.first()).map(|r| r.task)
    }

    pub(crate) fn current_uid(&self) -> Option<String> {
        self.current_task().map(|t| t.uid.clone())
    }

    fn form_task(&self) -> Option<&Task> {
        let uid = self.form.as_ref()?.uid.as_ref()?;
        self.snap.tasks.iter().find(|t| &t.uid == uid)
    }

    fn pick(&mut self, delta: isize) {
        let ids: Vec<String> = self.rows().iter().map(|r| r.task.uid.clone()).collect();
        if ids.is_empty() {
            return;
        }
        let at = self.current_uid().and_then(|c| ids.iter().position(|i| *i == c)).unwrap_or(0);
        self.sel = Some(ids[(at as isize + delta).clamp(0, ids.len() as isize - 1) as usize].clone());
    }

    /// The row after the task, or before it: where the choice goes when it leaves the list.
    fn neighbor(&self, uid: &str) -> Option<String> {
        let rows = self.rows();
        let i = rows.iter().position(|r| r.task.uid == uid)?;
        rows.get(i + 1).or_else(|| i.checked_sub(1).and_then(|j| rows.get(j))).map(|r| r.task.uid.clone())
    }

    fn set_view(&mut self, v: View) {
        self.view = v;
        self.list_top = 0;
        self.sel = None;
        self.search = Editor::new();
    }

    fn cycle_view(&mut self, delta: isize) {
        let rail = self.rail();
        let at = rail.iter().position(|e| e.0 == self.view).unwrap_or(0) as isize;
        let k = (at + delta).rem_euclid(rail.len() as isize) as usize;
        self.set_view(rail[k].0.clone());
    }

    fn default_list(&self) -> String {
        match &self.view {
            View::List(id) if self.snap.lists.iter().any(|l| &l.id == id) => id.clone(),
            _ => self.snap.lists.first().map(|l| l.id.clone()).unwrap_or_default(),
        }
    }

    /// What the details say under the fields.
    pub(crate) fn facts(&self, today: Date) -> Vec<String> {
        let Some(t) = self.form_task() else { return Vec::new() };
        let day = |ts: i64| date::describe(Due { date: date::local(ts).0, time: None }, today);
        let mut v = vec![format!("creata {} · modificata {}", day(t.created), day(t.modified))];
        if let Some(d) = t.done {
            v.insert(0, format!("fatta {}", day(d)));
        }
        let kids = self.snap.tasks.iter().filter(|c| c.parent.as_deref() == Some(t.uid.as_str())).count();
        if kids > 0 {
            v.push(format!("{kids} sottoattività"));
        }
        if !t.links.is_empty() {
            v.push(format!("sincronizzata: {}", t.links.iter().map(|l| l.source.as_str()).collect::<Vec<_>>().join(", ")));
        }
        v
    }

    fn apply(&mut self, e: Event) {
        match e {
            Event::State(s) => self.snap = s,
            Event::Saved(uid) => self.sel = Some(uid),
            Event::ListSaved(id) => self.set_view(View::List(id)),
            Event::Notice(n) => self.notice = Some((n, true)),
            Event::Busy(b) => self.busy = b,
        }
        self.refresh_form();
    }

    /// Makes the details follow the chosen task, unless the person is in the
    /// middle of editing them.
    fn refresh_form(&mut self) {
        if let Some(f) = &self.form {
            if f.uid.is_none() || f.dirty() {
                return;
            }
        }
        let task = if self.view == View::Trash { None } else { self.current_task().cloned() };
        match (task, &self.form) {
            (Some(t), Some(f)) if f.uid.as_deref() == Some(t.uid.as_str()) && !f.dirty() && texts_of(&t, &self.snap.lists) == f.loaded => {}
            (Some(t), _) => self.form = Some(Form::new(Some(&t), &self.snap.lists, &t.list, None)),
            (None, _) => {
                self.form = None;
                if let Focus::Form(_) = self.focus {
                    self.focus = Focus::Quick;
                }
            }
        }
    }

    /// Where in the rail the list being renamed is.
    pub(crate) fn renaming_index(&self, rail: &[(View, String, u32)]) -> Option<usize> {
        let id = self.input.as_ref()?.rename.as_ref()?;
        rail.iter().position(|e| matches!(&e.0, View::List(l) if l == id))
    }

    fn editor(&mut self) -> &mut Editor {
        if let Some(i) = &mut self.input {
            return &mut i.editor;
        }
        match (self.focus, &mut self.form) {
            (Focus::Form(k), Some(f)) => &mut f.editors[k],
            (Focus::Search, _) => &mut self.search,
            _ => &mut self.quick,
        }
    }
}

impl Program for Tasks {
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

    fn request(c: &mut Client<Tasks>, _: Open) {
        c.open_tasks();
    }

    /// The view and the chosen task.
    fn snapshot(&self, window: usize) -> Option<String> {
        (window < self.windows.len()).then(|| format!("{}\n{}", self.view.code(), self.sel.as_deref().unwrap_or("")))
    }

    fn restore(c: &mut Client<Tasks>, state: &str) {
        let (view, uid) = state.split_once('\n').unwrap_or((state, ""));
        c.open_tasks();
        c.app.view = View::from_code(view);
        c.app.sel = (!uid.is_empty()).then(|| uid.to_string());
    }

    fn configure(c: &mut Client<Tasks>, s: &mut State, i: usize, serial: u32) {
        c.tasks_configure(s, i, serial);
    }

    fn close(c: &mut Client<Tasks>, s: &mut State, i: usize) {
        c.tasks_close(s, i);
    }

    fn key(c: &mut Client<Tasks>, s: &mut State, i: usize, code: u32) {
        c.tasks_key(s, i, code);
    }

    fn button(c: &mut Client<Tasks>, s: &mut State, i: usize, button: u32, pressed: bool) {
        c.tasks_button(s, i, button, pressed);
    }

    fn motion(c: &mut Client<Tasks>, s: &mut State, i: usize) {
        c.tasks_motion(s, i);
    }

    fn wheel(c: &mut Client<Tasks>, s: &mut State, i: usize, steps: i32) {
        c.tasks_wheel(s, i, steps);
    }

    fn pointer_left(c: &mut Client<Tasks>) {
        c.app.editor().release();
    }

    fn draw(c: &Client<Tasks>, canvas: &mut Canvas, surface: u32, focused: bool) {
        c.draw_tasks(canvas, surface, focused);
    }

    fn active(c: &mut Client<Tasks>, _i: usize, active: bool) {
        c.app.active = active;
    }

    fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.backend.as_ref().map(::tasks::Tasks::fd).into_iter().collect()
    }

    fn fd_ready(c: &mut Client<Tasks>, s: &mut State, _fd: std::os::fd::RawFd) {
        c.tasks_ready(s);
    }

    fn pasted(c: &mut Client<Tasks>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {
        if let (PasteKind::Text, Some(i)) = (kind, c.app.index(surface)) {
            c.app.editor().insert_text(&String::from_utf8_lossy(data));
            c.tasks_damage(s, i);
        }
    }
}

impl Client<Tasks> {
    /// The window; there is only ever one.
    pub fn open_tasks(&mut self) {
        if !self.app.windows.is_empty() {
            return;
        }
        let (surface, xdg, toplevel) = self.new_toplevel(APP_ID, None);
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_TITLE).str(TITLE));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
        if self.app.backend.is_none() {
            if let Err(e) = self.start_tasks() {
                self.app.notice = Some((format!("non parte: {e}"), true));
            }
        }
        self.app.windows.push(Window { surface, xdg, toplevel, size: (0, 0), pending: (0, 0) });
        self.flush();
    }

    #[cfg(not(test))]
    fn start_tasks(&mut self) -> std::io::Result<()> {
        self.app.backend = Some(::tasks::Tasks::start(::tasks::dir())?);
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start_tasks(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn tasks_layout(&self, i: usize) -> draw::Layout {
        draw::layout(&self.app, self.app.windows[i].size, self.cell())
    }

    fn tasks_resize_editors(&mut self, i: usize) {
        let cell = self.cell();
        let l = self.tasks_layout(i);
        let size = |r: crate::chatui::Rect| Editor::cells_in(cell, r.2, r.3);
        let (cols, rows) = size(l.quick);
        self.app.quick.set_size(cols, rows);
        let (cols, rows) = size(l.search);
        self.app.search.set_size(cols, rows);
        if let Some(inp) = &mut self.app.input {
            let (cols, rows) = size(l.rail_input);
            inp.editor.set_size(cols.saturating_sub(1).max(1), rows);
        }
        if let Some(f) = &mut self.app.form {
            for (e, r) in f.editors.iter_mut().zip(l.fields) {
                let (cols, rows) = size(r);
                e.set_size(cols, rows);
            }
        }
    }

    fn tasks_damage(&self, s: &mut State, i: usize) {
        s.dirty.insert(self.app.windows[i].surface);
    }

    fn tasks_send(&mut self, cmd: Cmd) {
        #[cfg(test)]
        self.app.sent.push(cmd);
        #[cfg(not(test))]
        if let Some(b) = &self.app.backend {
            b.send(cmd);
        }
    }

    /// The list scrolled so the chosen task shows.
    fn tasks_follow(&mut self, i: usize) {
        let l = self.tasks_layout(i);
        let shown = (l.list.3 / l.entry_h).max(1) as usize;
        let ids: Vec<String> = self.app.rows().iter().map(|r| r.task.uid.clone()).collect();
        let cur = self.app.current_uid();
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

    pub(crate) fn tasks_configure(&mut self, s: &mut State, i: usize, serial: u32) {
        let cell = self.cell();
        let w = &mut self.app.windows[i];
        let (mut width, mut height) = w.pending;
        if width <= 0 || height <= 0 {
            (width, height) = (110 * cell.0, 34 * cell.1);
        }
        w.size = (width, height);
        let (surface, xdg) = (w.surface, w.xdg);
        self.tasks_resize_editors(i);
        self.ack_configure(s, xdg, surface, serial);
    }

    pub(crate) fn tasks_close(&mut self, s: &mut State, i: usize) {
        self.tasks_commit();
        let w = self.app.windows.remove(i);
        self.destroy_toplevel(s, (w.surface, w.xdg, w.toplevel));
        if self.app.windows.is_empty() {
            self.app = Tasks::default();
        }
    }

    /// The back end's news.
    pub(crate) fn tasks_ready(&mut self, s: &mut State) {
        let Some(b) = &self.app.backend else { return };
        for e in b.take() {
            self.app.apply(e);
        }
        if !self.app.windows.is_empty() {
            self.tasks_resize_editors(0);
            self.tasks_follow(0);
            self.tasks_damage(s, 0);
        }
    }

    /// Sends the details if they were changed. False if they say something
    /// that cannot be taken: they stay for the person to mend.
    fn tasks_commit(&mut self) -> bool {
        let Some(f) = &self.app.form else { return true };
        if !f.dirty() {
            if f.uid.is_none() {
                self.app.form = None;
                self.app.refresh_form();
            }
            return true;
        }
        let old = f.uid.as_ref().and_then(|u| self.app.snap.tasks.iter().find(|t| &t.uid == u)).cloned();
        if f.uid.is_none() && f.editors[0].text().trim().is_empty() {
            self.app.form = None;
            self.app.refresh_form();
            return true;
        }
        match build(f, old.as_ref(), &self.app.snap.lists, self.app.clock()) {
            Ok(t) => {
                self.app.notice = None;
                if old.is_none() {
                    self.app.form = None;
                    self.tasks_send(Cmd::Add(t));
                } else {
                    if let Some(f) = &mut self.app.form {
                        f.loaded = f.texts();
                    }
                    self.tasks_send(Cmd::Update(t));
                }
                true
            }
            Err(e) => {
                self.app.notice = Some((e, true));
                false
            }
        }
    }

    /// Leaves the details for the quick-add line, saving them.
    fn tasks_leave_form(&mut self) {
        if self.tasks_commit() {
            self.app.focus = Focus::Quick;
            self.app.refresh_form();
        }
    }

    fn tasks_add_quick(&mut self) {
        let text = self.app.quick.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        let (today, now_min) = self.app.clock();
        let q = quick::parse(&text, today, now_min);
        let default = self.app.default_list();
        let mut list = default.clone();
        if let Some(name) = &q.list {
            let n = name.to_lowercase();
            match self.app.snap.lists.iter().find(|l| l.name.to_lowercase().starts_with(&n) || l.id.starts_with(&n)) {
                Some(l) => list = l.id.clone(),
                None => self.app.notice = Some((format!("la lista «{name}» non c'è: la metto in quella aperta"), true)),
            }
        }
        let mut due = q.due;
        if self.app.view == View::Today && due.is_none() {
            due = Some(Due { date: today, time: None });
        }
        let task = Task { title: q.title, due, repeat: q.repeat, priority: q.priority.unwrap_or_default(), tags: q.tags, list: list.clone(), ..Default::default() };
        if self.app.notice.is_none() {
            let name = self.app.snap.lists.iter().find(|l| l.id == list).map_or(String::new(), |l| l.name.clone());
            self.app.notice = Some((format!("aggiunta in «{name}»"), false));
        }
        self.app.quick = Editor::new();
        self.tasks_send(Cmd::Add(task));
    }

    /// A blank form for a new task (or subtask of the chosen one).
    fn tasks_new(&mut self, subtask: bool) {
        if !self.tasks_commit() {
            return;
        }
        let parent = if subtask { self.app.current_task().map(|t| t.parent.clone().unwrap_or_else(|| t.uid.clone())) } else { None };
        let list = match parent.as_ref().and_then(|p| self.app.snap.tasks.iter().find(|t| &t.uid == p)) {
            Some(p) => p.list.clone(),
            None => self.app.default_list(),
        };
        if self.app.view == View::Trash {
            self.app.set_view(View::All);
        }
        self.app.form = Some(Form::new(None, &self.app.snap.lists, &list, parent));
        self.app.focus = Focus::Form(0);
    }

    fn tasks_toggle(&mut self, uid: String) {
        if let Some(n) = self.app.neighbor(&uid) {
            if self.app.sel.is_none() || self.app.sel.as_ref() == Some(&uid) || self.app.current_uid().as_ref() == Some(&uid) {
                self.app.sel = Some(n);
            }
        }
        self.tasks_send(Cmd::Toggle(uid));
    }

    fn tasks_delete(&mut self, uid: String, forever: bool) {
        if let Some(n) = self.app.neighbor(&uid) {
            self.app.sel = Some(n);
        } else {
            self.app.sel = None;
        }
        self.tasks_send(if forever { Cmd::Purge(uid) } else { Cmd::Delete(uid) });
    }

    fn tasks_restore(&mut self, uid: String) {
        self.app.sel = self.app.neighbor(&uid);
        self.tasks_send(Cmd::Restore(uid));
    }

    /// Ctrl+↑/↓: the task changes place with the one beside it.
    fn tasks_reorder(&mut self, delta: isize) {
        if !matches!(self.app.view, View::All | View::List(_)) || !self.app.search.text().trim().is_empty() {
            self.app.notice = Some(("l'ordine a mano c'è in «Tutte» e nelle liste".into(), true));
            return;
        }
        let rows = self.app.rows();
        let Some(i) = self.app.current_uid().and_then(|u| rows.iter().position(|r| r.task.uid == u)) else { return };
        let me = &rows[i];
        let siblings: Vec<&Row> = rows.iter().filter(|r| r.depth == me.depth && r.task.parent == me.task.parent).collect();
        let Some(at) = siblings.iter().position(|r| r.task.uid == me.task.uid) else { return };
        let to = at as isize + delta;
        if to < 0 || to >= siblings.len() as isize {
            return;
        }
        let (a, b) = (me.task.uid.clone(), siblings[to as usize].task.uid.clone());
        self.tasks_send(Cmd::Swap(a, b));
    }

    fn tasks_input_key(&mut self, sym: u32, text: Option<char>, m: u32) {
        match sym {
            key::ESCAPE => self.app.input = None,
            key::RETURN | key::KP_ENTER => {
                let Some(inp) = self.app.input.take() else { return };
                let name = inp.editor.text().trim().to_string();
                if !name.is_empty() {
                    self.tasks_send(match inp.rename {
                        Some(id) => Cmd::RenameList { id, name },
                        None => Cmd::AddList(name),
                    });
                }
            }
            _ => match self.app.editor().key(sym, text, m) {
                Effect::Copy(text) => self.set_text_clipboard(text),
                Effect::Paste => self.tasks_paste(),
                _ => {}
            },
        }
    }

    fn tasks_form_key(&mut self, k: usize, sym: u32, text: Option<char>, m: u32) {
        let (ctrl, shift) = (m & mods::CTRL != 0, m & mods::SHIFT != 0);
        let n = LABELS.len();
        let saves = ctrl && matches!(sym, key::RETURN | key::KP_ENTER) || ctrl && matches!(sym, 0x73 | 0x53);
        if saves || sym == key::ESCAPE || (matches!(sym, key::RETURN | key::KP_ENTER) && k != 1) {
            return self.tasks_leave_form();
        }
        if matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
            let back = shift || sym == key::ISO_LEFT_TAB;
            match (back, k) {
                (false, k) if k + 1 == n => self.tasks_leave_form(),
                (true, 0) => self.tasks_leave_form(),
                (back, k) => self.app.focus = Focus::Form(if back { k - 1 } else { k + 1 }),
            }
            return;
        }
        let Some(f) = &mut self.app.form else { return };
        match f.editors[k].key(sym, text, m) {
            Effect::Copy(text) => self.set_text_clipboard(text),
            Effect::Paste => self.tasks_paste(),
            _ => {}
        }
    }

    pub(crate) fn tasks_key(&mut self, s: &mut State, i: usize, code: u32) {
        let Some(k) = &s.keyboard else { return };
        let (sym, text, m) = (k.sym(code), k.text(code), k.bind_mods());
        let base = k.base_sym(code);
        let (ctrl, shift) = (m & mods::CTRL != 0, m & mods::SHIFT != 0);
        if ctrl && matches!(base, Some(0x77 | 0x71)) {
            return self.tasks_close(s, i);
        }
        self.app.notice = None;
        let rows = (self.tasks_layout(i).list.3 / self.cell().1).max(1) as isize;
        if self.app.input.is_some() {
            self.tasks_input_key(sym, text, m);
        } else if let (Focus::Form(k), true) = (self.app.focus, self.app.form.is_some()) {
            self.tasks_form_key(k, sym, text, m);
        } else if ctrl && base == Some(0x6e) {
            self.tasks_new(shift);
        } else if ctrl && base == Some(0x66) {
            self.app.focus = Focus::Search;
        } else if ctrl && base == Some(0x6c) {
            self.app.input = Some(Input { editor: Editor::new(), rename: None });
        } else if ctrl && base == Some(0x72) {
            self.tasks_send(Cmd::Sync);
        } else if ctrl && shift && base == Some(0x64) {
            match self.app.view.clone() {
                View::List(id) => self.tasks_send(Cmd::DeleteList(id)),
                _ => self.app.notice = Some(("si elimina una lista dopo averla aperta".into(), true)),
            }
        } else if ctrl && matches!(sym, key::TAB | key::ISO_LEFT_TAB | key::PAGE_UP | key::PAGE_DOWN) {
            let back = shift || matches!(sym, key::ISO_LEFT_TAB | key::PAGE_UP);
            self.app.cycle_view(if back { -1 } else { 1 });
        } else if ctrl && matches!(sym, key::UP | key::DOWN) {
            self.tasks_reorder(if sym == key::UP { -1 } else { 1 });
        } else if sym == key::F2 {
            if let View::List(id) = self.app.view.clone() {
                let mut editor = Editor::new();
                editor.insert_text(&self.app.snap.lists.iter().find(|l| l.id == id).map(|l| l.name.clone()).unwrap_or_default());
                self.app.input = Some(Input { editor, rename: Some(id) });
            }
        } else if matches!(sym, key::TAB | key::ISO_LEFT_TAB) {
            if self.app.focus == Focus::Search {
                self.app.focus = Focus::Quick;
            } else if self.app.form.is_some() {
                self.app.focus = Focus::Form(if shift || sym == key::ISO_LEFT_TAB { LABELS.len() - 1 } else { 0 });
            }
        } else {
            match sym {
                key::UP => self.app.pick(-1),
                key::DOWN => self.app.pick(1),
                key::PAGE_UP => self.app.pick(-rows),
                key::PAGE_DOWN => self.app.pick(rows),
                key::ESCAPE => {
                    if self.app.focus == Focus::Search || self.app.quick.text().is_empty() {
                        self.app.search = Editor::new();
                        self.app.focus = Focus::Quick;
                        self.app.sel = None;
                    } else {
                        self.app.quick = Editor::new();
                    }
                }
                key::RETURN | key::KP_ENTER if self.app.focus == Focus::Quick && !self.app.quick.text().trim().is_empty() => self.tasks_add_quick(),
                key::RETURN | key::KP_ENTER if self.app.focus == Focus::Search => self.app.focus = Focus::Quick,
                key::RETURN | key::KP_ENTER => match (self.app.view == View::Trash, self.app.current_uid()) {
                    (true, Some(u)) => self.tasks_restore(u),
                    (false, Some(_)) if self.app.form.is_some() => self.app.focus = Focus::Form(0),
                    _ => {}
                },
                key::SPACE if self.app.focus == Focus::Quick && self.app.quick.text().is_empty() && !ctrl => {
                    if let (Some(u), false) = (self.app.current_uid(), self.app.view == View::Trash) {
                        self.tasks_toggle(u);
                    }
                }
                key::DELETE if self.app.focus == Focus::Quick && self.app.quick.text().is_empty() => {
                    if let Some(u) = self.app.current_uid() {
                        if self.app.view != View::Trash {
                            self.tasks_delete(u, false);
                        } else if shift {
                            self.tasks_delete(u, true);
                        } else {
                            self.app.notice = Some(("Maiusc+Canc elimina per sempre, Invio ripristina".into(), false));
                        }
                    }
                }
                _ => match self.app.editor().key(sym, text, m) {
                    Effect::Unhandled => return,
                    Effect::Done => {
                        if self.app.focus == Focus::Search {
                            self.app.list_top = 0;
                            self.app.sel = None;
                        }
                    }
                    Effect::Copy(text) => self.set_text_clipboard(text),
                    Effect::Paste => self.tasks_paste(),
                },
            }
        }
        self.app.refresh_form();
        self.tasks_resize_editors(i);
        self.tasks_follow(i);
        self.tasks_damage(s, i);
    }

    /// Asks for the clipboard's text; ours is used at once.
    fn tasks_paste(&mut self) {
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

    /// A press in an editor: its caret, a double click's word.
    fn tasks_press(&mut self, s: &State, rect: crate::chatui::Rect) {
        let (x, y) = self.mouse.pos;
        let now = Instant::now();
        let double = self.mouse.clicks.0 == 1 && self.mouse.clicks.1.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        self.mouse.clicks = (if double { 2 } else { 1 }, Some(now));
        let shift = s.mods() & mods::SHIFT != 0;
        let cell = self.cell();
        self.app.editor().press(cell, x - rect.0 as f64, y - rect.1 as f64, shift, double);
    }

    pub(crate) fn tasks_button(&mut self, s: &mut State, i: usize, button: u32, pressed: bool) {
        use crate::chatui::{contains, PAD};
        if button != 0x110 {
            return;
        }
        if !pressed {
            return self.app.editor().release();
        }
        let (x, y) = self.mouse.pos;
        let l = self.tasks_layout(i);
        let (cw, ch) = self.cell();
        self.app.notice = None;
        let in_form = self.app.form.is_some() && l.fields.iter().any(|r| contains(*r, x, y));
        if !in_form && matches!(self.app.focus, Focus::Form(_)) && !self.tasks_commit() {
            return self.tasks_damage(s, i);
        }
        if let Some(inp) = &self.app.input {
            if !contains(l.rail_input, x, y) {
                let _ = inp;
                self.app.input = None;
            } else {
                self.tasks_press(s, l.rail_input);
                return self.tasks_damage(s, i);
            }
        }
        if let Some(k) = l.rail_items.iter().position(|r| contains(*r, x, y)) {
            let v = self.app.rail()[k].0.clone();
            self.app.set_view(v);
            self.app.focus = Focus::Quick;
        } else if contains(l.rail_plus, x, y) {
            self.app.input = Some(Input { editor: Editor::new(), rename: None });
        } else if contains(l.plus, x, y) {
            self.tasks_new(false);
        } else if contains(l.quick, x, y) {
            self.app.focus = Focus::Quick;
            self.tasks_press(s, l.quick);
        } else if contains(l.search, x, y) {
            self.app.focus = Focus::Search;
            self.tasks_press(s, l.search);
        } else if contains(l.list, x, y) {
            let k = self.app.list_top + ((y - l.list.1 as f64) / l.entry_h as f64) as usize;
            let rows = self.app.rows();
            if let Some(row) = rows.get(k) {
                let uid = row.task.uid.clone();
                let box_x = l.list.0 + PAD + row.depth as i32 * 2 * cw;
                let trashed = row.task.deleted.is_some();
                let on_box = x >= (box_x - 4) as f64 && x < (box_x + ch + 8) as f64;
                drop(rows);
                self.app.sel = Some(uid.clone());
                if on_box && !trashed {
                    self.tasks_toggle(uid);
                }
            }
        } else if self.app.form.is_some() {
            if let Some(k) = l.fields.iter().position(|r| contains(*r, x, y)) {
                self.app.focus = Focus::Form(k);
                self.tasks_press(s, l.fields[k]);
            } else if contains(l.delete, x, y) {
                if let Some(u) = self.app.form.as_ref().and_then(|f| f.uid.clone()) {
                    self.tasks_delete(u, false);
                }
            } else if contains(l.sub, x, y) {
                self.tasks_new(true);
            }
        } else if self.app.view == View::Trash {
            if let Some(u) = self.app.current_uid() {
                if contains(l.first, x, y) {
                    self.tasks_restore(u);
                } else if contains(l.second, x, y) {
                    self.tasks_delete(u, true);
                }
            }
        }
        self.app.refresh_form();
        self.tasks_resize_editors(i);
        self.tasks_follow(i);
        self.tasks_damage(s, i);
    }

    pub(crate) fn tasks_motion(&mut self, s: &mut State, i: usize) {
        if self.mouse.buttons & 1 != 0 {
            let (x, y) = self.mouse.pos;
            let l = self.tasks_layout(i);
            let cell = self.cell();
            let r = match (self.app.input.is_some(), self.app.focus) {
                (true, _) => l.rail_input,
                (_, Focus::Form(k)) => l.fields[k],
                (_, Focus::Search) => l.search,
                _ => l.quick,
            };
            if self.app.editor().drag(cell, x - r.0 as f64, y - r.1 as f64) {
                self.tasks_damage(s, i);
            }
        }
    }

    pub(crate) fn tasks_wheel(&mut self, s: &mut State, i: usize, steps: i32) {
        use crate::chatui::contains;
        let (x, y) = self.mouse.pos;
        let l = self.tasks_layout(i);
        if contains(l.list, x, y) {
            let max = self.app.rows().len().saturating_sub(1);
            self.app.list_top = (self.app.list_top as isize + steps as isize * 3).clamp(0, max as isize) as usize;
        } else {
            return;
        }
        self.tasks_damage(s, i);
    }

    pub(crate) fn draw_tasks(&self, c: &mut Canvas, surface: u32, focused: bool) {
        let Some(i) = self.app.index(surface) else { return };
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::new();
        }
        let Some(g) = g.as_mut() else { return };
        let size = self.app.windows[i].size;
        draw::draw(c, g, &self.app, size, focused, self.app.clock());
    }
}

#[cfg(test)]
mod tests;

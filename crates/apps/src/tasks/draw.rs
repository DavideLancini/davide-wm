//! tasks' view, laid out as contacts' and wa's (`chatui` holds the metrics
//! they share): the views and lists in the rail, the tasks with the quick-add
//! and the search, and the chosen task's details to edit.

use ::tasks::{date, Date, Priority, Task};

use super::{Focus, Row, Tasks, View, LABELS, NOTES_ROWS};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use crate::textedit::cells;
use crate::theme;

pub const SKIN: Skin = TASKS;

pub const PLUS: char = '\u{f067}';
pub const TRASH: char = '\u{f1f8}';
pub const CHECK: char = '\u{f00c}';
pub const BELL: char = '\u{f0f3}';
pub const SUBTASK: char = '\u{f0e8}';

/// Smart views above the lists in the rail.
pub const SMART: usize = 5;

pub struct Layout {
    pub rail: Rect,
    pub rail_items: Vec<Rect>,
    /// The "Liste" heading and the button that makes a list.
    pub heading: Rect,
    pub rail_plus: Rect,
    /// Where a new or renamed list's name is typed.
    pub rail_input: Rect,
    pub title: Rect,
    pub plus: Rect,
    pub quick: Rect,
    pub search: Rect,
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    pub sub: Rect,
    pub delete: Rect,
    pub body: Rect,
    /// The details' editors, their labels above.
    pub fields: [Rect; 8],
    pub first: Rect,
    pub second: Rect,
}

fn rail_width(app: &Tasks, cw: i32) -> i32 {
    let longest = app.rail().iter().map(|t| cells(&t.1) as i32).max().unwrap_or(5);
    (longest + 5).clamp(RAIL_COLS, 22) * cw
}

pub fn layout(app: &Tasks, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let entries = app.rail();
    let renaming = app.renaming_index(&entries);
    let rw = rail_width(app, cw);
    let step = ch + 16;
    let item = |y: i32| (4, y, rw - 8, ch + 12);
    let mut rail_items: Vec<Rect> = (0..SMART.min(entries.len())).map(|k| item(PAD + k as i32 * step)).collect();
    let hy = PAD + SMART as i32 * step + PAD;
    let heading = (0, hy, rw, ch + 4);
    let icon = ch + 14;
    let small = ch + 4;
    let rail_plus = (rw - PAD - small, hy - 1, small, small);
    let first_list = hy + ch + 4 + PAD / 2;
    for k in 0..entries.len().saturating_sub(SMART) {
        rail_items.push(item(first_list + k as i32 * step));
    }
    let rail_input = match renaming {
        Some(k) if k < rail_items.len() => rail_items[k],
        _ => item(first_list + (entries.len() - SMART.min(entries.len())) as i32 * step),
    };

    let lw = ((w - rw) * 5 / 11).clamp(30 * cw, 54 * cw).min(w - rw - 20 * cw).max(24 * cw);
    let list_x = rw;
    let title = (list_x, 0, lw, ch + 2 * PAD);
    let plus = (list_x + lw - PAD - icon, (title.3 - icon) / 2, icon, icon);
    let field_h = ch + 4;
    let wide = cells(app.quick.text()) as i32 >= (lw - 2 * PAD) / cw - 3;
    let quick = (list_x + PAD, title.3, lw - 2 * PAD, field_h + wide as i32 * ch);
    let search = (list_x + PAD, quick.1 + quick.3 + PAD / 2, lw - 2 * PAD, field_h);
    let list_y = search.1 + field_h + PAD;
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let delete = (rx + rwid - PAD - icon, (header.3 - icon) / 2, icon, icon);
    let sub = (delete.0 - PAD - icon, delete.1, icon, icon);
    let full = rwid - 2 * PAD;
    let col = (rwid - 3 * PAD) / 2;
    let mut fields = [(0, 0, 0, 0); 8];
    let mut y = header.3 + PAD + ch + 2;
    fields[0] = (rx + PAD, y, full, 2 * ch + 4);
    y += 2 * ch + 4 + PAD + ch + 2;
    fields[1] = (rx + PAD, y, full, NOTES_ROWS * ch + 4);
    y += NOTES_ROWS * ch + 4 + PAD;
    for (a, b) in [(2, 3), (4, 5), (6, 7)] {
        y += ch + 2;
        fields[a] = (rx + PAD, y, col, ch + 4);
        fields[b] = (rx + 2 * PAD + col, y, col, ch + 4);
        y += ch + 4 + PAD;
    }
    let bw = 22 * cw;
    let first = (rx + PAD, header.3 + 4 * ch, bw, ch + 12);
    let second = (first.0 + bw + PAD, first.1, bw, ch + 12);
    Layout {
        rail: (0, 0, rw, h),
        rail_items,
        heading,
        rail_plus,
        rail_input,
        title,
        plus,
        quick,
        search,
        list: (list_x, list_y, lw, h - list_y),
        entry_h: 2 * ch + 12,
        header,
        sub,
        delete,
        body: (rx + PAD, y, rwid - 2 * PAD, (h - y - PAD).max(ch)),
        fields,
        first,
        second,
    }
}

fn priority_color(p: Priority) -> Color {
    match p {
        Priority::High => theme::ERROR,
        Priority::Medium => theme::PEOPLE[1],
        Priority::Low => theme::ACCENT,
        Priority::None => theme::DIM,
    }
}

/// A checkbox: a ring in the priority's colour, filled with a tick when done.
fn checkbox(c: &mut Canvas, g: &mut Glyphs, t: &Task, (x, y, d): (i32, i32, i32), bg: Color) {
    let color = priority_color(t.priority);
    c.disc(x, y, d, None, color);
    if t.done.is_some() {
        glyph(c, g, CHECK, (x, y, d), d * 3 / 5, theme::BG);
    } else {
        c.disc(x + 2, y + 2, d - 4, None, bg);
    }
}

fn button(c: &mut Canvas, g: &mut Glyphs, (x, y, w, h): Rect, label: &str, filled: bool) {
    let (cw, ch) = g.cell;
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, if filled { SKIN.accent } else { theme::FIELD });
    let tw = cells(label) as i32 * cw;
    g.draw_text(c, (x + (w - tw) / 2, y + (h - ch) / 2), label, cells(label), if filled { theme::BG } else { theme::FG }, filled);
}

fn round_button(c: &mut Canvas, g: &mut Glyphs, (x, y, d, _): Rect, icon: char, color: Color) {
    c.disc(x, y, d, None, theme::FIELD);
    glyph(c, g, icon, (x, y, d), d / 2, color);
}

fn due_color(t: &Task, today: Date, now_min: u16) -> Color {
    match t.due {
        _ if t.done.is_some() => theme::DIM,
        Some(d) if d.is_overdue(today, now_min) => theme::ERROR,
        Some(d) if d.date == today => SKIN.accent,
        _ => theme::DIM,
    }
}

#[allow(clippy::too_many_arguments)]
fn entry(c: &mut Canvas, g: &mut Glyphs, app: &Tasks, row: &Row, (x, y, w, h): Rect, selected: bool, today: Date, now_min: u16) {
    let (cw, ch) = g.cell;
    let t = row.task;
    let bg = if selected { SKIN.selected } else { theme::PANEL };
    let d = ch + 2;
    let indent = row.depth as i32 * 2 * cw;
    if t.deleted.is_none() {
        checkbox(c, g, t, (x + PAD + indent, y + (h - d) / 2, d), bg);
    }
    let tx = if t.deleted.is_none() { x + 2 * PAD + indent + d } else { x + 2 * PAD };
    let right = x + w - PAD;
    let due = t.due.filter(|_| t.deleted.is_none()).map(|d| date::describe(d, today));
    let due_w = due.as_ref().map_or(0, |s| (cells(s) as i32 + 1) * cw);
    let room = ((right - tx - due_w) / cw).max(1) as usize;
    let color = if t.done.is_some() { theme::DIM } else { theme::FG };
    g.draw_text(c, (tx, y + 8), &t.title, room, color, false);
    if t.done.is_some() {
        let tw = (cells(&t.title).min(room) as i32) * cw;
        c.fill(tx, y + 8 + ch / 2, tw, 1, theme::DIM);
    }
    if let Some(s) = due {
        let sx = right - cells(&s) as i32 * cw;
        g.draw_text(c, (sx, y + 8), &s, usize::MAX, due_color(t, today, now_min), false);
    }
    let mut parts: Vec<String> = Vec::new();
    if !matches!(app.view, View::List(_)) {
        if let Some(l) = app.snap.lists.iter().find(|l| l.id == t.list) {
            parts.push(l.name.clone());
        }
    }
    parts.extend(t.tags.iter().map(|g| format!("#{g}")));
    if let Some(r) = &t.repeat {
        parts.push(r.describe());
    }
    let marks = t.priority.marks();
    let bell = t.remind.is_some() as i32 * (ch + 2);
    let tail = (cells(marks) as i32 + 1) * cw * !marks.is_empty() as i32 + bell;
    let room = ((right - tx - tail) / cw).max(1) as usize;
    g.draw_text(c, (tx, y + ch + 7), &parts.join(" · "), room, theme::DIM, false);
    if !marks.is_empty() {
        let mx = right - bell - cells(marks) as i32 * cw;
        g.draw_text(c, (mx, y + ch + 7), marks, usize::MAX, priority_color(t.priority), true);
    }
    if t.remind.is_some() {
        glyph(c, g, BELL, (right - ch, y + ch + 7, ch), ch * 3 / 4, theme::DIM);
    }
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, app: &Tasks, size: (i32, i32), focused: bool, (today, now_min): (Date, u16)) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    c.fill(0, 0, w, h, theme::BG);
    let l = layout(app, size, g.cell);
    let renaming = app.renaming_index(&app.rail());
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    // The rail.
    let entries = app.rail();
    for (k, ((view, name, count), r)) in entries.iter().zip(&l.rail_items).enumerate() {
        if renaming == Some(k) {
            continue;
        }
        let on = *view == app.view;
        if on {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, SKIN.selected);
        }
        let badge = count.to_string();
        let bw = (cells(&badge) as i32 + 1) * cw;
        let room = ((r.2 - bw) / cw - 1).max(1) as usize;
        let ty = r.1 + (r.3 - ch) / 2;
        g.draw_text(c, (r.0 + cw / 2 + 2, ty), name, room, if on { theme::FG } else { theme::DIM }, on);
        if *count > 0 {
            let bx = r.0 + r.2 - bw - 4;
            let (fill, ink) = if on { (theme::FG, theme::BG) } else { (theme::LINE, theme::DIM) };
            c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, fill);
            g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, ink, true);
        }
    }
    g.draw_text(c, (cw / 2 + 6, l.heading.1 + 2), "LISTE", 12, theme::DIM, true);
    round_button(c, g, (l.rail_plus.0, l.rail_plus.1, l.rail_plus.2, l.rail_plus.2), PLUS, SKIN.accent);
    if let Some(i) = &app.input {
        let r = l.rail_input;
        i.editor.draw_round_in(c, g, (r.0 + 2, r.1, r.2 - 4, r.3), focused, "nome della lista", SKIN.accent);
    }

    // The tasks.
    let (title, tcolor) = match &app.notice {
        Some((n, true)) => (n.clone(), theme::ERROR),
        Some((n, false)) => (n.clone(), SKIN.accent),
        None if app.busy => (format!("{} · sincronizzo…", app.view_name()), theme::DIM),
        None => (app.view_name(), theme::FG),
    };
    g.draw_text(c, (l.title.0 + PAD, PAD), &title, ((l.plus.0 - l.title.0 - PAD) / cw).max(1) as usize, tcolor, true);
    round_button(c, g, l.plus, PLUS, SKIN.accent);
    app.quick.draw_round_in(c, g, l.quick, focused && app.focus == Focus::Quick && app.input.is_none(), "nuova: chiama Anna domani 18:00 #casa", SKIN.accent);
    app.search.draw_round_in(c, g, l.search, focused && app.focus == Focus::Search, "cerca (Ctrl+F)", SKIN.accent);

    let rows = app.rows();
    let entries_fit = (l.list.3 / l.entry_h).max(1) as usize;
    let top = app.list_top.min(rows.len().saturating_sub(1));
    let current = app.current_uid();
    for (k, row) in rows.iter().enumerate().skip(top).take(entries_fit + 1) {
        let y = l.list.1 + (k - top) as i32 * l.entry_h;
        let selected = current.as_deref() == Some(row.task.uid.as_str());
        if selected {
            c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
        }
        entry(c, g, app, row, (l.list.0, y, l.list.2, l.entry_h), selected, today, now_min);
    }
    if rows.is_empty() {
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), app.empty_text(), ((l.list.2 - 2 * PAD) / cw).max(1) as usize, theme::DIM, false);
    }
    let room = ((l.list.2 - 2 * PAD) / cw).max(1) as usize;
    g.draw_text(c, (l.list.0 + PAD, h - 2 * ch - PAD - 2), "^N nuova · Spazio fatta", room, theme::DIM, false);
    g.draw_text(c, (l.list.0 + PAD, h - ch - PAD), "Canc elimina · ^↑↓ sposta · ^F cerca", room, theme::DIM, false);

    // The details.
    let (hx, _, hw, hh) = l.header;
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    let hroom = ((l.sub.0 - hx - 2 * PAD) / cw).max(1) as usize;
    let Some(f) = app.form.as_ref() else {
        let trashed = app.view == View::Trash;
        if let (true, Some(t)) = (trashed, app.current_task()) {
            g.draw_text(c, (hx + PAD, PAD), &t.title, hroom, theme::FG, true);
            let when = t.deleted.map(|d| format!("nel cestino dal {}", date::describe(::tasks::Due { date: date::local(d).0, time: None }, today))).unwrap_or_default();
            g.draw_text(c, (hx + PAD, PAD + ch + 4), &when, hroom, theme::DIM, false);
            button(c, g, l.first, "Ripristina (Invio)", true);
            button(c, g, l.second, "Elimina per sempre", false);
            return;
        }
        let t = "Scegli un'attività, o scrivine una in alto";
        let (rx, rw) = (l.body.0, l.body.2);
        g.draw_text(c, (rx + (rw - cells(t) as i32 * cw).max(0) / 2, h / 2), t, ((rw / cw).max(1)) as usize, theme::DIM, false);
        return;
    };
    let head = if f.uid.is_some() { app.form_task().map_or(String::new(), |t| t.title.clone()) } else if f.parent.is_some() { "Nuova sottoattività".to_string() } else { "Nuova attività".to_string() };
    g.draw_text(c, (hx + PAD, PAD), &head, hroom, theme::FG, true);
    let sub = match f.uid.as_deref().and_then(|u| app.snap.tasks.iter().find(|t| t.uid == u)) {
        Some(t) => match t.parent.as_deref().and_then(|p| app.snap.tasks.iter().find(|x| x.uid == p)) {
            Some(p) => format!("sottoattività di «{}»", p.title),
            None => "Tab: campo · Esc: salva".to_string(),
        },
        None => "Ctrl+S: salva · Esc: salva".to_string(),
    };
    g.draw_text(c, (hx + PAD, PAD + ch + 4), &sub, hroom, theme::DIM, false);
    if f.uid.is_some() {
        round_button(c, g, l.sub, SUBTASK, theme::FG);
        round_button(c, g, l.delete, TRASH, theme::ERROR);
    }
    for k in 0..8 {
        let r = l.fields[k];
        g.draw_text(c, (r.0 + 2, r.1 - ch - 2), LABELS[k], ((r.2 / cw).max(1)) as usize, theme::DIM, false);
        f.editors[k].draw_round_in(c, g, r, focused && app.focus == Focus::Form(k), HINTS[k], SKIN.accent);
    }
    let (bx, by, bw, bh) = l.body;
    let cols = (bw / cw).max(1) as usize;
    let mut y = by;
    for line in app.facts(today) {
        if y + ch > by + bh {
            break;
        }
        g.draw_text(c, (bx, y), &line, cols, theme::DIM, false);
        y += ch + 2;
    }
}

const HINTS: [&str; 8] = ["", "", "domani 18:00", "ogni settimana", "bassa/media/alta", "10 min prima", "casa, lavoro", ""];

//! notes' view, laid out as tg's, wa's and contacts' (`chatui` holds the
//! metrics they share, so windows one under the other line up): the rail of
//! notebooks and tags, the list with its search, and the note, read or edited.

use ::notes::markdown::{self, Kind, Marker};

use super::{Doc, Filter, Focus, Mode, Notes};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use crate::textedit::cells;
use crate::theme::{self, rgb};

/// Notes' yellow, on the same dark ground.
pub const NOTES: Skin = Skin { accent: rgb(0xf2d04a), selected: rgb(0x453d1c), bubble_out: rgb(0x544a1a), bubble_selected: rgb(0x6e6224), dim_out: rgb(0xd9cf9a) };
pub const SKIN: Skin = NOTES;

pub const PLUS: char = '\u{f067}';
pub const PENCIL: char = '\u{f040}';
pub const EYE: char = '\u{f06e}';
pub const FOLDER: char = '\u{f07b}';
pub const COPY: char = '\u{f0c5}';
pub const TRASH: char = '\u{f1f8}';
pub const UNDO: char = '\u{f0e2}';
pub const SQUARE: char = '\u{f096}';
pub const SQUARE_CHECKED: char = '\u{f046}';

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Pin,
    Edit,
    Move,
    Copy,
    Trash,
    Restore,
    Purge,
}

pub struct Layout {
    pub rail: Rect,
    pub rail_items: Vec<Rect>,
    pub filter: Rect,
    pub plus: Rect,
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    pub buttons: Vec<(Btn, Rect)>,
    pub body: Rect,
    /// What covers the note's top while a prompt is up.
    pub prompt: Rect,
    pub prompt_field: Rect,
    pub suggestions: Vec<Rect>,
    pub ok: Rect,
    pub cancel: Rect,
}

fn rail_width(rail: &[super::RailItem], cw: i32) -> i32 {
    let longest = rail.iter().map(|r| cells(&r.label) + 2 * r.depth).max().unwrap_or(10) as i32;
    (longest + 6).clamp(RAIL_COLS, 24) * cw
}

pub fn layout(app: &Notes, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let rw = rail_width(&app.rail, cw);
    let lw = (LIST_COLS * cw).min((w - rw) / 3).max(14 * cw);
    let list_x = rw;
    let icon = ch + 14;
    let top = list_top(ch);
    let plus = (list_x + lw - PAD - icon + 6, PAD - 4, icon - 6, icon - 6);
    let filter = (list_x + PAD, PAD, lw - 3 * PAD - plus.2, ch + 4);
    let rail_items = (0..app.rail.len() as i32).map(|k| (4, PAD + (k - app.rail_top as i32) * (ch + 16), rw - 8, ch + 12)).collect();
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let trashed = app.doc.as_ref().is_some_and(|d| d.trashed);
    let kinds: &[Btn] = if trashed { &[Btn::Purge, Btn::Restore] } else { &[Btn::Trash, Btn::Copy, Btn::Move, Btn::Edit, Btn::Pin] };
    let buttons = kinds.iter().enumerate().map(|(k, b)| (*b, (rx + rwid - PAD - icon - k as i32 * (icon + PAD), (header.3 - icon) / 2, icon, icon))).collect();
    let body = (rx + PAD, header.3 + PAD, rwid - 2 * PAD, h - header.3 - 2 * PAD);
    let y0 = header.3;
    let prompt_field = (rx + PAD, y0 + PAD + ch + 2, (rwid - 2 * PAD).min(60 * cw), ch + 4);
    let suggestions: Vec<Rect> = (0..6).map(|k| (rx + PAD, prompt_field.1 + prompt_field.3 + PAD + k * (ch + 4), prompt_field.2, ch + 4)).collect();
    let (prompt_h, ok, cancel) = match app.mode {
        Mode::Confirm => {
            let by = y0 + PAD + 2 * ch + 2 * PAD;
            let bw = 12 * cw;
            (by + ch + 12 + PAD - y0, (rx + PAD, by, bw, ch + 12), (rx + PAD + bw + PAD, by, bw, ch + 12))
        }
        _ => (PAD + ch + 2 + ch + 4 + PAD + 6 * (ch + 4) + PAD, (0, 0, 0, 0), (0, 0, 0, 0)),
    };
    Layout {
        rail: (0, 0, rw, h),
        rail_items,
        filter,
        plus,
        list: (list_x, top, lw, h - top - 3 * ch - 2 * PAD),
        entry_h: 2 * ch + 12,
        header,
        buttons,
        body,
        prompt: (rx, y0, rwid, prompt_h),
        prompt_field,
        suggestions,
        ok,
        cancel,
    }
}

fn button(c: &mut Canvas, g: &mut Glyphs, (x, y, w, h): Rect, label: &str, filled: bool) {
    let (cw, ch) = g.cell;
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, if filled { SKIN.accent } else { theme::FIELD });
    let tw = cells(label) as i32 * cw;
    g.draw_text(c, (x + (w - tw) / 2, y + (h - ch) / 2), label, cells(label), if filled { theme::BG } else { theme::FG }, filled);
}

fn round_button(c: &mut Canvas, g: &mut Glyphs, (x, y, d, _): Rect, icon: char, color: Color, on: bool) {
    c.disc(x, y, d, None, if on { SKIN.selected } else { theme::FIELD });
    glyph(c, g, icon, (x, y, d), d / 2, color);
}

fn entry(c: &mut Canvas, g: &mut Glyphs, n: &::notes::Note, (x, y, w, _): Rect, now: i64) {
    let (cw, ch) = g.cell;
    let date = short_date(n.modified, now);
    let dw = cells(&date) as i32 * cw;
    let mut tx = x + PAD + 4;
    if n.pinned {
        glyph(c, g, PIN, (tx - 2, y + 6, ch + 2), ch * 3 / 4, SKIN.accent);
        tx += ch;
    }
    let room = ((x + w - PAD - dw - cw - tx) / cw).max(1) as usize;
    g.draw_text(c, (tx, y + 8), &n.title, room, theme::FG, true);
    g.draw_text(c, (x + w - PAD - dw, y + 8), &date, usize::MAX, theme::DIM, false);
    let cols = ((w - 2 * PAD - 4) / cw).max(1) as usize;
    g.draw_text(c, (x + PAD + 4, y + ch + 9), &n.preview(), cols, theme::DIM, false);
}

fn status(d: &Doc, now: i64) -> String {
    let mut parts = vec![if d.notebook.is_empty() { "Senza quaderno".to_string() } else { d.notebook.clone() }];
    if d.meta.modified > 0 {
        parts.push(short_date(d.meta.modified, now));
    }
    parts.push(if d.trashed {
        "nel cestino".to_string()
    } else if d.dirty {
        "modificata".to_string()
    } else if d.saving.is_some() {
        "salvo…".to_string()
    } else if d.path.is_none() {
        "nuova".to_string()
    } else {
        "salvata".to_string()
    });
    if !d.meta.tags.is_empty() {
        parts.push(d.meta.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" "));
    }
    parts.join(" · ")
}

/// The note as read.
fn read(c: &mut Canvas, g: &mut Glyphs, d: &Doc, (bx, by, bw, bh): Rect) {
    let (cw, ch) = g.cell;
    let lines = markdown::layout(d.editor.text(), (bw / cw).max(8) as usize);
    let rows = (bh / ch).max(1) as usize;
    if lines.is_empty() {
        return g.draw_text(c, (bx, by), "Nota vuota: Ctrl+E per scrivere", usize::MAX, theme::DIM, false);
    }
    for (r, l) in lines.iter().enumerate().skip(d.scroll).take(rows) {
        let y = by + (r - d.scroll) as i32 * ch;
        let x0 = bx + l.indent as i32 * cw;
        match l.kind {
            Kind::Blank => continue,
            Kind::Rule => {
                c.fill(bx, y + ch / 2, bw, 1, theme::LINE);
                continue;
            }
            Kind::Code => c.fill(bx - 4, y, bw + 8, ch, theme::FIELD),
            Kind::Quote => c.fill(bx + 2, y, 3, ch, SKIN.accent),
            _ => {}
        }
        let checked = matches!(l.marker, Some(Marker::Check(true)));
        match &l.marker {
            Some(Marker::Bullet) => g.draw_text(c, (x0, y), "•", 1, theme::DIM, false),
            Some(Marker::Number(n)) => g.draw_text(c, (x0, y), n, usize::MAX, theme::DIM, false),
            Some(Marker::Check(on)) => glyph(c, g, if *on { SQUARE_CHECKED } else { SQUARE }, (x0, y + (ch - 2 * cw) / 2, 2 * cw), 2 * cw - 6, if *on { SKIN.accent } else { theme::DIM }),
            None => {}
        }
        let mut x = bx + l.text_at as i32 * cw;
        for run in &l.runs {
            let w = cells(&run.text) as i32 * cw;
            let (mut color, mut bold) = (theme::FG, run.style.bold);
            if let Kind::Heading(n) = l.kind {
                bold = true;
                color = if n <= 2 { SKIN.accent } else { theme::FG };
            }
            if l.kind == Kind::Quote {
                color = theme::DIM;
            }
            if run.style.italic {
                color = SKIN.dim_out;
            }
            if run.style.code && l.kind != Kind::Code {
                c.fill_round(x - 2, y + 1, w + 4, ch - 2, 4, corner::ALL, theme::FIELD);
            }
            if run.style.code {
                color = theme::CODE;
            }
            if run.link.is_some() {
                color = SKIN.accent;
                c.fill(x, y + ch - 2, w, 1, SKIN.accent);
            }
            if checked {
                color = theme::DIM;
                c.fill(x, y + ch / 2, w, 1, theme::DIM);
            }
            g.draw_text(c, (x, y), &run.text, usize::MAX, color, bold);
            x += w;
        }
    }
    if lines.len() > rows {
        let track = bh - 4;
        let thumb = (track * rows as i32 / lines.len() as i32).max(16);
        let at = track - thumb;
        let max = (lines.len() - rows) as i32;
        c.fill(bx + bw + PAD - 4, by + 2 + at * d.scroll as i32 / max.max(1), 3, thumb, theme::LINE);
    }
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, app: &Notes, size: (i32, i32), focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    c.fill(0, 0, w, h, theme::BG);
    let l = layout(app, size, g.cell);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    for (item, r) in app.rail.iter().zip(&l.rail_items) {
        if r.1 < 0 || r.1 + r.3 > h {
            continue;
        }
        let ty = r.1 + (r.3 - ch) / 2;
        let Some(f) = &item.filter else {
            g.draw_text(c, (r.0 + cw / 2 + 2, ty), &item.label, usize::MAX, theme::DIM, true);
            continue;
        };
        let on = *f == app.filter;
        if on {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, SKIN.selected);
        }
        let badge = item.count.to_string();
        let bw = (cells(&badge) as i32 + 1) * cw;
        let indent = 2 * item.depth as i32 * cw;
        let room = ((r.2 - bw - indent) / cw - 1).max(1) as usize;
        g.draw_text(c, (r.0 + cw / 2 + 2 + indent, ty), &item.label, room, if on { theme::FG } else { theme::DIM }, on);
        let bx = r.0 + r.2 - bw - 4;
        let (fill, ink) = if on { (theme::FG, theme::BG) } else { (theme::LINE, theme::DIM) };
        c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, fill);
        g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, ink, true);
    }

    let searching = matches!(app.mode, Mode::Browse) && app.focus == Focus::Search;
    app.search.draw_round_in(c, g, l.filter, focused && searching, "cerca", SKIN.accent);
    round_button(c, g, l.plus, PLUS, SKIN.accent, false);

    let entries = (l.list.3 / l.entry_h).max(1) as usize;
    let top = app.list_top.min(app.shown.len().saturating_sub(1));
    let open = app.doc.as_ref().and_then(|d| d.path.as_ref());
    for (k, n) in app.shown.iter().enumerate().skip(top).take(entries + 1) {
        let y = l.list.1 + (k - top) as i32 * l.entry_h;
        if y + l.entry_h > l.list.1 + l.list.3 + l.entry_h {
            break;
        }
        if open == Some(&n.path) {
            c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
        }
        entry(c, g, n, (l.list.0, y, l.list.2, l.entry_h), now);
    }
    if app.shown.is_empty() {
        let t = if !app.loaded {
            "apro la cartella…"
        } else if !app.search.text().is_empty() {
            "nessun risultato"
        } else if app.filter == Filter::Trash {
            "il cestino è vuoto"
        } else {
            "nessuna nota: Ctrl+N"
        };
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), t, ((l.list.2 - 2 * PAD) / cw).max(1) as usize, theme::DIM, false);
    }
    // The list ends above its hints, which cover what scrolled under them.
    let hy = h - 3 * ch - 2 * PAD;
    c.fill(l.list.0, hy, l.list.2, h - hy, theme::PANEL);
    let room = ((l.list.2 - 2 * PAD) / cw).max(1) as usize;
    let hints = if app.filter == Filter::Trash { ["^Z ripristina", "^D elimina", "^Tab sezione"] } else { ["^N nuova  ^D cestino", "^E scrivi/leggi  ^P fissa", "^R titolo  ^M quaderno"] };
    for (k, hint) in hints.iter().enumerate() {
        g.draw_text(c, (l.list.0 + PAD, hy + PAD / 2 + k as i32 * ch), hint, room, theme::DIM, false);
    }

    // The right side.
    let (hx, _, hw, hh) = l.header;
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    let Some(d) = &app.doc else {
        let t = "Nessuna nota";
        g.draw_text(c, (l.body.0 + (l.body.2 - cells(t) as i32 * cw) / 2, l.body.1 + l.body.3 / 2), t, cells(t), theme::DIM, false);
        return;
    };
    let hroom = (((l.buttons.last().map_or(hx + hw, |b| b.1 .0)) - hx - 2 * PAD) / cw).max(1) as usize;
    let (title, tcolor) = match &app.notice {
        Some(n) => (n.clone(), theme::ERROR),
        None if d.meta.title.is_empty() => ("Nuova nota".to_string(), theme::DIM),
        None => (d.meta.title.clone(), theme::FG),
    };
    g.draw_text(c, (hx + PAD, PAD), &title, hroom, tcolor, true);
    g.draw_text(c, (hx + PAD, PAD + ch + 4), &status(d, now), hroom, theme::DIM, false);
    for (b, r) in &l.buttons {
        let (icon, color, on) = match b {
            Btn::Pin => (PIN, if d.meta.pinned { SKIN.accent } else { theme::FG }, d.meta.pinned),
            Btn::Edit => (if d.edit { EYE } else { PENCIL }, theme::FG, d.edit),
            Btn::Move => (FOLDER, theme::FG, false),
            Btn::Copy => (COPY, theme::FG, false),
            Btn::Trash | Btn::Purge => (TRASH, theme::ERROR, false),
            Btn::Restore => (UNDO, SKIN.accent, false),
        };
        round_button(c, g, *r, icon, color, on);
    }

    if d.edit && !d.trashed {
        d.editor.draw_round_in(c, g, l.body, focused && app.focus == Focus::Body && matches!(app.mode, Mode::Browse), "Scrivi qui: la prima riga è il titolo", SKIN.accent);
    } else {
        read(c, g, d, l.body);
    }

    let (px, py, pw, ph) = l.prompt;
    match &app.mode {
        Mode::Browse => {}
        Mode::Confirm => {
            c.fill(px, py, pw, ph, theme::BG);
            c.fill(px, py + ph - 1, pw, 1, theme::LINE);
            let room = ((pw - 2 * PAD) / cw).max(1) as usize;
            g.draw_text(c, (px + PAD, py + PAD), &format!("Eliminare «{}» per sempre?", d.meta.title), room, theme::FG, true);
            g.draw_text(c, (px + PAD, py + PAD + ch + 4), "Non si può più recuperare.", room, theme::DIM, false);
            button(c, g, l.ok, "Elimina", true);
            button(c, g, l.cancel, "Annulla", false);
        }
        Mode::Rename(e) | Mode::Move(e) => {
            c.fill(px, py, pw, ph, theme::BG);
            c.fill(px, py + ph - 1, pw, 1, theme::LINE);
            let moving = matches!(app.mode, Mode::Move(_));
            let label = if moving { "Quaderno (uno nuovo si crea, vuoto: nessuno) · Tab · Invio" } else { "Nuovo titolo · Invio · Esc annulla" };
            g.draw_text(c, (px + PAD, py + PAD), label, ((pw - 2 * PAD) / cw).max(1) as usize, theme::DIM, false);
            e.draw_round_in(c, g, l.prompt_field, focused, "", SKIN.accent);
            if moving {
                for (b, r) in app.suggestions(e.text()).iter().zip(&l.suggestions) {
                    g.draw_text(c, (r.0 + cw, r.1 + 2), b, (r.2 / cw - 2).max(1) as usize, theme::FG, false);
                }
            }
        }
    }
}

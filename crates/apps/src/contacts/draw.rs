//! contacts' view, laid out as tg's and wa's (`chatui` holds the metrics they
//! share, so windows one under the other line up): the sources' rail, the
//! list with its search, and the chosen contact, or the form to change it.

use ::contacts::{phone, Contact};

use super::{Contacts, Mode, FIELDS};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub const SKIN: Skin = CONTACTS;

pub const PLUS: char = '\u{f067}';
pub const PENCIL: char = '\u{f040}';
pub const TRASH: char = '\u{f1f8}';

pub struct Layout {
    pub rail: Rect,
    pub rail_items: Vec<Rect>,
    pub title: Rect,
    pub plus: Rect,
    pub filter: Rect,
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    pub edit: Rect,
    pub delete: Rect,
    pub body: Rect,
    /// The form's editors, their labels above.
    pub fields: [Rect; 4],
    pub save: Rect,
    pub cancel: Rect,
}

fn rail_width(tabs: &[(String, u32)], cw: i32) -> i32 {
    let longest = tabs.iter().map(|t| cells(&t.0) as i32).max().unwrap_or(5);
    (longest + 5).clamp(RAIL_COLS, 20) * cw
}

pub fn layout(app: &Contacts, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let tabs = app.tabs();
    let rw = rail_width(&tabs, cw);
    let lw = (LIST_COLS * cw).min((w - rw) / 3).max(14 * cw);
    let list_x = rw;
    let title = (list_x, 0, lw, ch + 2 * PAD);
    let field_h = ch + 4;
    let icon = ch + 14;
    let plus = (list_x + lw - PAD - icon, (title.3 - icon) / 2, icon, icon);
    let filter = (list_x + PAD, title.3, lw - 2 * PAD, field_h);
    let list_y = title.3 + field_h + PAD;
    let rail_items = (0..tabs.len() as i32).map(|k| (4, PAD + k * (ch + 16), rw - 8, ch + 12)).collect();
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let delete = (rx + rwid - PAD - icon, (header.3 - icon) / 2, icon, icon);
    let edit = (delete.0 - PAD - icon, delete.1, icon, icon);
    let mut y = header.3 + PAD;
    let mut fields = [(0, 0, 0, 0); 4];
    for (k, rows) in FIELDS.iter().enumerate() {
        y += ch + 2;
        fields[k] = (rx + PAD, y, (rwid - 2 * PAD).min(70 * cw), rows * ch + 4);
        y += rows * ch + 4 + PAD;
    }
    let bw = 12 * cw;
    let save = (rx + PAD, y + PAD, bw, ch + 12);
    let cancel = (save.0 + bw + PAD, save.1, bw, ch + 12);
    Layout {
        rail: (0, 0, rw, h),
        rail_items,
        title,
        plus,
        filter,
        list: (list_x, list_y, lw, h - list_y),
        entry_h: 2 * ch + 12,
        header,
        edit,
        delete,
        body: (rx + PAD, header.3 + PAD, rwid - 2 * PAD, h - header.3 - 2 * PAD),
        fields,
        save,
        cancel,
    }
}

fn person(key: &str) -> Color {
    let n = key.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

fn avatar(c: &mut Canvas, g: &mut Glyphs, name: &str, key: &str, (x, y, d): (i32, i32, i32)) {
    c.disc(x, y, d, None, person(key));
    let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('#', |ch| ch.to_uppercase().next().unwrap_or(ch));
    let size = d * 11 / 20;
    if let Some(m) = g.icon(initial, size) {
        c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, p: &Contact, (x, y, w, h): Rect) {
    let (cw, ch) = g.cell;
    let av = h - 12;
    avatar(c, g, &p.name, &p.id, (x + PAD, y + 6, av));
    let tx = x + 2 * PAD + av;
    let cols = ((w - PAD - (tx - x)) / cw).max(1) as usize;
    g.draw_text(c, (tx, y + 8), &p.title(), cols, theme::FG, false);
    let sub = if p.name.is_empty() { p.emails.first().cloned() } else { p.phones.first().map(|n| phone::pretty(n)).or_else(|| p.emails.first().cloned()) }.unwrap_or_default();
    g.draw_text(c, (tx, y + ch + 7), &sub, cols, theme::DIM, false);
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

pub fn source_name(source: &str) -> &str {
    match source {
        "google" => "Google",
        "wa" => "WhatsApp",
        "tg" => "Telegram",
        "mail" => "Mail",
        "local" => "Locale",
        s => s,
    }
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, app: &Contacts, size: (i32, i32), focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    c.fill(0, 0, w, h, theme::BG);
    let l = layout(app, size, g.cell);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    let (title, tcolor) = match &app.notice {
        Some(n) => (n.clone(), theme::ERROR),
        None if app.busy => ("Contatti · sincronizzo…".to_string(), theme::DIM),
        None => ("Contatti".to_string(), theme::FG),
    };
    g.draw_text(c, (l.title.0 + PAD, PAD), &title, ((l.plus.0 - l.title.0 - PAD) / cw).max(1) as usize, tcolor, true);
    round_button(c, g, l.plus, PLUS, SKIN.accent);
    for (k, (t, r)) in app.tabs().iter().zip(&l.rail_items).enumerate() {
        if k == app.source {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, SKIN.selected);
        }
        let badge = t.1.to_string();
        let bw = (cells(&badge) as i32 + 1) * cw;
        let room = ((r.2 - bw) / cw - 1).max(1) as usize;
        let color = if k == app.source { theme::FG } else { theme::DIM };
        let ty = r.1 + (r.3 - ch) / 2;
        g.draw_text(c, (r.0 + cw / 2 + 2, ty), &t.0, room, color, k == app.source);
        let bx = r.0 + r.2 - bw - 4;
        let (fill, ink) = if k == app.source { (theme::FG, theme::BG) } else { (theme::LINE, theme::DIM) };
        c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, fill);
        g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, ink, true);
    }
    let searching = matches!(app.mode, Mode::Browse);
    app.filter.draw_round_in(c, g, l.filter, focused && searching, "cerca", SKIN.accent);

    let shown = app.visible();
    let entries = (l.list.3 / l.entry_h).max(1) as usize;
    let top = app.list_top.min(shown.len().saturating_sub(1));
    let current = app.current_id();
    for (k, p) in shown.iter().enumerate().skip(top).take(entries + 1) {
        let y = l.list.1 + (k - top) as i32 * l.entry_h;
        if current.as_deref() == Some(p.id.as_str()) {
            c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
        }
        entry(c, g, p, (l.list.0, y, l.list.2, l.entry_h));
    }
    if shown.is_empty() {
        let t = if app.book.is_empty() { "nessun contatto" } else { "nessun risultato" };
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), t, usize::MAX, theme::DIM, false);
    }

    let hint = "^N nuovo  ^R sync  ^G Google";
    g.draw_text(c, (l.list.0 + PAD, h - ch - PAD), hint, ((l.list.2 - 2 * PAD) / cw).max(1) as usize, theme::DIM, false);

    // The right side.
    let (hx, _, hw, hh) = l.header;
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    let hroom = ((hw - 2 * PAD) / cw).max(1) as usize;
    if let Mode::Form(f) = &app.mode {
        let t = if f.id.is_some() { "Modifica contatto" } else { "Nuovo contatto" };
        g.draw_text(c, (hx + PAD, PAD), t, hroom, theme::FG, true);
        g.draw_text(c, (hx + PAD, PAD + ch + 4), "Tab: campo · Ctrl+S: salva · Esc: annulla", hroom, theme::DIM, false);
        let labels = ["Nome", "Telefoni (uno per riga)", "Email (una per riga)", "Note"];
        for (k, label) in labels.iter().enumerate() {
            let r = l.fields[k];
            g.draw_text(c, (r.0 + 2, r.1 - ch - 2), label, usize::MAX, theme::DIM, false);
            f.editors[k].draw_round_in(c, g, r, focused && f.field == k, "", SKIN.accent);
        }
        button(c, g, l.save, "Salva", true);
        button(c, g, l.cancel, "Annulla", false);
        return;
    }
    if let Mode::Auth(url) = &app.mode {
        g.draw_text(c, (hx + PAD, PAD), "Collega Google", hroom, theme::FG, true);
        g.draw_text(c, (hx + PAD, PAD + ch + 4), "Esc: chiudi", hroom, theme::DIM, false);
        let (bx, by, bw, _) = l.body;
        let cols = (bw / cw).max(1) as usize;
        let mut y = by;
        let say = |c: &mut Canvas, g: &mut Glyphs, y: &mut i32, text: &str, color: Color| {
            for line in wrap(text, cols) {
                g.draw_text(c, (bx, *y), &text[line.start..line.end], cols, color, false);
                *y += ch;
            }
            *y += ch / 2;
        };
        say(c, g, &mut y, "L'indirizzo è negli appunti: incollalo in un browser, accedi con l'account Google e concedi l'accesso ai contatti. Poi torna qui.", theme::FG);
        say(c, g, &mut y, url, theme::DIM);
        return;
    }
    let Some(p) = app.current() else {
        let t = "Scegli un contatto";
        let (rx, rw) = (l.body.0, l.body.2);
        g.draw_text(c, (rx + (rw - cells(t) as i32 * cw) / 2, l.body.1 + l.body.3 / 2), t, cells(t), theme::DIM, false);
        return;
    };
    let d = hh - 2 * PAD + 4;
    avatar(c, g, &p.name, &p.id, (hx + PAD, PAD - 2, d));
    let tx = hx + 2 * PAD + d;
    let hroom = ((l.edit.0 - tx - PAD) / cw).max(1) as usize;
    g.draw_text(c, (tx, PAD), &p.title(), hroom, theme::FG, true);
    let from: Vec<&str> = p.links.iter().map(|(k, _)| source_name(k.split(':').next().unwrap_or(""))).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let sub = if from.is_empty() { "solo qui".to_string() } else { from.join(" · ") };
    g.draw_text(c, (tx, PAD + ch + 4), &sub, hroom, theme::DIM, false);
    round_button(c, g, l.edit, PENCIL, theme::FG);
    round_button(c, g, l.delete, TRASH, theme::ERROR);

    let (bx, by, bw, bh) = l.body;
    if let Mode::Confirm = app.mode {
        let t = format!("Eliminare {}?", p.title());
        g.draw_text(c, (bx, by), &t, (bw / cw).max(1) as usize, theme::FG, true);
        let note = if p.links.is_empty() { "Il contatto esiste solo qui." } else { "Resta nascosto anche se le fonti lo riportano; non viene cancellato da Google, WhatsApp o Telegram." };
        let mut y = by + ch + 4;
        for line in wrap(note, (bw / cw).max(1) as usize) {
            g.draw_text(c, (bx, y), &note[line.start..line.end], usize::MAX, theme::DIM, false);
            y += ch;
        }
        button(c, g, l.save, "Elimina", true);
        button(c, g, l.cancel, "Annulla", false);
        return;
    }
    let cols = (bw / cw).max(1) as usize;
    let mut y = by - app.detail_scroll as i32 * ch;
    let bottom = by + bh;
    let mut row = |c: &mut Canvas, g: &mut Glyphs, label: &str, text: &str, color: Color| {
        if y + ch > by && y < bottom {
            if !label.is_empty() {
                g.draw_text(c, (bx, y), label, 12, theme::DIM, false);
            }
            g.draw_text(c, (bx + 14 * cw, y), text, cols.saturating_sub(14), color, false);
        }
        y += ch + 4;
    };
    for (k, n) in p.phones.iter().enumerate() {
        row(c, g, if k == 0 { "Telefono" } else { "" }, &phone::pretty(n), theme::FG);
    }
    for (k, e) in p.emails.iter().enumerate() {
        row(c, g, if k == 0 { "Email" } else { "" }, e, theme::FG);
    }
    if !p.notes.is_empty() {
        for (k, line) in wrap(&p.notes, cols.saturating_sub(14)).iter().enumerate() {
            row(c, g, if k == 0 { "Note" } else { "" }, p.notes[line.start..line.end].trim_end_matches('\n'), theme::FG);
        }
    }
    row(c, g, "", "", theme::DIM);
    for (key, seen) in &p.links {
        let src = key.split(':').next().unwrap_or("");
        let when = if *seen > 0 { short_date(*seen, now) } else { String::new() };
        row(c, g, "Fonte", &format!("{} · {}", source_name(src), when), theme::DIM);
    }
    if p.edited {
        row(c, g, "", "con modifiche tue", SKIN.accent);
    }
}

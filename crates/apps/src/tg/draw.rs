//! The logged-in view: the chat list on the left, the open chat's messages
//! and the composer on the right. `layout` places the boxes (drawing and
//! hit testing share it), `rows` lays the messages out in text rows (a
//! picture spans several).

use ::tg::{Chat, Kind, Msg, Style};

use super::chats::{Act, Chats, Focus, Menu};
use crate::canvas::{Canvas, Color};
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub type Rect = (i32, i32, i32, i32);

/// Padding around the panes' content.
const PAD: i32 = 8;
/// Widest the chat list gets, in cells.
const LIST_COLS: i32 = 34;
/// Rows of the composer.
const COMPOSER_ROWS: i32 = 3;
/// Cells messages are indented by under their header.
const INDENT: usize = 2;
/// Largest a picture is shown, in pixels.
const PICTURE_W: i32 = 400;
const PICTURE_H: i32 = 300;

pub struct Layout {
    /// The title over the list.
    pub title: Rect,
    /// The folders' tabs, all the chats first, wrapped over the list.
    pub tabs: Vec<Rect>,
    /// The filter field, while filtering.
    pub filter: Option<Rect>,
    /// The list's entries.
    pub list: Rect,
    pub entry_h: i32,
    /// The open chat's name and the line under it.
    pub header: Rect,
    /// The search field, while typing a search.
    pub search: Option<Rect>,
    pub view: Rect,
    /// The reply/edit line over the composer.
    pub bar: Option<Rect>,
    pub composer: Rect,
}

pub fn layout(c: &Chats, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let lw = (LIST_COLS * cw).min(w / 3).max(12 * cw);
    let title = (0, 0, lw, ch + 2 * PAD);
    let field_h = ch + 4;
    let mut tabs = Vec::new();
    let (mut tx, mut ty) = (PAD, title.3);
    if !c.folders.is_empty() {
        for t in c.tabs() {
            let tw = (cells(&tab_text(&t)) as i32 + 2) * cw;
            if tx > PAD && tx + tw > lw - PAD {
                (tx, ty) = (PAD, ty + ch + 10);
            }
            tabs.push((tx, ty, tw.min(lw - 2 * PAD), ch + 6));
            tx += tw + 4;
        }
    }
    let tabs_bottom = tabs.last().map_or(title.3, |t| t.1 + t.3 + PAD);
    let filter = (c.focus == Focus::Filter).then_some((PAD, tabs_bottom, lw - 2 * PAD, field_h));
    let list_y = tabs_bottom + filter.map_or(0, |f| f.3 + PAD);
    let (rx, rw) = (lw + 1, w - lw - 1);
    let header = (rx, 0, rw, 2 * ch + 2 * PAD);
    let search = (c.focus == Focus::Search).then_some((rx + PAD, header.3, rw - 2 * PAD, field_h));
    let composer_h = COMPOSER_ROWS * ch + 4;
    let composer = (rx + PAD, h - PAD - composer_h, rw - 2 * PAD, composer_h);
    let bar = (c.reply.is_some() || c.editing.is_some()).then_some((rx + PAD, composer.1 - ch - 6, rw - 2 * PAD, ch + 4));
    let view_y = header.3 + search.map_or(0, |f| f.3 + PAD);
    let view_bottom = bar.map_or(composer.1, |b| b.1) - 4;
    Layout {
        title,
        tabs,
        filter,
        list: (0, list_y, lw, h - list_y),
        entry_h: 2 * ch + 8,
        header,
        search,
        view: (rx + PAD, view_y, rw - 2 * PAD, view_bottom - view_y),
        bar,
        composer,
    }
}

/// A tab's text: the name, and the chats with unread messages.
fn tab_text((name, unread): &(String, usize)) -> String {
    if *unread > 0 { format!("{name} {unread}") } else { name.clone() }
}

/// The menu's box, kept inside the window, and the height of its items.
pub fn menu_rect(m: &Menu, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> (Rect, i32) {
    let item_h = ch + 8;
    let cols = m.acts.iter().map(|a| cells(a.label(true)) + 3 + cells(a.key())).max().unwrap_or(0) as i32;
    let (mw, mh) = (cols * cw + 2 * PAD, m.acts.len() as i32 * item_h + 8);
    let x = m.at.0.min(w - mw).max(0);
    let y = if m.at.1 + mh > h { (m.at.1 - mh).max(0) } else { m.at.1 };
    ((x, y, mw, mh), item_h)
}

/// The menu's item at (px, py).
pub fn menu_item(m: &Menu, size: (i32, i32), cell: (i32, i32), px: f64, py: f64) -> Option<usize> {
    let (r, item_h) = menu_rect(m, size, cell);
    if !contains((r.0, r.1 + 4, r.2, r.3 - 8), px, py) {
        return None;
    }
    Some(((py as i32 - r.1 - 4) / item_h) as usize).filter(|i| *i < m.acts.len())
}

fn draw_menu(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, m: &Menu, size: (i32, i32)) {
    let cw = g.cell.0;
    let ((x, y, w, h), item_h) = menu_rect(m, size, g.cell);
    c.fill(x - 1, y - 1, w + 2, h + 2, theme::LINE);
    c.fill(x, y, w, h, theme::PANEL);
    let armed = chats.confirm == Some(m.msg);
    for (k, a) in m.acts.iter().enumerate() {
        let iy = y + 4 + k as i32 * item_h;
        if m.hover == Some(k) {
            c.fill(x, iy, w, item_h, theme::SELECTED);
        }
        let color = if *a == Act::Delete && armed { theme::ERROR } else { theme::FG };
        g.draw_text(c, (x + PAD, iy + 4), a.label(armed), usize::MAX, color, false);
        let key = a.key();
        g.draw_text(c, (x + w - PAD - cells(key) as i32 * cw, iy + 4), key, usize::MAX, theme::DIM, false);
    }
}

pub fn contains((x, y, w, h): Rect, px: f64, py: f64) -> bool {
    px >= x as f64 && py >= y as f64 && px < (x + w) as f64 && py < (y + h) as f64
}

/// How a piece of a row looks.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub color: Color,
    pub bold: bool,
    pub under: bool,
    pub strike: bool,
    /// Covered: a spoiler.
    pub hidden: bool,
    /// The message's link (an index of its `links`) this piece opens.
    pub link: Option<usize>,
}

impl Look {
    fn plain(color: Color) -> Look {
        Look { color, bold: false, under: false, strike: false, hidden: false, link: None }
    }

    fn bold(color: Color) -> Look {
        Look { bold: true, ..Look::plain(color) }
    }
}

/// The part of a message's picture a row shows: the `band`th row of a
/// picture shown `size` pixels large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub band: i32,
    pub size: (i32, i32),
}

/// A row of the message view: the message it belongs to, its pieces.
pub struct Row {
    pub msg: Option<i32>,
    pub indent: usize,
    pub pieces: Vec<(String, Look)>,
    pub picture: Option<Band>,
}

impl Row {
    fn new(msg: Option<i32>, indent: usize, pieces: Vec<(String, Look)>) -> Row {
        Row { msg, indent, pieces, picture: None }
    }

    /// The link of the piece at column `col` (from the row's indent).
    pub fn link_at(&self, col: usize) -> Option<usize> {
        let mut at = 0;
        for (s, l) in &self.pieces {
            at += cells(s);
            if col < at {
                return l.link;
            }
        }
        None
    }
}

/// How large a picture of `w`×`h` is shown in `room` pixels across.
fn shown_size((w, h): (i32, i32), room: i32) -> (i32, i32) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let scale = (room.min(PICTURE_W) as f64 / w).min(PICTURE_H as f64 / h).min(1.0);
    (((w * scale) as i32).max(1), ((h * scale) as i32).max(1))
}

/// Local time of a Unix time: (year, month, day, hour, minute).
pub fn local(t: i64) -> (i32, u32, u32, u32, u32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32)
}

const MONTHS: [&str; 12] = ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];

fn hm(t: i64) -> String {
    let (_, _, _, h, m) = local(t);
    format!("{h:02}:{m:02}")
}

/// The time of the list's last message: the hour today, else the day.
fn short_date(t: i64, now: i64) -> String {
    let (y, mo, d, _, _) = local(t);
    let (ny, nmo, nd, _, _) = local(now);
    if (y, mo, d) == (ny, nmo, nd) {
        hm(t)
    } else if y == ny {
        format!("{d}/{mo}")
    } else {
        format!("{d}/{mo}/{}", y % 100)
    }
}

fn look_at(m: &Msg, p: usize) -> Look {
    let mut l = Look::plain(theme::FG);
    for s in m.spans.iter().filter(|s| s.start <= p && p < s.end) {
        match s.style {
            Style::Bold => l.bold = true,
            Style::Code => l.color = theme::CODE,
            Style::Link => (l.color, l.under) = (theme::ACCENT, true),
            Style::Underline => l.under = true,
            Style::Strike => l.strike = true,
            Style::Spoiler => l.hidden = true,
            Style::Quote => l.color = theme::DIM,
            Style::Italic => {}
        }
    }
    if let Some(k) = m.links.iter().position(|a| a.start <= p && p < a.end) {
        (l.color, l.under, l.link) = (theme::ACCENT, true, Some(k));
    }
    l
}

/// A wrapped line of a message's text, cut where its look changes.
fn styled(m: &Msg, start: usize, end: usize) -> Vec<(String, Look)> {
    let mut out: Vec<(String, Look)> = Vec::new();
    for (off, ch) in m.text[start..end].char_indices() {
        let look = look_at(m, start + off);
        match out.last_mut() {
            Some((s, l)) if *l == look => s.push(ch),
            _ => out.push((ch.to_string(), look)),
        }
    }
    out
}

/// The messages shown, as rows `cols` cells of `cell` pixels wide.
pub fn rows(c: &Chats, cols: usize, (cw, ch): (i32, i32)) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut day = None;
    let width = cols.saturating_sub(INDENT).max(1);
    for m in c.shown() {
        let (y, mo, d, _, _) = local(m.date);
        if day != Some((y, mo, d)) {
            day = Some((y, mo, d));
            if !rows.is_empty() {
                rows.push(Row::new(None, 0, Vec::new()));
            }
            rows.push(Row::new(None, 0, vec![(format!("── {d} {} {y} ──", MONTHS[(mo - 1) as usize]), Look::plain(theme::DIM))]));
        }
        rows.push(Row::new(None, 0, Vec::new()));
        let id = Some(m.id);
        if m.service {
            let who = if m.sender.is_empty() { String::new() } else { format!("{} ", m.sender) };
            rows.push(Row::new(id, 0, vec![(format!("· {who}{} · {}", m.text, hm(m.date)), Look::plain(theme::DIM))]));
            continue;
        }
        let name = if m.out { "Tu".to_string() } else if m.sender.is_empty() { "…".into() } else { m.sender.clone() };
        let mut head = vec![(name, Look::bold(if m.out { theme::DIM } else { theme::ACCENT })), (format!("  {}", hm(m.date)), Look::plain(theme::DIM))];
        if m.edited {
            head.push((" · modificato".into(), Look::plain(theme::DIM)));
        }
        rows.push(Row::new(id, 0, head));
        if let Some(f) = &m.forwarded {
            rows.push(Row::new(id, INDENT, vec![(format!("↪ inoltrato da {f}"), Look::plain(theme::DIM))]));
        }
        if let Some(r) = m.reply_to {
            let quoted = c.message(r).map_or_else(|| "un messaggio".to_string(), |q| format!("{}: {}", q.sender, q.preview()));
            rows.push(Row::new(id, INDENT, vec![(format!("↳ {quoted}"), Look::plain(theme::DIM))]));
        }
        if let Some(media) = m.media.as_ref().filter(|x| m.picture.is_none() || x.as_str() != "foto") {
            rows.push(Row::new(id, INDENT, vec![(format!("[{media}]"), Look::plain(theme::CODE))]));
        }
        if let Some(p) = m.picture {
            let size = shown_size(p, width as i32 * cw);
            for band in 0..(size.1 + 4 + ch - 1) / ch.max(1) {
                rows.push(Row { picture: Some(Band { band, size }), ..Row::new(id, INDENT, Vec::new()) });
            }
        }
        if !m.text.is_empty() {
            for l in wrap(&m.text, width) {
                rows.push(Row::new(id, INDENT, styled(m, l.start, l.end)));
            }
        }
    }
    rows
}

/// The first row on screen, for `n` rows in a view of `view` rows
/// scrolled `scroll` rows up from the bottom.
pub fn first_row(n: usize, view: usize, scroll: usize) -> usize {
    n.saturating_sub(view).saturating_sub(scroll)
}

fn draw_pieces(c: &mut Canvas, g: &mut Glyphs, (x, y): (i32, i32), pieces: &[(String, Look)], room: usize) {
    let (cw, ch) = g.cell;
    let mut col = 0;
    for (s, l) in pieces {
        if col >= room {
            break;
        }
        let w = cells(s).min(room - col);
        let px = x + col as i32 * cw;
        if l.hidden {
            c.fill(px, y + 2, w as i32 * cw, ch - 4, theme::LINE);
        } else {
            g.draw_text(c, (px, y), s, room - col, l.color, l.bold);
        }
        if l.under {
            c.fill(px, y + ch - 2, w as i32 * cw, 1, l.color);
        }
        if l.strike {
            c.fill(px, y + ch / 2, w as i32 * cw, 1, l.color);
        }
        col += cells(s);
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, chat: &Chat, (x, y, w): (i32, i32, i32), now: i64) {
    let (cw, ch) = g.cell;
    let cols = ((w - 2 * PAD) / cw).max(1) as usize;
    let date = chat.last.as_ref().map_or_else(String::new, |m| short_date(m.date, now));
    let badge = if chat.unread > 0 { chat.unread.to_string() } else { String::new() };
    let right = cells(&date);
    g.draw_text(c, (x + PAD, y + 4), &chat.name, cols.saturating_sub(right + 1), theme::FG, chat.unread > 0);
    g.draw_text(c, (x + w - PAD - right as i32 * cw, y + 4), &date, right, theme::DIM, false);
    let bw = if badge.is_empty() { 0 } else { cells(&badge) as i32 * cw + 8 };
    if bw > 0 {
        let bx = x + w - PAD - bw;
        c.fill(bx, y + ch + 5, bw, ch - 2, if chat.muted { theme::LINE } else { theme::ACCENT });
        g.draw_text(c, (bx + 4, y + ch + 4), &badge, usize::MAX, if chat.muted { theme::FG } else { theme::BG }, true);
    }
    let preview = chat.last.as_ref().map_or_else(String::new, |m| {
        let who = if m.out { "Tu: ".to_string() } else if chat.kind == Kind::Group && !m.sender.is_empty() && !m.service { format!("{}: ", m.sender.split(' ').next().unwrap_or("")) } else { String::new() };
        format!("{who}{}", m.preview())
    });
    let room = cols.saturating_sub(if bw > 0 { (bw / cw) as usize + 2 } else { 0 });
    g.draw_text(c, (x + PAD, y + ch + 4), &preview, room, theme::DIM, false);
}

/// Draws the logged-in view.
#[allow(clippy::too_many_arguments)]
pub fn draw(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, size: (i32, i32), account: &str, error: Option<&str>, focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    let l = layout(chats, size, g.cell);
    c.fill(0, 0, w, h, theme::BG);
    c.fill(0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.list.2, 0, 1, h, theme::LINE);

    let title = if account.is_empty() { "Telegram".to_string() } else { format!("Telegram · {account}") };
    g.draw_text(c, (PAD, PAD), &title, ((l.title.2 - 2 * PAD) / cw).max(1) as usize, theme::FG, true);
    let current = chats.folder.map_or(0, |f| f + 1);
    for (k, (t, r)) in chats.tabs().iter().zip(&l.tabs).enumerate() {
        if k == current {
            c.fill(r.0, r.1, r.2, r.3, theme::SELECTED);
        }
        let room = (r.2 / cw - 2).max(1) as usize;
        let color = if k == current { theme::FG } else { theme::DIM };
        g.draw_text(c, (r.0 + cw, r.1 + 3), &t.0, room, color, k == current);
        if t.1 > 0 {
            let n = t.1.to_string();
            g.draw_text(c, (r.0 + r.2 - (cells(&n) as i32 + 1) * cw, r.1 + 3), &n, usize::MAX, theme::ACCENT, true);
        }
    }
    if let Some(f) = l.filter {
        chats.filter.draw(c, g, f, focused, if chats.forward.is_some() { "inoltra a…" } else { "cerca una chat…" });
    }
    let shown = chats.visible();
    let entries = (l.list.3 / l.entry_h).max(1) as usize;
    let top = chats.list_top.min(shown.len().saturating_sub(1));
    for (k, &i) in shown.iter().enumerate().skip(top).take(entries + 1) {
        let y = l.list.1 + (k - top) as i32 * l.entry_h;
        let chat = &chats.list[i];
        let lit = match chats.open {
            Some(o) if chats.focus != Focus::Filter => o == chat.id,
            _ => k == chats.picked,
        };
        if lit {
            c.fill(0, y, l.list.2, l.entry_h, theme::SELECTED);
        }
        entry(c, g, chat, (0, y, l.list.2), now);
    }
    if chats.list.is_empty() {
        g.draw_text(c, (PAD, l.list.1 + 4), "caricamento delle chat…", usize::MAX, theme::DIM, false);
    }

    let (hx, _, hw, _) = l.header;
    let hroom = ((hw - 2 * PAD) / cw).max(1) as usize;
    let name = chats.open.and_then(|o| chats.chat(o)).map_or("", |c| c.name.as_str());
    g.draw_text(c, (hx + PAD, PAD), name, hroom, theme::FG, true);
    let hint = match chats.focus {
        Focus::Composer if chats.open.is_none() => "↑↓ scegli · Invio apri · lettere: cerca · Ctrl+Tab cartella · Esc tutte le chat",
        Focus::Messages => "r rispondi · e modifica · f inoltra · c copia · o apri · Canc elimina",
        Focus::Filter => "↑↓ scegli · Invio apri · Esc",
        Focus::Search => "Invio cerca · Esc",
        Focus::Composer => "Esc chiudi · ↑ messaggi · Alt+↑↓ chat · Ctrl+Tab cartella · Ctrl+F chat · Ctrl+Shift+F cerca",
    };
    let (line, color) = match (error, &chats.note) {
        (Some(e), _) => (e, theme::ERROR),
        (None, Some(n)) => (n.as_str(), theme::FG),
        _ => (hint, theme::DIM),
    };
    g.draw_text(c, (hx + PAD, PAD + ch + 4), line, hroom, color, false);
    c.fill(hx, l.header.3 - 1, hw, 1, theme::LINE);
    if let Some(f) = l.search {
        chats.filter.draw(c, g, f, focused, "cerca nella chat…");
    }

    let (vx, vy, vw, vh) = l.view;
    let cols = (vw / cw).max(1) as usize;
    let all = rows(chats, cols, g.cell);
    let view_rows = (vh / ch).max(0) as usize;
    let first = first_row(all.len(), view_rows, chats.scroll);
    let loading = chats.open.and_then(|o| chats.history.get(&o)).is_some_and(|h| h.loading);
    for (k, row) in all.iter().enumerate().skip(first).take(view_rows) {
        let y = vy + vh - (all.len().min(first + view_rows) - k) as i32 * ch;
        if row.msg.is_some() && row.msg == chats.selected {
            c.fill(vx - 4, y, vw + 8, ch, if chats.confirm == chats.selected { theme::ERROR } else { theme::SELECTED });
        }
        draw_pieces(c, g, (vx + row.indent as i32 * cw, y), &row.pieces, cols.saturating_sub(row.indent));
        if let (Some(b), Some(id)) = (row.picture, row.msg) {
            let (px, top) = (vx + row.indent as i32 * cw, y - b.band * ch + 2);
            let band = (px, y.max(vy), b.size.0, (y + ch).min(vy + vh) - y.max(vy));
            match chats.open.and_then(|o| chats.pictures.get(&(o, id))) {
                Some(img) => c.image_in(px, top, b.size.0, b.size.1, img, band),
                None => {
                    let (bx, by, bw, bh) = band;
                    let (y0, y1) = (by.max(top), (by + bh).min(top + b.size.1));
                    c.fill(bx, y0, bw, y1 - y0, theme::PANEL);
                    if b.band == 0 {
                        g.draw_text(c, (px + PAD, y + 2), "…", usize::MAX, theme::DIM, false);
                    }
                }
            }
        }
    }
    if all.is_empty() && chats.open.is_some() {
        let text = if loading { "caricamento…" } else { "nessun messaggio" };
        g.draw_text(c, (vx, vy + 4), text, cols, theme::DIM, false);
    } else if first == 0 && loading {
        g.draw_text(c, (vx, vy), "caricamento…", cols, theme::DIM, false);
    }

    if let Some((bx, by, bw, _)) = l.bar {
        let text = match (chats.editing, chats.reply) {
            (Some(_), _) => "✎ modifica del messaggio · Esc annulla".to_string(),
            (None, Some(r)) => chats.message(r).map_or_else(|| "↳ risposta · Esc annulla".into(), |m| format!("↳ risposta a {}: {}", m.sender, m.preview())),
            _ => String::new(),
        };
        g.draw_text(c, (bx, by + 2), &text, ((bw) / cw).max(1) as usize, theme::ACCENT, false);
    }
    if chats.open.is_none() {
        let text = if chats.list.is_empty() { "" } else { "Nessuna chat aperta: sceglila dalla lista" };
        let x = vx + (vw - cells(text) as i32 * cw).max(0) / 2;
        g.draw_text(c, (x, vy + vh / 2), text, cols, theme::DIM, false);
        if let Some(m) = &chats.menu {
            draw_menu(c, g, chats, m, size);
        }
        return;
    }
    let composer_focus = focused && matches!(chats.focus, Focus::Composer);
    let placeholder = if chats.open.is_some() { "Scrivi un messaggio… (Invio invia, Maiusc+Invio a capo)" } else { "" };
    chats.composer.draw(c, g, l.composer, composer_focus, placeholder);
    if let Some(m) = &chats.menu {
        draw_menu(c, g, chats, m, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tg::chats::tests::{chat, msg};

    #[test]
    fn rows_group_by_day_and_wrap() {
        let mut c = Chats::new();
        c.apply(::tg::Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut long = msg(a, 2, true, "una riga abbastanza lunga da andare a capo");
        long.reply_to = Some(1);
        c.apply(::tg::Event::History { chat: a, messages: vec![msg(a, 1, false, "ciao"), long], older: false });
        let rows = rows(&c, 20, (8, 16));
        let text: Vec<String> = rows.iter().map(|r| r.pieces.iter().map(|p| p.0.as_str()).collect()).collect();
        assert!(text[0].starts_with("── "));
        assert!(text.iter().any(|t| t.starts_with("↳ Anna: ciao")));
        assert!(rows.iter().filter(|r| r.msg == Some(2) && r.indent == INDENT).count() >= 3);
    }
}

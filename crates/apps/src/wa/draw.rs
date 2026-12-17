//! wa's view: the chat list on the left, the open chat's messages with the
//! composer on the right, or the QR code to pair. `layout` places the boxes
//! (drawing and hit testing share it) and `rows` lays the messages out in
//! text rows; the cells are the monospaced font's.

use ::wa::{Chat, Msg};

use super::{Step, Wa};
use crate::canvas::{corner, Canvas, Color};
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub type Rect = (i32, i32, i32, i32);

const PAD: i32 = 8;
/// Width of the chat list, in cells.
const LIST_COLS: i32 = 34;
const COMPOSER_ROWS: i32 = 3;
const BUBBLE_COLS: usize = 60;
const RADIUS: i32 = 10;
/// Smallest an avatar in the list is.
const AVATAR: i32 = 44;

pub struct Layout {
    pub title: Rect,
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    pub view: Rect,
    pub composer: Rect,
}

pub fn layout(wa: &Wa, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let _ = wa;
    let lw = (LIST_COLS * cw).min(w / 3).max(14 * cw);
    let title = (0, 0, lw, ch + 2 * PAD);
    let entry_h = (2 * ch + 20).max(AVATAR + 12);
    let list = (0, title.3, lw, h - title.3);
    let (rx, rw) = (lw + 1, w - lw - 1);
    let header = (rx, 0, rw, ch * 2 + 2 * PAD);
    let composer_h = COMPOSER_ROWS * ch + 4;
    let composer = (rx + PAD, h - composer_h - PAD, rw - 2 * PAD, composer_h);
    let view_y = header.3 + 1;
    let view = (rx, view_y, rw, (composer.1 - PAD - view_y).max(ch));
    Layout { title, list, entry_h, header, view, composer }
}

pub fn contains((x, y, w, h): Rect, px: f64, py: f64) -> bool {
    px >= x as f64 && px < (x + w) as f64 && py >= y as f64 && py < (y + h) as f64
}

/// Local calendar time of `t`: year, month, day, hour, minute.
pub fn local(t: i64) -> (i32, u32, u32, u32, u32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32)
}

fn hm(t: i64) -> String {
    let (_, _, _, h, m) = local(t);
    format!("{h:02}:{m:02}")
}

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

const MONTHS: [&str; 12] = ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];

/// What a name or a picture without one takes, by who it is.
fn person(key: &str) -> Color {
    let n = key.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

/// One text row of the messages' view.
pub struct Row {
    pub mine: bool,
    pub text: String,
    /// The sender's name over a group message's first row.
    pub name: Option<(String, Color)>,
    pub first: bool,
    pub last: bool,
    /// The bubble's width in cells.
    pub width: usize,
    pub time: Option<String>,
    pub day: bool,
}

/// The messages as text rows, oldest first, for a view `cols` cells wide.
pub fn rows(msgs: &[Msg], group: bool, cols: usize) -> Vec<Row> {
    let wrap_cols = cols.saturating_sub(8).clamp(10, BUBBLE_COLS);
    let mut out = Vec::new();
    let mut day = None;
    for m in msgs {
        let (y, mo, d, _, _) = local(m.time);
        if day != Some((y, mo, d)) {
            day = Some((y, mo, d));
            let text = format!("{d} {} {y}", MONTHS[(mo as usize).clamp(1, 12) - 1]);
            out.push(Row { mine: false, width: cells(&text) + 2, text, name: None, first: true, last: true, time: None, day: true });
        }
        let name = (group && !m.mine).then(|| {
            let n = if m.name.is_empty() { super::name_of(&m.from) } else { m.name.clone() };
            (n, person(&m.from))
        });
        let lines: Vec<String> = wrap(&m.text, wrap_cols).iter().map(|l| m.text[l.start..l.end].trim_end_matches('\n').to_string()).collect();
        let time = hm(m.time);
        let widest = lines.iter().map(|l| cells(l)).max().unwrap_or(0);
        let named = name.as_ref().map_or(0, |(n, _)| cells(n));
        let tail = lines.last().map_or(0, |l| cells(l)) + cells(&time) + 1;
        let width = widest.max(named).max(tail) + 2;
        let n = lines.len();
        let named_row = name.is_some();
        if let Some(nm) = name {
            out.push(Row { mine: m.mine, text: String::new(), name: Some(nm), first: true, last: false, width, time: None, day: false });
        }
        for (i, l) in lines.into_iter().enumerate() {
            out.push(Row {
                mine: m.mine,
                text: l,
                name: None,
                first: i == 0 && !named_row,
                last: i + 1 == n,
                width,
                time: (i + 1 == n).then(|| time.clone()),
                day: false,
            });
        }
    }
    out
}

/// Index of the first row shown, for `n` rows in `view` with `scroll`
/// rows hidden below.
pub fn first_row(n: usize, view: usize, scroll: usize) -> usize {
    n.saturating_sub(view + scroll)
}

fn avatar(c: &mut Canvas, g: &mut Glyphs, name: &str, key: &str, (x, y, d): (i32, i32, i32)) {
    c.disc(x, y, d, None, person(key));
    let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('?', |ch| ch.to_uppercase().next().unwrap_or(ch));
    let size = d * 11 / 20;
    if let Some(m) = g.icon(initial, size) {
        c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, chat: &Chat, (x, y, w, h): Rect, selected: bool, now: i64) {
    let (cw, ch) = g.cell;
    if selected {
        c.fill_round(x + 4, y + 2, w - 8, h - 4, RADIUS, corner::ALL, theme::SELECTED);
    }
    let av = h - 12;
    avatar(c, g, &chat.name, &chat.id, (x + PAD, y + 6, av));
    let tx = x + 2 * PAD + av;
    let cols = ((w - PAD - (tx - x)) / cw).max(1) as usize;
    let date = if chat.time > 0 { short_date(chat.time, now) } else { String::new() };
    let badge = if chat.unread > 0 { chat.unread.to_string() } else { String::new() };
    let name_room = cols.saturating_sub(cells(&date) + 1);
    g.draw_text(c, (tx, y + 8), &chat.name, name_room, theme::FG, chat.unread > 0);
    g.draw_text(c, (x + w - PAD - cells(&date) as i32 * cw, y + 8), &date, cols, theme::DIM, false);
    let last_room = cols.saturating_sub(if badge.is_empty() { 0 } else { cells(&badge) + 3 });
    g.draw_text(c, (tx, y + 8 + ch + 2), &chat.last.replace('\n', " "), last_room, if chat.unread > 0 { theme::ACCENT } else { theme::DIM }, false);
    if !badge.is_empty() {
        let bw = (cells(&badge) as i32 + 2) * cw;
        let (bx, by) = (x + w - PAD - bw, y + 8 + ch + 2);
        c.fill_round(bx, by, bw, ch, ch / 2, corner::ALL, if chat.muted { theme::DIM } else { theme::ACCENT });
        g.draw_text(c, (bx + cw, by), &badge, cells(&badge), theme::BG, true);
    }
}

/// The QR code, black on white with its quiet zone, centred in `area`.
fn draw_qr(c: &mut Canvas, code: &str, (x, y, w, h): Rect) {
    let Ok(qr) = qrcode::QrCode::with_error_correction_level(code.as_bytes(), qrcode::EcLevel::L) else { return };
    let n = qr.width() as i32;
    let quiet = 3;
    let module = ((w.min(h) / (n + 2 * quiet)).clamp(2, 10)).max(1);
    let side = (n + 2 * quiet) * module;
    let (ox, oy) = (x + (w - side) / 2, y + (h - side) / 2);
    c.fill(ox, oy, side, side, [1.0, 1.0, 1.0, 1.0]);
    for (i, dark) in qr.to_colors().into_iter().enumerate() {
        if dark == qrcode::Color::Dark {
            let (mx, my) = (i as i32 % n, i as i32 / n);
            c.fill(ox + (mx + quiet) * module, oy + (my + quiet) * module, module, module, [0.0, 0.0, 0.0, 1.0]);
        }
    }
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, wa: &Wa, size: (i32, i32), focused: bool, now: i64) {
    let (cw, ch) = g.cell;
    c.fill(0, 0, size.0, size.1, theme::BG);
    let area = (0, 0, size.0, size.1);
    let say = |c: &mut Canvas, g: &mut Glyphs, lines: &[&str]| {
        let top = size.1 / 3;
        for (i, l) in lines.iter().enumerate() {
            let x = (size.0 - cells(l) as i32 * cw) / 2;
            g.draw_text(c, (x, top + i as i32 * (ch + 6)), l, cells(l), if i == 0 { theme::FG } else { theme::DIM }, i == 0);
        }
    };
    match &wa.step {
        Step::Qr(code) => {
            let (qx, qy, qw, qh) = (area.0, area.1 + 3 * ch, area.2, area.3 - 8 * ch);
            draw_qr(c, code, (qx, qy, qw, qh));
            let t = "Collega WhatsApp";
            g.draw_text(c, ((size.0 - cells(t) as i32 * cw) / 2, ch), t, cells(t), theme::FG, true);
            let t = "Telefono → Impostazioni → Dispositivi collegati → Collega un dispositivo";
            g.draw_text(c, ((size.0 - cells(t) as i32 * cw).max(0) / 2, size.1 - 3 * ch), t, (size.0 / cw) as usize, theme::DIM, false);
            return;
        }
        Step::Starting => return say(c, g, &["WhatsApp", "Connessione…"]),
        Step::Paired => return say(c, g, &["Dispositivo collegato", "Il telefono sta inviando le chat…"]),
        Step::Stopped => return say(c, g, &["Connessione chiusa", "Il codice QR è scaduto o WhatsApp ha chiuso la connessione", "Premi Invio per un nuovo codice"]),
        Step::LoggedOut => return say(c, g, &["Dispositivo scollegato", "Chiudi la finestra e riaprila per collegarlo di nuovo"]),
        Step::Banned(s) => {
            let t = format!("{} minuti", s.div_ceil(60));
            return say(c, g, &["WhatsApp ha sospeso questo numero", &t, "Nessun messaggio parte finché non finisce"]);
        }
        Step::Ready | Step::Offline => {}
    }
    let l = layout(wa, size, g.cell);
    // The list.
    c.fill(0, 0, l.list.2, size.1, theme::PANEL);
    let status = match (&wa.step, &wa.notice) {
        (_, Some(n)) => n.clone(),
        (Step::Offline, _) => "WhatsApp · offline".into(),
        _ => "WhatsApp".into(),
    };
    g.draw_text(c, (l.title.0 + PAD, l.title.1 + PAD), &status, (l.title.2 / cw - 1).max(1) as usize, if wa.notice.is_some() || matches!(wa.step, Step::Offline) { theme::ERROR } else { theme::FG }, true);
    let shown = (l.list.3 / l.entry_h).max(1) as usize;
    for (k, chat) in wa.chats.iter().filter(|c| !c.archived).skip(wa.list_top).take(shown + 1).enumerate() {
        let r = (l.list.0, l.list.1 + k as i32 * l.entry_h, l.list.2, l.entry_h);
        entry(c, g, chat, r, wa.open.as_deref() == Some(chat.id.as_str()), now);
    }
    c.fill(l.list.2, 0, 1, size.1, theme::LINE);
    // The chat.
    let Some(open) = wa.open.as_ref().and_then(|id| wa.chats.iter().find(|c| &c.id == id)) else {
        let t = "Scegli una chat";
        let (rx, rw) = (l.list.2 + 1, size.0 - l.list.2 - 1);
        g.draw_text(c, (rx + (rw - cells(t) as i32 * cw) / 2, size.1 / 2), t, cells(t), theme::DIM, false);
        return;
    };
    let (hx, hy, hw, hh) = l.header;
    avatar(c, g, &open.name, &open.id, (hx + PAD, hy + PAD, hh - 2 * PAD));
    let tx = hx + 2 * PAD + hh - 2 * PAD;
    let room = ((hx + hw - tx) / cw).max(1) as usize;
    g.draw_text(c, (tx, hy + PAD), &open.name, room, theme::FG, true);
    let about = if open.group { "gruppo".to_string() } else { super::name_of(&open.id) };
    g.draw_text(c, (tx, hy + PAD + ch), &about, room, theme::DIM, false);
    c.fill(hx, hy + hh, hw, 1, theme::LINE);
    // The messages, from the bottom.
    let (vx, vy, vw, vh) = l.view;
    let rows = rows(&wa.msgs, open.group, (vw / cw).max(1) as usize);
    let view = (vh / ch).max(1) as usize;
    let first = first_row(rows.len(), view, wa.scroll);
    let shown = &rows[first..(first + view).min(rows.len())];
    let top = vy + vh - shown.len() as i32 * ch;
    for (k, r) in shown.iter().enumerate() {
        let y = top + k as i32 * ch;
        if r.day {
            let w = r.width as i32 * cw;
            c.fill_round(vx + (vw - w) / 2, y + 1, w, ch - 2, (ch - 2) / 2, corner::ALL, theme::PILL);
            g.draw_text(c, (vx + (vw - w) / 2 + cw, y), &r.text, r.width, theme::DIM, false);
            continue;
        }
        let w = r.width as i32 * cw;
        let x = if r.mine { vx + vw - PAD - w } else { vx + PAD };
        let corners = match (r.first, r.last) {
            (true, true) => corner::ALL,
            (true, false) => corner::TOP,
            (false, true) => corner::BOTTOM,
            _ => 0,
        };
        let colour = if r.mine { theme::BUBBLE_OUT } else { theme::BUBBLE_IN };
        // A little air between bubbles: the first row starts and the last ends inset.
        let (top, bottom) = (if r.first { 2 } else { 0 }, if r.last { 2 } else { 0 });
        c.fill_round(x, y + top, w, ch - top - bottom, RADIUS, corners, colour);
        if let Some((n, col)) = &r.name {
            g.draw_text(c, (x + cw, y), n, r.width.saturating_sub(2), *col, true);
        }
        g.draw_text(c, (x + cw, y), &r.text, r.width.saturating_sub(2), theme::FG, false);
        if let Some(t) = &r.time {
            let dim = if r.mine { theme::DIM_OUT } else { theme::DIM };
            let tw = cells(t);
            g.draw_text(c, (x + w - (tw as i32 + 1) * cw, y), t, tw, dim, false);
        }
    }
    wa.composer.draw_round(c, g, l.composer, focused, "Scrivi un messaggio…");
}

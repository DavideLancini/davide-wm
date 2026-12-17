//! wa's view, laid out as tg's (`chatui` holds the metrics they share, so two
//! windows one under the other line up): the folders' rail, the chat list,
//! the open chat's header, messages and composer; or the QR code to pair.

use ::wa::{Chat, Msg};

use super::{Focus, Level, Menu, Step, Wa};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

const SKIN: Skin = WHATSAPP;
/// Font Awesome's warning triangle, by the search field when something is held
/// back or wrong.
const WARN: char = '\u{f071}';
/// A limit of ours, as opposed to `theme::ERROR`.
const LIMIT: Color = theme::rgb(0xf0a030);

pub struct Layout {
    pub rail: Rect,
    pub rail_items: Vec<Rect>,
    pub filter: Rect,
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    pub view: Rect,
    pub composer: Rect,
    pub action: Rect,
    pub attach: Rect,
}

/// Width of the folders' column: the longest name, and room for the badge.
fn rail_width(tabs: &[(String, u32)], cw: i32) -> i32 {
    let longest = tabs.iter().map(|t| cells(&t.0) as i32).max().unwrap_or(5);
    (longest + 5).clamp(RAIL_COLS, 20) * cw
}

pub fn layout(wa: &Wa, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let tabs = wa.tabs();
    let rw = rail_width(&tabs, cw);
    let lw = (LIST_COLS * cw).min((w - rw) / 3).max(14 * cw);
    let list_x = rw;
    let rail_items = (0..tabs.len() as i32).map(|k| (4, PAD + k * (ch + 16), rw - 8, ch + 12)).collect();
    let filter = search_rect(list_x, lw, ch);
    let list_y = list_top(ch);
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let composer_h = COMPOSER_ROWS * ch + 4;
    let attach = (rx + PAD, h - PAD - BUTTON, BUTTON, BUTTON);
    let composer = (rx + 2 * PAD + BUTTON, h - PAD - composer_h, rwid - 4 * PAD - 2 * BUTTON, composer_h);
    let action = (composer.0 + composer.2 + PAD, h - PAD - BUTTON, BUTTON, BUTTON);
    let view_y = header.3;
    let view_bottom = composer.1 - 4;
    Layout {
        rail: (0, 0, rw, h),
        rail_items,
        filter,
        list: (list_x, list_y, lw, h - list_y),
        entry_h: 2 * ch + 12,
        header,
        view: (rx + PAD, view_y, rwid - 2 * PAD, view_bottom - view_y),
        composer,
        action,
        attach,
    }
}

/// What a name or a picture without one takes, by who it is.
fn person(key: &str) -> Color {
    let n = key.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

/// One text row of the messages' view.
pub struct Row {
    pub mine: bool,
    pub text: String,
    /// The sender's name, on its own row over a group message.
    pub name: Option<(String, Color)>,
    /// The sender (a group's incoming message): the picture beside the
    /// bubble's last row.
    pub sender: Option<(String, String)>,
    pub first: bool,
    pub last: bool,
    /// Where the bubble starts and how wide it is, in cells.
    pub left: usize,
    pub width: usize,
    pub time: Option<String>,
    pub day: bool,
}

/// The messages as text rows, oldest first, for a view `cols` cells wide.
pub fn rows(msgs: &[Msg], group: bool, cols: usize, (cw, _): (i32, i32)) -> Vec<Row> {
    let gutter = if group { ((AVATAR_MSG + 8 + cw - 1) / cw) as usize } else { 0 };
    let maxw = cols.saturating_sub(gutter + 3).clamp(8, BUBBLE_COLS);
    let mut out = Vec::new();
    let mut day = None;
    for m in msgs {
        let (y, mo, d, _, _) = local(m.time);
        if day != Some((y, mo, d)) {
            day = Some((y, mo, d));
            let text = format!("{d} {} {y}", MONTHS[(mo as usize).clamp(1, 12) - 1]);
            let width = cells(&text) + 2;
            out.push(Row { mine: false, left: cols.saturating_sub(width) / 2, width, text, name: None, sender: None, first: true, last: true, time: None, day: true });
        }
        let name = (group && !m.mine).then(|| {
            let n = if m.name.is_empty() { super::name_of(&m.from) } else { m.name.clone() };
            (n, person(&m.from))
        });
        let lines: Vec<String> = wrap(&m.text, maxw.saturating_sub(2)).iter().map(|l| m.text[l.start..l.end].trim_end_matches('\n').to_string()).collect();
        let time = hm(m.time);
        let widest = lines.iter().map(|l| cells(l)).max().unwrap_or(0);
        let named = name.as_ref().map_or(0, |(n, _)| cells(n));
        let tail = lines.last().map_or(0, |l| cells(l)) + cells(&time) + 1;
        let inner = widest.max(named).max(tail);
        let width = inner + 2;
        let left = if m.mine { cols.saturating_sub(width) } else { gutter };
        let sender = (group && !m.mine).then(|| (if m.name.is_empty() { super::name_of(&m.from) } else { m.name.clone() }, m.from.clone()));
        let n = lines.len();
        let named_row = name.is_some();
        if let Some(nm) = name {
            out.push(Row { mine: m.mine, text: String::new(), name: Some(nm), sender: None, first: true, last: false, left, width, time: None, day: false });
        }
        for (i, l) in lines.into_iter().enumerate() {
            let last = i + 1 == n;
            out.push(Row {
                mine: m.mine,
                text: l,
                name: None,
                sender: if last { sender.clone() } else { None },
                first: i == 0 && !named_row,
                last,
                left,
                width,
                time: last.then(|| time.clone()),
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

fn entry(c: &mut Canvas, g: &mut Glyphs, chat: &Chat, (x, y, w, h): Rect, now: i64) {
    let (cw, ch) = g.cell;
    let av = h - 12;
    avatar(c, g, &chat.name, &chat.id, (x + PAD, y + 6, av));
    let tx = x + 2 * PAD + av;
    let cols = ((w - PAD - (tx - x)) / cw).max(1) as usize;
    let date = if chat.time > 0 { short_date(chat.time, now) } else { String::new() };
    let badge = if chat.unread > 0 { chat.unread.to_string() } else { String::new() };
    let right = cells(&date);
    g.draw_text(c, (tx, y + 8), &chat.name, cols.saturating_sub(right + 1), theme::FG, chat.unread > 0);
    g.draw_text(c, (x + w - PAD - right as i32 * cw, y + 8), &date, right, theme::DIM, false);
    let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw + 4 };
    if bw == 0 {
        let mut ix = x + w - PAD - ch;
        for (on, icon) in [(chat.pinned, PIN), (chat.muted, MUTED)] {
            if on {
                glyph(c, g, icon, (ix, y + ch + 6, ch), ch * 2 / 3, theme::DIM);
                ix -= ch;
            }
        }
    }
    if bw > 0 {
        let bx = x + w - PAD - bw;
        c.fill_round(bx, y + ch + 8, bw, ch - 2, (ch - 2) / 2, corner::ALL, if chat.muted { theme::LINE } else { SKIN.accent });
        g.draw_text(c, (bx + cw / 2 + 2, y + ch + 7), &badge, usize::MAX, if chat.muted { theme::FG } else { theme::BG }, true);
    }
    let preview = if chat.last.is_empty() { String::new() } else { chat.last.replace('\n', " ") };
    let room = cols.saturating_sub(if bw > 0 { (bw / cw) as usize + 2 } else { 0 });
    g.draw_text(c, (tx, y + ch + 7), &preview, room, theme::DIM, false);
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

/// The menu's box, kept inside the window, and the height of its items.
pub fn menu_rect(m: &Menu, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> (Rect, i32) {
    let item_h = ch + 8;
    let cols = m.acts.iter().map(|a| cells(a.label()) + 3 + cells(a.key())).max().unwrap_or(0) as i32;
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

fn draw_menu(c: &mut Canvas, g: &mut Glyphs, m: &Menu, size: (i32, i32)) {
    let cw = g.cell.0;
    let ((x, y, w, h), item_h) = menu_rect(m, size, g.cell);
    c.fill(x - 1, y - 1, w + 2, h + 2, theme::LINE);
    c.fill(x, y, w, h, theme::PANEL);
    for (k, a) in m.acts.iter().enumerate() {
        let iy = y + 4 + k as i32 * item_h;
        if m.hover == Some(k) {
            c.fill(x, iy, w, item_h, theme::SELECTED);
        }
        g.draw_text(c, (x + PAD, iy + 4), a.label(), usize::MAX, theme::FG, false);
        let key = a.key();
        g.draw_text(c, (x + w - PAD - cells(key) as i32 * cw, iy + 4), key, usize::MAX, theme::DIM, false);
    }
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, wa: &Wa, size: (i32, i32), focused: bool, now: i64) {
    draw_body(c, g, wa, size, focused, now);
    if let Some(m) = &wa.menu {
        draw_menu(c, g, m, size);
    }
}

fn draw_body(c: &mut Canvas, g: &mut Glyphs, wa: &Wa, size: (i32, i32), focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    c.fill(0, 0, w, h, theme::BG);
    let say = |c: &mut Canvas, g: &mut Glyphs, lines: &[&str]| {
        let top = h / 3;
        for (i, l) in lines.iter().enumerate() {
            let x = (w - cells(l) as i32 * cw) / 2;
            g.draw_text(c, (x, top + i as i32 * (ch + 6)), l, cells(l), if i == 0 { theme::FG } else { theme::DIM }, i == 0);
        }
    };
    match &wa.step {
        Step::Qr(code) => {
            draw_qr(c, code, (0, 3 * ch, w, h - 8 * ch));
            let t = "Collega WhatsApp";
            g.draw_text(c, ((w - cells(t) as i32 * cw) / 2, ch), t, cells(t), theme::FG, true);
            let t = "Telefono → Impostazioni → Dispositivi collegati → Collega un dispositivo";
            g.draw_text(c, ((w - cells(t) as i32 * cw).max(0) / 2, h - 3 * ch), t, (w / cw) as usize, theme::DIM, false);
            return;
        }
        Step::Starting => return say(c, g, &["WhatsApp", "Connessione…"]),
        Step::Paired => return say(c, g, &["Dispositivo collegato", "Il telefono sta inviando le chat…"]),
        Step::Stopped => return say(c, g, &["Connessione chiusa", "Il codice QR è scaduto o WhatsApp ha chiuso la connessione", "Premi Invio per un nuovo codice"]),
        Step::LoggedOut => return say(c, g, &["Scollegato", "Questo dispositivo non è più collegato a WhatsApp; le chat salvate restano qui", "Premi Invio per collegarlo di nuovo (codice QR)"]),
        Step::Ready | Step::Offline => {}
    }
    let l = layout(wa, size, g.cell);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    let alert = wa.indicator(std::time::Instant::now()).map(|(level, text)| (if level == Level::Limit { LIMIT } else { theme::ERROR }, text));
    for (k, (t, r)) in wa.tabs().iter().zip(&l.rail_items).enumerate() {
        if k == wa.folder {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, SKIN.selected);
        }
        let badge = if t.1 > 0 { t.1.to_string() } else { String::new() };
        let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw };
        let room = ((r.2 - bw) / cw - 1).max(1) as usize;
        let color = if k == wa.folder { theme::FG } else { theme::DIM };
        let ty = r.1 + (r.3 - ch) / 2;
        g.draw_text(c, (r.0 + cw / 2 + 2, ty), &t.0, room, color, k == wa.folder);
        if bw > 0 {
            let bx = r.0 + r.2 - bw - 4;
            c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, if k == wa.folder { theme::FG } else { SKIN.accent });
            g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, theme::BG, true);
        }
    }
    let f = l.filter;
    wa.filter.draw_round_in(c, g, f, focused && wa.focus == Focus::Filter, "cerca una chat…", SKIN.accent);
    if let Some((colour, _)) = &alert {
        // The state of the connection, at the field's end; the header says it in words.
        let d = f.3 - 4;
        c.fill(f.0 + f.2 - d - 4, f.1 + 2, d + 2, d, theme::FIELD);
        glyph(c, g, WARN, (f.0 + f.2 - d - 3, f.1 + 2, d), d * 3 / 4, *colour);
    }
    let shown = wa.visible();
    let entries = (l.list.3 / l.entry_h).max(1) as usize;
    let top = wa.list_top.min(shown.len().saturating_sub(1));
    for (k, chat) in shown.iter().enumerate().skip(top).take(entries + 1) {
        let y = l.list.1 + (k - top) as i32 * l.entry_h;
        let lit = match &wa.open {
            Some(o) if wa.focus != Focus::Filter => *o == chat.id,
            _ => k == wa.picked,
        };
        if lit {
            c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
        }
        entry(c, g, chat, (l.list.0, y, l.list.2, l.entry_h), now);
    }
    if wa.chats.is_empty() {
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), "caricamento delle chat…", usize::MAX, theme::DIM, false);
    }

    // The header.
    let (hx, _, hw, hh) = l.header;
    let open = wa.open.as_ref().and_then(|id| wa.chats.iter().find(|c| &c.id == id));
    let mut tx = hx + PAD;
    if let Some(chat) = open {
        let d = hh - 2 * PAD + 4;
        avatar(c, g, &chat.name, &chat.id, (tx, PAD - 2, d));
        tx += d + PAD;
    }
    let hroom = ((hx + hw - PAD - tx) / cw).max(1) as usize;
    g.draw_text(c, (tx, PAD), open.map_or("", |c| c.name.as_str()), hroom, theme::FG, true);
    let hint = match wa.focus {
        Focus::Filter if wa.open.is_none() => "↑↓ scegli · Invio apri · lettere: cerca",
        Focus::Filter => "↑↓ scegli · Invio apri · Esc",
        Focus::Composer => "",
    };
    let status = open.map_or_else(String::new, |c| if c.group { "gruppo".to_string() } else { super::name_of(&c.id) });
    let (line, color) = match &alert {
        Some((colour, text)) => (text.clone(), *colour),
        None if !hint.is_empty() => (hint.to_string(), theme::DIM),
        None => (status, theme::DIM),
    };
    g.draw_text(c, (tx, PAD + ch + 4), &line, hroom, color, false);
    c.fill(hx, hh - 1, hw, 1, theme::LINE);

    let Some(chat) = open else {
        let t = "Scegli una chat";
        let (rx, rw) = (l.view.0, l.view.2);
        g.draw_text(c, (rx + (rw - cells(t) as i32 * cw) / 2, l.view.1 + l.view.3 / 2), t, cells(t), theme::DIM, false);
        return;
    };

    // The messages, from the bottom.
    let (vx, vy, vw, vh) = l.view;
    let cols = (vw / cw).max(1) as usize;
    let all = rows(&wa.msgs, chat.group, cols, g.cell);
    let view = (vh / ch).max(0) as usize;
    let first = first_row(all.len(), view, wa.scroll);
    for (k, r) in all.iter().enumerate().skip(first).take(view) {
        let y = vy + vh - (all.len().min(first + view) - k) as i32 * ch;
        let x = vx + r.left as i32 * cw;
        let bw = r.width as i32 * cw;
        if r.day {
            c.fill_round(x, y + 1, bw, ch - 2, RADIUS, corner::ALL, theme::PILL);
            g.draw_text(c, (x + cw, y), &r.text, r.width.saturating_sub(2), theme::DIM, false);
            continue;
        }
        let corners = if r.first { corner::TOP } else { 0 } | if r.last { corner::BOTTOM } else { 0 };
        let colour = if r.mine { SKIN.bubble_out } else { theme::BUBBLE_IN };
        let (y0, y1) = (y + r.first as i32, y + ch - r.last as i32);
        c.fill_round(x, y0, bw, y1 - y0, RADIUS, corners, colour);
        if let Some((n, col)) = &r.name {
            g.draw_text(c, (x + cw, y), n, r.width.saturating_sub(2), *col, true);
        }
        g.draw_text(c, (x + cw, y), &r.text, r.width.saturating_sub(2), theme::FG, false);
        if let Some(t) = &r.time {
            let dim = if r.mine { SKIN.dim_out } else { theme::DIM };
            let tw = cells(t);
            g.draw_text(c, (x + bw - (tw as i32 + 1) * cw, y), t, tw, dim, false);
        }
        if let Some((name, key)) = &r.sender {
            avatar(c, g, name, key, (vx, y + 2, AVATAR_MSG));
        }
    }

    // The composer, with its buttons.
    let composer_focus = focused && wa.focus == Focus::Composer;
    wa.composer.draw_round_in(c, g, l.composer, composer_focus, "Scrivi un messaggio… (Invio invia, Maiusc+Invio a capo)", SKIN.accent);
    let (x, y, d, _) = l.action;
    let send = !wa.composer.text().trim().is_empty();
    c.disc(x, y, d, None, SKIN.accent);
    glyph(c, g, if send { SEND } else { MIC }, (x, y, d), d / 2, theme::BG);
    let (ax, ay, ad, _) = l.attach;
    c.disc(ax, ay, ad, None, theme::FIELD);
    glyph(c, g, CLIP, (ax, ay, ad), ad / 2, theme::DIM);
}

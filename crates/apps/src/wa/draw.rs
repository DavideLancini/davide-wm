//! wa's view, laid out as tg's (`chatui` holds the metrics they share, so two
//! windows one under the other line up): the folders' rail, the chat list,
//! the open chat's header, messages and composer; or the QR code to pair.

use ::wa::{Chat, Msg};

use super::{Focus, Level, Menu, Shown, Step, Wa};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use files::png::Image;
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
    (longest + 5).clamp(sc(RAIL_COLS), sc(20)) * cw
}

pub fn layout(wa: &Wa, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let tabs = wa.tabs();
    let rw = rail_width(&tabs, cw);
    let lw = (sc(LIST_COLS) * cw).min((w - rw) / 3).max(sc(14) * cw);
    let list_x = rw;
    let rail_items = (0..tabs.len() as i32).map(|k| (4, PAD + k * (ch + 16), rw - 8, ch + 12)).collect();
    let filter = search_rect(list_x, lw, ch);
    let list_y = list_top(ch);
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let composer_h = (COMPOSER_ROWS + 1) * ch + 4;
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
    /// The message this row belongs to (an index of the messages shown).
    pub msg: usize,
    pub text: String,
    /// Where `text` starts in the message's own text, for selecting it; none
    /// for what the window made up (a card's lines).
    pub start: Option<usize>,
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
    /// A row of a picture: which row of its block, how many rows, its size in pixels.
    pub pic: Option<(usize, usize, i32, i32)>,
    /// A voice note's row: how many cells of the waveform, where the text's wave starts.
    pub voice: Option<(usize, usize)>,
    /// Our message was read: its ticks are lit.
    pub read: bool,
    /// The line at the top that asks the phone for older messages.
    pub load: bool,
    /// The line before the first unread message.
    pub divider: bool,
}

/// What the rows need besides the messages.
pub struct Ctx<'a> {
    pub media: &'a std::collections::HashMap<String, Shown>,
    /// How far our messages got: 1 sent, 2 delivered, 3 read.
    pub acks: &'a std::collections::HashMap<String, u8>,
    /// The reactions of the open chat's messages: who, emoji.
    pub reactions: &'a std::collections::HashMap<String, Vec<(String, String)>>,
    /// The line at the top of the chat, when what is stored is all shown.
    pub top: Option<String>,
    /// The first unread message and how many incoming messages are unread
    /// from it: the divider goes before it.
    pub unread: Option<(&'a str, usize)>,
}

/// The size a picture is shown at: its own shape, within a box that fits the view.
pub fn pic_size(s: &Shown, cols: usize, (cw, ch): (i32, i32)) -> (i32, i32) {
    use ::wa::media::Kind;
    let (sw, sh) = match (&s.pic, s.info.width, s.info.height) {
        (Some(p), _, _) => (p.width as i32, p.height as i32),
        (None, w, h) if w > 0 && h > 0 => (w as i32, h as i32),
        _ => (4, 3),
    };
    let sticker = s.info.kind == Kind::Sticker;
    let max_w = (if sticker { sc(12) as usize } else { sc(28) as usize }).min(cols.saturating_sub(4).max(6)) as i32 * cw;
    let max_h = (if sticker { 7 } else { 14 }) * ch;
    let scale = (max_w as f64 / sw as f64).min(max_h as f64 / sh as f64);
    let (w, h) = ((sw as f64 * scale) as i32, (sh as f64 * scale) as i32);
    (w.max(4 * cw), h.max(2 * ch))
}

/// The messages as text rows, oldest first, for a view `cols` cells wide.
pub fn rows(msgs: &[Msg], ctx: &Ctx, group: bool, cols: usize, cell @ (cw, ch): (i32, i32)) -> Vec<Row> {
    use ::wa::media::Kind;
    let gutter = if group { ((AVATAR_MSG + 8 + cw - 1) / cw) as usize } else { 0 };
    let maxw = cols.saturating_sub(gutter + 3).clamp(8, sc(BUBBLE_COLS as i32) as usize);
    let mut out = Vec::new();
    let mut day = None;
    if let Some(t) = ctx.top.as_deref() {
        let width = cells(t) + 2;
        out.push(Row { mine: false, msg: 0, left: cols.saturating_sub(width) / 2, width, text: t.to_string(), start: None, name: None, sender: None, first: true, last: true, time: None, day: true, pic: None, voice: None, read: false, load: true, divider: false });
    }
    for (mi, m) in msgs.iter().enumerate() {
        let (y, mo, d, _, _) = local(m.time);
        if day != Some((y, mo, d)) {
            day = Some((y, mo, d));
            let text = format!("{d} {} {y}", MONTHS[(mo as usize).clamp(1, 12) - 1]);
            let width = cells(&text) + 2;
            out.push(Row { mine: false, msg: mi, left: cols.saturating_sub(width) / 2, width, text, start: None, name: None, sender: None, first: true, last: true, time: None, day: true, pic: None, voice: None, read: false, load: false, divider: false });
        }
        if let Some((_, n)) = ctx.unread.filter(|(id, _)| *id == m.id) {
            let text = if n == 1 { "1 messaggio non letto".to_string() } else { format!("{n} messaggi non letti") };
            let width = cells(&text) + 2;
            out.push(Row { mine: false, msg: mi, left: cols.saturating_sub(width) / 2, width, text, start: None, name: None, sender: None, first: true, last: true, time: None, day: true, pic: None, voice: None, read: false, load: false, divider: true });
        }
        // What the app says (a group was made, someone left): a line of its own.
        if ::wa::store::is_service(m) {
            let width = cells(&m.text).min(cols.saturating_sub(4)) + 2;
            out.push(Row { mine: false, msg: mi, left: cols.saturating_sub(width) / 2, width, text: m.text.clone(), start: None, name: None, sender: None, first: true, last: true, time: None, day: true, pic: None, voice: None, read: false, load: false, divider: false });
            continue;
        }
        let name = (group && !m.mine).then(|| {
            let n = if m.name.is_empty() { super::name_of(&m.from) } else { m.name.clone() };
            (n, person(&m.from))
        });
        let shown = ctx.media.get(&m.id);
        let body = super::body(m, shown);
        let lines: Vec<(String, usize)> = wrap(&body, maxw.saturating_sub(2)).iter().map(|l| (body[l.start..l.end].trim_end_matches('\n').to_string(), l.start)).collect();
        // What goes above the text: a picture, or a card of one or two lines.
        let mut card: Vec<(String, Option<(usize, usize)>)> = Vec::new();
        let mut pic = None;
        let mut card_w = 0;
        if let Some(s) = shown {
            match s.info.kind {
                Kind::Image | Kind::Video | Kind::Gif | Kind::Sticker => {
                    let (pw, ph) = pic_size(s, cols, cell);
                    let n = ((ph + ch - 1) / ch) as usize;
                    pic = Some((n, pw, ph));
                    card_w = ((pw + cw - 1) / cw) as usize;
                }
                Kind::Voice | Kind::Audio => {
                    let wave = 22usize.min(maxw.saturating_sub(14)).max(8);
                    let bars = super::wave_text(&s.info.waveform, wave);
                    let label = if s.info.kind == Kind::Voice { "" } else { "🎵 " };
                    card.push((format!("{label}▶ {bars} {}", super::clock(s.info.seconds as f64)), Some((wave, 2 + cells(label)))));
                    card_w = cells(&card[0].0);
                }
                Kind::Document => {
                    let name = if s.info.name.is_empty() { "documento".to_string() } else { s.info.name.clone() };
                    card.push((format!("📄 {name}"), None));
                    card.push((super::size_label(s.info.size, &s.info.mime), None));
                    card_w = card.iter().map(|c| cells(&c.0)).max().unwrap_or(0).min(maxw.saturating_sub(2));
                }
            }
        }
        // What it answers.
        let quote: Option<String> = (!m.reply.is_empty()).then(|| {
            let mut f = m.reply.split('\u{1f}');
            let (qid, who, text) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""));
            let by = match msgs.iter().find(|x| x.id == qid) {
                Some(x) if x.mine => "Tu".to_string(),
                Some(x) if !x.name.is_empty() => x.name.clone(),
                _ => super::name_of(who),
            };
            let line = format!("↩ {by}: {}", text.replace('\n', " "));
            line.chars().take(maxw.saturating_sub(2)).collect()
        });
        if let Some(q) = &quote {
            card_w = card_w.max(cells(q));
        }
        let tick = if m.mine {
            match ctx.acks.get(&m.id).copied().unwrap_or(1) {
                1 => " ✓",
                _ => " ✓✓",
            }
        } else {
            ""
        };
        let time = format!("{}{tick}", hm(m.time));
        let read = m.mine && ctx.acks.get(&m.id).copied().unwrap_or(1) >= 3;
        let chips: Option<String> = ctx.reactions.get(&m.id).filter(|r| !r.is_empty()).map(|r| {
            let mut counts: Vec<(String, usize)> = Vec::new();
            for (_, e) in r {
                match counts.iter_mut().find(|c| c.0 == *e) {
                    Some(c) => c.1 += 1,
                    None => counts.push((e.clone(), 1)),
                }
            }
            counts.iter().map(|(e, n)| if *n > 1 { format!("{e} {n}") } else { e.clone() }).collect::<Vec<_>>().join("  ")
        });
        let widest = lines.iter().map(|l| cells(&l.0)).max().unwrap_or(0);
        let named = name.as_ref().map_or(0, |(n, _)| cells(n));
        let tail = lines.last().map_or(0, |l| cells(&l.0)) + cells(&time) + 1;
        let inner = widest.max(named).max(tail).max(card_w).max(cells(&time) + 1).max(chips.as_ref().map_or(0, |c| cells(c)));
        let width = inner + 2;
        let left = if m.mine { cols.saturating_sub(width) } else { gutter };
        let sender = (group && !m.mine).then(|| (if m.name.is_empty() { super::name_of(&m.from) } else { m.name.clone() }, m.from.clone()));
        let plain = |text: String, start: Option<usize>, first: bool, last: bool| Row { mine: m.mine, msg: mi, text, start, name: None, sender: None, first, last, left, width, time: None, day: false, pic: None, voice: None, read: false, load: false, divider: false };
        let named_row = name.is_some();
        if let Some(nm) = name {
            let mut r = plain(String::new(), None, true, false);
            r.name = Some(nm);
            out.push(r);
        }
        let mut first = !named_row;
        if let Some(q) = quote {
            out.push(plain(q, None, first, false));
            first = false;
        }
        if let Some((n, pw, ph)) = pic {
            for k in 0..n {
                let mut r = plain(String::new(), None, first, false);
                r.pic = Some((k, n, pw, ph));
                out.push(r);
                first = false;
            }
        }
        for (text, wave) in card {
            let mut r = plain(text, None, first, false);
            r.voice = wave;
            out.push(r);
            first = false;
        }
        // The text, or an empty line to carry the time.
        let lines = if lines.is_empty() { vec![(String::new(), 0)] } else { lines };
        let n = lines.len();
        for (i, (l, start)) in lines.into_iter().enumerate() {
            let last = i + 1 == n;
            let mut r = plain(l, (!body.is_empty()).then_some(start), first, last && chips.is_none());
            r.sender = if last && chips.is_none() { sender.clone() } else { None };
            r.time = last.then(|| time.clone());
            r.read = read;
            out.push(r);
            first = false;
        }
        if let Some(c) = chips {
            let mut r = plain(c, None, false, true);
            r.sender = sender.clone();
            out.push(r);
        }
    }
    out
}

/// The rows of `n` that show in `view` when the content is `off` pixels
/// above its place (the bottom row at the view's bottom): each with its top.
/// A row may be cut by the view's edge.
pub fn visible_rows(n: usize, view: Rect, ch: i32, off: i32) -> Vec<(usize, i32)> {
    let ch = ch.max(1);
    let kmin = n.saturating_sub(((view.3 + off).max(0) as usize).div_ceil(ch as usize));
    let kmax = n.saturating_sub((off.max(0) / ch) as usize);
    (kmin..kmax).map(|k| (k, view.1 + view.3 - (n - k) as i32 * ch + off)).collect()
}

/// The height of `n` rows less the view's: how far the content can be moved.
/// The round button at the view's bottom right that goes to the newest message.
pub fn down_button(view: Rect, ch: i32) -> Rect {
    let d = ch * 2;
    (view.0 + view.2 - d - 8, view.1 + view.3 - d - 8, d, d)
}

pub fn rows_extent(n: usize, view_h: i32, ch: i32) -> f32 {
    (n as i32 * ch - view_h).max(0) as f32
}

fn avatar(c: &mut Canvas, g: &mut Glyphs, name: &str, key: &str, (x, y, d): (i32, i32, i32), pic: Option<&Image>) {
    if let Some(img) = pic {
        return c.disc(x, y, d, Some(img), theme::BG);
    }
    c.disc(x, y, d, None, person(key));
    let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('?', |ch| ch.to_uppercase().next().unwrap_or(ch));
    let size = d * 11 / 20;
    if let Some(m) = g.icon(initial, size) {
        c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, chat: &Chat, (x, y, w, h): Rect, now: i64, pic: Option<&Image>) {
    let (cw, ch) = g.cell;
    let av = h - 12;
    avatar(c, g, &chat.name, &chat.id, (x + PAD, y + 6, av), pic);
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
        let armed = m.armed == Some(k);
        g.draw_text(c, (x + PAD, iy + 4), if armed { "Elimina davvero" } else { a.label() }, usize::MAX, if armed { theme::ERROR } else { theme::FG }, false);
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
    let pos = wa.list_scroll.pos().round() as i32;
    let first = (pos / l.entry_h).max(0) as usize;
    c.with_clip(l.list, |c| {
        for (k, chat) in shown.iter().enumerate().skip(first).take((l.list.3 / l.entry_h) as usize + 2) {
            let y = l.list.1 + k as i32 * l.entry_h - pos;
            let lit = match &wa.open {
                Some(o) if wa.focus != Focus::Filter => *o == chat.id,
                _ => k == wa.picked,
            };
            if lit {
                c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
            }
            entry(c, g, chat, (l.list.0, y, l.list.2, l.entry_h), now, wa.avatars.get(&chat.id).and_then(|p| p.as_deref()));
        }
    });
    if wa.chats.is_empty() {
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), "caricamento delle chat…", usize::MAX, theme::DIM, false);
    }

    // The header.
    let (hx, _, hw, hh) = l.header;
    let open = wa.open.as_ref().and_then(|id| wa.chats.iter().find(|c| &c.id == id));
    let mut tx = hx + PAD;
    if let Some(chat) = open {
        let d = hh - 2 * PAD + 4;
        avatar(c, g, &chat.name, &chat.id, (tx, PAD - 2, d), wa.avatars.get(&chat.id).and_then(|p| p.as_deref()));
        tx += d + PAD;
    }
    let hroom = ((hx + hw - PAD - tx) / cw).max(1) as usize;
    g.draw_text(c, (tx, PAD), open.map_or("", |c| c.name.as_str()), hroom, theme::FG, true);
    let hint = match wa.focus {
        Focus::Filter if wa.open.is_none() => "↑↓ scegli · Invio apri · lettere: cerca",
        Focus::Filter => "↑↓ scegli · Invio apri · Esc",
        Focus::Composer => "",
    };
    let status = open.map_or_else(String::new, |c| if c.group { if c.members > 0 { format!("gruppo · {} partecipanti", c.members) } else { "gruppo".to_string() } } else { super::name_of(&c.id) });
    let nowi = std::time::Instant::now();
    let live = open.and_then(|c| {
        if wa.typing_in.get(&c.id).is_some_and(|t| *t > nowi) {
            return Some("sta scrivendo…".to_string());
        }
        let (online, seen) = wa.online.get(&c.id).copied()?;
        if online {
            Some("online".to_string())
        } else if seen > 0 {
            Some(format!("visto {}", if short_date(seen, now).contains(':') { format!("alle {}", short_date(seen, now)) } else { short_date(seen, now) }))
        } else {
            None
        }
    });
    let reply_line = wa.replying.as_ref().map(|_| "↩ rispondi · Esc annulla".to_string()).or_else(|| wa.editing.as_ref().map(|_| "✎ modifica il messaggio · Invio salva · Esc annulla".to_string()));
    let (line, color) = match &alert {
        Some((colour, text)) => (text.clone(), *colour),
        None if wa.note.is_some() => (wa.note.clone().unwrap_or_default(), theme::DIM),
        None if wa.queue_line().is_some() => (wa.queue_line().unwrap_or_default(), theme::DIM),
        None if reply_line.is_some() => (reply_line.unwrap_or_default(), SKIN.accent),
        None if live.is_some() && hint.is_empty() => (live.unwrap_or_default(), SKIN.accent),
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
    let all = rows(&wa.msgs, &wa.ctx(), chat.group, cols, g.cell);
    let spans = wa.sel_spans();
    let off = wa.scroll.pos().round() as i32;
    let in_view = visible_rows(all.len(), l.view, ch, off);
    let inside = |c: &mut Canvas, g: &mut Glyphs| {
    for &(k, y) in &in_view {
        let r = &all[k];
        let x = vx + r.left as i32 * cw;
        let bw = r.width as i32 * cw;
        if r.day {
            c.fill_round(x, y + 1, bw, ch - 2, RADIUS, corner::ALL, theme::PILL);
            g.draw_text(c, (x + cw, y), &r.text, r.width.saturating_sub(2), if r.load || r.divider { SKIN.accent } else { theme::DIM }, r.load || r.divider);
            continue;
        }
        let corners = if r.first { corner::TOP } else { 0 } | if r.last { corner::BOTTOM } else { 0 };
        let colour = if r.mine { SKIN.bubble_out } else { theme::BUBBLE_IN };
        let (y0, y1) = (y + r.first as i32, y + ch - r.last as i32);
        c.fill_round(x, y0, bw, y1 - y0, RADIUS, corners, colour);
        if let Some((n, col)) = &r.name {
            g.draw_text(c, (x + cw, y), n, r.width.saturating_sub(2), *col, true);
        }
        let msg = &wa.msgs[r.msg];
        if let (Some(start), Some((a, b))) = (r.start, spans.get(&msg.id)) {
            let (lo, hi) = ((*a).max(start), (*b).min(start + r.text.len()));
            if lo < hi || (*a <= start && *b >= start + r.text.len() && r.text.is_empty()) {
                let c0 = cells(r.text.get(..lo - start).unwrap_or(""));
                let c1 = cells(r.text.get(..hi - start).unwrap_or(&r.text)).max(c0 + 1);
                c.fill(x + cw + c0 as i32 * cw, y, (c1 - c0) as i32 * cw, ch, theme::BUBBLE_SELECTED);
            }
        }
        if let Some((k, n, pw, ph)) = r.pic {
            let top = y - k as i32 * ch;
            let img = wa.media.get(&msg.id).and_then(|s| s.pic.as_ref());
            let clip = (x + cw, y.max(vy), pw, (y + ch).min(vy + vh) - y.max(vy));
            match img {
                Some(img) => c.image_in(x + cw, top, pw, ph, img, clip),
                None => {
                    c.fill(x + cw, y, pw, ch, theme::PILL);
                    if k == n / 2 {
                        let label = wa.media.get(&msg.id).map_or("", |s| if s.info.kind == ::wa::media::Kind::Image { "📷" } else { "🎬" });
                        g.draw_text(c, (x + cw + pw / 2 - cw, y), label, 2, theme::DIM, false);
                    }
                }
            }
        } else if let Some((wave, ws)) = r.voice {
            let playing = wa.playing.as_ref().filter(|p| p.id == msg.id);
            let text = r.text.replacen('▶', " ", 1);
            g.draw_text(c, (x + cw, y), &text, r.width.saturating_sub(2), theme::DIM, false);
            let lit = playing.map_or(0, |p| if p.total > 0.0 { ((p.pos / p.total) * wave as f64) as usize } else { 0 }).min(wave);
            if lit > 0 {
                let bars: String = r.text.chars().filter(|ch| ('▁'..='█').contains(ch)).take(lit).collect();
                g.draw_text(c, (x + cw + ws as i32 * cw, y), &bars, lit, SKIN.accent, false);
            }
            let icon = if playing.is_some_and(|p| !p.paused) { '\u{f04c}' } else { '\u{f04b}' };
            glyph(c, g, icon, (x + cw, y, ch), ch * 2 / 3, SKIN.accent);
        } else {
            g.draw_text(c, (x + cw, y), &r.text, r.width.saturating_sub(2), theme::FG, false);
        }
        if let Some(t) = &r.time {
            let dim = if r.mine { SKIN.dim_out } else { theme::DIM };
            let tw = cells(t);
            let tx = x + bw - (tw as i32 + 1) * cw;
            g.draw_text(c, (tx, y), t, tw, dim, false);
            if r.read {
                // The ticks of a read message are lit.
                g.draw_text(c, (tx + (tw as i32 - 2) * cw, y), "✓✓", 2, theme::ACCENT, false);
            }
        }
        if let Some((name, key)) = &r.sender {
            avatar(c, g, name, key, (vx, y + 2, AVATAR_MSG), wa.avatars.get(key).and_then(|p| p.as_deref()));
        }
    }

    // What lies over a picture: the play button of a video, "GIF", its length.
    for &(k, y) in &in_view {
        let r = &all[k];
        let Some((0, n, pw, ph)) = r.pic else { continue };
        let x = vx + r.left as i32 * cw + cw;
        let Some(shown) = wa.media.get(&wa.msgs[r.msg].id) else { continue };
        let _ = n;
        use ::wa::media::Kind;
        match shown.info.kind {
            Kind::Video | Kind::Gif => {
                let d = 44;
                let (cx, cy) = (x + pw / 2 - d / 2, y + ph / 2 - d / 2);
                c.disc(cx, cy, d, None, [0.0, 0.0, 0.0, 0.62]);
                glyph(c, g, '\u{f04b}', (cx + 2, cy, d), d / 2, [1.0, 1.0, 1.0, 1.0]);
                let label = if shown.info.kind == Kind::Gif { "GIF".to_string() } else { super::clock(shown.info.seconds as f64) };
                let w = cells(&label) as i32 * cw + 8;
                c.fill_round(x + 4, y + 4, w, ch, 6, corner::ALL, [0.0, 0.0, 0.0, 0.6]);
                g.draw_text(c, (x + 8, y + 4), &label, cells(&label), [1.0, 1.0, 1.0, 1.0], false);
            }
            _ => {}
        }
    }
    };
    c.with_clip(l.view, |c| inside(c, g));
    if wa.away(ch) {
        let (bx, by, bd, _) = down_button(l.view, ch);
        c.disc(bx, by, bd, None, theme::PILL);
        glyph(c, g, '\u{f078}', (bx, by, bd), bd / 3, SKIN.accent);
        if chat.unread > 0 {
            let n = chat.unread.to_string();
            let w = (cells(&n) as i32 + 1) * cw;
            c.fill_round(bx + bd - w, by - ch / 2, w, ch, RADIUS, corner::ALL, SKIN.accent);
            g.draw_text(c, (bx + bd - w + cw / 2, by - ch / 2), &n, cells(&n), [1.0, 1.0, 1.0, 1.0], true);
        }
    }

    if wa.dropping {
        c.fill(vx, vy, vw, vh, [0.0, 0.0, 0.0, 0.7]);
        let t = "Rilascia i file per inviarli";
        g.draw_text(c, (vx + (vw - cells(t) as i32 * cw) / 2, vy + vh / 2), t, cells(t), theme::FG, true);
    }

    // The composer, with its buttons.
    let composer_focus = focused && wa.focus == Focus::Composer;
    let recording = wa.recording.as_ref().map(|r| format!("● registro {} · Invio invia · Esc annulla", super::clock(r.1)));
    wa.composer.draw_round_in(c, g, l.composer, composer_focus, recording.as_deref().unwrap_or("Scrivi un messaggio… (Invio invia, Maiusc+Invio a capo)"), SKIN.accent);
    let (x, y, d, _) = l.action;
    let send = !wa.composer.text().trim().is_empty() || recording.is_some();
    c.disc(x, y, d, None, SKIN.accent);
    glyph(c, g, if send { SEND } else { MIC }, (x, y, d), d / 2, theme::BG);
    let (ax, ay, ad, _) = l.attach;
    c.disc(ax, ay, ad, None, theme::FIELD);
    glyph(c, g, CLIP, (ax, ay, ad), ad / 2, theme::DIM);
    let (smile, sticker) = super::panels::buttons(l.composer);
    glyph(c, g, SMILE, (smile.0, smile.1, smile.2), 20, if wa.emojis.is_some() { SKIN.accent } else { theme::DIM });
    glyph(c, g, '\u{f249}', (sticker.0, sticker.1, sticker.2), 20, if wa.stickers.is_some() { SKIN.accent } else { theme::DIM });
    if let Some(p) = &wa.emojis {
        super::panels::draw_emojis(c, g, p, l.composer);
    }
    if let Some(p) = &wa.stickers {
        super::panels::draw_stickers(c, g, p, &wa.sticker_pics, l.composer);
    }
}

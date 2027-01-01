//! The logged-in view: the folders' column, the chat list, and the open
//! chat's messages with the composer. `layout` places the boxes (drawing
//! and hit testing share it), `rows` lays the messages out in text rows
//! (a bubble spans several, a picture too) and `draw` paints them.

use ::tg::{Audio, Chat, ChatId, Kind, Msg, Status, Style};

use super::chats::{Act, Chats, EmojiPanel, Focus, Menu, Picker, PlayState, Recording, StickerPanel, EMOJI_COLS, PICKER_COLS, STICKER_COLS, STICKER_ROWS};
use super::emojis;
use crate::canvas::{corner, Canvas, Color};
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub use crate::chatui::*;

/// Largest a picture is shown, in pixels.
const PICTURE_W: i32 = 400;
const PICTURE_H: i32 = 300;
/// Cells an audio message's player spans.
const AUDIO_COLS: usize = sc(30) as usize;

// Font Awesome glyphs of the Nerd Font.
const PLAY: char = '\u{f04b}';
const PAUSE: char = '\u{f04c}';
const SPINNER: char = '\u{f110}';
const CLOSE: char = '\u{f00d}';
/// The text of the messages selected with the pointer.
const MARK: Color = theme::rgb(0x5b8fd6);
const ARROW_DOWN: char = '\u{f078}';
const STICKER_ICON: char = '\u{f249}';
const STAR: char = '\u{f005}';
const LOCK: char = '\u{f023}';

pub struct Layout {
    /// The folders' column.
    pub rail: Rect,
    /// An item for each of `Chats::tabs`: all the chats, the folders, the archive.
    pub rail_items: Vec<Rect>,
    /// The Stars balance at the rail's foot.
    pub stars: Rect,
    /// The list's search field, always shown.
    pub filter: Rect,
    /// The list's entries.
    pub list: Rect,
    pub entry_h: i32,
    /// The open chat's picture, name and the line under it.
    pub header: Rect,
    /// The pinned message's bar under the header.
    pub pinned: Option<Rect>,
    /// The search field, while typing a search.
    pub search: Option<Rect>,
    pub view: Rect,
    /// The reply/edit line over the composer.
    pub bar: Option<Rect>,
    pub composer: Rect,
    /// The round button beside the composer: send, or record.
    pub action: Rect,
    /// The paperclip before it: send files.
    pub attach: Rect,
    /// The smile in the composer's corner: the emoji panel.
    pub smile: Rect,
    /// The button before it: the sticker panel.
    pub sticker: Rect,
    /// Dropping the recording, while one runs.
    pub cancel: Option<Rect>,
}

/// Width of the folders' column: the longest name, and room for the badge.
fn rail_width(c: &Chats, cw: i32) -> i32 {
    let longest = c.tabs().iter().map(|t| cells(&t.0) as i32).max().unwrap_or(5);
    (longest + 5).clamp(sc(RAIL_COLS), sc(20)) * cw
}

pub fn layout(c: &Chats, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let rw = rail_width(c, cw);
    let lw = (sc(LIST_COLS) * cw).min((w - rw) / 3).max(sc(14) * cw);
    let list_x = rw;
    let field_h = ch + 4;
    let rail_items = (0..c.tabs().len() as i32).map(|k| (4, PAD + k * (ch + 16), rw - 8, ch + 12)).collect();
    let filter = search_rect(list_x, lw, ch);
    let list_y = list_top(ch);
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let header = (rx, 0, rwid, 2 * ch + 2 * PAD);
    let pinned = c.open.filter(|_| c.found.is_none()).and_then(|o| c.pinned.get(&o)?.as_ref()).map(|_| (rx, header.3, rwid, ch + 10));
    let below = header.3 + pinned.map_or(0, |p| p.3);
    let search = (c.focus == Focus::Search).then_some((rx + PAD, below, rwid - 2 * PAD, field_h));
    let composer_h = (COMPOSER_ROWS + 1) * ch + 4;
    let attach = (rx + PAD, h - PAD - BUTTON, BUTTON, BUTTON);
    let composer = (rx + 2 * PAD + BUTTON, h - PAD - composer_h, rwid - 4 * PAD - 2 * BUTTON, composer_h);
    let action = (composer.0 + composer.2 + PAD, h - PAD - BUTTON, BUTTON, BUTTON);
    let smile = (composer.0 + composer.2 - 34, composer.1 + composer.3 - 34, 30, 30);
    let sticker = (smile.0 - 34, smile.1, 30, 30);
    let cancel = c.recording.is_some().then_some((composer.0 + PAD, composer.1 + (composer_h - 30) / 2, 30, 30));
    let bar = (c.reply.is_some() || c.editing.is_some()).then_some((rx + PAD, composer.1 - ch - 6, rwid - 2 * PAD, ch + 4));
    let view_y = below + search.map_or(0, |f| f.3 + PAD);
    let view_bottom = bar.map_or(composer.1, |b| b.1) - 4;
    Layout {
        rail: (0, 0, rw, h),
        rail_items,
        stars: (4, h - ch - 12 - PAD, rw - 8, ch + 12),
        filter,
        list: (list_x, list_y, lw, h - list_y),
        entry_h: 2 * ch + 12,
        header,
        pinned,
        search,
        view: (rx + PAD, view_y, rwid - 2 * PAD, view_bottom - view_y),
        bar,
        composer,
        action,
        attach,
        smile,
        sticker,
        cancel,
    }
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

/// What fills a bubble: whose it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BubbleKind {
    In,
    Out,
    /// A day separator or a service message, centred.
    Pill,
}

/// The bubble a row is part of, in cells from the view's left edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bubble {
    pub left: usize,
    pub width: usize,
    pub kind: BubbleKind,
    /// The bubble's first and last row (their corners are round).
    pub top: bool,
    pub bottom: bool,
}

/// A reaction chip under a message, in cells from the bubble's text.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub emoji: String,
    pub count: i32,
    pub mine: bool,
    pub left: usize,
    pub width: usize,
}

/// A row of the message view: the message it belongs to, its pieces.
pub struct Row {
    pub msg: Option<i32>,
    /// Cells from the view's left edge to the text.
    pub indent: usize,
    pub pieces: Vec<(String, Look)>,
    pub picture: Option<Band>,
    pub bubble: Option<Bubble>,
    /// The time, at the bubble's right edge.
    pub stamp: Option<String>,
    /// A bar at the left of the text: a quoted message.
    pub quote: bool,
    /// Whose picture goes beside the row.
    pub avatar: Option<ChatId>,
    /// The row is an audio message's player.
    pub audio: bool,
    /// The row holds reactions.
    pub chips: Vec<Chip>,
    /// Cells the content takes, when it is not its text's.
    pub span: Option<usize>,
    /// For a row of the message's text: the bytes of `Msg::text` it shows.
    pub text: Option<(usize, usize)>,
}

impl Row {
    fn new(msg: Option<i32>, indent: usize, pieces: Vec<(String, Look)>) -> Row {
        Row { msg, indent, pieces, picture: None, bubble: None, stamp: None, quote: false, avatar: None, audio: false, chips: Vec::new(), span: None, text: None }
    }

    /// The byte of the message's text at `col` cells from the row's indent:
    /// the nearest boundary between two characters.
    pub fn offset_at(&self, col: f64) -> Option<usize> {
        let (start, _) = self.text?;
        let (mut at, mut bytes) = (0, 0);
        for ch in self.pieces.iter().flat_map(|(s, _)| s.chars()) {
            let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if col * 2.0 <= (2 * at + w) as f64 {
                break;
            }
            at += w;
            bytes += ch.len_utf8();
        }
        Some(start + bytes)
    }

    /// The cells from the row's indent that bytes `from..to` of the message's text cover.
    pub fn cells_of(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let (start, end) = self.text?;
        let (from, to) = (from.clamp(start, end), to.clamp(start, end));
        if from >= to {
            return None;
        }
        let (mut at, mut byte) = (0, start);
        let (mut a, mut b) = (0, 0);
        for ch in self.pieces.iter().flat_map(|(s, _)| s.chars()) {
            if byte == from {
                a = at;
            }
            at += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            byte += ch.len_utf8();
            if byte == to {
                b = at;
            }
        }
        Some((a, b))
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

    /// The reaction at `col` cells from the row's indent.
    pub fn chip_at(&self, col: usize) -> Option<&Chip> {
        self.chips.iter().find(|c| (c.left..c.left + c.width).contains(&col))
    }

    /// Cells the content takes from the row's indent.
    fn width(&self, cw: i32) -> usize {
        if let Some(n) = self.span {
            return n;
        }
        match self.picture {
            Some(b) => (b.size.0 + cw - 1) as usize / cw.max(1) as usize,
            None => self.pieces.iter().map(|p| cells(&p.0)).sum(),
        }
    }
}

/// Largest a sticker is shown, in pixels.
const STICKER: i32 = 192;

/// How large a picture of `w`×`h` is shown in `room` pixels across.
fn shown_size((w, h): (i32, i32), room: i32, limit: (i32, i32)) -> (i32, i32) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let scale = (room.min(limit.0) as f64 / w).min(limit.1 as f64 / h).min(1.0);
    (((w * scale) as i32).max(1), ((h * scale) as i32).max(1))
}


const SHORT_MONTHS: [&str; 12] = ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"];

/// What the header says under a chat's name.
fn about(chat: &Chat, now: i64) -> String {
    if chat.secret {
        return "chat segreta · cifrata da un capo all'altro".into();
    }
    match chat.kind {
        Kind::Group => "gruppo".into(),
        Kind::Channel => "canale".into(),
        Kind::User if chat.bot => "bot".into(),
        Kind::User => match chat.status {
            Status::Online => "online".into(),
            Status::Seen(t) => {
                let (y, mo, d, _, _) = local(t);
                let (ny, nmo, nd, _, _) = local(now);
                let (_, _, yd, _, _) = local(now - 86_400);
                if (y, mo, d) == (ny, nmo, nd) {
                    format!("visto alle {}", hm(t))
                } else if d == yd && now - t < 2 * 86_400 {
                    format!("visto ieri alle {}", hm(t))
                } else {
                    format!("visto il {d} {}", SHORT_MONTHS[(mo - 1) as usize])
                }
            }
            Status::Recently => "visto di recente".into(),
            Status::LastWeek => "visto questa settimana".into(),
            Status::LastMonth => "visto questo mese".into(),
            Status::Unknown => String::new(),
        },
    }
}



fn look_at(m: &Msg, p: usize) -> Look {
    let link = if m.out { theme::LINK_OUT } else { theme::ACCENT };
    let mut l = Look::plain(theme::FG);
    for s in m.spans.iter().filter(|s| s.start <= p && p < s.end) {
        match s.style {
            Style::Bold => l.bold = true,
            Style::Code => l.color = theme::CODE,
            Style::Link => (l.color, l.under) = (link, true),
            Style::Underline => l.under = true,
            Style::Strike => l.strike = true,
            Style::Spoiler => l.hidden = true,
            Style::Quote => l.color = dim(m.out),
            Style::Italic => {}
        }
    }
    if let Some(k) = m.links.iter().position(|a| a.start <= p && p < a.end) {
        (l.color, l.under, l.link) = (link, true, Some(k));
    }
    l
}

/// The faint colour on a bubble.
fn dim(out: bool) -> Color {
    if out { theme::DIM_OUT } else { theme::DIM }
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

/// `s` cut to `room` cells, with an ellipsis if it was longer.
fn clip(s: &str, room: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if cells(&s) <= room {
        return s;
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w + 1 > room {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// The colour of a person's name and of their picture without a photo.
fn person(id: Option<ChatId>, name: &str) -> Color {
    let n = id.map_or_else(|| name.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64)), |i| i.bot_api_dialog_id_unchecked().unsigned_abs());
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

/// A centred row on a pill: a day or a service message.
fn pill(cols: usize, id: Option<i32>, text: String) -> Row {
    let w = cells(&text).min(cols.saturating_sub(2));
    let left = cols.saturating_sub(w + 2) / 2;
    let mut r = Row::new(id, left + 1, vec![(clip(&text, w), Look::plain(theme::DIM))]);
    r.bubble = Some(Bubble { left, width: w + 2, kind: BubbleKind::Pill, top: true, bottom: true });
    r
}

/// Same sender, a few minutes apart: shown as one run, without a name or a gap.
fn continues(prev: &Msg, m: &Msg) -> bool {
    !prev.service && prev.out == m.out && prev.sender_id == m.sender_id && m.date - prev.date < 300 && local(prev.date).2 == local(m.date).2
}

/// The messages shown, as rows `cols` cells of `cell` pixels wide.
pub fn rows(c: &Chats, cols: usize, (cw, ch): (i32, i32)) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let group = c.open.and_then(|o| c.chat(o)).is_some_and(|x| x.kind == Kind::Group);
    let gutter = if group { ((AVATAR_MSG + 8 + cw - 1) / cw) as usize } else { 0 };
    let maxw = cols.saturating_sub(gutter + 3).clamp(8, sc(BUBBLE_COLS as i32) as usize);
    let mut day = None;
    let mut prev: Option<&Msg> = None;
    for m in c.shown() {
        let (y, mo, d, _, _) = local(m.date);
        if day != Some((y, mo, d)) {
            day = Some((y, mo, d));
            if !rows.is_empty() {
                rows.push(Row::new(None, 0, Vec::new()));
            }
            rows.push(pill(cols, None, format!("{d} {} {y}", MONTHS[(mo - 1) as usize])));
            prev = None;
        }
        let id = Some(m.id);
        if m.service {
            rows.push(Row::new(None, 0, Vec::new()));
            let who = if m.sender.is_empty() { String::new() } else { format!("{} ", m.sender) };
            rows.push(pill(cols, id, format!("{who}{} · {}", m.text, hm(m.date))));
            prev = None;
            continue;
        }
        let divider = c.open.filter(|_| c.found.is_none()).and_then(|o| c.history.get(&o)).filter(|h| h.unread_from == Some(m.id)).map(|h| h.unread_n);
        if let Some(n) = divider {
            rows.push(Row::new(None, 0, Vec::new()));
            rows.push(pill(cols, None, if n == 1 { "1 messaggio non letto".to_string() } else { format!("{n} messaggi non letti") }));
            prev = None;
        }
        let run = prev.is_some_and(|p| continues(p, m));
        if !run {
            rows.push(Row::new(None, 0, Vec::new()));
        }
        prev = Some(m);
        let faint = Look::plain(dim(m.out));
        let mut body: Vec<Row> = Vec::new();
        if !m.out && group && !run {
            let name = if m.sender.is_empty() { "…" } else { m.sender.as_str() };
            let mut r = Row::new(id, 0, vec![(clip(name, maxw), Look::bold(person(m.sender_id, name)))]);
            r.avatar = m.sender_id;
            body.push(r);
        }
        if let Some(f) = &m.forwarded {
            body.push(Row::new(id, 0, vec![(clip(&format!("↪ inoltrato da {f}"), maxw), faint)]));
        }
        if let Some(r) = m.reply_to {
            let quoted = c.message(r).map_or_else(|| "un messaggio".to_string(), |q| format!("{}: {}", q.sender, q.preview()));
            let mut row = Row::new(id, 1, vec![(clip(&quoted, maxw - 1), faint)]);
            row.quote = true;
            body.push(row);
        }
        if let Some(a) = &m.audio {
            if !a.voice && !a.title.is_empty() {
                body.push(Row::new(id, 0, vec![(clip(&format!("♪ {}", a.title), maxw), Look::plain(theme::FG))]));
            }
            let mut r = Row::new(id, 0, Vec::new());
            (r.audio, r.span) = (true, Some(maxw.min(AUDIO_COLS)));
            body.push(r);
        }
        if let Some(media) = m.media.as_ref().filter(|x| m.audio.is_none() && m.video.is_none() && (m.picture.is_none() || x.as_str() != "foto")) {
            body.push(Row::new(id, 0, vec![(clip(&format!("[{media}]"), maxw), Look::plain(theme::CODE))]));
        }
        if let (Some(p), true) = (m.picture, m.sticker) {
            // A sticker stands on its own, with no bubble and no time.
            let size = shown_size(p, maxw as i32 * cw, (STICKER, STICKER));
            let across = (size.0 + cw - 1) as usize / cw.max(1) as usize;
            let left = if m.out { cols.saturating_sub(across) } else { gutter };
            let bands = (size.1 + 4 + ch - 1) / ch.max(1);
            for band in 0..bands {
                let mut r = Row { picture: Some(Band { band, size }), ..Row::new(id, left, Vec::new()) };
                if band == 0 && !m.out && group && !run {
                    r.avatar = m.sender_id;
                }
                rows.push(r);
            }
            continue;
        }
        if let Some(p) = m.picture {
            let size = shown_size(p, maxw as i32 * cw, (PICTURE_W, PICTURE_H));
            for band in 0..(size.1 + 4 + ch - 1) / ch.max(1) {
                body.push(Row { picture: Some(Band { band, size }), ..Row::new(id, 0, Vec::new()) });
            }
        }
        if !m.text.is_empty() {
            for l in wrap(&m.text, maxw) {
                let mut r = Row::new(id, 0, styled(m, l.start, l.end));
                r.text = Some((l.start, l.end));
                body.push(r);
            }
        }
        // Reactions, as chips that wrap.
        let mut line: Vec<Chip> = Vec::new();
        let mut end = 0;
        let flush = |line: &mut Vec<Chip>, body: &mut Vec<Row>, end: usize| {
            if !line.is_empty() {
                let mut r = Row::new(id, 0, Vec::new());
                (r.chips, r.span) = (std::mem::take(line), Some(end));
                body.push(r);
            }
        };
        for r in &m.reactions {
            let width = 5 + cells(&r.count.to_string());
            if end > 0 && end + width > maxw {
                flush(&mut line, &mut body, end - 1);
                end = 0;
            }
            line.push(Chip { emoji: r.emoji.clone(), count: r.count, mine: r.mine, left: end, width });
            end += width + 1;
        }
        flush(&mut line, &mut body, end.saturating_sub(1));
        // The time goes on the last row when there is room, else under it.
        // Our messages carry a check, two once the other side has read them.
        let checks = match (m.out, c.open.and_then(|o| c.chat(o))) {
            (true, Some(chat)) if chat.kind != Kind::Channel => if m.id <= chat.read_outbox { " ✓✓" } else { " ✓" },
            _ => "",
        };
        let stamp = format!("{}{}{checks}", if m.edited { "✎ " } else { "" }, hm(m.date));
        let sw = cells(&stamp);
        match body.last_mut() {
            Some(last) if last.picture.is_none() && !last.quote && !last.audio && last.indent + last.width(cw) + 1 + sw <= maxw => last.stamp = Some(stamp),
            _ => {
                let mut r = Row::new(id, 0, Vec::new());
                r.stamp = Some(stamp);
                body.push(r);
            }
        }
        let inner = body.iter().map(|r| r.indent + r.width(cw) + if r.stamp.is_some() && !r.pieces.is_empty() { 1 + sw } else if r.stamp.is_some() { sw } else { 0 }).max().unwrap_or(sw).min(maxw);
        let (left, kind) = if m.out { (cols.saturating_sub(inner + 2), BubbleKind::Out) } else { (gutter, BubbleKind::In) };
        let last = body.len() - 1;
        for (k, mut r) in body.into_iter().enumerate() {
            r.indent += left + 1;
            r.bubble = Some(Bubble { left, width: inner + 2, kind, top: k == 0, bottom: k == last });
            rows.push(r);
        }
    }
    rows
}

/// The row of the unread divider standing before message `id`: the pill, two rows above its first.
pub fn divider_row(rows: &[Row], id: i32) -> Option<usize> {
    rows.iter().position(|r| r.msg == Some(id)).map(|k| k.saturating_sub(2))
}

/// The round button that takes the view back to the bottom.
pub fn jump_rect(view: Rect) -> Rect {
    (view.0 + view.2 - 48, view.1 + view.3 - 48, 40, 40)
}

/// How far the messages are scrolled, in whole pixels, kept inside the
/// `n` rows of `ch` pixels in a view `vh` high.
pub fn scroll_offset(chats: &Chats, n: usize, vh: i32, ch: i32) -> i32 {
    (chats.msgs_px().round() as i32).clamp(0, (n as i32 * ch - vh).max(0))
}

/// The rows (from, to) at least partly in a view `vh` high, `n` rows of
/// `ch` pixels scrolled `pos` pixels up from the bottom.
pub fn visible_rows(n: usize, pos: i32, vh: i32, ch: i32) -> (usize, usize) {
    let (n, ch) = (n as i32, ch.max(1));
    let start = (n - (vh + pos) / ch - 1).max(0);
    let end = (n - pos / ch).clamp(0, n);
    (start as usize, end.max(start) as usize)
}

/// The top of row `k` of `n` in a view at (`vy`, `vh`) scrolled `pos` up.
pub fn row_top(n: usize, k: usize, pos: i32, (vy, vh): (i32, i32), ch: i32) -> i32 {
    vy + vh - (n as i32 - k as i32) * ch + pos
}

/// The row under pixel `y` (`clamp`: the nearest one, for a point outside).
pub fn row_at(n: usize, pos: i32, view: Rect, ch: i32, y: f64, clamp: bool) -> Option<usize> {
    if n == 0 || (!clamp && !(y >= view.1 as f64 && y < (view.1 + view.3) as f64)) {
        return None;
    }
    let below = ((view.1 + view.3 + pos) as f64 - y) / ch.max(1) as f64;
    let k = n as isize - below.ceil() as isize;
    if clamp { Some(k.clamp(0, n as isize - 1) as usize) } else { usize::try_from(k).ok().filter(|k| *k < n) }
}

/// The entry of the list under pixel `y`, the list scrolled `pos` pixels.
pub fn list_entry_at(list: Rect, entry_h: i32, pos: i32, y: f64) -> usize {
    (((y - list.1 as f64) + pos as f64) / entry_h.max(1) as f64).max(0.0) as usize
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

/// Where an audio row's controls are, in pixels from its left edge: the
/// button's diameter, the waveform's start and its width.
fn audio_geometry(span: usize, (cw, ch): (i32, i32)) -> (i32, i32, i32) {
    let d = ch - 2;
    let wave_x = d + 8;
    (d, wave_x, (span as i32 * cw - wave_x - 6 * cw - 4).max(8))
}

/// What a click on an audio row reaches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AudioHit {
    /// The play/pause button.
    Button,
    /// The waveform, this far along (0–1).
    Seek(f64),
}

/// The part of an audio row at `rel` pixels from its left edge.
pub fn audio_hit(row: &Row, rel: i32, cell: (i32, i32)) -> Option<AudioHit> {
    let (_, wx, ww) = audio_geometry(row.span?, cell);
    if rel < wx - 2 {
        Some(AudioHit::Button)
    } else if rel < wx + ww {
        Some(AudioHit::Seek((rel - wx) as f64 / ww as f64))
    } else {
        None
    }
}

/// A number with a space between its thousands: "12 345".
fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(d);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// The Stars page: the balance and the latest entries of their history.
fn draw_stars(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, (x, y, w, h): Rect, now: i64) {
    let (cw, ch) = g.cell;
    c.fill(x, y, w, h, theme::BG);
    g.draw_text(c, (x + 2 * PAD, y + PAD), "Stelle di Telegram", usize::MAX, theme::FG, true);
    let Some((balance, history)) = &chats.stars else {
        g.draw_text(c, (x + 2 * PAD, y + 3 * PAD + ch), "caricamento…", usize::MAX, theme::DIM, false);
        return;
    };
    glyph(c, g, STAR, (x + 2 * PAD, y + 2 * PAD + ch, 2 * ch), ch * 3 / 2, theme::PEOPLE[1]);
    g.draw_text(c, (x + 2 * PAD + 2 * ch + 8, y + 2 * PAD + ch + ch / 2), &thousands(*balance), usize::MAX, theme::FG, true);
    let top = y + 4 * PAD + 3 * ch;
    c.fill(x + PAD, top - 6, w - 2 * PAD, 1, theme::LINE);
    if history.is_empty() {
        g.draw_text(c, (x + 2 * PAD, top + 4), "nessun movimento", usize::MAX, theme::DIM, false);
    }
    let room = ((w - 4 * PAD) / cw).max(1) as usize;
    for (k, t) in history.iter().enumerate() {
        let row = top + k as i32 * (ch + 8);
        if row + ch > y + h {
            break;
        }
        let amount = format!("{}{}", if t.amount > 0 { "+" } else { "" }, thousands(t.amount));
        let aw = cells(&amount) + 2;
        g.draw_text(c, (x + 2 * PAD, row), &short_date(t.date, now), 8, theme::DIM, false);
        let what = if t.refund { format!("{} (rimborso)", t.what) } else if t.pending { format!("{} (in corso)", t.what) } else { t.what.clone() };
        g.draw_text(c, (x + 2 * PAD + 9 * cw, row), &clip(&what, room.saturating_sub(9 + aw)), usize::MAX, theme::FG, false);
        let color = if t.amount > 0 { theme::PEOPLE[3] } else { theme::PEOPLE[0] };
        g.draw_text(c, (x + w - 2 * PAD - cells(&amount) as i32 * cw, row), &amount, usize::MAX, color, true);
    }
}

/// "m:ss".
fn clock(secs: f64) -> String {
    let t = secs.max(0.0) as u32;
    format!("{}:{:02}", t / 60, t % 60)
}


/// An audio message's player: the button, the waveform with what was
/// played lit, the time.
fn draw_audio(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, m: &Msg, a: &Audio, (x, y, w): (i32, i32, i32)) {
    let (cw, ch) = g.cell;
    let (d, wx, ww) = audio_geometry((w / cw) as usize, g.cell);
    let live = chats.playback.as_ref().filter(|p| p.chat == m.chat && p.id == m.id);
    let (button, ink) = if m.out { (theme::FG, theme::BUBBLE_OUT) } else { (theme::ACCENT, theme::BG) };
    c.disc(x, y + 1, d, None, button);
    let icon = match live.map(|p| p.state) {
        Some(PlayState::Playing) => PAUSE,
        Some(PlayState::Loading) => SPINNER,
        _ => PLAY,
    };
    glyph(c, g, icon, (x + if icon == PLAY { 1 } else { 0 }, y + 1, d), d / 2, ink);
    let frac = live.filter(|p| p.total > 0.0).map_or(0.0, |p| (p.pos / p.total).clamp(0.0, 1.0));
    let (lit, unlit) = if m.out { (theme::FG, theme::DIM_OUT) } else { (theme::ACCENT, theme::DIM) };
    let bars = (ww / 4).max(1);
    for i in 0..bars {
        // A voice message has its waveform; music a plain strip.
        let hh = match a.waveform.len() {
            0 => 5,
            n => 3 + a.waveform[(i as usize * n / bars as usize).min(n - 1)] as i32 * (ch - 8) / 31,
        };
        let color = if (i as f64 + 0.5) / bars as f64 <= frac { lit } else { unlit };
        c.fill_round(x + wx + i * 4, y + (ch - hh) / 2, 3, hh, 1, corner::ALL, color);
    }
    let t = clock(live.map_or(a.seconds as f64, |p| p.pos));
    g.draw_text(c, (x + w - cells(&t) as i32 * cw, y), &t, usize::MAX, if m.out { theme::DIM_OUT } else { theme::DIM }, false);
}

/// The composer while recording: the time, how loud it is, how to end it.
fn draw_recording(c: &mut Canvas, g: &mut Glyphs, rec: &Recording, (x, y, w, h): Rect, cancel: Option<Rect>) {
    let (cw, ch) = g.cell;
    c.fill_round(x, y, w, h, 10, corner::ALL, theme::FIELD);
    if let Some(r) = cancel {
        c.disc(r.0, r.1, r.2, None, theme::LINE);
        glyph(c, g, CLOSE, (r.0, r.1, r.2), r.2 / 2, theme::FG);
    }
    let cy = y + h / 2;
    let dot_x = x + 56;
    c.disc(dot_x, cy - 6, 12, None, theme::ERROR);
    let t = clock(rec.secs);
    g.draw_text(c, (dot_x + 22, cy - ch / 2), &t, usize::MAX, theme::FG, true);
    let hint = "Invio invia · Esc annulla";
    let hint_w = cells(hint) as i32 * cw;
    let right = if w > 560 { x + w - hint_w - 16 } else { x + w - 8 };
    if w > 560 {
        g.draw_text(c, (right, cy - ch / 2), hint, usize::MAX, theme::DIM, false);
    }
    let left = dot_x + 22 + (cells(&t) as i32 + 2) * cw;
    let n = ((right - 12 - left) / 4).max(0) as usize;
    for k in 0..n {
        // The newest at the right, older ones before it.
        let level = rec.levels.len().checked_sub(n - k).map_or(0.0, |i| rec.levels[i]);
        let hh = 3 + (level * (h - 24) as f32) as i32;
        c.fill_round(left + k as i32 * 4, cy - hh / 2, 3, hh, 1, corner::ALL, theme::ACCENT);
    }
}

/// The round button: a plane to send, a microphone to record.
fn draw_action(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, (x, y, d, _): Rect) {
    let send = chats.recording.is_some() || !chats.composer.text().trim().is_empty();
    c.disc(x, y, d, None, theme::ACCENT);
    glyph(c, g, if send { SEND } else { MIC }, (x, y, d), d / 2, theme::BG);
}

/// The emoji panel's box: its tabs above its grid, over the composer's right corner.
/// Returns the box and the side of one cell.
pub fn emoji_rect(p: &EmojiPanel, composer: Rect) -> (Rect, i32) {
    let side = 36;
    let n = emojis::items(p.tab).len();
    let rows = n.div_ceil(EMOJI_COLS) as i32;
    let (w, h) = (EMOJI_COLS as i32 * side + 2 * PAD, (rows + 1) * side + 2 * PAD);
    ((composer.0 + composer.2 - w, composer.1 - h - 6, w, h), side)
}

/// What a point of the emoji panel is: a category tab or an emoji.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EmojiHit {
    Tab(usize),
    Item(char, usize),
}

pub fn emoji_hit(p: &EmojiPanel, composer: Rect, px: f64, py: f64) -> Option<EmojiHit> {
    let ((x, y, w, h), side) = emoji_rect(p, composer);
    if !contains((x, y, w, h), px, py) {
        return None;
    }
    let (cx, cy) = (px as i32 - x - PAD, py as i32 - y - PAD);
    if cx < 0 || cy < 0 {
        return None;
    }
    if cy < side {
        return Some(cx / side).filter(|k| (*k as usize) < emojis::TAB_COUNT).map(|k| EmojiHit::Tab(k as usize));
    }
    let (col, row) = ((cx / side) as usize, ((cy - side) / side) as usize);
    let at = row * EMOJI_COLS + col;
    emojis::items(p.tab).get(at).filter(|_| col < EMOJI_COLS).map(|c| EmojiHit::Item(*c, at))
}

fn draw_emojis(c: &mut Canvas, g: &mut Glyphs, p: &EmojiPanel, composer: Rect) {
    let ((x, y, w, h), side) = emoji_rect(p, composer);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for tab in 0..emojis::TAB_COUNT {
        let tx = x + PAD + tab as i32 * side;
        if tab == p.tab {
            c.fill_round(tx, y + PAD, side, side, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        let first = emojis::icon(tab);
        match g.emoji_at(first, side - 12, side - 12) {
            Some(img) => c.image(tx + (side - img.width as i32) / 2, y + PAD + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (tx + 4, y + PAD + (side - g.cell.1) / 2), &first.to_string(), 2, theme::FG, false),
        }
    }
    c.fill(x + PAD, y + PAD + side, w - 2 * PAD, 1, theme::LINE);
    for (k, ch) in emojis::items(p.tab).into_iter().enumerate() {
        let (ix, iy) = (x + PAD + (k % EMOJI_COLS) as i32 * side, y + PAD + side + (k / EMOJI_COLS) as i32 * side);
        if k == p.hover {
            c.fill_round(ix, iy, side, side, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        if let Some(img) = g.emoji_at(ch, side - 8, side - 8) {
            c.image(ix + (side - img.width as i32) / 2, iy + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img);
        }
    }
}

/// A sticker's cell in the panel, and the width of the list of packs.
const STICKER_SIDE: i32 = 88;
pub const PACKS_W: i32 = 150;

/// The sticker panel's box over the composer's right corner, the row height
/// of its list of packs, and how many rows that shows.
pub fn sticker_rect(composer: Rect, ch: i32) -> (Rect, i32, usize) {
    let (w, h) = (PACKS_W + STICKER_COLS as i32 * STICKER_SIDE + 3 * PAD, STICKER_ROWS as i32 * STICKER_SIDE + 2 * PAD);
    let row = ch + 10;
    ((composer.0 + composer.2 - w, composer.1 - h - 6, w, h), row, ((h - 2 * PAD) / row) as usize)
}

/// What a point of the sticker panel is: a pack of the list or a sticker of the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StickerHit {
    Pack(usize),
    Item(usize),
}

pub fn sticker_hit(p: &StickerPanel, composer: Rect, ch: i32, px: f64, py: f64) -> Option<StickerHit> {
    let ((x, y, w, h), row, _) = sticker_rect(composer, ch);
    if !contains((x, y, w, h), px, py) {
        return None;
    }
    let (cx, cy) = (px as i32 - x - PAD, py as i32 - y - PAD);
    if cx < 0 || cy < 0 || cy >= h - 2 * PAD {
        return None;
    }
    if cx < PACKS_W {
        return Some(StickerHit::Pack(p.list_top + (cy / row) as usize));
    }
    let gx = cx - PACKS_W - PAD;
    if gx < 0 || gx >= STICKER_COLS as i32 * STICKER_SIDE {
        return None;
    }
    Some(StickerHit::Item((p.scroll + (cy / STICKER_SIDE) as usize) * STICKER_COLS + (gx / STICKER_SIDE) as usize))
}

fn draw_stickers(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, p: &StickerPanel, composer: Rect) {
    let (cw, ch) = g.cell;
    let ((x, y, w, h), row, shown) = sticker_rect(composer, ch);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    let packs = chats.packs();
    for (k, (_, title)) in packs.iter().enumerate().skip(p.list_top).take(shown) {
        let ry = y + PAD + (k - p.list_top) as i32 * row;
        if k == p.pack {
            c.fill_round(x + 4, ry, PACKS_W, row, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        g.draw_text(c, (x + PAD + 2, ry + (row - ch) / 2), title, ((PACKS_W - 8) / cw).max(1) as usize, if k == p.pack { theme::FG } else { theme::DIM }, k == p.pack);
    }
    let gx = x + PAD + PACKS_W + PAD;
    c.fill(gx - PAD / 2 - 1, y + PAD, 1, h - 2 * PAD, theme::LINE);
    let items = chats.sticker_view();
    if items.is_empty() {
        g.draw_text(c, (gx + 4, y + PAD + 4), "…", usize::MAX, theme::DIM, false);
    }
    for (k, s) in items.iter().enumerate().skip(p.scroll * STICKER_COLS).take(STICKER_COLS * STICKER_ROWS) {
        let at = k - p.scroll * STICKER_COLS;
        let (ix, iy) = (gx + (at % STICKER_COLS) as i32 * STICKER_SIDE, y + PAD + (at / STICKER_COLS) as i32 * STICKER_SIDE);
        if k == p.hover {
            c.fill_round(ix, iy, STICKER_SIDE, STICKER_SIDE, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        match chats.sticker_pics.get(&s.id) {
            Some(img) => {
                let scale = (STICKER_SIDE - 8) as f64 / img.width.max(img.height).max(1) as f64;
                let (iw, ih) = ((img.width as f64 * scale) as i32, (img.height as f64 * scale) as i32);
                c.image(ix + (STICKER_SIDE - iw) / 2, iy + (STICKER_SIDE - ih) / 2, iw, ih, img);
            }
            None => g.draw_text(c, (ix + (STICKER_SIDE - 2 * cw) / 2, iy + (STICKER_SIDE - ch) / 2), if s.emoji.is_empty() { "…" } else { &s.emoji }, 2, theme::DIM, false),
        }
    }
}

/// The reactions of a row, as rounded chips: the emoji, how many.
fn draw_chips(c: &mut Canvas, g: &mut Glyphs, chips: &[Chip], (x, y): (i32, i32), out: bool) {
    let (cw, ch) = g.cell;
    for chip in chips {
        let (cx, w) = (x + chip.left as i32 * cw, chip.width as i32 * cw);
        let fill = if chip.mine { theme::ACCENT } else if out { theme::CHIP_OUT } else { theme::CHIP_IN };
        c.fill_round(cx, y + 1, w, ch - 2, (ch - 2) / 2, corner::ALL, fill);
        let first = chip.emoji.chars().next().unwrap_or(' ');
        match g.emoji_image(first) {
            Some(img) => c.image(cx + cw / 2 + (2 * cw - img.width as i32) / 2, y + 1 + (ch - 2 - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (cx + cw, y), &chip.emoji, 2, theme::FG, false),
        }
        g.draw_text(c, (cx + 4 * cw, y), &chip.count.to_string(), usize::MAX, if chip.mine { theme::BG } else { theme::FG }, true);
    }
}

/// The reactions picker's box and the size of one cell.
fn picker_rect(p: &Picker, n: usize, (w, h): (i32, i32), (_, ch): (i32, i32)) -> (Rect, i32) {
    let cell = ch + 12;
    let (cols, rows) = (PICKER_COLS.min(n) as i32, n.div_ceil(PICKER_COLS) as i32);
    let (mw, mh) = (cols * cell + 2 * PAD, rows * cell + 2 * PAD);
    let x = p.at.0.min(w - mw).max(0);
    let y = if p.at.1 + mh > h { (p.at.1 - mh).max(0) } else { p.at.1 };
    ((x, y, mw, mh), cell)
}

/// The picker's item at (px, py).
pub fn picker_item(p: &Picker, n: usize, size: (i32, i32), cell: (i32, i32), px: f64, py: f64) -> Option<usize> {
    let ((x, y, w, h), side) = picker_rect(p, n, size, cell);
    if !contains((x + PAD, y + PAD, w - 2 * PAD, h - 2 * PAD), px, py) {
        return None;
    }
    let (col, row) = (((px as i32 - x - PAD) / side) as usize, ((py as i32 - y - PAD) / side) as usize);
    Some(row * PICKER_COLS + col).filter(|i| *i < n && col < PICKER_COLS)
}

fn draw_picker(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, p: &Picker, size: (i32, i32)) {
    let items = chats.picker_items();
    let ((x, y, w, h), side) = picker_rect(p, items.len(), size, g.cell);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for (k, emoji) in items.iter().enumerate() {
        let (ix, iy) = (x + PAD + (k % PICKER_COLS) as i32 * side, y + PAD + (k / PICKER_COLS) as i32 * side);
        if k == p.hover {
            c.fill_round(ix, iy, side, side, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        let first = emoji.chars().next().unwrap_or(' ');
        match g.emoji_at(first, side - 8, side - 8) {
            Some(img) => c.image(ix + (side - img.width as i32) / 2, iy + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (ix + 4, iy + (side - g.cell.1) / 2), emoji, 2, theme::FG, false),
        }
    }
}

/// What goes over a picture, after the rows are drawn.
enum Badge {
    /// A video's play button at (x, y).
    Play(i32, i32),
    /// A video's length, or "GIF", in a pill at (x, y).
    Label(i32, i32, String),
}

/// A chat's (or a sender's) picture in a circle at (x, y), else its
/// initial on a colour of its own.
fn avatar(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, id: ChatId, name: &str, (x, y, d): (i32, i32, i32)) {
    let img = chats.avatars.get(&id);
    c.disc(x, y, d, img, person(Some(id), name));
    if img.is_none() {
        let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('?', |ch| ch.to_uppercase().next().unwrap_or(ch));
        let size = d * 11 / 20;
        if let Some(m) = g.icon(initial, size) {
            c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
        }
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, chat: &Chat, (x, y, w, h): Rect, now: i64) {
    let (cw, ch) = g.cell;
    let av = h - 12;
    avatar(c, g, chats, chat.id, &chat.name, (x + PAD, y + 6, av));
    let tx = x + 2 * PAD + av;
    let cols = ((w - PAD - (tx - x)) / cw).max(1) as usize;
    let date = chat.last.as_ref().map_or_else(String::new, |m| short_date(m.date, now));
    let badge = if chat.unread > 0 { chat.unread.to_string() } else { String::new() };
    let right = cells(&date);
    // A secret chat's lock stands before its name.
    let lock = if chat.secret { ch * 3 / 4 + 4 } else { 0 };
    if chat.secret {
        glyph(c, g, LOCK, (tx, y + 8, ch), ch * 3 / 5, theme::PEOPLE[3]);
    }
    g.draw_text(c, (tx + lock, y + 8), &chat.name, cols.saturating_sub(right + 1 + (lock / cw) as usize), theme::FG, chat.unread > 0);
    g.draw_text(c, (x + w - PAD - right as i32 * cw, y + 8), &date, right, theme::DIM, false);
    let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw + 4 };
    // Without a badge, a pin and a muted bell mark the chat.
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
        c.fill_round(bx, y + ch + 8, bw, ch - 2, (ch - 2) / 2, corner::ALL, if chat.muted { theme::LINE } else { theme::ACCENT });
        g.draw_text(c, (bx + cw / 2 + 2, y + ch + 7), &badge, usize::MAX, if chat.muted { theme::FG } else { theme::BG }, true);
    }
    let typing = chats.typing_line(chat.id);
    let preview = chat.last.as_ref().map_or_else(String::new, |m| {
        let who = if m.out { "Tu: ".to_string() } else if chat.kind == Kind::Group && !m.sender.is_empty() && !m.service { format!("{}: ", m.sender.split(' ').next().unwrap_or("")) } else { String::new() };
        format!("{who}{}", m.preview())
    });
    let room = cols.saturating_sub(if bw > 0 { (bw / cw) as usize + 2 } else { 0 });
    match &typing {
        Some(t) => g.draw_text(c, (tx, y + ch + 7), t, room, theme::ACCENT, false),
        None => g.draw_text(c, (tx, y + ch + 7), &preview, room, theme::DIM, false),
    }
}

/// Draws the logged-in view.
#[allow(clippy::too_many_arguments)]
pub fn draw(c: &mut Canvas, g: &mut Glyphs, chats: &Chats, size: (i32, i32), error: Option<&str>, focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    let l = layout(chats, size, g.cell);
    c.fill(0, 0, w, h, theme::BG);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    let current = chats.folder.map_or(0, |f| f + 1);
    for (k, (t, r)) in chats.tabs().iter().zip(&l.rail_items).enumerate() {
        if k == current {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, theme::SELECTED);
        }
        let badge = if t.1 > 0 { t.1.to_string() } else { String::new() };
        let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw };
        let room = ((r.2 - bw) / cw - 1).max(1) as usize;
        let color = if k == current { theme::FG } else { theme::DIM };
        let ty = r.1 + (r.3 - ch) / 2;
        g.draw_text(c, (r.0 + cw / 2 + 2, ty), &t.0, room, color, k == current);
        if bw > 0 {
            let bx = r.0 + r.2 - bw - 4;
            c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, if k == current { theme::FG } else { theme::ACCENT });
            g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, theme::BG, true);
        }
    }
    // The Stars: the balance at the rail's foot, its page in place of the chat.
    {
        let r = l.stars;
        if chats.stars_open {
            c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, theme::SELECTED);
        }
        glyph(c, g, STAR, (r.0 + 6, r.1 + (r.3 - ch) / 2, ch), ch * 2 / 3, theme::PEOPLE[1]);
        let balance = chats.stars.as_ref().map_or_else(|| "Stelle".to_string(), |(b, _)| thousands(*b));
        g.draw_text(c, (r.0 + 6 + ch, r.1 + (r.3 - ch) / 2), &balance, ((r.2 - ch - 12) / cw).max(1) as usize, if chats.stars_open { theme::FG } else { theme::DIM }, chats.stars_open);
    }
    chats.filter.draw_round(c, g, l.filter, focused && chats.focus == Focus::Filter, if chats.forward.is_some() { "inoltra a…" } else { "cerca una chat…" });
    let shown = chats.visible();
    let list_pos = (chats.list_px().round() as i32).clamp(0, (shown.len() as i32 * l.entry_h - l.list.3).max(0));
    let first_entry = (list_pos / l.entry_h) as usize;
    let on_screen = (l.list.3 / l.entry_h + 2) as usize;
    c.with_clip(l.list, |c| {
        for (k, &i) in shown.iter().enumerate().skip(first_entry).take(on_screen) {
            let y = l.list.1 + k as i32 * l.entry_h - list_pos;
            let chat = &chats.list[i];
            let lit = match chats.open {
                Some(o) if chats.focus != Focus::Filter => o == chat.id,
                _ => k == chats.picked,
            };
            if lit {
                c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, theme::SELECTED);
            }
            entry(c, g, chats, chat, (l.list.0, y, l.list.2, l.entry_h), now);
        }
    });
    if chats.list.is_empty() {
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), "caricamento delle chat…", usize::MAX, theme::DIM, false);
    }

    if chats.stars_open {
        draw_stars(c, g, chats, (l.header.0, 0, l.header.2, h), now);
        return;
    }
    let (hx, _, hw, hh) = l.header;
    let open_chat = chats.open.and_then(|o| chats.chat(o));
    let mut tx = hx + PAD;
    if let Some(chat) = open_chat {
        let d = hh - 2 * PAD + 4;
        avatar(c, g, chats, chat.id, &chat.name, (tx, PAD - 2, d));
        tx += d + PAD;
    }
    let hroom = ((hx + hw - PAD - tx) / cw).max(1) as usize;
    let name = open_chat.map_or("", |c| c.name.as_str());
    g.draw_text(c, (tx, PAD), name, hroom, theme::FG, true);
    let hint = match chats.focus {
        Focus::Composer if chats.open.is_none() => "↑↓ scegli · Invio apri · Ctrl+K cerca · Ctrl+Tab cartella",
        Focus::Messages => "r rispondi · e modifica · f inoltra · c copia · o apri · s salva · Canc elimina",
        Focus::Filter => "↑↓ scegli · Invio apri · Esc svuota",
        Focus::Search => "Invio cerca · Esc",
        Focus::Composer => "",
    };
    let typing = chats.open.and_then(|o| chats.typing_line(o));
    let status = open_chat.map_or_else(String::new, |c| about(c, now));
    let (line, color) = match (error, &chats.note) {
        (Some(e), _) => (e.to_string(), theme::ERROR),
        (None, Some(n)) => (n.clone(), theme::FG),
        _ if !hint.is_empty() => (hint.to_string(), theme::DIM),
        _ => match typing {
            Some(t) => (t, theme::ACCENT),
            None => (status.clone(), if status == "online" { theme::ACCENT } else { theme::DIM }),
        },
    };
    g.draw_text(c, (tx, PAD + ch + 4), &line, hroom, color, false);
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    if let (Some(r), Some(pin)) = (l.pinned, chats.open.and_then(|o| chats.pinned.get(&o)?.as_ref())) {
        c.fill(r.0, r.1, r.2, r.3, theme::PANEL);
        c.fill(r.0, r.1 + r.3 - 1, r.2, 1, theme::LINE);
        c.fill(r.0 + PAD, r.1 + 5, 3, r.3 - 10, theme::ACCENT);
        glyph(c, g, PIN, (r.0 + PAD + 10, r.1 + 5, ch), ch * 2 / 3, theme::ACCENT);
        let room = ((r.2 - 2 * PAD - 30 - ch) / cw).max(1) as usize;
        g.draw_text(c, (r.0 + PAD + 14 + ch, r.1 + 5), &clip(&pin.preview(), room), usize::MAX, theme::FG, false);
    }
    if let Some(f) = l.search {
        chats.find.draw_round(c, g, f, focused, "cerca nella chat…");
    }

    let (vx, vy, vw, vh) = l.view;
    let cols = (vw / cw).max(1) as usize;
    let all = rows(chats, cols, g.cell);
    let marks = chats.sel_spans();
    let n = all.len();
    let pos = scroll_offset(chats, n, vh, ch);
    let (first, end) = visible_rows(n, pos, vh, ch);
    let loading = chats.open.and_then(|o| chats.history.get(&o)).is_some_and(|h| h.loading);
    let mut badges: Vec<Badge> = Vec::new();
    c.with_clip(l.view, |c| {
    for (k, row) in all.iter().enumerate().skip(first).take(end - first) {
        let y = row_top(n, k, pos, (vy, vh), ch);
        if let Some(b) = &row.bubble {
            let armed = row.msg.is_some() && row.msg == chats.confirm;
            let picked = row.msg.is_some() && row.msg == chats.selected;
            let color = match b.kind {
                _ if armed => theme::ERROR,
                BubbleKind::Pill => theme::PILL,
                _ if picked => theme::BUBBLE_SELECTED,
                BubbleKind::Out => theme::BUBBLE_OUT,
                BubbleKind::In => theme::BUBBLE_IN,
            };
            let corners = if b.top { corner::TOP } else { 0 } | if b.bottom { corner::BOTTOM } else { 0 };
            let (y0, y1) = (y + b.top as i32, y + ch - b.bottom as i32);
            c.fill_round(vx + b.left as i32 * cw, y0, b.width as i32 * cw, y1 - y0, RADIUS, corners, color);
        }
        let x = vx + row.indent as i32 * cw;
        if row.quote {
            c.fill(x - cw / 2 - 1, y + 2, 2, ch - 4, theme::ACCENT);
        }
        let bubble_right = row.bubble.map_or(cols, |b| b.left + b.width - 1);
        if let Some((a, b)) = row.msg.and_then(|id| marks.get(&id)).and_then(|(from, to)| row.cells_of(*from, *to)) {
            c.fill(x + a as i32 * cw, y + 1, (b - a) as i32 * cw, ch - 2, MARK);
        }
        draw_pieces(c, g, (x, y), &row.pieces, bubble_right.saturating_sub(row.indent));
        if let (Some(stamp), Some(b)) = (&row.stamp, &row.bubble) {
            let faint = if b.kind == BubbleKind::Out { theme::DIM_OUT } else { theme::DIM };
            g.draw_text(c, (vx + (b.left + b.width - 1 - cells(stamp)) as i32 * cw, y), stamp, usize::MAX, faint, false);
        }
        if let Some(id) = row.avatar {
            let name = chats.chat(id).map(|c| c.name.as_str()).or_else(|| chats.open.and_then(|o| chats.person(o, id))).unwrap_or_else(|| row.pieces.first().map_or("", |p| p.0.as_str()));
            avatar(c, g, chats, id, name, (vx, y + 2, AVATAR_MSG));
        }
        if !row.chips.is_empty() {
            draw_chips(c, g, &row.chips, (x, y), row.bubble.is_some_and(|b| b.kind == BubbleKind::Out));
        }
        if row.audio {
            if let Some((m, a)) = row.msg.and_then(|id| chats.message(id)).and_then(|m| Some((m, m.audio.as_ref()?))) {
                draw_audio(c, g, chats, m, a, (x, y, row.width(cw) as i32 * cw));
            }
        }
        if let (Some(b), Some(id)) = (row.picture, row.msg) {
            let top = y - b.band * ch + 2;
            let video = chats.message(id).and_then(|m| m.video);
            let band = (x, y.max(vy), b.size.0, (y + ch).min(vy + vh) - y.max(vy));
            match chats.open.and_then(|o| chats.pictures.get(&(o, id))) {
                Some(img) => c.image_in(x, top, b.size.0, b.size.1, img, band),
                None => {
                    let (bx, by, bw, bh) = band;
                    let (y0, y1) = (by.max(top), (by + bh).min(top + b.size.1));
                    c.fill(bx, y0, bw, y1 - y0, theme::PANEL);
                    if b.band == 0 {
                        g.draw_text(c, (x + PAD, y + 2), "…", usize::MAX, theme::DIM, false);
                    }
                }
            }
            if let Some((secs, gif)) = video {
                // Over the picture, once all its rows are drawn: a play button in
                // the middle (when the whole button is in view) and the length, or
                // "GIF", in the top corner.
                let mid = top + b.size.1 / 2;
                if mid >= y && mid < y + ch && mid - 24 >= vy && mid + 24 <= vy + vh {
                    badges.push(Badge::Play(x + b.size.0 / 2 - 24, mid - 24));
                }
                if b.band == 0 {
                    badges.push(Badge::Label(x + 6, y + 6, if gif { "GIF".to_string() } else { clock(secs as f64) }));
                }
            }
        }
    }
    if chats.open.is_some() && chats.found.is_none() && chats.away_from_bottom() {
        let (jx, jy, jd, _) = jump_rect(l.view);
        c.disc(jx - 1, jy - 1, jd + 2, None, theme::LINE);
        c.disc(jx, jy, jd, None, theme::PANEL);
        glyph(c, g, ARROW_DOWN, (jx, jy, jd), jd / 2, theme::FG);
        let unread = chats.open.and_then(|o| chats.chat(o)).map_or(0, |c| c.unread);
        if unread > 0 {
            let label = if unread > 99 { "99+".to_string() } else { unread.to_string() };
            let bw = (cells(&label) as i32 + 1) * cw;
            c.fill_round(jx + (jd - bw) / 2, jy - ch / 2, bw, ch - 2, (ch - 2) / 2, corner::ALL, theme::ACCENT);
            g.draw_text(c, (jx + (jd - bw) / 2 + cw / 2, jy - ch / 2 - 1), &label, usize::MAX, theme::BG, true);
        }
    }
    for badge in badges {
        match badge {
            Badge::Play(bx, by) => {
                c.disc(bx, by, 48, None, theme::BG);
                glyph(c, g, PLAY, (bx + 2, by, 48), 24, theme::FG);
            }
            Badge::Label(bx, by, label) => {
                let w = (cells(&label) as i32 + 1) * cw;
                c.fill_round(bx, by, w, ch - 4, (ch - 4) / 2, corner::ALL, theme::PILL);
                g.draw_text(c, (bx + cw / 2, by - 1), &label, usize::MAX, theme::FG, false);
            }
        }
    }
    });
    if all.is_empty() && chats.open.is_some() {
        let text = if loading { "caricamento…" } else { "nessun messaggio" };
        g.draw_text(c, (vx, vy + 4), text, cols, theme::DIM, false);
    } else if first == 0 && pos >= (n as i32 * ch - vh).max(0) && loading {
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
    match &chats.recording {
        Some(rec) => draw_recording(c, g, rec, l.composer, l.cancel),
        None => chats.composer.draw_round(c, g, l.composer, composer_focus, placeholder),
    }
    draw_action(c, g, chats, l.action);
    if chats.recording.is_none() {
        let s = l.smile;
        glyph(c, g, SMILE, (s.0, s.1, s.2), s.2 * 3 / 5, if chats.emojis.is_some() { theme::ACCENT } else { theme::DIM });
        let s = l.sticker;
        glyph(c, g, STICKER_ICON, (s.0, s.1, s.2), s.2 * 3 / 5, if chats.stickers.is_some() { theme::ACCENT } else { theme::DIM });
    }
    let (ax, ay, ad, _) = l.attach;
    c.disc(ax, ay, ad, None, theme::FIELD);
    glyph(c, g, CLIP, (ax, ay, ad), ad / 2, theme::DIM);
    if chats.dropping {
        let (px, py, pw, ph) = (l.header.0, l.header.3, l.header.2, h - l.header.3);
        for (x, y, w, h) in [(px + 4, py + 4, pw - 8, 3), (px + 4, py + ph - 7, pw - 8, 3), (px + 4, py + 4, 3, ph - 8), (px + pw - 7, py + 4, 3, ph - 8)] {
            c.fill(x, y, w, h, theme::ACCENT);
        }
        let text = "Rilascia i file per inviarli";
        let tw = cells(text) as i32 * cw;
        c.fill_round(px + (pw - tw) / 2 - 16, py + ph / 2 - ch, tw + 32, 2 * ch, RADIUS, corner::ALL, theme::PILL);
        g.draw_text(c, (px + (pw - tw) / 2, py + ph / 2 - ch / 2), text, usize::MAX, theme::ACCENT, true);
    }
    if let Some(m) = &chats.menu {
        draw_menu(c, g, chats, m, size);
    }
    if let Some(p) = &chats.picker {
        draw_picker(c, g, chats, p, size);
    }
    if let Some(p) = &chats.stickers {
        draw_stickers(c, g, chats, p, l.composer);
    }
    if let Some(p) = &chats.emojis {
        draw_emojis(c, g, p, l.composer);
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
        let rows = rows(&c, 24, (8, 16));
        let text: Vec<String> = rows.iter().map(|r| r.pieces.iter().map(|p| p.0.as_str()).collect()).collect();
        assert_eq!(rows[0].bubble.map(|b| b.kind), Some(BubbleKind::Pill));
        assert!(rows.iter().any(|r| r.quote && text[rows.iter().position(|x| std::ptr::eq(x, r)).unwrap()].starts_with("Anna: ciao")));
        // The outgoing message is right-aligned, its bubble ending at the edge.
        let out: Vec<&Row> = rows.iter().filter(|r| r.msg == Some(2)).collect();
        assert!(out.len() >= 4);
        let b = out[0].bubble.unwrap();
        assert_eq!((b.kind, b.left + b.width), (BubbleKind::Out, 24));
        assert!(out[0].bubble.unwrap().top && out.last().unwrap().bubble.unwrap().bottom);
        assert!(out.last().unwrap().stamp.is_some() || out.iter().any(|r| r.stamp.is_some()));
    }

    #[test]
    fn numbers_get_a_space_between_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1250), "1 250");
        assert_eq!(thousands(-1_234_567), "-1 234 567");
    }

    #[test]
    fn a_sticker_has_no_bubble_and_sits_on_its_side() {
        let mut c = Chats::new();
        c.apply(::tg::Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let (mut theirs, mut mine) = (msg(a, 1, false, ""), msg(a, 2, true, ""));
        for m in [&mut theirs, &mut mine] {
            (m.picture, m.sticker, m.media) = (Some((512, 512)), true, Some("sticker".into()));
        }
        c.apply(::tg::Event::History { chat: a, messages: vec![theirs, mine], older: false });
        let rows = rows(&c, 60, (8, 16));
        let of = |id: i32| -> Vec<&Row> { rows.iter().filter(|r| r.msg == Some(id) && r.picture.is_some()).collect() };
        assert!(of(1).iter().all(|r| r.bubble.is_none() && r.indent == 0));
        // 192 pixels across at 8 pixels a cell: 24 cells, ending at the right edge.
        assert!(of(2).iter().all(|r| r.bubble.is_none() && r.indent == 60 - 24));
        assert_eq!(of(2).len(), (192usize + 4).div_ceil(16));
        assert!(rows.iter().all(|r| r.stamp.is_none() || r.msg.is_none()));
    }

    #[test]
    fn reactions_are_chips_that_wrap_and_can_be_hit() {
        let mut c = Chats::new();
        c.apply(::tg::Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut m = msg(a, 1, false, "ciao");
        m.reactions = (0..6).map(|i| ::tg::Reaction { emoji: ["👍", "🔥", "😁"][i % 3].into(), count: 10 + i as i32, mine: i == 1 }).collect();
        c.apply(::tg::Event::History { chat: a, messages: vec![m], older: false });
        let rows = rows(&c, 24, (8, 16));
        let lines: Vec<&Row> = rows.iter().filter(|r| !r.chips.is_empty()).collect();
        // Seven cells a chip, one between: three do not fit 21 cells with their gaps, two do.
        assert!(lines.len() >= 2 && lines.iter().all(|r| r.chips.last().unwrap().left + r.chips.last().unwrap().width <= 21), "{}", lines.len());
        assert_eq!(lines.iter().map(|r| r.chips.len()).sum::<usize>(), 6);
        let first = lines[0];
        assert_eq!(first.chip_at(0).map(|c| c.emoji.as_str()), Some("👍"));
        assert_eq!(first.chip_at(8).map(|c| (c.emoji.as_str(), c.mine)), Some(("🔥", true)));
        assert!(first.chip_at(first.chips[0].width).is_none());
    }

    #[test]
    fn our_messages_carry_one_check_or_two() {
        let mut c = Chats::new();
        c.apply(::tg::Event::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        c.apply(::tg::Event::History { chat: a, messages: vec![msg(a, 1, true, "letto"), msg(a, 2, true, "no"), msg(a, 3, false, "loro")], older: false });
        c.apply(::tg::Event::ReadOutbox { chat: a, max_id: 1 });
        let stamps: Vec<(i32, String)> = rows(&c, 40, (8, 16)).iter().filter_map(|r| Some((r.msg?, r.stamp.clone()?))).collect();
        assert!(stamps[0].1.ends_with("✓✓") && stamps[1].1.ends_with(" ✓") && !stamps[1].1.ends_with("✓✓"));
        assert!(!stamps[2].1.contains('✓'));
    }

    #[test]
    fn the_header_says_when_someone_was_on() {
        let now = 1_764_590_400;
        let mut anna = chat(1, "Anna", 0);
        anna.status = ::tg::Status::Online;
        assert_eq!(about(&anna, now), "online");
        anna.status = ::tg::Status::Seen(now - 60);
        assert!(about(&anna, now).starts_with("visto alle "));
        anna.status = ::tg::Status::Seen(now - 86_400);
        assert!(about(&anna, now).starts_with("visto ieri alle "));
        anna.status = ::tg::Status::Seen(now - 10 * 86_400);
        assert!(about(&anna, now).starts_with("visto il "));
        anna.status = ::tg::Status::Recently;
        assert_eq!(about(&anna, now), "visto di recente");
    }

    #[test]
    fn a_run_of_messages_shares_a_gap_and_a_name() {
        let mut c = Chats::new();
        let mut g = chat(1, "Famiglia", 0);
        g.kind = ::tg::Kind::Group;
        c.apply(::tg::Event::Chats(vec![g]));
        let id = c.list[0].id;
        c.open_chat(id);
        let (mut a, mut b) = (msg(id, 1, false, "uno"), msg(id, 2, false, "due"));
        (a.sender_id, b.sender_id) = (Some(id), Some(id));
        c.apply(::tg::Event::History { chat: id, messages: vec![a, b], older: false });
        let rows = rows(&c, 40, (8, 16));
        // One name, one picture; no blank row between the two bubbles.
        assert_eq!(rows.iter().filter(|r| r.avatar.is_some()).count(), 1);
        let first_of_two = rows.iter().position(|r| r.msg == Some(2)).unwrap();
        assert_eq!(rows[first_of_two - 1].msg, Some(1));
    }
}

//! The logged-in view: the folders' column, the chat list, and the open
//! chat's messages with the composer. `layout` places the boxes (drawing
//! and hit testing share it), `rows` lays the messages out in text rows
//! (a bubble spans several, a picture too) and `draw` paints them.

use super::draw::menu::{self, MenuItem};
use super::draw::panels::{self, StickerCell};
pub use super::draw::panels::{emoji_hit, picker_item, sticker_hit, sticker_rect, EmojiHit, StickerHit, PACKS_W};
use super::draw::parts::{self, audio_geometry, AudioView, EntryView};
pub use super::draw::parts::Chip;
use super::model::*;
use super::skin::ChatColours;
use super::store::{Act, Focus, Level, Menu, PlayState, Store};
use crate::canvas::{corner, Canvas, Color};
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub use crate::chatui::*;

/// Largest a picture is shown, in pixels.
const PICTURE_W: i32 = 400;
const PICTURE_H: i32 = 300;
/// Cells a file's card spans.
const CARD_COLS: usize = sc(30) as usize;
/// Cells an audio message's player spans.
const AUDIO_COLS: usize = sc(30) as usize;

// Font Awesome glyphs of the Nerd Font.
const ARROW_DOWN: char = '\u{f078}';
/// Font Awesome's warning triangle, by the search field when something is held
/// back or wrong.
const WARN: char = '\u{f071}';
/// A limit of ours, as opposed to `theme::ERROR`.
const LIMIT: Color = theme::rgb(0xf0a030);
const STICKER_ICON: char = '\u{f249}';
const STAR: char = '\u{f005}';

pub struct Layout {
    /// The folders' column.
    pub rail: Rect,
    /// An item for each of `Store::tabs`: all the chats, the folders, the archive.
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
fn rail_width(c: &Store, cw: i32) -> i32 {
    let longest = c.tabs().iter().map(|t| cells(&t.0) as i32).max().unwrap_or(5);
    (longest + 5).clamp(sc(RAIL_COLS), sc(20)) * cw
}

pub fn layout(c: &Store, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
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

/// What goes over a picture, after the rows are drawn.
enum Badge {
    /// A video's play button at (x, y).
    Play(i32, i32),
    /// A video's length, or "GIF", in a pill at (x, y).
    Label(i32, i32, String),
}

/// A chat's (or a sender's) picture in a circle at (x, y), else its
/// initial on a colour of its own.
fn avatar(c: &mut Canvas, g: &mut Glyphs, chats: &Store, id: PersonId, name: &str, at: (i32, i32, i32)) {
    parts::avatar(c, g, chats.avatars.get(&id).map(|p| &**p), name, person(Some(id), name), at);
}

fn entry(c: &mut Canvas, g: &mut Glyphs, chats: &Store, chat: &Chat, rect: Rect, now: i64) {
    let preview = chat.last.as_ref().map_or_else(String::new, |m| {
        let who = if m.mine { "Tu: ".to_string() } else if chat.kind == ChatKind::Group && !m.sender.is_empty() && !m.service { format!("{}: ", m.sender.split(' ').next().unwrap_or("")) } else { String::new() };
        format!("{who}{}", m.text)
    });
    let view = EntryView {
        title: &chat.title,
        secret: chat.secret,
        unread: chat.unread,
        pinned: chat.pinned,
        muted: chat.muted,
        date: chat.last.as_ref().map_or_else(String::new, |m| short_date(m.time, now)),
        preview,
        typing: chats.typing_line(chat.id),
        avatar: chats.avatars.get(&chat_person(chat.id)).map(|p| &**p),
        colour: person(Some(chat_person(chat.id)), &chat.title),
    };
    parts::entry(c, g, &chats.skin.colours, &view, rect);
}

fn draw_audio(c: &mut Canvas, g: &mut Glyphs, chats: &Store, m: &Message, a: &Attachment, at: (i32, i32, i32)) {
    let live = chats.playback.as_ref().filter(|p| p.chat == m.chat && p.id == m.id);
    let state = match live.map(|p| p.state) {
        Some(PlayState::Playing) => parts::PlayState::Playing,
        Some(PlayState::Loading) => parts::PlayState::Loading,
        Some(PlayState::Paused) => parts::PlayState::Paused,
        None => parts::PlayState::Idle,
    };
    let frac = live.filter(|p| p.total > 0.0).map_or(0.0, |p| (p.pos / p.total).clamp(0.0, 1.0));
    let view = AudioView { out: m.from.mine, state, frac, wave: &a.waveform, wave_max: 100, time: clock(live.map_or(a.seconds as f64, |p| p.pos)) };
    parts::audio(c, g, &chats.skin.colours, &view, at);
}


fn menu_items(chats: &Store, m: &Menu, armed: bool) -> Vec<MenuItem> {
    let armed = armed && chats.confirm == Some(m.msg);
    m.acts.iter().map(|a| MenuItem { label: a.label(armed).into(), measure: a.label(true).into(), key: a.key(), danger: *a == Act::Delete && armed }).collect()
}

/// The menu's item at (px, py).
pub fn menu_item(m: &Menu, size: (i32, i32), cell: (i32, i32), px: f64, py: f64) -> Option<usize> {
    let items: Vec<MenuItem> = m.acts.iter().map(|a| MenuItem { label: String::new(), measure: a.label(true).into(), key: a.key(), danger: false }).collect();
    menu::menu_item(m.at, &items, size, cell, px, py)
}

fn draw_menu(c: &mut Canvas, g: &mut Glyphs, chats: &Store, m: &Menu, size: (i32, i32)) {
    menu::draw_menu(c, g, &chats.skin.colours, m.at, &menu_items(chats, m, true), m.hover, size);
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

/// A row of the message view: the message it belongs to, its pieces.
pub struct Row {
    pub msg: Option<MsgId>,
    /// The line at the top of the chat that asks the engine for more.
    pub top: bool,
    /// The row of an attachment's label: a click opens the file.
    pub file: bool,
    /// One of the two rows of a file's card.
    pub card: Option<u8>,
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
    pub avatar: Option<PersonId>,
    /// The row is an audio message's player.
    pub audio: bool,
    /// The row holds reactions.
    pub chips: Vec<Chip>,
    /// Cells the content takes, when it is not its text's.
    pub span: Option<usize>,
    /// For a row of the message's text: the bytes of `Message::text` it shows.
    pub text: Option<(usize, usize)>,
}

impl Row {
    fn new(msg: Option<MsgId>, indent: usize, pieces: Vec<(String, Look)>) -> Row {
        Row { msg, top: false, file: false, card: None, indent, pieces, picture: None, bubble: None, stamp: None, quote: false, avatar: None, audio: false, chips: Vec::new(), span: None, text: None }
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
        ChatKind::Group if !chat.subtitle.is_empty() => chat.subtitle.clone(),
        ChatKind::Group => "gruppo".into(),
        ChatKind::Channel => "canale".into(),
        ChatKind::Bot => "bot".into(),
        ChatKind::Private | ChatKind::Saved => match chat.presence {
            Presence::Online => "online".into(),
            Presence::Seen(t) => {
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
            Presence::Recently => "visto di recente".into(),
            Presence::LastWeek => "visto questa settimana".into(),
            Presence::LastMonth => "visto questo mese".into(),
            Presence::Unknown => chat.subtitle.clone(),
        },
    }
}

fn look_at(k: &ChatColours, m: &Message, p: usize) -> Look {
    let link = if m.from.mine { k.link_out } else { k.accent };
    let mut l = Look::plain(theme::FG);
    for s in m.body.spans.iter().filter(|s| s.start <= p && p < s.end) {
        match s.style {
            Style::Bold => l.bold = true,
            Style::Code => l.color = theme::CODE,
            Style::Link => (l.color, l.under) = (link, true),
            Style::Underline => l.under = true,
            Style::Strike => l.strike = true,
            Style::Spoiler => l.hidden = true,
            Style::Quote => l.color = dim(k, m.from.mine),
            Style::Italic => {}
        }
    }
    if let Some(k) = m.body.links.iter().position(|a| a.start <= p && p < a.end) {
        (l.color, l.under, l.link) = (link, true, Some(k));
    }
    l
}

/// The faint colour on a bubble.
fn dim(k: &ChatColours, out: bool) -> Color {
    if out { k.dim_out } else { theme::DIM }
}

/// A wrapped line of a message's text, cut where its look changes.
fn styled(k: &ChatColours, m: &Message, start: usize, end: usize) -> Vec<(String, Look)> {
    let mut out: Vec<(String, Look)> = Vec::new();
    for (off, ch) in m.body.text[start..end].char_indices() {
        let look = look_at(k, m, start + off);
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
/// The person a chat's own picture is filed under.
pub fn chat_person(c: ChatId) -> PersonId {
    PersonId::new(c.as_str())
}

fn person(id: Option<PersonId>, name: &str) -> Color {
    let n = match id {
        Some(i) => {
            let s = i.as_str();
            s.parse::<i64>().map_or_else(|_| parts::name_hash(&s), i64::unsigned_abs)
        }
        None => parts::name_hash(name),
    };
    parts::person_colour(n)
}

fn level_colour(level: Level) -> Color {
    if level == Level::Limit { LIMIT } else { theme::ERROR }
}

/// A centred row on a pill: a day or a service message.
fn pill(cols: usize, id: Option<MsgId>, text: String) -> Row {
    let w = cells(&text).min(cols.saturating_sub(2));
    let left = cols.saturating_sub(w + 2) / 2;
    let mut r = Row::new(id, left + 1, vec![(clip(&text, w), Look::plain(theme::DIM))]);
    r.bubble = Some(Bubble { left, width: w + 2, kind: BubbleKind::Pill, top: true, bottom: true });
    r
}

/// Same sender, a few minutes apart: shown as one run, without a name or a gap.
fn continues(prev: &Message, m: &Message) -> bool {
    !prev.service && prev.from.mine == m.from.mine && prev.from.id == m.from.id && m.time - prev.time < 300 && local(prev.time).2 == local(m.time).2
}

/// The messages shown, as rows `cols` cells of `cell` pixels wide.
pub fn rows(c: &Store, cols: usize, (cw, ch): (i32, i32)) -> Vec<Row> {
    let k = &c.skin.colours;
    let mut rows: Vec<Row> = Vec::new();
    let group = c.open.and_then(|o| c.chat(o)).is_some_and(|x| x.kind == ChatKind::Group);
    let gutter = if group { ((AVATAR_MSG + 8 + cw - 1) / cw) as usize } else { 0 };
    let maxw = cols.saturating_sub(gutter + 3).clamp(8, sc(BUBBLE_COLS as i32) as usize);
    let mut day = None;
    let mut prev: Option<&Message> = None;
    if let Some((text, _)) = c.top_line() {
        let w = cells(&text).min(cols.saturating_sub(2));
        let left = cols.saturating_sub(w + 2) / 2;
        let mut r = Row::new(None, left + 1, vec![(clip(&text, w), Look::bold(k.accent))]);
        r.bubble = Some(Bubble { left, width: w + 2, kind: BubbleKind::Pill, top: true, bottom: true });
        r.top = true;
        rows.push(r);
    }
    for m in c.shown() {
        let (y, mo, d, _, _) = local(m.time);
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
            let who = if m.from.name.is_empty() { String::new() } else { format!("{} ", m.from.name) };
            rows.push(pill(cols, id, format!("{who}{} · {}", m.body.text, hm(m.time))));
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
        let faint = Look::plain(dim(k, m.from.mine));
        let mut body: Vec<Row> = Vec::new();
        if !m.from.mine && group && !run {
            let name = if m.from.name.is_empty() { "…" } else { m.from.name.as_str() };
            let mut r = Row::new(id, 0, vec![(clip(name, maxw), Look::bold(person(m.from.id, name)))]);
            r.avatar = m.from.id;
            body.push(r);
        }
        if let Some(f) = &m.forwarded {
            body.push(Row::new(id, 0, vec![(clip(&format!("↪ inoltrato da {f}"), maxw), faint)]));
        }
        if let Some(r) = &m.reply {
            let quoted = r.id.and_then(|i| c.message(i)).map(|q| format!("{}: {}", q.from.name, q.preview())).or_else(|| (!r.text.is_empty()).then(|| format!("{}: {}", r.who, r.text))).unwrap_or_else(|| "un messaggio".to_string());
            let mut row = Row::new(id, 1, vec![(clip(&quoted, maxw - 1), faint)]);
            row.quote = true;
            body.push(row);
        }
        let att = m.attach.as_ref();
        let picture = att.and_then(|a| a.dims).map(|(w, h)| (w as i32, h as i32));
        let is_audio = att.is_some_and(|a| matches!(a.kind, Kind::Voice | Kind::Audio));
        let is_video = att.is_some_and(|a| matches!(a.kind, Kind::Video | Kind::Gif));
        let is_sticker = att.is_some_and(|a| a.kind == Kind::Sticker);
        if let Some(a) = att.filter(|_| is_audio) {
            if a.kind == Kind::Audio && !a.title.is_empty() {
                body.push(Row::new(id, 0, vec![(clip(&format!("♪ {}", a.title), maxw), Look::plain(theme::FG))]));
            }
            let mut r = Row::new(id, 0, Vec::new());
            (r.audio, r.span) = (true, Some(maxw.min(AUDIO_COLS)));
            body.push(r);
        }
        if let (true, Some(a)) = (c.file_cards, att.filter(|a| a.is_file() && !is_audio && !is_video && picture.is_none())) {
            // A file is a card of two rows: its button, its name, what it is.
            let span = maxw.min(CARD_COLS);
            for k in 0..2u8 {
                let mut r = Row::new(id, 0, Vec::new());
                (r.file, r.card, r.span) = (true, Some(k), Some(span));
                body.push(r);
            }
            let _ = a;
        } else if let Some(media) = att.map(Attachment::label).filter(|x| !is_audio && !is_video && (picture.is_none() || x.as_str() != "foto")) {
            let mut r = Row::new(id, 0, vec![(clip(&format!("[{media}]"), maxw), Look::plain(theme::CODE))]);
            r.file = att.is_some_and(Attachment::is_file);
            body.push(r);
        }
        if let (Some(p), true) = (picture, is_sticker) {
            // A sticker stands on its own, with no bubble and no time.
            let size = shown_size(p, maxw as i32 * cw, (STICKER, STICKER));
            let across = (size.0 + cw - 1) as usize / cw.max(1) as usize;
            let left = if m.from.mine { cols.saturating_sub(across) } else { gutter };
            let bands = (size.1 + 4 + ch - 1) / ch.max(1);
            for band in 0..bands {
                let mut r = Row { picture: Some(Band { band, size }), ..Row::new(id, left, Vec::new()) };
                if band == 0 && !m.from.mine && group && !run {
                    r.avatar = m.from.id;
                }
                rows.push(r);
            }
            continue;
        }
        if let Some(p) = picture {
            let size = shown_size(p, maxw as i32 * cw, (PICTURE_W, PICTURE_H));
            for band in 0..(size.1 + 4 + ch - 1) / ch.max(1) {
                body.push(Row { picture: Some(Band { band, size }), ..Row::new(id, 0, Vec::new()) });
            }
        }
        if !m.body.text.is_empty() {
            for l in wrap(&m.body.text, maxw) {
                let mut r = Row::new(id, 0, styled(k, m, l.start, l.end));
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
            line.push(Chip { emoji: r.emoji.clone(), count: r.count as i32, mine: r.mine, left: end, width });
            end += width + 1;
        }
        flush(&mut line, &mut body, end.saturating_sub(1));
        // The time goes on the last row when there is room, else under it.
        // Our messages carry a check, two once the other side has read them.
        let checks = match m.delivery.filter(|_| m.from.mine) {
            Some(Delivery::Read) => " ✓✓",
            Some(_) => " ✓",
            None => "",
        };
        let stamp = format!("{}{}{checks}", if m.edited { "✎ " } else { "" }, hm(m.time));
        let sw = cells(&stamp);
        match body.last_mut() {
            Some(last) if last.picture.is_none() && !last.quote && !last.audio && last.card.is_none() && last.indent + last.width(cw) + 1 + sw <= maxw => last.stamp = Some(stamp),
            _ => {
                let mut r = Row::new(id, 0, Vec::new());
                r.stamp = Some(stamp);
                body.push(r);
            }
        }
        let inner = body.iter().map(|r| r.indent + r.width(cw) + if r.stamp.is_some() && !r.pieces.is_empty() { 1 + sw } else if r.stamp.is_some() { sw } else { 0 }).max().unwrap_or(sw).min(maxw);
        let (left, kind) = if m.from.mine { (cols.saturating_sub(inner + 2), BubbleKind::Out) } else { (gutter, BubbleKind::In) };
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
pub fn divider_row(rows: &[Row], id: MsgId) -> Option<usize> {
    rows.iter().position(|r| r.msg == Some(id)).map(|k| k.saturating_sub(2))
}

/// The round button that takes the view back to the bottom.
pub fn jump_rect(view: Rect) -> Rect {
    (view.0 + view.2 - 48, view.1 + view.3 - 48, 40, 40)
}

/// How far the messages are scrolled, in whole pixels, kept inside the
/// `n` rows of `ch` pixels in a view `vh` high.
pub fn scroll_offset(chats: &Store, n: usize, vh: i32, ch: i32) -> i32 {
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

/// A file's card, over its two rows (`y` is the first's top): a round button that says
/// where the file is (to fetch, on its way, here, failed), the name, what it is.
fn draw_card(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, out: bool, a: &Attachment, (x, y, w): (i32, i32, i32)) {
    let (cw, ch) = g.cell;
    let d = 2 * ch - 8;
    let (button, ink) = if out { (theme::FG, k.bubble_out) } else { (k.accent, theme::BG) };
    c.disc(x, y + 4, d, None, button);
    let icon = match &a.state {
        Transfer::NotLoaded => '\u{f019}',
        Transfer::Queued | Transfer::Downloading(_) => '\u{f110}',
        Transfer::Ready(_) => '\u{f15b}',
        Transfer::Failed(_) => WARN,
    };
    glyph(c, g, icon, (x, y + 4, d), d / 2, ink);
    let tx = x + d + 8;
    let room = ((w - d - 8) / cw).max(1) as usize;
    let name = if a.name.is_empty() { a.label() } else { a.name.clone() };
    g.draw_text(c, (tx, y + 2), &clip(&name, room), usize::MAX, theme::FG, true);
    let kind = a.mime.rsplit('/').next().filter(|t| !t.is_empty());
    let size = if a.size >= 10 << 20 { format!("{} MB", a.size >> 20) } else if a.size >= 1 << 20 { format!("{:.1} MB", a.size as f64 / (1 << 20) as f64) } else if a.size >= 1 << 10 { format!("{} kB", a.size >> 10) } else if a.size > 0 { format!("{} B", a.size) } else { String::new() };
    let line = match (size.is_empty(), kind) {
        (false, Some(t)) => format!("{size} · {t}"),
        (false, None) => size,
        (true, Some(t)) => t.to_string(),
        (true, None) => "file".to_string(),
    };
    g.draw_text(c, (tx, y + ch + 2), &clip(&line, room), usize::MAX, if out { k.dim_out } else { theme::DIM }, false);
}

/// A statement page (tg's Stars): the figure and the latest rows.
fn draw_page(c: &mut Canvas, g: &mut Glyphs, title: &str, icon: char, page: Option<&Page>, (x, y, w, h): Rect, now: i64) {
    let (cw, ch) = g.cell;
    c.fill(x, y, w, h, theme::BG);
    g.draw_text(c, (x + 2 * PAD, y + PAD), title, usize::MAX, theme::FG, true);
    let Some(page) = page else {
        g.draw_text(c, (x + 2 * PAD, y + 3 * PAD + ch), "caricamento…", usize::MAX, theme::DIM, false);
        return;
    };
    glyph(c, g, icon, (x + 2 * PAD, y + 2 * PAD + ch, 2 * ch), ch * 3 / 2, theme::PEOPLE[1]);
    g.draw_text(c, (x + 2 * PAD + 2 * ch + 8, y + 2 * PAD + ch + ch / 2), &page.figure, usize::MAX, theme::FG, true);
    let top = y + 4 * PAD + 3 * ch;
    c.fill(x + PAD, top - 6, w - 2 * PAD, 1, theme::LINE);
    if page.rows.is_empty() {
        g.draw_text(c, (x + 2 * PAD, top + 4), "nessun movimento", usize::MAX, theme::DIM, false);
    }
    let room = ((w - 4 * PAD) / cw).max(1) as usize;
    for (k, t) in page.rows.iter().enumerate() {
        let row = top + k as i32 * (ch + 8);
        if row + ch > y + h {
            break;
        }
        let aw = cells(&t.amount) + 2;
        g.draw_text(c, (x + 2 * PAD, row), &short_date(t.time, now), 8, theme::DIM, false);
        g.draw_text(c, (x + 2 * PAD + 9 * cw, row), &clip(&t.what, room.saturating_sub(9 + aw)), usize::MAX, theme::FG, false);
        let color = if t.positive { theme::PEOPLE[3] } else { theme::PEOPLE[0] };
        g.draw_text(c, (x + w - 2 * PAD - cells(&t.amount) as i32 * cw, row), &t.amount, usize::MAX, color, true);
    }
}

/// "m:ss".
fn clock(secs: f64) -> String {
    let t = secs.max(0.0) as u32;
    format!("{}:{:02}", t / 60, t % 60)
}


/// Draws the logged-in view.
#[allow(clippy::too_many_arguments)]
pub fn draw(c: &mut Canvas, g: &mut Glyphs, chats: &Store, size: (i32, i32), error: Option<&str>, focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    let l = layout(chats, size, g.cell);
    c.fill(0, 0, w, h, theme::BG);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    let current = chats.folder;
    for (k, (t, r)) in chats.tabs().iter().zip(&l.rail_items).enumerate() {
        parts::rail_tab(c, g, &chats.skin.colours, *r, &t.0, t.1, k == current);
    }
    if !chats.caps.pages.is_empty() {
        // The Stars: the balance at the rail's foot, its page in place of the chat.
        {
            let r = l.stars;
            if chats.stars_open {
                c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, chats.skin.colours.selected);
            }
            glyph(c, g, STAR, (r.0 + 6, r.1 + (r.3 - ch) / 2, ch), ch * 2 / 3, theme::PEOPLE[1]);
            let balance = chats.stars.as_ref().map_or_else(|| "Stelle".to_string(), |p| p.figure.clone());
            g.draw_text(c, (r.0 + 6 + ch, r.1 + (r.3 - ch) / 2), &balance, ((r.2 - ch - 12) / cw).max(1) as usize, if chats.stars_open { theme::FG } else { theme::DIM }, chats.stars_open);
        }
    }
    let alert = error.map(|e| (Level::Fault, e.to_string())).or_else(|| chats.indicator(std::time::Instant::now()));
    chats.filter.draw_round_in(c, g, l.filter, focused && chats.focus == Focus::Filter, if chats.forward.is_some() { "inoltra a…" } else { "cerca una chat…" }, chats.skin.colours.accent);
    if let Some((level, _)) = &alert {
        // The state of the connection, at the field's end; the header says it in words.
        let f = l.filter;
        let d = f.3 - 4;
        c.fill(f.0 + f.2 - d - 4, f.1 + 2, d + 2, d, theme::FIELD);
        glyph(c, g, WARN, (f.0 + f.2 - d - 3, f.1 + 2, d), d * 3 / 4, level_colour(*level));
    }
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
                c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, chats.skin.colours.selected);
            }
            entry(c, g, chats, chat, (l.list.0, y, l.list.2, l.entry_h), now);
        }
    });
    if chats.list.is_empty() {
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), "caricamento delle chat…", usize::MAX, theme::DIM, false);
    }

    if chats.stars_open {
        let def = chats.caps.pages.first();
        draw_page(c, g, def.map_or("", |d| d.title), def.map_or(' ', |d| d.icon), chats.stars.as_ref(), (l.header.0, 0, l.header.2, h), now);
        return;
    }
    let (hx, _, hw, hh) = l.header;
    let open_chat = chats.open.and_then(|o| chats.chat(o));
    let mut tx = hx + PAD;
    if let Some(chat) = open_chat {
        let d = hh - 2 * PAD + 4;
        avatar(c, g, chats, chat_person(chat.id), &chat.title, (tx, PAD - 2, d));
        tx += d + PAD;
    }
    let hroom = ((hx + hw - PAD - tx) / cw).max(1) as usize;
    let name = open_chat.map_or("", |c| c.title.as_str());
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
    let (line, color) = match (&alert, &chats.note) {
        (Some((level, text)), _) => (text.clone(), level_colour(*level)),
        (None, Some(n)) => (n.clone(), theme::FG),
        _ if chats.queue_line().is_some() => (chats.queue_line().unwrap_or_default(), theme::DIM),
        _ if !hint.is_empty() => (hint.to_string(), theme::DIM),
        _ => match typing {
            Some(t) => (t, chats.skin.colours.accent),
            None => (status.clone(), if status == "online" { chats.skin.colours.accent } else { theme::DIM }),
        },
    };
    g.draw_text(c, (tx, PAD + ch + 4), &line, hroom, color, false);
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    if let (Some(r), Some(pin)) = (l.pinned, chats.open.and_then(|o| chats.pinned.get(&o)?.as_ref())) {
        c.fill(r.0, r.1, r.2, r.3, theme::PANEL);
        c.fill(r.0, r.1 + r.3 - 1, r.2, 1, theme::LINE);
        c.fill(r.0 + PAD, r.1 + 5, 3, r.3 - 10, chats.skin.colours.accent);
        glyph(c, g, PIN, (r.0 + PAD + 10, r.1 + 5, ch), ch * 2 / 3, chats.skin.colours.accent);
        let room = ((r.2 - 2 * PAD - 30 - ch) / cw).max(1) as usize;
        g.draw_text(c, (r.0 + PAD + 14 + ch, r.1 + 5), &clip(&pin.preview(), room), usize::MAX, theme::FG, false);
    }
    if let Some(f) = l.search {
        chats.find.draw_round_in(c, g, f, focused, "cerca nella chat…", chats.skin.colours.accent);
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
                _ if picked => chats.skin.colours.bubble_selected,
                BubbleKind::Out => chats.skin.colours.bubble_out,
                BubbleKind::In => theme::BUBBLE_IN,
            };
            let corners = if b.top { corner::TOP } else { 0 } | if b.bottom { corner::BOTTOM } else { 0 };
            let (y0, y1) = (y + b.top as i32, y + ch - b.bottom as i32);
            c.fill_round(vx + b.left as i32 * cw, y0, b.width as i32 * cw, y1 - y0, RADIUS, corners, color);
        }
        let x = vx + row.indent as i32 * cw;
        if row.quote {
            c.fill(x - cw / 2 - 1, y + 2, 2, ch - 4, chats.skin.colours.accent);
        }
        let bubble_right = row.bubble.map_or(cols, |b| b.left + b.width - 1);
        if let Some((a, b)) = row.msg.and_then(|id| marks.get(&id)).and_then(|(from, to)| row.cells_of(*from, *to)) {
            c.fill(x + a as i32 * cw, y + 1, (b - a) as i32 * cw, ch - 2, chats.skin.colours.mark);
        }
        draw_pieces(c, g, (x, y), &row.pieces, bubble_right.saturating_sub(row.indent));
        if row.card == Some(1) {
            if let Some((m, a)) = row.msg.and_then(|id| chats.message(id)).and_then(|m| Some((m, m.attach.as_ref()?))) {
                draw_card(c, g, &chats.skin.colours, m.from.mine, a, (x, y - ch, row.width(cw) as i32 * cw));
            }
        }
        if let (Some(stamp), Some(b)) = (&row.stamp, &row.bubble) {
            let faint = if b.kind == BubbleKind::Out { chats.skin.colours.dim_out } else { theme::DIM };
            g.draw_text(c, (vx + (b.left + b.width - 1 - cells(stamp)) as i32 * cw, y), stamp, usize::MAX, faint, false);
            if let (true, Some(_)) = (b.kind == BubbleKind::Out, stamp.strip_suffix("✓✓")) {
                // The ticks of a message that was read are lit.
                let at = (b.left + b.width - 3) as i32;
                g.draw_text(c, (vx + at * cw, y), "✓✓", 2, chats.skin.colours.tick_read, false);
            }
        }
        if let Some(id) = row.avatar {
            let name = chats.chat(ChatId::new(id.as_str())).map(|c| c.title.as_str()).or_else(|| chats.open.and_then(|o| chats.person(o, id))).unwrap_or_else(|| row.pieces.first().map_or("", |p| p.0.as_str()));
            avatar(c, g, chats, id, name, (vx, y + 2, AVATAR_MSG));
        }
        if !row.chips.is_empty() {
            parts::chips(c, g, &chats.skin.colours, &row.chips, (x, y), row.bubble.is_some_and(|b| b.kind == BubbleKind::Out));
        }
        if row.audio {
            if let Some((m, a)) = row.msg.and_then(|id| chats.message(id)).and_then(|m| Some((m, m.attach.as_ref().filter(|a| matches!(a.kind, Kind::Voice | Kind::Audio))?))) {
                draw_audio(c, g, chats, m, a, (x, y, row.width(cw) as i32 * cw));
            }
        }
        if let (Some(b), Some(id)) = (row.picture, row.msg) {
            let top = y - b.band * ch + 2;
            let video = chats.message(id).and_then(|m| m.attach.as_ref()).filter(|a| matches!(a.kind, Kind::Video | Kind::Gif)).map(|a| (a.seconds, a.kind == Kind::Gif));
            let band = (x, y.max(vy), b.size.0, (y + ch).min(vy + vh) - y.max(vy));
            match chats.open.and_then(|o| chats.pictures.get(&(o, id))).or_else(|| chats.message(id).and_then(|m| m.attach.as_ref()?.preview.as_ref())) {
                Some(img) => c.image_in(x, top, b.size.0, b.size.1, &img.0, band),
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
            c.fill_round(jx + (jd - bw) / 2, jy - ch / 2, bw, ch - 2, (ch - 2) / 2, corner::ALL, chats.skin.colours.accent);
            g.draw_text(c, (jx + (jd - bw) / 2 + cw / 2, jy - ch / 2 - 1), &label, usize::MAX, theme::BG, true);
        }
    }
    for badge in badges {
        match badge {
            Badge::Play(bx, by) => parts::play_badge(c, g, bx, by),
            Badge::Label(bx, by, label) => parts::label_badge(c, g, bx, by, &label),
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
            (None, Some(r)) => chats.message(r).map_or_else(|| "↳ risposta · Esc annulla".into(), |m| format!("↳ risposta a {}: {}", m.from.name, m.preview())),
            _ => String::new(),
        };
        g.draw_text(c, (bx, by + 2), &text, ((bw) / cw).max(1) as usize, chats.skin.colours.accent, false);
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
        Some(rec) => parts::recording(c, g, &chats.skin.colours, &clock(rec.secs), &rec.levels, l.composer, l.cancel),
        None => chats.composer.draw_round_in(c, g, l.composer, composer_focus, placeholder, chats.skin.colours.accent),
    }
    parts::action(c, g, &chats.skin.colours, l.action, chats.recording.is_some() || !chats.composer.text().trim().is_empty());
    if chats.recording.is_none() {
        let s = l.smile;
        glyph(c, g, SMILE, (s.0, s.1, s.2), s.2 * 3 / 5, if chats.emojis.is_some() { chats.skin.colours.accent } else { theme::DIM });
        let s = l.sticker;
        glyph(c, g, STICKER_ICON, (s.0, s.1, s.2), s.2 * 3 / 5, if chats.stickers.is_some() { chats.skin.colours.accent } else { theme::DIM });
    }
    let (ax, ay, ad, _) = l.attach;
    c.disc(ax, ay, ad, None, theme::FIELD);
    glyph(c, g, CLIP, (ax, ay, ad), ad / 2, theme::DIM);
    if chats.dropping {
        let (px, py, pw, ph) = (l.header.0, l.header.3, l.header.2, h - l.header.3);
        for (x, y, w, h) in [(px + 4, py + 4, pw - 8, 3), (px + 4, py + ph - 7, pw - 8, 3), (px + 4, py + 4, 3, ph - 8), (px + pw - 7, py + 4, 3, ph - 8)] {
            c.fill(x, y, w, h, chats.skin.colours.accent);
        }
        let text = "Rilascia i file per inviarli";
        let tw = cells(text) as i32 * cw;
        c.fill_round(px + (pw - tw) / 2 - 16, py + ph / 2 - ch, tw + 32, 2 * ch, RADIUS, corner::ALL, theme::PILL);
        g.draw_text(c, (px + (pw - tw) / 2, py + ph / 2 - ch / 2), text, usize::MAX, chats.skin.colours.accent, true);
    }
    if let Some(m) = &chats.menu {
        draw_menu(c, g, chats, m, size);
    }
    if let Some(p) = &chats.picker {
        panels::draw_picker(c, g, &chats.skin.colours, p.at, p.hover, &chats.picker_items(), size);
    }
    if let Some(p) = &chats.stickers {
        let packs = chats.packs();
        let titles: Vec<&str> = packs.iter().map(|(_, t)| t.as_str()).collect();
        let cells: Vec<StickerCell> = chats.sticker_view().iter().map(|s| StickerCell { emoji: &s.emoji, pic: chats.sticker_pics.get(&s.id).map(|p| &**p) }).collect();
        panels::draw_stickers(c, g, &chats.skin.colours, p, &titles, &cells, l.composer);
    }
    if let Some(p) = &chats.emojis {
        panels::draw_emojis(c, g, &chats.skin.colours, p, l.composer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chatkit::store::tests::{chat, mid, msg, store};
    use crate::chatkit::engine::{PageHow, Paging, Update};

    #[test]
    fn rows_group_by_day_and_wrap() {
        let mut c = store();
        c.apply(Update::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut long = msg(a, 2, true, "una riga abbastanza lunga da andare a capo");
        long.reply = Some(Reply { id: Some(mid(1)), who: String::new(), text: String::new() });
        c.apply(Update::History { chat: a, msgs: vec![msg(a, 1, false, "ciao"), long], page: Paging { how: PageHow::Latest, at_end: true, at_start: true } });
        let rows = rows(&c, 24, (8, 16));
        let text: Vec<String> = rows.iter().map(|r| r.pieces.iter().map(|p| p.0.as_str()).collect()).collect();
        assert_eq!(rows[0].bubble.map(|b| b.kind), Some(BubbleKind::Pill));
        assert!(rows.iter().any(|r| r.quote && text[rows.iter().position(|x| std::ptr::eq(x, r)).unwrap()].starts_with("Anna: ciao")));
        // The outgoing message is right-aligned, its bubble ending at the edge.
        let out: Vec<&Row> = rows.iter().filter(|r| r.msg == Some(mid(2))).collect();
        assert!(out.len() >= 4);
        let b = out[0].bubble.unwrap();
        assert_eq!((b.kind, b.left + b.width), (BubbleKind::Out, 24));
        assert!(out[0].bubble.unwrap().top && out.last().unwrap().bubble.unwrap().bottom);
        assert!(out.last().unwrap().stamp.is_some() || out.iter().any(|r| r.stamp.is_some()));
    }

    #[test]
    fn a_sticker_has_no_bubble_and_sits_on_its_side() {
        let mut c = store();
        c.apply(Update::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let (mut theirs, mut mine) = (msg(a, 1, false, ""), msg(a, 2, true, ""));
        for m in [&mut theirs, &mut mine] {
            let mut a = Attachment::new(Kind::Sticker);
            (a.dims, a.label) = (Some((512, 512)), "sticker".into());
            m.attach = Some(a);
        }
        c.apply(Update::History { chat: a, msgs: vec![theirs, mine], page: Paging { how: PageHow::Latest, at_end: true, at_start: true } });
        let rows = rows(&c, 60, (8, 16));
        let of = |id: i32| -> Vec<&Row> { rows.iter().filter(|r| r.msg == Some(mid(id)) && r.picture.is_some()).collect() };
        assert!(of(1).iter().all(|r| r.bubble.is_none() && r.indent == 0));
        // 192 pixels across at 8 pixels a cell: 24 cells, ending at the right edge.
        assert!(of(2).iter().all(|r| r.bubble.is_none() && r.indent == 60 - 24));
        assert_eq!(of(2).len(), (192usize + 4).div_ceil(16));
        assert!(rows.iter().all(|r| r.stamp.is_none() || r.msg.is_none()));
    }

    #[test]
    fn reactions_are_chips_that_wrap_and_can_be_hit() {
        let mut c = store();
        c.apply(Update::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        let mut m = msg(a, 1, false, "ciao");
        m.reactions = (0..6).map(|i| Reaction { emoji: ["👍", "🔥", "😁"][i % 3].into(), count: 10 + i as u32, mine: i == 1 }).collect();
        c.apply(Update::History { chat: a, msgs: vec![m], page: Paging { how: PageHow::Latest, at_end: true, at_start: true } });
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
        let mut c = store();
        c.apply(Update::Chats(vec![chat(1, "Anna", 0)]));
        let a = c.list[0].id;
        c.open_chat(a);
        c.apply(Update::History { chat: a, msgs: vec![{ let mut x = msg(a, 1, true, "letto"); x.delivery = Some(Delivery::Sent); x }, { let mut x = msg(a, 2, true, "no"); x.delivery = Some(Delivery::Sent); x }, msg(a, 3, false, "loro")], page: Paging { how: PageHow::Latest, at_end: true, at_start: true } });
        c.apply(Update::OutboxRead { chat: a, upto: 1 });
        let stamps: Vec<(MsgId, String)> = rows(&c, 40, (8, 16)).iter().filter_map(|r| Some((r.msg?, r.stamp.clone()?))).collect();
        assert!(stamps[0].1.ends_with("✓✓") && stamps[1].1.ends_with(" ✓") && !stamps[1].1.ends_with("✓✓"));
        assert!(!stamps[2].1.contains('✓'));
    }

    #[test]
    fn the_header_says_when_someone_was_on() {
        let now = 1_764_590_400;
        let mut anna = chat(1, "Anna", 0);
        anna.presence = Presence::Online;
        assert_eq!(about(&anna, now), "online");
        anna.presence = Presence::Seen(now - 60);
        assert!(about(&anna, now).starts_with("visto alle "));
        anna.presence = Presence::Seen(now - 86_400);
        assert!(about(&anna, now).starts_with("visto ieri alle "));
        anna.presence = Presence::Seen(now - 10 * 86_400);
        assert!(about(&anna, now).starts_with("visto il "));
        anna.presence = Presence::Recently;
        assert_eq!(about(&anna, now), "visto di recente");
    }

    #[test]
    fn a_run_of_messages_shares_a_gap_and_a_name() {
        let mut c = store();
        let mut g = chat(1, "Famiglia", 0);
        g.kind = ChatKind::Group;
        c.apply(Update::Chats(vec![g]));
        let id = c.list[0].id;
        c.open_chat(id);
        let (mut a, mut b) = (msg(id, 1, false, "uno"), msg(id, 2, false, "due"));
        (a.from.id, b.from.id) = (Some(PersonId::new(id.as_str())), Some(PersonId::new(id.as_str())));
        c.apply(Update::History { chat: id, msgs: vec![a, b], page: Paging { how: PageHow::Latest, at_end: true, at_start: true } });
        let rows = rows(&c, 40, (8, 16));
        // One name, one picture; no blank row between the two bubbles.
        assert_eq!(rows.iter().filter(|r| r.avatar.is_some()).count(), 1);
        let first_of_two = rows.iter().position(|r| r.msg == Some(mid(2))).unwrap();
        assert_eq!(rows[first_of_two - 1].msg, Some(mid(1)));
    }
}


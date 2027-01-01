//! Small widgets: avatars, list entries, rail tabs, reaction chips, the audio
//! player, the recording strip, the round action button, the badges over a
//! video.

use files::png::Image;

use crate::canvas::{corner, Canvas, Color};
use crate::chatkit::skin::ChatColours;
use crate::chatui::{glyph, Rect, MUTED, PAD, PIN, RADIUS, SEND, MIC};
use crate::glyphs::Glyphs;
use crate::textedit::cells;
use crate::theme;

pub const PLAY: char = '\u{f04b}';
pub const PAUSE: char = '\u{f04c}';
pub const SPINNER: char = '\u{f110}';
pub const CLOSE: char = '\u{f00d}';
pub const LOCK: char = '\u{f023}';

/// The colour a person's name and picture-less avatar take, from a number
/// that is theirs (an id) or a hash of their name.
pub fn person_colour(n: u64) -> Color {
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

pub fn name_hash(name: &str) -> u64 {
    name.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64))
}

/// A picture in a circle at (x, y), else the name's initial on `colour`.
pub fn avatar(c: &mut Canvas, g: &mut Glyphs, img: Option<&Image>, name: &str, colour: Color, (x, y, d): (i32, i32, i32)) {
    c.disc(x, y, d, img, colour);
    if img.is_none() {
        let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('?', |ch| ch.to_uppercase().next().unwrap_or(ch));
        let size = d * 11 / 20;
        if let Some(m) = g.icon(initial, size) {
            c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
        }
    }
}

/// One folder of the rail: its name, and the number of chats with news.
pub fn rail_tab(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, r: Rect, title: &str, news: usize, current: bool) {
    let (cw, ch) = g.cell;
    if current {
        c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, k.selected);
    }
    let badge = if news > 0 { news.to_string() } else { String::new() };
    let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw };
    let room = ((r.2 - bw) / cw - 1).max(1) as usize;
    let color = if current { theme::FG } else { theme::DIM };
    let ty = r.1 + (r.3 - ch) / 2;
    g.draw_text(c, (r.0 + cw / 2 + 2, ty), title, room, color, current);
    if bw > 0 {
        let bx = r.0 + r.2 - bw - 4;
        c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, if current { theme::FG } else { k.accent });
        g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, theme::BG, true);
    }
}

/// What an entry of the chat list shows.
pub struct EntryView<'a> {
    pub title: &'a str,
    /// The lock before the name of a secret chat.
    pub secret: bool,
    pub unread: u32,
    pub pinned: bool,
    pub muted: bool,
    /// The time of the last message.
    pub date: String,
    /// The last message, as a line.
    pub preview: String,
    /// Someone typing, in place of the preview.
    pub typing: Option<String>,
    pub avatar: Option<&'a Image>,
    pub colour: Color,
}

pub fn entry(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, e: &EntryView, (x, y, w, h): Rect) {
    let (cw, ch) = g.cell;
    let av = h - 12;
    avatar(c, g, e.avatar, e.title, e.colour, (x + PAD, y + 6, av));
    let tx = x + 2 * PAD + av;
    let cols = ((w - PAD - (tx - x)) / cw).max(1) as usize;
    let badge = if e.unread > 0 { e.unread.to_string() } else { String::new() };
    let right = cells(&e.date);
    // A secret chat's lock stands before its name.
    let lock = if e.secret { ch * 3 / 4 + 4 } else { 0 };
    if e.secret {
        glyph(c, g, LOCK, (tx, y + 8, ch), ch * 3 / 5, theme::PEOPLE[3]);
    }
    g.draw_text(c, (tx + lock, y + 8), e.title, cols.saturating_sub(right + 1 + (lock / cw) as usize), theme::FG, e.unread > 0);
    g.draw_text(c, (x + w - PAD - right as i32 * cw, y + 8), &e.date, right, theme::DIM, false);
    let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw + 4 };
    // Without a badge, a pin and a muted bell mark the chat.
    if bw == 0 {
        let mut ix = x + w - PAD - ch;
        for (on, icon) in [(e.pinned, PIN), (e.muted, MUTED)] {
            if on {
                glyph(c, g, icon, (ix, y + ch + 6, ch), ch * 2 / 3, theme::DIM);
                ix -= ch;
            }
        }
    }
    if bw > 0 {
        let bx = x + w - PAD - bw;
        c.fill_round(bx, y + ch + 8, bw, ch - 2, (ch - 2) / 2, corner::ALL, if e.muted { theme::LINE } else { k.accent });
        g.draw_text(c, (bx + cw / 2 + 2, y + ch + 7), &badge, usize::MAX, if e.muted { theme::FG } else { theme::BG }, true);
    }
    let room = cols.saturating_sub(if bw > 0 { (bw / cw) as usize + 2 } else { 0 });
    match &e.typing {
        Some(t) => g.draw_text(c, (tx, y + ch + 7), t, room, k.accent, false),
        None => g.draw_text(c, (tx, y + ch + 7), &e.preview, room, theme::DIM, false),
    }
}

/// A reaction under a message, in cells from the bubble's text.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub emoji: String,
    pub count: i32,
    pub mine: bool,
    pub left: usize,
    pub width: usize,
}

/// The reactions of a row, as rounded chips: the emoji, how many.
pub fn chips(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, chips: &[Chip], (x, y): (i32, i32), out: bool) {
    let (cw, ch) = g.cell;
    for chip in chips {
        let (cx, w) = (x + chip.left as i32 * cw, chip.width as i32 * cw);
        let fill = if chip.mine { k.accent } else if out { k.chip_out } else { k.chip_in };
        c.fill_round(cx, y + 1, w, ch - 2, (ch - 2) / 2, corner::ALL, fill);
        let first = chip.emoji.chars().next().unwrap_or(' ');
        match g.emoji_image(first) {
            Some(img) => c.image(cx + cw / 2 + (2 * cw - img.width as i32) / 2, y + 1 + (ch - 2 - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (cx + cw, y), &chip.emoji, 2, theme::FG, false),
        }
        g.draw_text(c, (cx + 4 * cw, y), &chip.count.to_string(), usize::MAX, if chip.mine { theme::BG } else { theme::FG }, true);
    }
}

/// Where an audio row's controls are, in pixels from its left edge: the
/// button's diameter, the waveform's start and its width.
pub fn audio_geometry(span: usize, (cw, ch): (i32, i32)) -> (i32, i32, i32) {
    let d = ch - 2;
    let wave_x = d + 8;
    (d, wave_x, (span as i32 * cw - wave_x - 6 * cw - 4).max(8))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayState {
    Idle,
    /// The file is being fetched.
    Loading,
    Playing,
    Paused,
}

/// An audio message's player as drawn.
pub struct AudioView<'a> {
    pub out: bool,
    pub state: PlayState,
    /// How far it has played, 0 to 1.
    pub frac: f64,
    /// The waveform's samples, none for music; each up to `wave_max`.
    pub wave: &'a [u8],
    pub wave_max: i32,
    /// The time shown: the length, or the position while it plays.
    pub time: String,
}

/// The button, the waveform with what was played lit, the time; in `(x, y, w)`.
pub fn audio(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, a: &AudioView, (x, y, w): (i32, i32, i32)) {
    let (cw, ch) = g.cell;
    let (d, wx, ww) = audio_geometry((w / cw) as usize, g.cell);
    let (button, ink) = if a.out { (theme::FG, k.bubble_out) } else { (k.accent, theme::BG) };
    c.disc(x, y + 1, d, None, button);
    let icon = match a.state {
        PlayState::Playing => PAUSE,
        PlayState::Loading => SPINNER,
        _ => PLAY,
    };
    glyph(c, g, icon, (x + if icon == PLAY { 1 } else { 0 }, y + 1, d), d / 2, ink);
    let (lit, unlit) = if a.out { (theme::FG, k.dim_out) } else { (k.accent, theme::DIM) };
    let bars = (ww / 4).max(1);
    for i in 0..bars {
        // A voice message has its waveform; music a plain strip.
        let hh = match a.wave.len() {
            0 => 5,
            n => 3 + a.wave[(i as usize * n / bars as usize).min(n - 1)] as i32 * (ch - 8) / a.wave_max,
        };
        let color = if (i as f64 + 0.5) / bars as f64 <= a.frac { lit } else { unlit };
        c.fill_round(x + wx + i * 4, y + (ch - hh) / 2, 3, hh, 1, corner::ALL, color);
    }
    g.draw_text(c, (x + w - cells(&a.time) as i32 * cw, y), &a.time, usize::MAX, if a.out { k.dim_out } else { theme::DIM }, false);
}

/// The composer while recording: the time, how loud it is, how to end it.
pub fn recording(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, secs_text: &str, levels: &[f32], (x, y, w, h): Rect, cancel: Option<Rect>) {
    let (cw, ch) = g.cell;
    c.fill_round(x, y, w, h, 10, corner::ALL, theme::FIELD);
    if let Some(r) = cancel {
        c.disc(r.0, r.1, r.2, None, theme::LINE);
        glyph(c, g, CLOSE, (r.0, r.1, r.2), r.2 / 2, theme::FG);
    }
    let cy = y + h / 2;
    let dot_x = x + 56;
    c.disc(dot_x, cy - 6, 12, None, theme::ERROR);
    g.draw_text(c, (dot_x + 22, cy - ch / 2), secs_text, usize::MAX, theme::FG, true);
    let hint = "Invio invia · Esc annulla";
    let hint_w = cells(hint) as i32 * cw;
    let right = if w > 560 { x + w - hint_w - 16 } else { x + w - 8 };
    if w > 560 {
        g.draw_text(c, (right, cy - ch / 2), hint, usize::MAX, theme::DIM, false);
    }
    let left = dot_x + 22 + (cells(secs_text) as i32 + 2) * cw;
    let n = ((right - 12 - left) / 4).max(0) as usize;
    for i in 0..n {
        // The newest at the right, older ones before it.
        let level = levels.len().checked_sub(n - i).map_or(0.0, |j| levels[j]);
        let hh = 3 + (level * (h - 24) as f32) as i32;
        c.fill_round(left + i as i32 * 4, cy - hh / 2, 3, hh, 1, corner::ALL, k.accent);
    }
}

/// The round button: a plane to send, a microphone to record.
pub fn action(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, (x, y, d, _): Rect, send: bool) {
    c.disc(x, y, d, None, k.accent);
    glyph(c, g, if send { SEND } else { MIC }, (x, y, d), d / 2, theme::BG);
}

/// A play button over a video's picture, at (x, y).
pub fn play_badge(c: &mut Canvas, g: &mut Glyphs, bx: i32, by: i32) {
    c.disc(bx, by, 48, None, theme::BG);
    glyph(c, g, PLAY, (bx + 2, by, 48), 24, theme::FG);
}

/// A pill over a picture: a video's length, or "GIF".
pub fn label_badge(c: &mut Canvas, g: &mut Glyphs, bx: i32, by: i32, label: &str) {
    let (cw, ch) = g.cell;
    let w = (cells(label) as i32 + 1) * cw;
    c.fill_round(bx, by, w, ch - 4, (ch - 4) / 2, corner::ALL, theme::PILL);
    g.draw_text(c, (bx + cw / 2, by - 1), label, usize::MAX, theme::FG, false);
}

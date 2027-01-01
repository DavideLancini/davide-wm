//! The composer's panels and the reactions' picker: their boxes, hit tests and
//! drawing.

use files::png::Image;

use crate::canvas::{corner, Canvas};
use crate::chatkit::emojis;
use crate::chatkit::skin::ChatColours;
use crate::chatui::{contains, Rect, PAD, RADIUS};
use crate::glyphs::Glyphs;
use crate::theme;

/// Reactions in a row of the picker.
pub const PICKER_COLS: usize = 8;
/// Emoji in a row of the composer's panel.
pub const EMOJI_COLS: usize = 10;
/// Stickers in a row of the sticker panel, and rows on screen.
pub const STICKER_COLS: usize = 4;
pub const STICKER_ROWS: usize = 4;
/// A sticker's cell in the panel, and the width of the list of packs.
const STICKER_SIDE: i32 = 88;
pub const PACKS_W: i32 = 150;

/// The composer's emoji panel: a category and the emoji under the pointer.
pub struct EmojiPanel {
    pub tab: usize,
    pub hover: usize,
}

/// The composer's sticker panel: the pack shown (an index of the packs), the
/// sticker under the pointer, how far the grid and the list of packs are
/// scrolled.
pub struct StickerPanel {
    pub pack: usize,
    pub hover: usize,
    pub scroll: usize,
    pub list_top: usize,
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

pub fn draw_emojis(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, p: &EmojiPanel, composer: Rect) {
    let ((x, y, w, h), side) = emoji_rect(p, composer);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for tab in 0..emojis::TAB_COUNT {
        let tx = x + PAD + tab as i32 * side;
        if tab == p.tab {
            c.fill_round(tx, y + PAD, side, side, RADIUS - 2, corner::ALL, k.selected);
        }
        let first = emojis::icon(tab);
        match g.emoji_at(first, side - 12, side - 12) {
            Some(img) => c.image(tx + (side - img.width as i32) / 2, y + PAD + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (tx + 4, y + PAD + (side - g.cell.1) / 2), &first.to_string(), 2, theme::FG, false),
        }
    }
    c.fill(x + PAD, y + PAD + side, w - 2 * PAD, 1, theme::LINE);
    for (n, ch) in emojis::items(p.tab).into_iter().enumerate() {
        let (ix, iy) = (x + PAD + (n % EMOJI_COLS) as i32 * side, y + PAD + side + (n / EMOJI_COLS) as i32 * side);
        if n == p.hover {
            c.fill_round(ix, iy, side, side, RADIUS - 2, corner::ALL, k.selected);
        }
        if let Some(img) = g.emoji_at(ch, side - 8, side - 8) {
            c.image(ix + (side - img.width as i32) / 2, iy + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img);
        }
    }
}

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

/// A sticker of the grid: its emoji, and its picture once it is there.
pub struct StickerCell<'a> {
    pub emoji: &'a str,
    pub pic: Option<&'a Image>,
}

pub fn draw_stickers(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, p: &StickerPanel, packs: &[&str], items: &[StickerCell], composer: Rect) {
    let (cw, ch) = g.cell;
    let ((x, y, w, h), row, shown) = sticker_rect(composer, ch);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for (n, title) in packs.iter().enumerate().skip(p.list_top).take(shown) {
        let ry = y + PAD + (n - p.list_top) as i32 * row;
        if n == p.pack {
            c.fill_round(x + 4, ry, PACKS_W, row, RADIUS - 2, corner::ALL, k.selected);
        }
        g.draw_text(c, (x + PAD + 2, ry + (row - ch) / 2), title, ((PACKS_W - 8) / cw).max(1) as usize, if n == p.pack { theme::FG } else { theme::DIM }, n == p.pack);
    }
    let gx = x + PAD + PACKS_W + PAD;
    c.fill(gx - PAD / 2 - 1, y + PAD, 1, h - 2 * PAD, theme::LINE);
    if items.is_empty() {
        g.draw_text(c, (gx + 4, y + PAD + 4), "…", usize::MAX, theme::DIM, false);
    }
    for (n, s) in items.iter().enumerate().skip(p.scroll * STICKER_COLS).take(STICKER_COLS * STICKER_ROWS) {
        let at = n - p.scroll * STICKER_COLS;
        let (ix, iy) = (gx + (at % STICKER_COLS) as i32 * STICKER_SIDE, y + PAD + (at / STICKER_COLS) as i32 * STICKER_SIDE);
        if n == p.hover {
            c.fill_round(ix, iy, STICKER_SIDE, STICKER_SIDE, RADIUS - 2, corner::ALL, k.selected);
        }
        match s.pic {
            Some(img) => {
                let scale = (STICKER_SIDE - 8) as f64 / img.width.max(img.height).max(1) as f64;
                let (iw, ih) = ((img.width as f64 * scale) as i32, (img.height as f64 * scale) as i32);
                c.image(ix + (STICKER_SIDE - iw) / 2, iy + (STICKER_SIDE - ih) / 2, iw, ih, img);
            }
            None => g.draw_text(c, (ix + (STICKER_SIDE - 2 * cw) / 2, iy + (STICKER_SIDE - ch) / 2), if s.emoji.is_empty() { "…" } else { s.emoji }, 2, theme::DIM, false),
        }
    }
}

/// The reactions picker's box (at `at`, kept inside the window) and the size of one cell.
fn picker_rect(at: (i32, i32), n: usize, (w, h): (i32, i32), (_, ch): (i32, i32)) -> (Rect, i32) {
    let cell = ch + 12;
    let (cols, rows) = (PICKER_COLS.min(n) as i32, n.div_ceil(PICKER_COLS) as i32);
    let (mw, mh) = (cols * cell + 2 * PAD, rows * cell + 2 * PAD);
    let x = at.0.min(w - mw).max(0);
    let y = if at.1 + mh > h { (at.1 - mh).max(0) } else { at.1 };
    ((x, y, mw, mh), cell)
}

/// The picker's item at (px, py).
pub fn picker_item(at: (i32, i32), n: usize, size: (i32, i32), cell: (i32, i32), px: f64, py: f64) -> Option<usize> {
    let ((x, y, w, h), side) = picker_rect(at, n, size, cell);
    if !contains((x + PAD, y + PAD, w - 2 * PAD, h - 2 * PAD), px, py) {
        return None;
    }
    let (col, row) = (((px as i32 - x - PAD) / side) as usize, ((py as i32 - y - PAD) / side) as usize);
    Some(row * PICKER_COLS + col).filter(|i| *i < n && col < PICKER_COLS)
}

pub fn draw_picker(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, at: (i32, i32), hover: usize, items: &[String], size: (i32, i32)) {
    let ((x, y, w, h), side) = picker_rect(at, items.len(), size, g.cell);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for (n, emoji) in items.iter().enumerate() {
        let (ix, iy) = (x + PAD + (n % PICKER_COLS) as i32 * side, y + PAD + (n / PICKER_COLS) as i32 * side);
        if n == hover {
            c.fill_round(ix, iy, side, side, RADIUS - 2, corner::ALL, k.selected);
        }
        let first = emoji.chars().next().unwrap_or(' ');
        match g.emoji_at(first, side - 8, side - 8) {
            Some(img) => c.image(ix + (side - img.width as i32) / 2, iy + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (ix + 4, iy + (side - g.cell.1) / 2), emoji, 2, theme::FG, false),
        }
    }
}

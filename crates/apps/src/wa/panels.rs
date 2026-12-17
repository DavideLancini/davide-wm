//! The two panels over the composer's right corner: the emoji, in seven
//! categories (tg's list), and the stickers (the ones received so far and the
//! WebP files put in `stickers/`).

use std::path::PathBuf;

use crate::canvas::{corner, Canvas};
use crate::chatui::{contains, Rect, PAD, RADIUS};
use crate::glyphs::Glyphs;
use crate::theme;

pub const EMOJI_COLS: usize = 10;
pub const STICKER_COLS: usize = 4;
pub const STICKER_ROWS: usize = 3;
const SIDE: i32 = 36;
const STICKER_SIDE: i32 = 88;
/// How many stickers the panel lists at most.
pub const STICKERS_MAX: usize = 48;

pub struct EmojiPanel {
    pub tab: usize,
    pub hover: usize,
}

pub struct StickerPanel {
    pub hover: usize,
    pub scroll: usize,
    /// The files, newest first.
    pub files: Vec<PathBuf>,
}

pub fn emoji_rect(p: &EmojiPanel, composer: Rect) -> (Rect, i32) {
    let n = crate::tg::emojis::items(p.tab).len();
    let rows = n.div_ceil(EMOJI_COLS) as i32;
    let (w, h) = (EMOJI_COLS as i32 * SIDE + 2 * PAD, (rows + 1) * SIDE + 2 * PAD);
    ((composer.0 + composer.2 - w, composer.1 - h - 6, w, h), SIDE)
}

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
        return Some(cx / side).filter(|k| (*k as usize) < crate::tg::emojis::TAB_COUNT).map(|k| EmojiHit::Tab(k as usize));
    }
    let (col, row) = ((cx / side) as usize, ((cy - side) / side) as usize);
    let at = row * EMOJI_COLS + col;
    crate::tg::emojis::items(p.tab).get(at).filter(|_| col < EMOJI_COLS).map(|c| EmojiHit::Item(*c, at))
}

pub fn draw_emojis(c: &mut Canvas, g: &mut Glyphs, p: &EmojiPanel, composer: Rect) {
    let ((x, y, w, h), side) = emoji_rect(p, composer);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    for tab in 0..crate::tg::emojis::TAB_COUNT {
        let tx = x + PAD + tab as i32 * side;
        if tab == p.tab {
            c.fill_round(tx, y + PAD, side, side, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        let first = crate::tg::emojis::icon(tab);
        match g.emoji_at(first, side - 12, side - 12) {
            Some(img) => c.image(tx + (side - img.width as i32) / 2, y + PAD + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img),
            None => g.draw_text(c, (tx + 4, y + PAD + (side - g.cell.1) / 2), &first.to_string(), 2, theme::FG, false),
        }
    }
    c.fill(x + PAD, y + PAD + side, w - 2 * PAD, 1, theme::LINE);
    for (k, ch) in crate::tg::emojis::items(p.tab).into_iter().enumerate() {
        let (ix, iy) = (x + PAD + (k % EMOJI_COLS) as i32 * side, y + PAD + side + (k / EMOJI_COLS) as i32 * side);
        if k == p.hover {
            c.fill_round(ix, iy, side, side, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        if let Some(img) = g.emoji_at(ch, side - 8, side - 8) {
            c.image(ix + (side - img.width as i32) / 2, iy + (side - img.height as i32) / 2, img.width as i32, img.height as i32, &img);
        }
    }
}

pub fn sticker_rect(composer: Rect) -> Rect {
    let (w, h) = (STICKER_COLS as i32 * STICKER_SIDE + 2 * PAD, STICKER_ROWS as i32 * STICKER_SIDE + 2 * PAD);
    (composer.0 + composer.2 - w, composer.1 - h - 6, w, h)
}

/// The file of the grid's cell at (px, py), as an index of the panel's files.
pub fn sticker_hit(p: &StickerPanel, composer: Rect, px: f64, py: f64) -> Option<usize> {
    let (x, y, w, h) = sticker_rect(composer);
    if !contains((x, y, w, h), px, py) {
        return None;
    }
    let (cx, cy) = (px as i32 - x - PAD, py as i32 - y - PAD);
    if cx < 0 || cy < 0 || cx >= STICKER_COLS as i32 * STICKER_SIDE || cy >= STICKER_ROWS as i32 * STICKER_SIDE {
        return None;
    }
    Some((p.scroll + (cy / STICKER_SIDE) as usize) * STICKER_COLS + (cx / STICKER_SIDE) as usize).filter(|k| *k < p.files.len())
}

pub fn draw_stickers(c: &mut Canvas, g: &mut Glyphs, p: &StickerPanel, pics: &std::collections::HashMap<PathBuf, std::rc::Rc<files::png::Image>>, composer: Rect) {
    let (x, y, w, h) = sticker_rect(composer);
    c.fill_round(x - 1, y - 1, w + 2, h + 2, RADIUS, corner::ALL, theme::LINE);
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, theme::PANEL);
    if p.files.is_empty() {
        g.draw_text(c, (x + PAD + 4, y + PAD + 4), "nessuno sticker: ricevine, o metti file WebP in stickers/", usize::MAX, theme::DIM, false);
    }
    for (k, f) in p.files.iter().enumerate().skip(p.scroll * STICKER_COLS).take(STICKER_COLS * STICKER_ROWS) {
        let at = k - p.scroll * STICKER_COLS;
        let (ix, iy) = (x + PAD + (at % STICKER_COLS) as i32 * STICKER_SIDE, y + PAD + (at / STICKER_COLS) as i32 * STICKER_SIDE);
        if k == p.hover {
            c.fill_round(ix, iy, STICKER_SIDE, STICKER_SIDE, RADIUS - 2, corner::ALL, theme::SELECTED);
        }
        if let Some(img) = pics.get(f) {
            let scale = (STICKER_SIDE - 8) as f64 / img.width.max(img.height).max(1) as f64;
            let (iw, ih) = ((img.width as f64 * scale) as i32, (img.height as f64 * scale) as i32);
            c.image(ix + (STICKER_SIDE - iw) / 2, iy + (STICKER_SIDE - ih) / 2, iw, ih, img);
        }
    }
}

/// The sticker files there are: those of `stickers/` and the stickers fetched
/// from messages, newest first.
pub fn sticker_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut take = |d: &std::path::Path, own: bool| {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if p.extension().is_some_and(|x| x == "webp") && (own || name.starts_with("sticker-")) {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    all.push((t, p));
                }
            }
        }
    };
    take(&dir.join("stickers"), true);
    for e in std::fs::read_dir(dir.join("media")).into_iter().flatten().flatten() {
        take(&e.path(), false);
    }
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    all.into_iter().map(|(_, p)| p).take(STICKERS_MAX).collect()
}

/// The smile and the sticker buttons, in the composer's corner.
pub fn buttons(composer: Rect) -> (Rect, Rect) {
    let smile = (composer.0 + composer.2 - 34, composer.1 + composer.3 - 34, 30, 30);
    (smile, (smile.0 - 34, smile.1, 30, 30))
}

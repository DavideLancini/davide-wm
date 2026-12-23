//! Glyphs: fonts mapped from disk (shared with every other program using
//! them, nothing parsed up front), each glyph rasterised to an alpha mask on
//! first use and kept.

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::rc::Rc;

use ab_glyph::{Font, FontRef, GlyphId, OutlinedGlyph, PxScale, ScaleFont};

/// Fonts in fallback order (the first is the main one), and the bold face.
const FONTS: &[&str] = &[
    "/usr/share/fonts/noto/NotoSansMono-ExtraCondensed.ttf",
    "/usr/share/fonts/TTF/FiraCodeNerdFont-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/noto/NotoSansMath-Regular.ttf",
];
const BOLD: &str = "/usr/share/fonts/noto/NotoSansMono-ExtraCondensedBold.ttf";
pub const POINTS: f32 = 18.0;

/// A font file mapped read-only.
struct Face {
    font: FontRef<'static>,
    map: (*mut libc::c_void, usize),
}

impl Face {
    fn open(path: &str) -> Option<Face> {
        let file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len() as usize;
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        // The mapping outlives the font: both go in `Drop` below.
        let bytes: &'static [u8] = unsafe { std::slice::from_raw_parts(ptr.cast(), len) };
        match FontRef::try_from_slice(bytes) {
            Ok(font) => Some(Face { font, map: (ptr, len) }),
            Err(_) => {
                unsafe { libc::munmap(ptr, len) };
                None
            }
        }
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.map.0, self.map.1) };
    }
}

/// A glyph's coverage and where it goes relative to its cell's (or icon
/// box's) top-left corner.
pub struct Mask {
    /// Unique to this mask, for whoever caches what they draw.
    pub id: u64,
    pub w: i32,
    pub h: i32,
    pub dx: i32,
    pub dy: i32,
    pub alpha: Vec<u8>,
}

impl Mask {
    pub fn new(w: i32, h: i32, dx: i32, dy: i32, alpha: Vec<u8>) -> Mask {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Mask { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), w, h, dx, dy, alpha }
    }
}

pub struct Glyphs {
    faces: Vec<Face>,
    bold: Option<Face>,
    scale: PxScale,
    /// Cell width and height in pixels.
    pub cell: (i32, i32),
    baseline: f32,
    cache: HashMap<(char, bool, bool), Option<Rc<Mask>>>,
    /// Glyphs drawn as icons of a given size, centred in their box.
    icons: HashMap<(char, i32), Option<Rc<Mask>>>,
    /// Colour emoji, opened the first time one is drawn.
    emoji: Option<Option<crate::emoji::Emoji>>,
}

impl Glyphs {
    pub fn new() -> Option<Glyphs> {
        Glyphs::sized(POINTS)
    }

    /// The same fonts at `points` (the body text of tg, wa and the mail is `chatui::SMALL_POINTS`).
    pub fn sized(points: f32) -> Option<Glyphs> {
        let faces: Vec<Face> = FONTS.iter().filter_map(|p| Face::open(p)).collect();
        let main = faces.first()?;
        let scale = main.font.pt_to_px_scale(points)?;
        let scaled = main.font.as_scaled(scale);
        let advance = scaled.h_advance(main.font.glyph_id('M'));
        let height = scaled.ascent() - scaled.descent() + scaled.line_gap();
        Some(Glyphs {
            bold: Face::open(BOLD),
            scale,
            cell: (advance.round().max(1.0) as i32, height.ceil().max(1.0) as i32),
            baseline: (scaled.ascent() + scaled.line_gap() / 2.0).round(),
            faces,
            cache: HashMap::new(),
            icons: HashMap::new(),
            emoji: None,
        })
    }

    /// The glyph of `c`; `wide` glyphs get two cells.
    pub fn get(&mut self, c: char, bold: bool, wide: bool) -> Option<Rc<Mask>> {
        if let Some(m) = self.cache.get(&(c, bold, wide)) {
            return m.clone();
        }
        let m = self.rasterize(c, bold, wide).map(Rc::new);
        self.cache.insert((c, bold, wide), m.clone());
        m
    }

    /// A line of text from (x, y), one cell per column, at most `room`
    /// cells.
    pub fn draw_text(&mut self, c: &mut crate::canvas::Canvas, (x, y): (i32, i32), s: &str, room: usize, color: crate::canvas::Color, bold: bool) {
        let mut col = 0;
        for ch in s.chars() {
            let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if w == 0 {
                continue;
            }
            if col + w > room {
                break;
            }
            if w == 2 {
                if let Some(img) = self.emoji_image(ch) {
                    let (iw, ih) = (img.width as i32, img.height as i32);
                    c.image(x + col as i32 * self.cell.0 + (2 * self.cell.0 - iw) / 2, y + (self.cell.1 - ih) / 2, iw, ih, &img);
                    col += w;
                    continue;
                }
            }
            if ch != ' ' {
                if let Some(m) = self.get(ch, bold, w == 2) {
                    c.mask(x + col as i32 * self.cell.0, y, &m, color);
                }
            }
            col += w;
        }
    }

    /// The colour bitmap of an emoji, two cells wide.
    pub fn emoji_image(&mut self, c: char) -> Option<Rc<files::png::Image>> {
        let (cw, ch) = self.cell;
        self.emoji_at(c, 2 * cw, ch - 2)
    }

    /// The colour bitmap of an emoji fitting a `w`×`h` box.
    pub fn emoji_at(&mut self, c: char, w: i32, h: i32) -> Option<Rc<files::png::Image>> {
        self.emoji.get_or_insert_with(crate::emoji::Emoji::open).as_mut()?.get(c, w, h)
    }

    /// `c` scaled to fit a `size`×`size` box.
    pub fn icon(&mut self, c: char, size: i32) -> Option<Rc<Mask>> {
        if let Some(m) = self.icons.get(&(c, size)) {
            return m.clone();
        }
        let m = self.rasterize_icon(c, size).map(Rc::new);
        self.icons.insert((c, size), m.clone());
        m
    }

    fn face_for(&self, c: char, bold: bool) -> Option<(&Face, GlyphId)> {
        let bold = self.bold.as_ref().filter(|_| bold).map(|f| (f, f.font.glyph_id(c))).filter(|(_, g)| g.0 != 0);
        bold.or_else(|| self.faces.iter().map(|f| (f, f.font.glyph_id(c))).find(|(_, g)| g.0 != 0))
    }

    fn rasterize(&self, c: char, bold: bool, wide: bool) -> Option<Mask> {
        if c == ' ' {
            return None;
        }
        let (face, id) = self.face_for(c, bold)?;
        let room = self.cell.0 as f32 * if wide { 2.0 } else { 1.0 };
        // Glyphs wider than their cells (fallback fonts) are scaled down.
        let advance = face.font.as_scaled(self.scale).h_advance(id);
        let scale = if advance > room * 1.05 { PxScale { x: self.scale.x * room / advance, y: self.scale.y * room / advance } } else { self.scale };
        let outline = face.font.outline_glyph(id.with_scale_and_position(scale, ab_glyph::point(0.0, self.baseline)))?;
        let b = outline.px_bounds();
        let mut m = coverage(&outline)?;
        (m.dx, m.dy) = (b.min.x.round() as i32, b.min.y.round() as i32);
        Some(m)
    }

    fn rasterize_icon(&self, c: char, size: i32) -> Option<Mask> {
        let (face, id) = self.face_for(c, false)?;
        let probe = face.font.outline_glyph(id.with_scale(PxScale::from(size as f32)))?.px_bounds();
        let k = size as f32 / probe.width().max(probe.height()).max(1.0);
        let outline = face.font.outline_glyph(id.with_scale(PxScale::from(size as f32 * k)))?;
        let mut m = coverage(&outline)?;
        (m.dx, m.dy) = ((size - m.w) / 2, (size - m.h) / 2);
        Some(m)
    }
}

fn coverage(outline: &OutlinedGlyph) -> Option<Mask> {
    let b = outline.px_bounds();
    let (w, h) = (b.width().ceil() as i32, b.height().ceil() as i32);
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut alpha = vec![0u8; (w * h) as usize];
    outline.draw(|x, y, v| {
        if let Some(p) = alpha.get_mut((y as i32 * w + x as i32) as usize) {
            *p = (v.clamp(0.0, 1.0) * 255.0) as u8;
        }
    });
    Some(Mask::new(w, h, 0, 0, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    /// An emoji in a text is drawn as a colour bitmap two cells wide
    /// (skipped without the fonts).
    #[test]
    fn an_emoji_in_text_is_drawn_in_colour() {
        let Some(mut g) = Glyphs::new() else { return };
        if g.emoji_image('😀').is_none() {
            return;
        }
        let (cw, ch) = g.cell;
        let (w, h) = (6 * cw, ch);
        let mut px = vec![0u32; (w * h) as usize];
        g.draw_text(&mut Canvas::new(&mut px, w, h), (0, 0), "a😀b", usize::MAX, [1.0, 1.0, 1.0, 1.0], false);
        // The emoji's cells (the second and third) hold yellow-ish pixels: red and green high, blue low.
        let cols = |a: i32, b: i32| -> Vec<u32> { (a..b).flat_map(|c| (0..h).map(|y| px[(y * w + c) as usize]).collect::<Vec<_>>()).collect() };
        let yellow = cols(cw, 3 * cw).into_iter().filter(|p| (p >> 16 & 0xff) > 200 && (p >> 8 & 0xff) > 150 && (p & 0xff) < 100).count();
        assert!(yellow > 20, "{yellow}");
        // The letters either side are white text, not touched by the bitmap.
        assert!(cols(0, cw).iter().any(|p| p & 0xffffff == 0xffffff));
        assert!(cols(3 * cw, 4 * cw).iter().any(|p| p & 0xffffff == 0xffffff));
    }
}

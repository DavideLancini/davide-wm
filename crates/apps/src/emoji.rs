//! Colour emoji: the bitmaps of Noto Color Emoji (a CBDT font), read from
//! the file mapped into memory, the way `glyphs` maps the text fonts. A
//! bitmap is decoded and scaled the first time an emoji is drawn at a size.
//! Single code points only: sequences (flags, skin tones, joined people)
//! have no bitmap of their own here and fall back to the text fonts.

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::rc::Rc;

use files::png::Image;

const PATH: &str = "/usr/share/fonts/noto/NotoColorEmoji.ttf";

pub struct Emoji {
    map: *mut libc::c_void,
    len: usize,
    /// cmap groups: first and last code point, glyph of the first.
    groups: Vec<(u32, u32, u32)>,
    /// CBLC index sub-tables of the strike: first and last glyph, where its
    /// offsets are, where the images are (all in CBDT).
    tables: Vec<Table>,
    cbdt: usize,
    cache: HashMap<(char, i32, i32), Option<Rc<Image>>>,
}

struct Table {
    first: u16,
    last: u16,
    /// Offset of the offset array (format 1).
    offsets: usize,
    /// Where the images start in CBDT.
    images: usize,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl Emoji {
    pub fn open() -> Option<Emoji> {
        let file = std::fs::File::open(PATH).ok()?;
        let len = file.metadata().ok()?.len() as usize;
        let map = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return None;
        }
        let mut e = Emoji { map, len, groups: Vec::new(), tables: Vec::new(), cbdt: 0, cache: HashMap::new() };
        e.parse()?;
        Some(e)
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.map.cast(), self.len) }
    }

    /// The offset of table `tag` in the file.
    fn table(&self, tag: &[u8; 4]) -> Option<usize> {
        let b = self.bytes();
        (0..u16_at(b, 4)? as usize).find_map(|i| {
            let rec = 12 + 16 * i;
            (b.get(rec..rec + 4)? == tag).then(|| u32_at(b, rec + 8).map(|o| o as usize)).flatten()
        })
    }

    fn parse(&mut self) -> Option<()> {
        let (cmap, cblc, cbdt) = (self.table(b"cmap")?, self.table(b"CBLC")?, self.table(b"CBDT")?);
        let b = self.bytes();
        // The cmap's format 12 sub-table: Unicode full repertoire.
        let sub = (0..u16_at(b, cmap + 2)? as usize).find_map(|i| {
            let rec = cmap + 4 + 8 * i;
            let at = cmap + u32_at(b, rec + 4)? as usize;
            (u16_at(b, at)? == 12).then_some(at)
        })?;
        let n = u32_at(b, sub + 12)? as usize;
        let groups: Vec<(u32, u32, u32)> = (0..n).filter_map(|i| Some((u32_at(b, sub + 16 + 12 * i)?, u32_at(b, sub + 20 + 12 * i)?, u32_at(b, sub + 24 + 12 * i)?))).collect();
        // The first (and only) strike's sub-tables.
        let array = cblc + u32_at(b, cblc + 8)? as usize;
        let count = u32_at(b, cblc + 16)? as usize;
        let tables = (0..count)
            .filter_map(|i| {
                let rec = array + 8 * i;
                let at = array + u32_at(b, rec + 4)? as usize;
                // Format 1 holds 32-bit offsets, image format 17 a PNG with small metrics.
                (u16_at(b, at)? == 1 && u16_at(b, at + 2)? == 17).then_some(Table { first: u16_at(b, rec)?, last: u16_at(b, rec + 2)?, offsets: at + 8, images: cbdt + u32_at(b, at + 4)? as usize })
            })
            .collect();
        self.groups = groups;
        self.tables = tables;
        self.cbdt = cbdt;
        Some(())
    }

    fn glyph(&self, c: char) -> Option<u16> {
        let c = c as u32;
        let i = self.groups.partition_point(|g| g.1 < c);
        let g = self.groups.get(i).filter(|g| g.0 <= c)?;
        u16::try_from(g.2 + (c - g.0)).ok()
    }

    /// The PNG of a glyph.
    fn png(&self, glyph: u16) -> Option<&[u8]> {
        let b = self.bytes();
        let t = self.tables.iter().find(|t| (t.first..=t.last).contains(&glyph))?;
        let at = t.offsets + 4 * (glyph - t.first) as usize;
        let (from, to) = (u32_at(b, at)? as usize, u32_at(b, at + 4)? as usize);
        if to <= from + 9 {
            return None;
        }
        // 5 bytes of metrics and the length of the PNG, then the PNG.
        let start = t.images + from + 9;
        b.get(start..t.images + to)
    }

    /// `c` as a bitmap fitting a `w`×`h` box, if the font has one.
    pub fn get(&mut self, c: char, w: i32, h: i32) -> Option<Rc<Image>> {
        if let Some(i) = self.cache.get(&(c, w, h)) {
            return i.clone();
        }
        let img = self.glyph(c).and_then(|g| self.png(g)).and_then(|p| files::png::decode(p).ok()).map(|i| Rc::new(fit(&i, w, h)));
        self.cache.insert((c, w, h), img.clone());
        img
    }
}

impl Drop for Emoji {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.map, self.len) };
    }
}

/// `img` scaled down to fit `w`×`h`, averaging the pixels it covers
/// (weighted by their opacity, so edges do not darken).
fn fit(img: &Image, w: i32, h: i32) -> Image {
    let (iw, ih) = (img.width as f32, img.height as f32);
    let k = (w as f32 / iw).min(h as f32 / ih).min(1.0);
    let (ow, oh) = (((iw * k).round() as usize).max(1), ((ih * k).round() as usize).max(1));
    let mut rgba = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        let (y0, y1) = ((y * img.height as usize / oh), (((y + 1) * img.height as usize).div_ceil(oh)).min(img.height as usize));
        for x in 0..ow {
            let (x0, x1) = ((x * img.width as usize / ow), (((x + 1) * img.width as usize).div_ceil(ow)).min(img.width as usize));
            let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1.max(y0 + 1) {
                for sx in x0..x1.max(x0 + 1) {
                    let p = &img.rgba[(sy.min(img.height as usize - 1) * img.width as usize + sx.min(img.width as usize - 1)) * 4..][..4];
                    let al = p[3] as u32;
                    (r, g, b, a, n) = (r + p[0] as u32 * al, g + p[1] as u32 * al, b + p[2] as u32 * al, a + al, n + 1);
                }
            }
            let out = &mut rgba[(y * ow + x) * 4..][..4];
            if let (Some(r), Some(g), Some(b), Some(al)) = (r.checked_div(a), g.checked_div(a), b.checked_div(a), a.checked_div(n)) {
                out.copy_from_slice(&[r as u8, g as u8, b as u8, al as u8]);
            }
        }
    }
    Image { width: ow as u32, height: oh as u32, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The thumbs-up is in the font, its bitmap fits the box, and a letter is not an emoji
    /// (skipped when the font is not installed).
    #[test]
    fn finds_a_bitmap_and_scales_it() {
        let Some(mut e) = Emoji::open() else { return };
        let img = e.get('👍', 40, 24).expect("thumbs up");
        assert!(img.width <= 40 && img.height <= 24 && img.width.max(img.height) >= 20);
        assert!(img.rgba.chunks(4).any(|p| p[3] == 255), "opaque pixels");
        assert!(e.get('a', 40, 24).is_none());
        // The cache hands the same bitmap back.
        assert!(Rc::ptr_eq(&img, &e.get('👍', 40, 24).unwrap()));
    }
}

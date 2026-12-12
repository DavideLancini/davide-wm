//! Drawing into a window's shared-memory buffer (XRGB8888): rectangles,
//! glyph masks and scaled images, all on the CPU.

use crate::glyphs::Mask;

pub type Color = [f32; 4];

pub struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
}

fn pack(c: Color) -> u32 {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    0xff00_0000 | b(c[0]) << 16 | b(c[1]) << 8 | b(c[2])
}

/// `src` over `dst` with coverage `a` (0–255), per channel.
fn blend(dst: u32, src: u32, a: u32) -> u32 {
    let mix = |shift: u32| {
        let (d, s) = ((dst >> shift) & 0xff, (src >> shift) & 0xff);
        ((s * a + d * (255 - a) + 127) / 255) << shift
    };
    0xff00_0000 | mix(16) | mix(8) | mix(0)
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: i32, h: i32) -> Canvas<'a> {
        Canvas { px, w, h }
    }

    /// The part of a rectangle inside the canvas.
    fn clip(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32, i32, i32)> {
        let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + w).min(self.w), (y + h).min(self.h));
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        let Some((x0, y0, x1, y1)) = self.clip(x, y, w, h) else { return };
        let v = pack(c);
        for row in y0..y1 {
            let start = (row * self.w) as usize;
            self.px[start + x0 as usize..start + x1 as usize].fill(v);
        }
    }

    /// A glyph's coverage in `c`, its box's corner at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, m: &Mask, c: Color) {
        let (gx, gy) = (x + m.dx, y + m.dy);
        let Some((x0, y0, x1, y1)) = self.clip(gx, gy, m.w, m.h) else { return };
        let v = pack(c);
        for row in y0..y1 {
            let src = ((row - gy) * m.w) as usize;
            let dst = (row * self.w) as usize;
            for col in x0..x1 {
                let a = m.alpha[src + (col - gx) as usize] as u32;
                if a == 0 {
                    continue;
                }
                let p = &mut self.px[dst + col as usize];
                *p = if a == 255 { v } else { blend(*p, v, a) };
            }
        }
    }

    /// An RGBA image (straight alpha) scaled to `w`×`h` at (x, y).
    pub fn image(&mut self, x: i32, y: i32, w: i32, h: i32, img: &files::png::Image) {
        self.image_in(x, y, w, h, img, (x, y, w, h));
    }

    /// The part of `image` inside `clip`.
    pub fn image_in(&mut self, x: i32, y: i32, w: i32, h: i32, img: &files::png::Image, clip: (i32, i32, i32, i32)) {
        let (iw, ih) = (img.width as i32, img.height as i32);
        let Some((x0, y0, x1, y1)) = self.clip(x, y, w, h) else { return };
        let (x0, y0, x1, y1) = (x0.max(clip.0), y0.max(clip.1), x1.min(clip.0 + clip.2), y1.min(clip.1 + clip.3));
        if iw == 0 || ih == 0 {
            return;
        }
        for row in y0..y1 {
            let sy = (((row - y) as i64 * ih as i64) / h as i64).min(ih as i64 - 1) as usize;
            let dst = (row * self.w) as usize;
            for col in x0..x1 {
                let sx = (((col - x) as i64 * iw as i64) / w as i64).min(iw as i64 - 1) as usize;
                let s = &img.rgba[(sy * iw as usize + sx) * 4..][..4];
                let src = 0xff00_0000 | (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
                let p = &mut self.px[dst + col as usize];
                *p = match s[3] {
                    0 => *p,
                    255 => src,
                    a => blend(*p, src, a as u32),
                };
            }
        }
    }
}

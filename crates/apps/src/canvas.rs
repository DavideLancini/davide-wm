//! What apps draw with: rectangles, glyph masks, scaled images, rounded
//! rectangles and circles. Into a window's shared-memory buffer (XRGB8888) on
//! the CPU, or, inside the compositor, straight into its frame on the GPU.

use crate::glyphs::Mask;

pub type Color = [f32; 4];

/// The corners of a rounded rectangle, to round.
pub mod corner {
    pub const TOP_LEFT: u8 = 1;
    pub const TOP_RIGHT: u8 = 2;
    pub const BOTTOM_RIGHT: u8 = 4;
    pub const BOTTOM_LEFT: u8 = 8;
    pub const TOP: u8 = TOP_LEFT | TOP_RIGHT;
    pub const BOTTOM: u8 = BOTTOM_LEFT | BOTTOM_RIGHT;
    pub const ALL: u8 = TOP | BOTTOM;
}

enum Target<'a> {
    Pixels(&'a mut [u32]),
    Gpu(ui::Brush<'a>),
}

pub struct Canvas<'a> {
    target: Target<'a>,
    w: i32,
    h: i32,
    /// Drawing is limited to this box (x0, y0, x1, y1): the canvas, or what
    /// `with_clip` set.
    bounds: (i32, i32, i32, i32),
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
        Canvas { target: Target::Pixels(px), w, h, bounds: (0, 0, w, h) }
    }

    /// A canvas of `w`×`h` on the GPU: a brush of that size.
    pub fn gpu(brush: ui::Brush<'a>, w: i32, h: i32) -> Canvas<'a> {
        Canvas { target: Target::Gpu(brush), w, h, bounds: (0, 0, w, h) }
    }

    /// The part of a rectangle inside the canvas (and the clip in force).
    fn clip(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32, i32, i32)> {
        let b = self.bounds;
        let (x0, y0, x1, y1) = (x.max(b.0), y.max(b.1), (x + w).min(b.2), (y + h).min(b.3));
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    /// Runs `f` with drawing limited to `rect` (x, y, w, h), inside any clip
    /// already in force: what `f` draws across its edges is cut there, on
    /// the CPU and on the GPU alike (a row half out of a scrolled view).
    pub fn with_clip(&mut self, (x, y, w, h): (i32, i32, i32, i32), f: impl FnOnce(&mut Canvas)) {
        let old = self.bounds;
        self.bounds = (x.max(old.0), y.max(old.1), (x + w).min(old.2), (y + h).min(old.3));
        let b = self.bounds;
        if let Target::Gpu(g) = &mut self.target {
            g.clip(Some((b.0, b.1, (b.2 - b.0).max(0), (b.3 - b.1).max(0))));
        }
        f(self);
        self.bounds = old;
        if let Target::Gpu(g) = &mut self.target {
            g.clip(Some((old.0, old.1, old.2 - old.0, old.3 - old.1)));
        }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        let Some((x0, y0, x1, y1)) = self.clip(x, y, w, h) else { return };
        let (cw, v) = (self.w, pack(c));
        let px = match &mut self.target {
            Target::Pixels(px) => px,
            Target::Gpu(b) => return b.fill(x0, y0, x1 - x0, y1 - y0, c),
        };
        for row in y0..y1 {
            let start = (row * cw) as usize;
            px[start + x0 as usize..start + x1 as usize].fill(v);
        }
    }

    /// A glyph's coverage in `c`, its box's corner at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, m: &Mask, c: Color) {
        let (gx, gy) = (x + m.dx, y + m.dy);
        let Some((x0, y0, x1, y1)) = self.clip(gx, gy, m.w, m.h) else { return };
        let (cw, v) = (self.w, pack(c));
        let px = match &mut self.target {
            Target::Pixels(px) => px,
            Target::Gpu(b) => return b.mask(gx, gy, m.id, m.w, m.h, &m.alpha, c),
        };
        for row in y0..y1 {
            let src = ((row - gy) * m.w) as usize;
            let dst = (row * cw) as usize;
            for col in x0..x1 {
                let a = m.alpha[src + (col - gx) as usize] as u32;
                if a == 0 {
                    continue;
                }
                let p = &mut px[dst + col as usize];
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
        let cw = self.w;
        let px = match &mut self.target {
            Target::Pixels(px) => px,
            Target::Gpu(b) => return b.image(x, y, w, h, picture(img), clip),
        };
        for row in y0..y1 {
            let sy = (((row - y) as i64 * ih as i64) / h as i64).min(ih as i64 - 1) as usize;
            let dst = (row * cw) as usize;
            for col in x0..x1 {
                let sx = (((col - x) as i64 * iw as i64) / w as i64).min(iw as i64 - 1) as usize;
                let s = &img.rgba[(sy * iw as usize + sx) * 4..][..4];
                let src = 0xff00_0000 | (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
                let p = &mut px[dst + col as usize];
                *p = match s[3] {
                    0 => *p,
                    255 => src,
                    a => blend(*p, src, a as u32),
                };
            }
        }
    }

    /// A rectangle with the given `corners` rounded by `r` pixels, the
    /// edge blended.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_round(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, corners: u8, c: Color) {
        let Some((x0, y0, x1, y1)) = self.clip(x, y, w, h) else { return };
        let (cw, v) = (self.w, pack(c));
        let r = r.min(w / 2).min(h / 2).max(0);
        let px = match &mut self.target {
            Target::Pixels(px) => px,
            Target::Gpu(b) => {
                let on = |bit: u8| if corners & bit != 0 { r as f32 } else { 0.0 };
                return b.round(x, y, w, h, [on(corner::TOP_LEFT), on(corner::TOP_RIGHT), on(corner::BOTTOM_RIGHT), on(corner::BOTTOM_LEFT)], c);
            }
        };
        for row in y0..y1 {
            let dst = (row * cw) as usize;
            for col in x0..x1 {
                let a = round_coverage(col - x, row - y, w, h, r, corners);
                if a == 0 {
                    continue;
                }
                let p = &mut px[dst + col as usize];
                *p = if a == 255 { v } else { blend(*p, v, a) };
            }
        }
    }

    /// A picture in a circle of diameter `d` at (x, y): the middle square
    /// of `img`, scaled. Without a picture the circle is plain `c`.
    pub fn disc(&mut self, x: i32, y: i32, d: i32, img: Option<&files::png::Image>, c: Color) {
        let Some((x0, y0, x1, y1)) = self.clip(x, y, d, d) else { return };
        let (cw, fill) = (self.w, pack(c));
        let px = match &mut self.target {
            Target::Pixels(px) => px,
            Target::Gpu(b) => return b.disc(x, y, d, img.map(picture), c),
        };
        for row in y0..y1 {
            let dst = (row * cw) as usize;
            for col in x0..x1 {
                let a = round_coverage(col - x, row - y, d, d, d / 2, corner::ALL);
                if a == 0 {
                    continue;
                }
                let src = img.map_or(fill, |img| sample(img, (col - x) as f32 / d as f32, (row - y) as f32 / d as f32, d));
                let p = &mut px[dst + col as usize];
                *p = if a == 255 { src } else { blend(*p, src, a) };
            }
        }
    }
}

fn picture(img: &files::png::Image) -> ui::Picture<'_> {
    ui::Picture { id: img.id, width: img.width as i32, height: img.height as i32, rgba: &img.rgba }
}

/// How much of pixel (px, py) of a `w`×`h` rectangle is inside it when
/// `corners` are rounded by `r`: 0–255.
fn round_coverage(px: i32, py: i32, w: i32, h: i32, r: i32, corners: u8) -> u32 {
    if r == 0 {
        return 255;
    }
    let (left, top) = (px < r, py < r);
    let (right, bottom) = (px >= w - r, py >= h - r);
    let bit = match (left, right, top, bottom) {
        (true, _, true, _) => corner::TOP_LEFT,
        (_, true, true, _) => corner::TOP_RIGHT,
        (_, true, _, true) => corner::BOTTOM_RIGHT,
        (true, _, _, true) => corner::BOTTOM_LEFT,
        _ => return 255,
    };
    if corners & bit == 0 {
        return 255;
    }
    // The distance from the corner's circle centre to the pixel's centre.
    let cx = if left { r } else { w - r } as f32;
    let cy = if top { r } else { h - r } as f32;
    let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
    ((r as f32 - d + 0.5).clamp(0.0, 1.0) * 255.0) as u32
}

/// The colour of `img` at (u, v) of its middle square, averaging the
/// pixels a `size`-pixel rendering of it covers.
fn sample(img: &files::png::Image, u: f32, v: f32, size: i32) -> u32 {
    let (iw, ih) = (img.width as f32, img.height as f32);
    let side = iw.min(ih);
    let (ox, oy) = ((iw - side) / 2.0, (ih - side) / 2.0);
    let step = side / size as f32;
    let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
    for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
        let sx = ((ox + u * side + dx * step) as usize).min(img.width as usize - 1);
        let sy = ((oy + v * side + dy * step) as usize).min(img.height as usize - 1);
        let p = &img.rgba[(sy * img.width as usize + sx) * 4..][..4];
        (r, g, b, n) = (r + p[0] as u32, g + p[1] as u32, b + p[2] as u32, n + 1);
    }
    0xff00_0000 | ((r / n) << 16) | ((g / n) << 8) | (b / n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(c: &mut Canvas, mask: &Mask, photo: &files::png::Image) {
        c.fill(0, 0, 200, 120, [0.1, 0.12, 0.2, 1.0]);
        c.fill(10, 10, 60, 30, [0.8, 0.3, 0.3, 1.0]);
        c.fill_round(80, 10, 100, 40, 12, corner::ALL, [0.3, 0.7, 0.4, 1.0]);
        c.fill_round(10, 60, 60, 40, 10, corner::TOP, [0.9, 0.8, 0.2, 1.0]);
        c.mask(20, 20, mask, [1.0, 1.0, 1.0, 1.0]);
        c.image(80, 60, 50, 40, photo);
        c.image_in(135, 60, 60, 50, photo, (150, 70, 30, 30));
        c.disc(140, 62, 40, Some(photo), [0.5, 0.5, 0.5, 1.0]);
        c.disc(100, 100, 16, None, [0.9, 0.2, 0.9, 1.0]);
        // Shapes across the edge of a clip are cut there.
        c.with_clip((120, 90, 60, 24), |c| {
            c.fill(110, 80, 90, 50, [0.2, 0.2, 0.9, 1.0]);
            c.fill_round(115, 84, 80, 40, 12, corner::ALL, [0.9, 0.5, 0.1, 1.0]);
            c.mask(125, 95, mask, [1.0, 1.0, 1.0, 1.0]);
            c.disc(150, 80, 30, Some(photo), [0.5, 0.5, 0.5, 1.0]);
            c.image(120, 100, 70, 30, photo);
        });
        c.fill(0, 118, 200, 2, [0.1, 0.12, 0.2, 1.0]);
    }

    /// The GPU canvas draws what the CPU one does: the same shapes, the edges
    /// blended alike, the scaled pictures close (skipped without a render
    /// node).
    #[test]
    fn the_gpu_canvas_is_the_cpu_canvas() {
        let Ok(mut r) = render::Renderer::new("/dev/dri/renderD128") else { return eprintln!("apps: no render node, skipped") };
        let (w, h) = (200, 120);
        let mut alpha = vec![0u8; 20 * 14];
        for y in 0..14 {
            for x in 0..20 {
                alpha[y * 20 + x] = ((x * 13 + y * 7) % 256) as u8;
            }
        }
        let mask = Mask::new(20, 14, 0, 0, alpha);
        let mut rgba = Vec::new();
        for y in 0..64u32 {
            for x in 0..96u32 {
                rgba.extend_from_slice(&[(x * 2) as u8, (y * 4) as u8, 128, if (x + y) % 17 == 0 { 0 } else { 255 }]);
            }
        }
        let photo = files::png::Image::new(96, 64, rgba);
        let mut cpu = vec![0u32; (w * h) as usize];
        scene(&mut Canvas::new(&mut cpu, w, h), &mask, &photo);

        let target = r.create_target(w, h, 0).expect("target");
        r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
        let mut shapes = ui::Shapes::new();
        scene(&mut Canvas::gpu(ui::Brush::new(&mut r, &mut shapes, 0, 0, w, h), w, h), &mask, &photo);
        r.finish();
        let gpu = r.read_target(&target);

        let (mut big, mut total) = (0, 0);
        for (i, px) in cpu.iter().enumerate() {
            let g = &gpu[i * 4..][..3];
            let c = [(px >> 16 & 0xff) as i32, (px >> 8 & 0xff) as i32, (px & 0xff) as i32];
            let d = (0..3).map(|k| (g[k] as i32 - c[k]).abs()).max().unwrap();
            total += 1;
            big += (d > 40) as i32;
        }
        // The pictures are sampled differently (nearest against filtered): a
        // few edge pixels differ much, none of the flat or blended ones.
        assert!(big * 50 < total, "{big} of {total} pixels differ a lot");
        let flat = |x: usize, y: usize| &gpu[(y * w as usize + x) * 4..][..3];
        let near = |got: &[u8], want: [i32; 3]| got.iter().zip(want).all(|(g, w)| (*g as i32 - w).abs() <= 2);
        // Outside the clip nothing was drawn by the shapes that crossed it.
        for (x, y) in [(150, 88), (150, 115), (118, 100), (182, 100)] {
            let px = cpu[y * w as usize + x];
            let (g, c) = (flat(x, y), [(px >> 16 & 0xff) as i32, (px >> 8 & 0xff) as i32, (px & 0xff) as i32]);
            assert!(near(g, c) || (0..3).all(|k| (g[k] as i32 - c[k]).abs() < 4), "outside the clip at {x},{y}: {g:?} {c:?}");
        }

        assert!(near(flat(12, 12), [204, 77, 77]), "a flat rectangle: {:?}", flat(12, 12));
        assert!(near(flat(120, 30), [77, 179, 102]), "inside a rounded one: {:?}", flat(120, 30));
        shapes.release(&mut r);
        r.destroy_target(target);
    }
}

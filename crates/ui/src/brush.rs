//! Immediate drawing for the apps' canvases, by the GPU: rectangles and
//! glyph masks batched, rounded rectangles, circles and images one draw each,
//! all in the order they were asked for. What lives between frames (the glyph
//! mask atlas, the images' textures) is in `Shapes`, found again by the ids
//! the callers give their masks and images.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use render::{Batch, Quad, Renderer, Texture};

/// Side of the mask atlas, in texels.
const ATLAS: i32 = 2048;
/// An image nobody drew for this long loses its texture.
const IMAGE_TTL: Duration = Duration::from_secs(60);

struct Pic {
    tex: Texture,
    used: Instant,
}

/// A mask's place in the atlas.
#[derive(Clone, Copy)]
struct Place {
    src: Option<Quad>,
}

#[derive(Default)]
pub struct Shapes {
    atlas: Option<Texture>,
    /// The shelf being filled: next x, its top, its height.
    shelf: (i32, i32, i32),
    masks: HashMap<u64, Place>,
    images: HashMap<u64, Pic>,
    batch: Batch,
    swept: Option<Instant>,
}

impl Shapes {
    pub fn new() -> Shapes {
        Shapes::default()
    }

    /// Frees the textures (the renderer is going away or starting over).
    pub fn release(&mut self, r: &mut Renderer) {
        if let Some(t) = self.atlas.take() {
            r.destroy_texture(t);
        }
        for (_, p) in self.images.drain() {
            r.destroy_texture(p.tex);
        }
        self.masks.clear();
        self.shelf = (0, 0, 0);
    }

    pub fn images(&self) -> usize {
        self.images.len()
    }

    fn sweep(&mut self, r: &mut Renderer) {
        let now = Instant::now();
        if self.swept.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
            return;
        }
        self.swept = Some(now);
        let stale: Vec<u64> = self.images.iter().filter(|(_, p)| now.duration_since(p.used) > IMAGE_TTL).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(p) = self.images.remove(&id) {
                r.destroy_texture(p.tex);
            }
        }
    }

    /// Room for a `w`×`h` mask on the shelves; None when the atlas is full.
    fn place(&mut self, r: &mut Renderer, w: i32, h: i32) -> Option<(i32, i32)> {
        if self.atlas.is_none() {
            self.atlas = Some(r.create_atlas(ATLAS, ATLAS));
        }
        let (mut x, mut top, mut height) = self.shelf;
        if x + w > ATLAS {
            (x, top, height) = (0, top + height + 1, 0);
        }
        if top + h > ATLAS || w > ATLAS {
            return None;
        }
        self.shelf = (x + w + 1, top, height.max(h));
        Some((x, top))
    }
}

/// A target rectangle's worth of drawing: coordinates are the canvas's, its
/// origin at (`ox`, `oy`) of the target, nothing drawn outside it.
pub struct Brush<'a> {
    r: &'a mut Renderer,
    g: &'a mut Shapes,
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    /// What drawing is restricted to (canvas coordinates): all of it, or
    /// what `clip` set.
    area: (i32, i32, i32, i32),
}

/// A colour as straight RGBA, 0–1.
pub type Color = [f32; 4];

/// A picture to draw: its id (stable for as long as its pixels), size and
/// straight-alpha RGBA bytes.
#[derive(Clone, Copy)]
pub struct Picture<'p> {
    pub id: u64,
    pub width: i32,
    pub height: i32,
    pub rgba: &'p [u8],
}

impl<'a> Brush<'a> {
    pub fn new(r: &'a mut Renderer, g: &'a mut Shapes, ox: i32, oy: i32, w: i32, h: i32) -> Brush<'a> {
        g.sweep(r);
        g.batch.clear();
        r.clip(Some(Quad { x: ox as f32, y: oy as f32, w: w as f32, h: h as f32 }));
        Brush { r, g, ox, oy, w, h, area: (0, 0, w, h) }
    }

    /// Restricts drawing to `area` (x, y, w, h of the canvas) until the next
    /// call; `None` lifts it. What is batched is drawn first, under the old one.
    pub fn clip(&mut self, area: Option<(i32, i32, i32, i32)>) {
        self.flush();
        self.area = area.map_or((0, 0, self.w, self.h), |(x, y, w, h)| {
            let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + w).min(self.w), (y + h).min(self.h));
            (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
        });
        let a = self.area;
        let q = self.quad(a.0, a.1, a.2, a.3);
        self.r.clip(Some(q));
    }

    fn quad(&self, x: i32, y: i32, w: i32, h: i32) -> Quad {
        Quad { x: (self.ox + x) as f32, y: (self.oy + y) as f32, w: w as f32, h: h as f32 }
    }

    /// Draws what the batch holds.
    fn flush(&mut self) {
        if self.g.batch.is_empty() {
            return;
        }
        if let Some(atlas) = self.g.atlas.as_ref() {
            self.r.draw_batch(atlas, &self.g.batch);
        } else {
            let atlas = self.r.create_atlas(1, 1);
            self.r.draw_batch(&atlas, &self.g.batch);
            self.r.destroy_texture(atlas);
        }
        self.g.batch.clear();
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        let q = self.quad(x, y, w, h);
        self.g.batch.fill(q, [c[0], c[1], c[2], 1.0]);
    }

    /// A mask of coverage values (`w`×`h`, one byte each) with its corner at
    /// (x, y), tinted with `c`.
    #[allow(clippy::too_many_arguments)]
    pub fn mask(&mut self, x: i32, y: i32, id: u64, w: i32, h: i32, alpha: &[u8], c: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let place = match self.g.masks.get(&id) {
            Some(p) => *p,
            None => {
                let at = match self.g.place(self.r, w, h) {
                    Some(at) => at,
                    None => {
                        // Quads waiting in the batch point at the old atlas.
                        self.flush();
                        if let Some(t) = self.g.atlas.take() {
                            self.r.destroy_texture(t);
                        }
                        self.g.masks.clear();
                        self.g.shelf = (0, 0, 0);
                        match self.g.place(self.r, w, h) {
                            Some(at) => at,
                            None => return,
                        }
                    }
                };
                if let Some(atlas) = self.g.atlas.as_ref() {
                    self.r.atlas_put(atlas, at.0, at.1, w, h, alpha);
                }
                let p = Place { src: Some(Quad { x: at.0 as f32, y: at.1 as f32, w: w as f32, h: h as f32 }) };
                self.g.masks.insert(id, p);
                p
            }
        };
        let (Some(src), Some(atlas)) = (place.src, self.g.atlas.as_ref()) else { return };
        let dst = self.quad(x, y, w, h);
        self.g.batch.glyph(atlas, src, dst, [c[0], c[1], c[2], 1.0]);
    }

    /// A rectangle whose corners have the radii `radii` (top left, top right,
    /// bottom right, bottom left).
    pub fn round(&mut self, x: i32, y: i32, w: i32, h: i32, radii: [f32; 4], c: Color) {
        self.flush();
        let q = self.quad(x, y, w, h);
        self.r.shape(q, radii, [c[0], c[1], c[2], 1.0], None);
    }

    /// `pic` scaled to `w`×`h` at (x, y), drawn only inside `clip`
    /// (x, y, w, h of the canvas).
    pub fn image(&mut self, x: i32, y: i32, w: i32, h: i32, pic: Picture, clip: (i32, i32, i32, i32)) {
        self.flush();
        let (cx0, cy0) = (clip.0.max(self.area.0), clip.1.max(self.area.1));
        let (cx1, cy1) = ((clip.0 + clip.2).min(self.area.0 + self.area.2), (clip.1 + clip.3).min(self.area.1 + self.area.3));
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        self.upload(pic);
        let q = self.quad(x, y, w, h);
        let area = self.quad(cx0, cy0, cx1 - cx0, cy1 - cy0);
        self.r.clip(Some(area));
        if let Some(p) = self.g.images.get(&pic.id) {
            self.r.shape(q, [0.0; 4], [1.0; 4], Some((&p.tex, [0.0, 0.0, 1.0, 1.0])));
        }
        let a = self.area;
        let back = self.quad(a.0, a.1, a.2, a.3);
        self.r.clip(Some(back));
    }

    /// A circle of diameter `d` at (x, y): the middle square of `pic`, or
    /// plain `c`.
    pub fn disc(&mut self, x: i32, y: i32, d: i32, pic: Option<Picture>, c: Color) {
        self.flush();
        let q = self.quad(x, y, d, d);
        let r = d as f32 / 2.0;
        match pic {
            Some(pic) if pic.width > 0 && pic.height > 0 => {
                self.upload(pic);
                let (iw, ih) = (pic.width as f32, pic.height as f32);
                let side = iw.min(ih);
                let (u0, v0) = ((iw - side) / 2.0 / iw, (ih - side) / 2.0 / ih);
                let (u1, v1) = (u0 + side / iw, v0 + side / ih);
                if let Some(p) = self.g.images.get(&pic.id) {
                    self.r.shape(q, [r; 4], [1.0; 4], Some((&p.tex, [u0, v0, u1, v1])));
                }
            }
            _ => self.r.shape(q, [r; 4], [c[0], c[1], c[2], 1.0], None),
        }
    }

    fn upload(&mut self, pic: Picture) {
        let now = Instant::now();
        match self.g.images.get_mut(&pic.id) {
            Some(p) => p.used = now,
            None => {
                let tex = self.r.upload_mipmapped(pic.width, pic.height, pic.rgba);
                self.g.images.insert(pic.id, Pic { tex, used: now });
            }
        }
    }
}

impl Drop for Brush<'_> {
    fn drop(&mut self) {
        self.flush();
        self.r.clip(None);
    }
}

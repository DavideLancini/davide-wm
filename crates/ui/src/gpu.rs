//! A scene painted by the GPU: its rectangles as solid quads, its text as
//! quads sampling a glyph atlas, all in one batch drawn into whatever
//! target the renderer has begun.

use std::collections::HashMap;

use render::{Batch, Quad, Renderer, Texture};

use crate::{Face, Op, Rgb, Scene};

/// Side of the glyph atlas, in texels.
const ATLAS: i32 = 1024;

/// A glyph in the atlas, and where it sits against the pen.
#[derive(Clone, Copy)]
struct Slot {
    /// Its texels in the atlas; none for a glyph with no picture (a space).
    src: Option<Quad>,
    /// The picture's left edge from the pen and its top edge from the baseline.
    dx: i32,
    dy: i32,
    advance: i32,
}

pub struct Painter {
    faces: Vec<Face>,
    atlas: Option<Texture>,
    /// The shelf being filled: next x, its top, its height.
    shelf: (i32, i32, i32),
    cache: HashMap<(u8, char), Slot>,
    batch: Batch,
}

fn premultiplied(c: Rgb) -> [f32; 4] {
    [(c >> 16 & 0xff) as f32 / 255.0, (c >> 8 & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, 1.0]
}

impl Default for Painter {
    fn default() -> Painter {
        Painter::new()
    }
}

impl Painter {
    pub fn new() -> Painter {
        Painter { faces: Vec::new(), atlas: None, shelf: (0, 0, 0), cache: HashMap::new(), batch: Batch::default() }
    }

    /// Registers a font; scenes name it by the number this returns.
    pub fn add_face(&mut self, face: Face) -> u8 {
        self.faces.push(face);
        (self.faces.len() - 1) as u8
    }

    pub fn faces(&self) -> &[Face] {
        &self.faces
    }

    /// The glyph, rasterised into the atlas the first time; None when the
    /// atlas is full (the caller starts it over).
    fn slot(&mut self, r: &mut Renderer, font: u8, c: char) -> Option<Slot> {
        if let Some(s) = self.cache.get(&(font, c)) {
            return Some(*s);
        }
        // A font nobody registered draws nothing.
        let Some(face) = self.faces.get(font as usize) else { return Some(Slot { src: None, dx: 0, dy: 0, advance: 0 }) };
        let (m, bitmap) = face.font.rasterize(c, face.size);
        let advance = m.advance_width.ceil() as i32;
        let mut slot = Slot { src: None, dx: m.xmin, dy: -m.ymin - m.height as i32, advance };
        if m.width > 0 && m.height > 0 {
            let (x, y) = self.place(r, m.width as i32, m.height as i32)?;
            r.atlas_put(self.atlas.as_ref()?, x, y, m.width as i32, m.height as i32, &bitmap);
            slot.src = Some(Quad { x: x as f32, y: y as f32, w: m.width as f32, h: m.height as f32 });
        }
        self.cache.insert((font, c), slot);
        Some(slot)
    }

    /// Room for a `w`×`h` glyph on the shelves; None when the atlas is full.
    fn place(&mut self, r: &mut Renderer, w: i32, h: i32) -> Option<(i32, i32)> {
        if self.atlas.is_none() {
            self.atlas = Some(r.create_atlas(ATLAS, ATLAS));
        }
        let (mut x, mut top, mut height) = self.shelf;
        if x + w > ATLAS {
            (x, top, height) = (0, top + height + 1, 0);
        }
        if top + h > ATLAS {
            return None;
        }
        self.shelf = (x + w + 1, top, height.max(h));
        Some((x, top))
    }

    fn forget(&mut self, r: &mut Renderer) {
        if let Some(t) = self.atlas.take() {
            r.destroy_texture(t);
        }
        self.cache.clear();
        self.shelf = (0, 0, 0);
    }

    /// Draws `scene` with its top left corner at (`ox`, `oy`) of the target.
    pub fn draw(&mut self, r: &mut Renderer, scene: &Scene, ox: i32, oy: i32) {
        // Every glyph first, so that the atlas starting over cannot leave
        // earlier quads pointing at what it held.
        for attempt in 0..2 {
            let full = scene.ops.iter().any(|op| match op {
                Op::Text { text, font, .. } => text.chars().filter(|c| !c.is_control()).any(|c| self.slot(r, *font, c).is_none()),
                Op::Fill { .. } => false,
            });
            if !full || attempt == 1 {
                break;
            }
            self.forget(r);
        }
        self.batch.clear();
        let (ox, oy) = (ox as f32, oy as f32);
        self.batch.fill(Quad { x: ox, y: oy, w: scene.width as f32, h: scene.height as f32 }, premultiplied(scene.background));
        for op in &scene.ops {
            match op {
                Op::Fill { x, y, w, h, color } => self.batch.fill(Quad { x: ox + *x as f32, y: oy + *y as f32, w: *w as f32, h: *h as f32 }, premultiplied(*color)),
                Op::Text { x, base, text, color, font } => {
                    let mut pen = *x;
                    for c in text.chars().filter(|c| !c.is_control()) {
                        let Some(slot) = self.cache.get(&(*font, c)).copied() else { continue };
                        if let (Some(src), Some(atlas)) = (slot.src, self.atlas.as_ref()) {
                            let dst = Quad { x: ox + (pen + slot.dx) as f32, y: oy + (*base + slot.dy) as f32, w: src.w, h: src.h };
                            self.batch.glyph(atlas, src, dst, premultiplied(*color));
                        }
                        pen += slot.advance;
                    }
                }
            }
        }
        match self.atlas.as_ref() {
            Some(atlas) => r.draw_batch(atlas, &self.batch),
            None => {
                // Only rectangles: the batch still wants an atlas to bind.
                let atlas = r.create_atlas(1, 1);
                r.draw_batch(&atlas, &self.batch);
                r.destroy_texture(atlas);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu;

    /// The GPU paints a scene as the CPU does, to the last digit or so
    /// (skipped without a render node or the font).
    #[test]
    fn the_gpu_paints_what_the_cpu_does() {
        let Ok(mut r) = Renderer::new("/dev/dri/renderD128") else { return eprintln!("ui: no render node, skipped") };
        let Ok(bytes) = std::fs::read("/usr/share/fonts/noto/NotoSansMono-Regular.ttf") else { return eprintln!("ui: no font, skipped") };
        let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
        let mut painter = Painter::new();
        let id = painter.add_face(Face { font, size: 24.0 });
        let mut scene = Scene::new(300, 60, 0x101820);
        scene.fill(10, 5, 120, 12, 0xcc4040);
        scene.fill(290, 50, 40, 40, 0x40cc40);
        scene.text(8, 40, "Ciao, GPU: 123 %", 0xcdd6f4, id);
        scene.text(160, 40, "è\u{1}à", 0xf5c2e7, id);
        let target = r.create_target(scene.width, scene.height, 0).expect("target");
        r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
        painter.draw(&mut r, &scene, 0, 0);
        r.finish();
        let gpu = r.read_target(&target);
        let cpu = cpu::raster(&scene, painter.faces());
        let mut worst = 0i32;
        let mut lit = 0;
        for (g, c) in gpu.chunks(4).zip(cpu.chunks(4)) {
            // GPU: R, G, B, A; CPU: B, G, R, A.
            let d = (g[0] as i32 - c[2] as i32).abs().max((g[1] as i32 - c[1] as i32).abs()).max((g[2] as i32 - c[0] as i32).abs());
            worst = worst.max(d);
            lit += (g[0] > 0x80) as i32;
        }
        assert!(lit > 100, "something was drawn: {lit}");
        assert!(worst <= 2, "pixels differ by up to {worst}");
        r.destroy_target(target);
    }

    #[test]
    fn rectangles_only_need_no_atlas() {
        let Ok(mut r) = Renderer::new("/dev/dri/renderD128") else { return eprintln!("ui: no render node, skipped") };
        let mut painter = Painter::new();
        let mut scene = Scene::new(8, 8, 0x000000);
        scene.fill(2, 2, 4, 4, 0xff0000);
        let target = r.create_target(8, 8, 0).expect("target");
        r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
        painter.draw(&mut r, &scene, 0, 0);
        r.finish();
        let px = r.read_target(&target);
        assert_eq!(&px[(3 * 8 + 3) * 4..][..3], &[255, 0, 0]);
        assert_eq!(&px[..3], &[0, 0, 0]);
        r.destroy_target(target);
    }
}

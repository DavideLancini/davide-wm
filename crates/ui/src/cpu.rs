//! A scene drawn into a pixel buffer: ARGB8888 bytes (B, G, R, A), the
//! format the bar always produced. Glyphs are blended the way they always
//! were, so a scene made from what used to be drawn by hand gives the same
//! pixels.

use crate::{Face, Op, Rgb, Scene};

fn split(c: Rgb) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

pub fn raster(scene: &Scene, faces: &[Face]) -> Vec<u8> {
    let (w, h) = (scene.width.max(0) as usize, scene.height.max(0) as usize);
    let mut buf = vec![0u8; w * h * 4];
    let put = |buf: &mut [u8], x: i32, y: i32, rgb: [u8; 3], a: u32, over: bool| {
        if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
            return;
        }
        let i = (y as usize * w + x as usize) * 4;
        for (k, c) in [rgb[2], rgb[1], rgb[0]].into_iter().enumerate() {
            buf[i + k] = if over { ((c as u32 * a + buf[i + k] as u32 * (255 - a)) / 255) as u8 } else { c };
        }
        buf[i + 3] = 0xff;
    };
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            put(&mut buf, x, y, split(scene.background), 255, false);
        }
    }
    for op in &scene.ops {
        match op {
            Op::Fill { x, y, w: fw, h: fh, color } => {
                for yy in *y..y + fh {
                    for xx in *x..x + fw {
                        put(&mut buf, xx, yy, split(*color), 255, false);
                    }
                }
            }
            Op::Text { x, base, text, color, font } => {
                let Some(face) = faces.get(*font as usize) else { continue };
                let mut cx = *x;
                for c in text.chars().filter(|c| !c.is_control()) {
                    let (m, bitmap) = face.font.rasterize(c, face.size);
                    let top = base - m.ymin - m.height as i32;
                    for (i, &cov) in bitmap.iter().enumerate().filter(|(_, c)| **c != 0) {
                        put(&mut buf, cx + m.xmin + (i % m.width) as i32, top + (i / m.width) as i32, split(*color), cov as u32, true);
                    }
                    cx += m.advance_width.ceil() as i32;
                }
            }
        }
    }
    buf
}

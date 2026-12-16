//! Interface scenes. The bar, the launcher and the cards say what they show
//! as a `Scene`: filled rectangles and lines of text, in pixels, with their
//! colours. A `Painter` draws a scene with the GPU, text from a glyph atlas,
//! in the compositor's own frame; `cpu::raster` draws the same scene into a
//! pixel buffer, which is how tests compare the two.
//!
//! Layout stays with whoever makes the scene (it needs the font's metrics,
//! which both sides read from the same font file); painting is what moves.

pub mod brush;
pub mod cpu;
mod gpu;

pub use brush::{Brush, Picture, Shapes};
pub use gpu::Painter;

/// A colour as `0xRRGGBB`.
pub type Rgb = u32;

/// One thing to draw.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// A filled rectangle.
    Fill { x: i32, y: i32, w: i32, h: i32, color: Rgb },
    /// A line of text: its first glyph's origin and the baseline, in the font
    /// registered as `font`. Control characters are not drawn.
    Text { x: i32, base: i32, text: String, color: Rgb, font: u8 },
}

/// A picture of an interface, back to front.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub width: i32,
    pub height: i32,
    /// What the scene is cleared to.
    pub background: Rgb,
    pub ops: Vec<Op>,
}

impl Scene {
    pub fn new(width: i32, height: i32, background: Rgb) -> Scene {
        Scene { width, height, background, ops: Vec::new() }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        self.ops.push(Op::Fill { x, y, w, h, color });
    }

    pub fn text(&mut self, x: i32, base: i32, text: &str, color: Rgb, font: u8) {
        if !text.is_empty() {
            self.ops.push(Op::Text { x, base, text: text.to_string(), color, font });
        }
    }
}

/// A font and the size it is drawn at.
pub struct Face {
    pub font: fontdue::Font,
    pub size: f32,
}

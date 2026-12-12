//! Colours every app shares: the session's terminal palette.

use crate::canvas::Color;

pub const FG: Color = rgb(0xe6e6e6);
pub const DIM: Color = rgb(0x8a8a8a);
pub const BG: Color = rgb(0x000000);
pub const PANEL: Color = rgb(0x111111);
pub const LINE: Color = rgb(0x2a2a2a);
pub const SELECTED: Color = rgb(0x264f78);
pub const ACCENT: Color = rgb(0x6cb6ff);
pub const ERROR: Color = rgb(0xff7b72);
pub const CODE: Color = rgb(0xd2a8ff);

pub const fn rgb(c: u32) -> Color {
    [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, 1.0]
}

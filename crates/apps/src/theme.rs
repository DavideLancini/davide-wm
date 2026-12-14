//! Colours every app shares: the session's terminal palette.

use crate::canvas::Color;

pub const FG: Color = rgb(0xe6e6e6);
pub const DIM: Color = rgb(0x8a8a8a);
pub const BG: Color = rgb(0x000000);
pub const PANEL: Color = rgb(0x111111);
pub const LINE: Color = rgb(0x2a2a2a);
pub const SELECTED: Color = rgb(0x264f78);
pub const ACCENT: Color = rgb(0x6cb6ff);
/// The faint text and the links on an outgoing bubble.
pub const DIM_OUT: Color = rgb(0xa8c4de);
pub const LINK_OUT: Color = rgb(0xd6ebff);
pub const ERROR: Color = rgb(0xff7b72);
pub const CODE: Color = rgb(0xd2a8ff);
/// The folders' column, a shade darker than the list.
pub const RAIL: Color = rgb(0x0a0a0b);
pub const BUBBLE_IN: Color = rgb(0x1d2733);
pub const BUBBLE_OUT: Color = rgb(0x2b5278);
/// A selected message's bubble.
pub const BUBBLE_SELECTED: Color = rgb(0x3b6ea5);
/// The composer and the other fields.
pub const FIELD: Color = rgb(0x171c22);
/// The day separators and service messages.
pub const PILL: Color = rgb(0x1a1f26);
/// A reaction under a message, on an incoming and on an outgoing bubble.
pub const CHIP_IN: Color = rgb(0x2f3d4f);
pub const CHIP_OUT: Color = rgb(0x3f6d9a);
/// What a name or a picture without one takes, by who it is.
pub const PEOPLE: [Color; 7] = [rgb(0xff7b72), rgb(0xe9a15b), rgb(0xc79bff), rgb(0x6fcf86), rgb(0x56c2d6), rgb(0x6cb6ff), rgb(0xf08fc0)];

pub const fn rgb(c: u32) -> Color {
    [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, 1.0]
}

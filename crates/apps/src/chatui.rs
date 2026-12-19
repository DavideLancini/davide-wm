//! What tg and wa share of their windows: the metrics (so that two of them,
//! one under the other, line up: the same rail, list, header and composer
//! heights), the little drawing helpers, and the `Skin`, the only place their
//! colours differ.

use crate::canvas::{Canvas, Color};
use crate::glyphs::Glyphs;
use crate::theme::{self, rgb};

pub type Rect = (i32, i32, i32, i32);

/// Padding around the panes' content.
pub const PAD: i32 = 8;
/// Widest the chat list gets, in cells.
pub const LIST_COLS: i32 = 34;
/// Narrowest the folders' column is, in cells: the same in both apps, so that
/// their columns line up.
pub const RAIL_COLS: i32 = 15;
/// Rows of the composer.
pub const COMPOSER_ROWS: i32 = 3;
/// Widest a bubble's content gets, in cells.
pub const BUBBLE_COLS: usize = 60;
/// The corners of the bubbles and of the selected entry.
pub const RADIUS: i32 = 10;
/// Diameter of a sender's picture beside a group's messages.
pub const AVATAR_MSG: i32 = 32;
/// Diameter of the button beside the composer.
pub const BUTTON: i32 = 44;

// Font Awesome glyphs of the Nerd Font.
pub const MIC: char = '\u{f130}';
pub const SEND: char = '\u{f1d8}';
pub const CLIP: char = '\u{f0c6}';
pub const PIN: char = '\u{f08d}';
pub const SMILE: char = '\u{f118}';
pub const MUTED: char = '\u{f1f6}';

/// The colours that make one app look like its service: the accent (badges,
/// the composer's outline, "typing…"), the highlight of the chosen chat and
/// folder, the outgoing bubbles.
#[derive(Clone, Copy)]
pub struct Skin {
    pub accent: Color,
    pub selected: Color,
    pub bubble_out: Color,
    pub bubble_selected: Color,
    /// The faint text on an outgoing bubble.
    pub dim_out: Color,
}

/// Telegram's blue (what `theme` has always had).
pub const TELEGRAM: Skin = Skin { accent: theme::ACCENT, selected: theme::SELECTED, bubble_out: theme::BUBBLE_OUT, bubble_selected: theme::BUBBLE_SELECTED, dim_out: theme::DIM_OUT };

/// WhatsApp's green, on the same dark ground.
pub const WHATSAPP: Skin = Skin { accent: rgb(0x25d366), selected: rgb(0x1f4a3c), bubble_out: rgb(0x005c4b), bubble_selected: rgb(0x0a7a63), dim_out: rgb(0x9fd3c3) };

/// The address book's violet, on the same dark ground.
pub const CONTACTS: Skin = Skin { accent: rgb(0xb388ff), selected: rgb(0x3a2f5c), bubble_out: rgb(0x4a3a7a), bubble_selected: rgb(0x5b49a0), dim_out: rgb(0xcbb8f5) };

/// The mail client's amber, on the same dark ground.
pub const MAIL: Skin = Skin { accent: rgb(0xffb454), selected: rgb(0x4a3a1f), bubble_out: rgb(0x5c4520), bubble_selected: rgb(0x7a5c28), dim_out: rgb(0xe0c79a) };

/// The to-do list's teal, on the same dark ground.
pub const TASKS: Skin = Skin { accent: rgb(0x4dd0b8), selected: rgb(0x1d4a44), bubble_out: rgb(0x1f5c53), bubble_selected: rgb(0x2a7a6d), dim_out: rgb(0xa6e0d4) };

/// The list's search field: at the top of the list column, always there (the
/// list has no title above it), in both apps.
pub fn search_rect(list_x: i32, list_w: i32, ch: i32) -> Rect {
    (list_x + PAD, PAD, list_w - 2 * PAD, ch + 4)
}

/// Where the list's entries start, under the search field.
pub fn list_top(ch: i32) -> i32 {
    PAD + (ch + 4) + PAD
}

pub fn contains((x, y, w, h): Rect, px: f64, py: f64) -> bool {
    px >= x as f64 && py >= y as f64 && px < (x + w) as f64 && py < (y + h) as f64
}

/// Local time of a Unix time: (year, month, day, hour, minute).
pub fn local(t: i64) -> (i32, u32, u32, u32, u32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32)
}

pub const MONTHS: [&str; 12] = ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];

pub fn hm(t: i64) -> String {
    let (_, _, _, h, m) = local(t);
    format!("{h:02}:{m:02}")
}

/// The time of the list's last message: the hour today, else the day.
pub fn short_date(t: i64, now: i64) -> String {
    let (y, mo, d, _, _) = local(t);
    let (ny, nmo, nd, _, _) = local(now);
    if (y, mo, d) == (ny, nmo, nd) {
        hm(t)
    } else if y == ny {
        format!("{d}/{mo}")
    } else {
        format!("{d}/{mo}/{}", y % 100)
    }
}

/// A glyph of about `size` pixels centred in the `d`×`d` box at (x, y).
pub fn glyph(c: &mut Canvas, g: &mut Glyphs, ch: char, (x, y, d): (i32, i32, i32), size: i32, color: Color) {
    if let Some(m) = g.icon(ch, size) {
        c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, color);
    }
}

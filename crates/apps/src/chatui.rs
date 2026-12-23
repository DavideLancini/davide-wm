//! What tg and wa share of their windows: the metrics (so that two of them,
//! one under the other, line up: the same rail, list, header and composer
//! heights), the little drawing helpers, and the `Skin`, the only place their
//! colours differ.

use crate::canvas::{Canvas, Color};
use crate::glyphs::Glyphs;
use crate::theme::{self, rgb};

pub type Rect = (i32, i32, i32, i32);

/// The text of tg, wa and the mail is smaller than the other apps' (13 pt: cells of
/// 9x24 pixels instead of 12x33): what was counted in cells for the big text is
/// counted 4/3 times as many, so that the columns keep their width in pixels.
pub const fn sc(n: i32) -> i32 {
    n * 4 / 3
}
/// Point size of the text of those apps; the other apps keep `glyphs::POINTS`.
pub const SMALL_POINTS: f32 = 13.0;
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

// ---- smooth scrolling ------------------------------------------------------

/// How long a wheel notch takes to settle, in milliseconds.
pub const SETTLE_MS: f32 = 120.0;
/// The time constant of the glide: the distance left shrinks by 1/e in
/// this long (about a quarter of the settling time).
const TAU_MS: f32 = SETTLE_MS / 4.0;
/// Less than this many pixels from the target, the glide is over.
const REST: f32 = 0.5;
/// How often the app's timer ticks while a view moves (a frame at 60 Hz).
pub const FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// A scroll position in pixels that glides to where it was sent. Positions
/// run from 0 (the view's origin: the top of a list, the newest message of a
/// chat) up to `max` (content minus view); "forward" is away from the origin.
///
/// How an app uses it: `set_max` whenever the content or the view changes
/// size; `wheel` (or `notch` / `drag`) from `Program::wheel_px`; `go_to` to
/// bring something into view (animated) or `set` (at once); `shift` when
/// content is inserted between the origin and the view (a new message while
/// scrolled away from the bottom); `step` from the timer's tick, which stays
/// armed (`FRAME`) only while `moving()`; draw with `pos()` (round it for
/// the pixel offset; the part below a row is the partial row to clip).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroller {
    pos: f32,
    target: f32,
    max: f32,
}

impl Scroller {
    pub const fn new() -> Scroller {
        Scroller { pos: 0.0, target: 0.0, max: 0.0 }
    }

    /// Where the view is now, in pixels from the origin.
    pub fn pos(&self) -> f32 {
        self.pos
    }

    /// Where it is going.
    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn max(&self) -> f32 {
        self.max
    }

    /// The content's extent changed: `max` is content minus view (0 when it
    /// fits). The position and the target are kept inside.
    pub fn set_max(&mut self, max: f32) {
        self.max = max.max(0.0);
        self.pos = self.pos.clamp(0.0, self.max);
        self.target = self.target.clamp(0.0, self.max);
    }

    /// Moves the target by `notches` wheel notches of `step` pixels each
    /// (negative: toward the origin); the view glides there. Notches in a
    /// row add up before the glide ends.
    pub fn notch(&mut self, notches: f32, step: f32) {
        self.target = (self.target + notches * step).clamp(0.0, self.max);
    }

    /// Moves the view by `px` at once and stops it there: a touchpad's
    /// fingers, which must not lag.
    pub fn drag(&mut self, px: f32) {
        self.pos = (self.pos + px).clamp(0.0, self.max);
        self.target = self.pos;
    }

    /// What `Program::wheel_px` gets: `dy` (positive: forward) in pixels
    /// when `precise`, else in notches of `step` pixels.
    pub fn wheel(&mut self, dy: f64, precise: bool, step: f32) {
        if precise {
            self.drag(dy as f32);
        } else {
            self.notch(dy as f32, step);
        }
    }

    /// Glides to `pos`.
    pub fn go_to(&mut self, pos: f32) {
        self.target = pos.clamp(0.0, self.max);
    }

    /// Jumps to `pos`.
    pub fn set(&mut self, pos: f32) {
        self.pos = pos.clamp(0.0, self.max);
        self.target = self.pos;
    }

    /// `px` of content appeared between the origin and the view: the view
    /// moves by as much, so that what it shows stays where it is. (With the
    /// origin at the bottom, that is a new message while scrolled up; with
    /// it at the top, older entries loaded above.) Call after `set_max`.
    pub fn shift(&mut self, px: f32) {
        self.pos = (self.pos + px).clamp(0.0, self.max);
        self.target = (self.target + px).clamp(0.0, self.max);
    }

    /// At the origin and going nowhere else: a view that follows new content.
    pub fn at_origin(&self) -> bool {
        self.pos < REST && self.target < REST
    }

    /// Still gliding.
    pub fn moving(&self) -> bool {
        (self.target - self.pos).abs() >= REST
    }

    /// Advances the glide by `dt`; true while it still moves (the caller
    /// redraws, and ticks again).
    pub fn step(&mut self, dt: std::time::Duration) -> bool {
        let gap = self.target - self.pos;
        if gap.abs() < REST {
            self.pos = self.target;
            return false;
        }
        self.pos += gap * (1.0 - (-(dt.as_secs_f32() * 1000.0) / TAU_MS).exp());
        if (self.target - self.pos).abs() < REST {
            self.pos = self.target;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod scroller_tests {
    use super::*;
    use std::time::Duration;

    fn run(s: &mut Scroller, ms: u64) -> usize {
        let mut frames = 0;
        for _ in 0..ms / 16 {
            frames += 1;
            if !s.step(FRAME) {
                break;
            }
        }
        frames
    }

    #[test]
    fn a_notch_glides_and_settles_in_about_the_set_time() {
        let mut s = Scroller::new();
        s.set_max(1000.0);
        s.wheel(3.0, false, 20.0);
        assert_eq!((s.pos(), s.target()), (0.0, 60.0));
        assert!(s.step(FRAME) && s.pos() > 0.0 && s.pos() < 60.0);
        let frames = run(&mut s, 400);
        assert_eq!(s.pos(), 60.0);
        assert!(!s.moving());
        // 120 ms is about eight frames; allow a few more for the tail.
        assert!((6..=16).contains(&frames), "{frames} frames");
    }

    #[test]
    fn notches_in_a_row_add_up() {
        let mut s = Scroller::new();
        s.set_max(1000.0);
        s.wheel(1.0, false, 50.0);
        s.step(FRAME);
        s.wheel(1.0, false, 50.0);
        assert_eq!(s.target(), 100.0);
        run(&mut s, 600);
        assert_eq!(s.pos(), 100.0);
    }

    #[test]
    fn a_touchpad_is_followed_one_to_one() {
        let mut s = Scroller::new();
        s.set_max(1000.0);
        s.wheel(7.5, true, 50.0);
        assert_eq!((s.pos(), s.target(), s.moving()), (7.5, 7.5, false));
        s.wheel(-2.5, true, 50.0);
        assert_eq!(s.pos(), 5.0);
    }

    #[test]
    fn it_stops_at_both_ends_without_overshooting() {
        let mut s = Scroller::new();
        s.set_max(100.0);
        s.wheel(-5.0, false, 50.0);
        assert_eq!(s.target(), 0.0);
        s.wheel(50.0, false, 50.0);
        assert_eq!(s.target(), 100.0);
        for _ in 0..200 {
            s.step(FRAME);
            assert!(s.pos() <= 100.0);
        }
        assert_eq!(s.pos(), 100.0);
        s.drag(500.0);
        assert_eq!(s.pos(), 100.0);
        s.set_max(40.0);
        assert_eq!((s.pos(), s.target()), (40.0, 40.0));
    }

    #[test]
    fn content_inserted_before_the_view_keeps_it_still() {
        let mut s = Scroller::new();
        s.set_max(500.0);
        s.set(200.0);
        assert!(!s.at_origin());
        s.set_max(548.0);
        s.shift(48.0);
        assert_eq!(s.pos(), 248.0);
        let mut bottom = Scroller::new();
        bottom.set_max(500.0);
        assert!(bottom.at_origin());
    }

    #[test]
    fn go_to_glides_and_set_jumps() {
        let mut s = Scroller::new();
        s.set_max(500.0);
        s.go_to(300.0);
        assert!(s.moving() && s.pos() == 0.0);
        s.set(10.0);
        assert!(!s.moving());
        s.go_to(1e9);
        assert_eq!(s.target(), 500.0);
        assert!(!s.step(Duration::from_secs(5)) && s.pos() == 500.0);
    }
}

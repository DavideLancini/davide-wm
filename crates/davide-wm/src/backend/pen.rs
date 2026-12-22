//! Graphics tablet pen as a pointer: pen samples in, `Event`s out.

use super::Event;

const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_STYLUS: u32 = 0x14b;
const BTN_STYLUS2: u32 = 0x14c;

/// A pen position and pad proportions as seen by someone looking at a pad
/// turned `degrees` (0, 90, 180 or 270) clockwise on the desk.
pub fn rotate(nx: f64, ny: f64, aspect: f64, degrees: u32) -> (f64, f64, f64) {
    match degrees % 360 {
        90 => (1.0 - ny, nx, if aspect > 0.0 { 1.0 / aspect } else { 0.0 }),
        180 => (1.0 - nx, 1.0 - ny, aspect),
        270 => (ny, 1.0 - nx, if aspect > 0.0 { 1.0 / aspect } else { 0.0 }),
        _ => (nx, ny, aspect),
    }
}

/// Where a pen at (`nx`, `ny`), 0 to 1 over a pad of proportions `aspect`
/// (width over height, 0 when unknown), lands on a `w` by `h` screen.
pub fn map(nx: f64, ny: f64, aspect: f64, w: i32, h: i32, keep_aspect: bool) -> (f64, f64) {
    let (mut fx, mut fy) = (1.0, 1.0);
    if keep_aspect && aspect > 0.0 && w > 0 && h > 0 {
        let screen = w as f64 / h as f64;
        if aspect > screen {
            fx = screen / aspect;
        } else {
            fy = aspect / screen;
        }
    }
    let u = ((nx - 0.5) / fx + 0.5).clamp(0.0, 1.0);
    let v = ((ny - 0.5) / fy + 0.5).clamp(0.0, 1.0);
    (u * (w - 1).max(0) as f64, v * (h - 1).max(0) as f64)
}

/// The buttons the pen holds down, so that nothing stays pressed when it
/// leaves.
pub struct Pen {
    tip: bool,
    /// The button the tip holds down.
    tip_code: Option<u32>,
    eraser: bool,
    held: Vec<u32>,
    down: f64,
    up: f64,
    eraser_button: Option<u32>,
}

impl Pen {
    pub fn new(down: f64, up: f64, eraser_button: Option<u32>) -> Pen {
        Pen { tip: false, tip_code: None, eraser: false, held: Vec::new(), down, up, eraser_button }
    }

    fn press(&mut self, code: u32, pressed: bool, out: &mut Vec<Event>) {
        if pressed == self.held.contains(&code) {
            return;
        }
        if pressed {
            self.held.push(code);
        } else {
            self.held.retain(|c| *c != code);
        }
        out.push(Event::PointerButton(code, pressed));
    }

    fn set_tip(&mut self, down: bool, out: &mut Vec<Event>) {
        self.tip = down;
        if down {
            self.tip_code = if self.eraser { self.eraser_button } else { Some(0x110) };
            if let Some(c) = self.tip_code {
                self.press(c, true, out);
            }
        } else if let Some(c) = self.tip_code.take() {
            self.press(c, false, out);
        }
    }

    /// A pen position; `pressure` is None for a tool without pressure (the tip
    /// then comes from `tip`). The motion goes first, so a click lands where
    /// the pen is.
    pub fn axis(&mut self, x: f64, y: f64, aspect: f64, pressure: Option<f64>) -> Vec<Event> {
        let mut out = vec![Event::PenMotion(x, y, aspect)];
        if let Some(p) = pressure {
            if !self.tip && p >= self.down {
                self.set_tip(true, &mut out);
            } else if self.tip && p < self.up {
                self.set_tip(false, &mut out);
            }
        }
        out
    }

    /// The tip event of a tool without a pressure axis.
    pub fn tip(&mut self, down: bool) -> Vec<Event> {
        let mut out = Vec::new();
        if down != self.tip {
            self.set_tip(down, &mut out);
        }
        out
    }

    /// The pen comes into range or leaves it. Leaving lets go of everything
    /// and keeps the pointer where it was.
    pub fn proximity(&mut self, inside: bool, eraser: bool) -> Vec<Event> {
        let mut out = Vec::new();
        if inside {
            self.eraser = eraser;
        } else {
            self.tip = false;
            self.tip_code = None;
            for c in std::mem::take(&mut self.held) {
                out.push(Event::PointerButton(c, false));
            }
        }
        out
    }

    /// A barrel button: the first is a right click, the second a middle one.
    pub fn button(&mut self, code: u32, pressed: bool) -> Vec<Event> {
        let mut out = Vec::new();
        let code = match code {
            BTN_STYLUS => BTN_RIGHT,
            BTN_STYLUS2 => BTN_MIDDLE,
            0x110..=0x112 => code,
            _ => return out,
        };
        self.press(code, pressed, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pen() -> Pen {
        Pen::new(0.02, 0.01, Some(BTN_MIDDLE))
    }

    fn buttons(evs: &[Event]) -> Vec<(u32, bool)> {
        evs.iter().filter_map(|e| if let Event::PointerButton(c, p) = e { Some((*c, *p)) } else { None }).collect()
    }

    #[test]
    fn wider_screen_uses_the_middle_of_the_pad() {
        // 16:10 pad on a 16:9 screen: full width, 90% of the height.
        let (w, h) = (2560, 1440);
        assert_eq!(map(0.0, 0.5, 1.6, w, h, true), (0.0, 719.5));
        assert_eq!(map(1.0, 0.5, 1.6, w, h, true).0, 2559.0);
        let (_, top) = map(0.5, 0.05, 1.6, w, h, true);
        assert!(top.abs() < 1e-9);
        let (_, bottom) = map(0.5, 0.95, 1.6, w, h, true);
        assert!((bottom - 1439.0).abs() < 1e-9);
        // Beyond the used band the pointer stays on the edge.
        assert_eq!(map(0.5, 0.0, 1.6, w, h, true).1, 0.0);
        assert_eq!(map(0.5, 1.0, 1.6, w, h, true).1, 1439.0);
    }

    #[test]
    fn narrower_screen_uses_the_middle_of_the_width() {
        // A 2:1 pad on a 16:9 screen: full height, part of the width.
        let (x, _) = map(0.0, 0.5, 2.0, 2560, 1440, true);
        assert_eq!(x, 0.0);
        let (x, _) = map(0.055, 0.5, 2.0, 2560, 1440, true);
        assert!(x.abs() < 1e-6);
        let (x, _) = map(0.5, 0.5, 2.0, 2160, 1440, true);
        assert!((x - 1079.5).abs() < 1e-6);
    }

    #[test]
    fn same_shape_or_no_keeping_stretches() {
        let (x, y) = map(0.25, 0.75, 16.0 / 9.0, 1600, 900, true);
        assert!((x - 0.25 * 1599.0).abs() < 1e-6 && (y - 0.75 * 899.0).abs() < 1e-6);
        assert_eq!(map(0.25, 0.75, 1.6, 1000, 500, false), (0.25 * 999.0, 0.75 * 499.0));
        assert_eq!(map(0.25, 0.75, 0.0, 1000, 500, true), (0.25 * 999.0, 0.75 * 499.0));
        assert_eq!(map(0.5, 0.5, 1.6, 0, 0, true), (0.0, 0.0));
    }

    #[test]
    fn rotations() {
        // A pen moved towards the user's right/down must go right/down.
        // Pad turned 180: its own left is the user's right.
        assert_eq!(rotate(0.2, 0.3, 1.6, 180), (0.8, 0.7, 1.6));
        // Turned 90 clockwise: the pad's top is the user's right, its right the user's down.
        assert_eq!(rotate(0.5, 0.0, 1.6, 90), (1.0, 0.5, 1.0 / 1.6));
        assert_eq!(rotate(1.0, 0.5, 1.6, 90), (0.5, 1.0, 1.0 / 1.6));
        // Turned 270: the pad's bottom is the user's right, its left the user's down.
        assert_eq!(rotate(0.5, 1.0, 1.6, 270), (1.0, 0.5, 1.0 / 1.6));
        assert_eq!(rotate(0.0, 0.5, 1.6, 270), (0.5, 1.0, 1.0 / 1.6));
        assert_eq!(rotate(0.2, 0.3, 1.6, 0), (0.2, 0.3, 1.6));
        assert_eq!(rotate(0.2, 0.3, 0.0, 90).2, 0.0);
        // Rotated 180 then mapped: a pen at the pad's left edge lands on the right.
        let (x, y, a) = rotate(0.0, 0.5, 1.6, 180);
        assert_eq!(map(x, y, a, 2560, 1440, true).0, 2559.0);
    }

    #[test]
    fn hovering_only_moves() {
        let mut p = pen();
        let evs = p.axis(0.3, 0.4, 1.6, Some(0.0));
        assert!(matches!(evs.as_slice(), [Event::PenMotion(..)]));
    }

    #[test]
    fn tip_clicks_with_hysteresis() {
        let mut p = pen();
        assert!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.015))).is_empty());
        let evs = p.axis(0.1, 0.1, 1.6, Some(0.03));
        assert!(matches!(evs[0], Event::PenMotion(..)));
        assert_eq!(buttons(&evs), [(0x110, true)]);
        assert!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.015))).is_empty());
        assert!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.5))).is_empty());
        assert_eq!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.005))), [(0x110, false)]);
    }

    #[test]
    fn tip_without_pressure() {
        let mut p = pen();
        assert_eq!(buttons(&p.tip(true)), [(0x110, true)]);
        assert!(p.tip(true).is_empty());
        assert_eq!(buttons(&p.tip(false)), [(0x110, false)]);
    }

    #[test]
    fn barrel_buttons() {
        let mut p = pen();
        assert_eq!(buttons(&p.button(BTN_STYLUS, true)), [(BTN_RIGHT, true)]);
        assert_eq!(buttons(&p.button(BTN_STYLUS2, true)), [(BTN_MIDDLE, true)]);
        assert!(p.button(BTN_STYLUS2, true).is_empty());
        assert_eq!(buttons(&p.button(BTN_STYLUS, false)), [(BTN_RIGHT, false)]);
        assert!(p.button(0x149, true).is_empty());
    }

    #[test]
    fn leaving_releases_everything_and_does_not_move() {
        let mut p = pen();
        p.proximity(true, false);
        p.axis(0.5, 0.5, 1.6, Some(0.4));
        p.button(BTN_STYLUS, true);
        let evs = p.proximity(false, false);
        assert!(evs.iter().all(|e| matches!(e, Event::PointerButton(_, false))));
        assert_eq!(buttons(&evs), [(0x110, false), (BTN_RIGHT, false)]);
        assert!(p.proximity(false, false).is_empty());
        // Back in range with the tip up: no click.
        assert!(buttons(&p.axis(0.9, 0.9, 1.6, Some(0.0))).is_empty());
    }

    #[test]
    fn eraser_clicks_middle_or_nothing() {
        let mut p = pen();
        p.proximity(true, true);
        assert_eq!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.3))), [(BTN_MIDDLE, true)]);
        assert_eq!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.0))), [(BTN_MIDDLE, false)]);
        let mut p = Pen::new(0.02, 0.01, None);
        p.proximity(true, true);
        assert!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.3))).is_empty());
        assert!(buttons(&p.axis(0.1, 0.1, 1.6, Some(0.0))).is_empty());
    }
}

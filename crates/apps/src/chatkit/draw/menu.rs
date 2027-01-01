//! The right button's menu: a box of entries with their shortcut keys.

use crate::canvas::Canvas;
use crate::chatkit::skin::ChatColours;
use crate::chatui::{contains, Rect, PAD};
use crate::glyphs::Glyphs;
use crate::textedit::cells;
use crate::theme;

pub struct MenuItem {
    pub label: String,
    /// The widest this entry's label gets (a deletion that asks again).
    pub measure: String,
    pub key: &'static str,
    /// Drawn as a warning (a deletion waiting for its second click).
    pub danger: bool,
}

/// The menu's box, kept inside the window, and the height of its items.
pub fn menu_rect(at: (i32, i32), items: &[MenuItem], (w, h): (i32, i32), (cw, ch): (i32, i32)) -> (Rect, i32) {
    let item_h = ch + 8;
    let cols = items.iter().map(|a| cells(&a.measure) + 3 + cells(a.key)).max().unwrap_or(0) as i32;
    let (mw, mh) = (cols * cw + 2 * PAD, items.len() as i32 * item_h + 8);
    let x = at.0.min(w - mw).max(0);
    let y = if at.1 + mh > h { (at.1 - mh).max(0) } else { at.1 };
    ((x, y, mw, mh), item_h)
}

/// The menu's item at (px, py).
pub fn menu_item(at: (i32, i32), items: &[MenuItem], size: (i32, i32), cell: (i32, i32), px: f64, py: f64) -> Option<usize> {
    let (r, item_h) = menu_rect(at, items, size, cell);
    if !contains((r.0, r.1 + 4, r.2, r.3 - 8), px, py) {
        return None;
    }
    Some(((py as i32 - r.1 - 4) / item_h) as usize).filter(|i| *i < items.len())
}

pub fn draw_menu(c: &mut Canvas, g: &mut Glyphs, k: &ChatColours, at: (i32, i32), items: &[MenuItem], hover: Option<usize>, size: (i32, i32)) {
    let cw = g.cell.0;
    let ((x, y, w, h), item_h) = menu_rect(at, items, size, g.cell);
    c.fill(x - 1, y - 1, w + 2, h + 2, theme::LINE);
    c.fill(x, y, w, h, theme::PANEL);
    for (n, a) in items.iter().enumerate() {
        let iy = y + 4 + n as i32 * item_h;
        if hover == Some(n) {
            c.fill(x, iy, w, item_h, k.selected);
        }
        g.draw_text(c, (x + PAD, iy + 4), &a.label, usize::MAX, if a.danger { theme::ERROR } else { theme::FG }, false);
        g.draw_text(c, (x + w - PAD - cells(a.key) as i32 * cw, iy + 4), a.key, usize::MAX, theme::DIM, false);
    }
}

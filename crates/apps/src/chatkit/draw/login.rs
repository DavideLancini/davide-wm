//! The screens in place of the chats: the code to scan, and lines of words.

use crate::canvas::Canvas;
use crate::chatui::Rect;
use crate::glyphs::Glyphs;
use crate::textedit::cells;
use crate::theme;

/// The QR code, black on white with its quiet zone, centred in `area`.
pub fn qr(c: &mut Canvas, code: &str, (x, y, w, h): Rect) {
    let Ok(qr) = qrcode::QrCode::with_error_correction_level(code.as_bytes(), qrcode::EcLevel::L) else { return };
    let n = qr.width() as i32;
    let quiet = 3;
    let module = ((w.min(h) / (n + 2 * quiet)).clamp(2, 10)).max(1);
    let side = (n + 2 * quiet) * module;
    let (ox, oy) = (x + (w - side) / 2, y + (h - side) / 2);
    c.fill(ox, oy, side, side, [1.0, 1.0, 1.0, 1.0]);
    for (i, dark) in qr.to_colors().into_iter().enumerate() {
        if dark == qrcode::Color::Dark {
            let (mx, my) = (i as i32 % n, i as i32 / n);
            c.fill(ox + (mx + quiet) * module, oy + (my + quiet) * module, module, module, [0.0, 0.0, 0.0, 1.0]);
        }
    }
}

/// The pairing screen: a title, the code, the steps under it.
pub fn pairing(c: &mut Canvas, g: &mut Glyphs, code: &str, (title, steps): (&str, &str), (w, h): (i32, i32)) {
    let (cw, ch) = g.cell;
    qr(c, code, (0, 3 * ch, w, h - 8 * ch));
    g.draw_text(c, ((w - cells(title) as i32 * cw) / 2, ch), title, cells(title), theme::FG, true);
    g.draw_text(c, ((w - cells(steps) as i32 * cw).max(0) / 2, h - 3 * ch), steps, (w / cw) as usize, theme::DIM, false);
}

/// Lines centred a third of the way down: the first in the bright colour.
pub fn say(c: &mut Canvas, g: &mut Glyphs, lines: &[String], (w, h): (i32, i32)) {
    let (cw, ch) = g.cell;
    let top = h / 3;
    for (i, l) in lines.iter().enumerate() {
        let x = (w - cells(l) as i32 * cw) / 2;
        g.draw_text(c, (x, top + i as i32 * (ch + 6)), l, cells(l), if i == 0 { theme::FG } else { theme::DIM }, i == 0);
    }
}

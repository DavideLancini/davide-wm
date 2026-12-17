//! A multiline text field: the text, a caret and a selection, soft-wrapped
//! to the field's width in cells, with undo. Shared by the apps' editors
//! (tg's composer, mail's editor). It reads keysyms but has no clipboard of
//! its own: it hands copies and pastes to the window through `Effect`.

use unicode_width::UnicodeWidthChar;

use crate::canvas::{corner, Canvas};
use crate::glyphs::Glyphs;
use crate::keyboard::mods;
use crate::theme;

/// Undo steps kept.
const UNDO_KEPT: usize = 100;
/// Visual lines the wheel scrolls per step.
const WHEEL_LINES: isize = 3;

mod key {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const DELETE: u32 = 0xffff;
}

/// What the window has to do after a key.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// The key is not for the field.
    Unhandled,
    /// Handled; the field is to be drawn again.
    Done,
    /// Put this text on the clipboard.
    Copy(String),
    /// Insert the clipboard's text (`insert_text` when it arrives).
    Paste,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    caret: usize,
    anchor: Option<usize>,
}

/// A visual line: a byte range of the text (newlines excluded), and whether
/// a newline or the end of the text ends it rather than the wrap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Line {
    pub start: usize,
    pub end: usize,
    pub hard: bool,
}

#[derive(Default)]
pub struct Editor {
    text: String,
    caret: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
    /// Where a left press started, while the button is held.
    press: Option<usize>,
    /// Column kept while moving up and down through shorter lines.
    goal: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit was typing: the next typed character joins its undo step.
    typing: bool,
    /// First visual line on screen.
    top: usize,
    /// Size of the text area in cells.
    cols: usize,
    rows: usize,
    /// A password: drawn as dots, never copied.
    secret: bool,
}

pub(crate) fn cells(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Soft-wraps `text` to `cols` cells, breaking after a space when a line
/// has one, else inside the word.
pub(crate) fn wrap(text: &str, cols: usize) -> Vec<Line> {
    let cols = cols.max(1);
    let mut lines = Vec::new();
    let mut s0 = 0;
    for hard in text.split('\n') {
        let e = s0 + hard.len();
        let mut start = s0;
        loop {
            let mut width = 0;
            let mut space = None;
            let mut cut = None;
            for (off, c) in text[start..e].char_indices() {
                let p = start + off;
                let w = c.width().unwrap_or(0);
                if width + w > cols && p > start {
                    cut = Some(if c == ' ' { p + 1 } else { space.filter(|s| *s > start).unwrap_or(p) });
                    break;
                }
                width += w;
                if c == ' ' {
                    space = Some(p + 1);
                }
            }
            match cut {
                Some(p) if p < e => {
                    lines.push(Line { start, end: p, hard: false });
                    start = p;
                }
                _ => {
                    lines.push(Line { start, end: e, hard: true });
                    break;
                }
            }
        }
        s0 = e + 1;
    }
    lines
}

/// The visual line holding the caret position `p`: the end of a wrapped
/// line belongs to the next one.
fn line_of(lines: &[Line], p: usize) -> usize {
    lines.iter().position(|l| p >= l.start && (p < l.end || (p == l.end && l.hard))).unwrap_or(lines.len().saturating_sub(1))
}

impl Editor {
    pub fn new() -> Editor {
        Editor { cols: 1, rows: 1, ..Editor::default() }
    }

    pub fn secret() -> Editor {
        Editor { secret: true, ..Editor::new() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The selection's range, if any.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.anchor.filter(|a| *a != self.caret).map(|a| (a.min(self.caret), a.max(self.caret)))
    }

    fn lines(&self) -> Vec<Line> {
        if self.secret {
            // One line, as wide as its dots, scrolled sideways in `draw`.
            return vec![Line { start: 0, end: self.text.len(), hard: true }];
        }
        wrap(&self.text, self.cols)
    }

    /// Size of the text area in cells, for wrapping and scrolling.
    pub fn set_size(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols.max(1), rows.max(1));
        self.scroll_to_caret();
    }

    /// Cells a field of `w`×`h` pixels holds, with its border and padding.
    pub fn cells_in((cw, ch): (i32, i32), w: i32, h: i32) -> (usize, usize) {
        (((w - 2 * cw) / cw.max(1)).max(1) as usize, ((h - 4) / ch.max(1)).max(1) as usize)
    }

    /// Position on line `l` at `col` cells (the first boundary at or past
    /// it). The end of a wrapped line is the next line's: stop before it.
    fn pos_at(&self, l: Line, col: usize) -> usize {
        let mut width = 0;
        for (off, c) in self.text[l.start..l.end].char_indices() {
            if width >= col {
                return l.start + off;
            }
            width += c.width().unwrap_or(0);
        }
        if l.hard || l.end == l.start {
            l.end
        } else {
            self.text[l.start..l.end].char_indices().next_back().map_or(l.start, |(off, _)| l.start + off)
        }
    }

    fn prev(&self, p: usize) -> usize {
        self.text[..p].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, p: usize) -> usize {
        self.text[p..].chars().next().map_or(p, |c| p + c.len_utf8())
    }

    fn word_back(&self, p: usize) -> usize {
        let t = self.text[..p].trim_end_matches(|c: char| !is_word(c));
        t.rfind(|c: char| !is_word(c)).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8))
    }

    fn word_forward(&self, p: usize) -> usize {
        let rest = &self.text[p..];
        let skip = rest.find(is_word).unwrap_or(rest.len());
        let end = rest[skip..].find(|c: char| !is_word(c)).map_or(rest.len(), |i| skip + i);
        p + end
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.text.clone(), caret: self.caret, anchor: self.anchor }
    }

    fn restore(&mut self, s: Snapshot) {
        (self.text, self.caret, self.anchor) = (s.text, s.caret, s.anchor);
        self.goal = None;
        self.typing = false;
    }

    /// Replaces `a..b` with `s`; typing joins the undo step of the typing
    /// before it, up to a space.
    fn replace(&mut self, a: usize, b: usize, s: &str, typing: bool) {
        if a == b && s.is_empty() {
            return;
        }
        if !(typing && self.typing && !s.starts_with(char::is_whitespace)) {
            self.undo.push(self.snapshot());
            if self.undo.len() > UNDO_KEPT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.text.replace_range(a..b, s);
        self.caret = a + s.len();
        self.anchor = None;
        self.goal = None;
        self.typing = typing;
    }

    fn insert(&mut self, s: &str, typing: bool) {
        let (a, b) = self.selection().unwrap_or((self.caret, self.caret));
        self.replace(a, b, s, typing);
    }

    /// Text pasted or dropped in: at the caret, over the selection.
    pub fn insert_text(&mut self, s: &str) {
        self.insert(&clean(s), false);
        self.scroll_to_caret();
    }

    fn move_to(&mut self, p: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = p;
        if self.anchor == Some(p) {
            self.anchor = None;
        }
        self.typing = false;
    }

    /// The caret `n` visual lines up (negative) or down, at the kept column.
    fn vertical(&mut self, n: isize, extend: bool) {
        let lines = self.lines();
        let li = line_of(&lines, self.caret);
        let col = *self.goal.get_or_insert_with(|| cells(&self.text[lines[li].start..self.caret]));
        let to = (li as isize + n).clamp(0, lines.len() as isize - 1) as usize;
        let p = match to {
            _ if to == li && n < 0 => 0,
            _ if to == li && n > 0 => self.text.len(),
            _ => self.pos_at(lines[to], col),
        };
        let goal = self.goal;
        self.move_to(p, extend);
        self.goal = goal;
    }

    /// Applies a key: `sym` with the modifiers in `m` (`keyboard::mods`),
    /// typing `text`.
    pub fn key(&mut self, sym: u32, text: Option<char>, m: u32) -> Effect {
        let (shift, ctrl) = (m & mods::SHIFT != 0, m & mods::CTRL != 0);
        let letter = if (0x41..=0x5a).contains(&sym) { sym | 0x20 } else { sym };
        let vertical = matches!(sym, key::UP | key::DOWN | key::PAGE_UP | key::PAGE_DOWN);
        if !vertical {
            self.goal = None;
        }
        let lines = self.lines();
        let line = lines[line_of(&lines, self.caret)];
        let effect = match (letter, ctrl) {
            (key::LEFT, _) => {
                let p = match self.selection() {
                    Some((a, _)) if !shift => a,
                    _ if ctrl => self.word_back(self.caret),
                    _ => self.prev(self.caret),
                };
                self.move_to(p, shift);
                Effect::Done
            }
            (key::RIGHT, _) => {
                let p = match self.selection() {
                    Some((_, b)) if !shift => b,
                    _ if ctrl => self.word_forward(self.caret),
                    _ => self.next(self.caret),
                };
                self.move_to(p, shift);
                Effect::Done
            }
            (key::UP, _) => {
                self.vertical(-1, shift);
                Effect::Done
            }
            (key::DOWN, _) => {
                self.vertical(1, shift);
                Effect::Done
            }
            (key::PAGE_UP, _) => {
                self.vertical(-(self.rows.max(2) as isize - 1), shift);
                Effect::Done
            }
            (key::PAGE_DOWN, _) => {
                self.vertical(self.rows.max(2) as isize - 1, shift);
                Effect::Done
            }
            (key::HOME, true) => {
                self.move_to(0, shift);
                Effect::Done
            }
            (key::END, true) => {
                self.move_to(self.text.len(), shift);
                Effect::Done
            }
            (key::HOME, false) => {
                self.move_to(line.start, shift);
                Effect::Done
            }
            (key::END, false) => {
                let p = self.pos_at(line, usize::MAX);
                self.move_to(p, shift);
                Effect::Done
            }
            (key::BACKSPACE, _) => {
                let (a, b) = self.selection().unwrap_or_else(|| (if ctrl { self.word_back(self.caret) } else { self.prev(self.caret) }, self.caret));
                self.replace(a, b, "", false);
                Effect::Done
            }
            (key::DELETE, _) => {
                let (a, b) = self.selection().unwrap_or_else(|| (self.caret, if ctrl { self.word_forward(self.caret) } else { self.next(self.caret) }));
                self.replace(a, b, "", false);
                Effect::Done
            }
            (key::RETURN | key::KP_ENTER, false) => {
                self.insert("\n", false);
                Effect::Done
            }
            (key::TAB, _) => Effect::Unhandled,
            (0x61, true) => {
                (self.anchor, self.caret) = (Some(0), self.text.len());
                Effect::Done
            }
            (0x7a, true) if shift => self.redo(),
            (0x7a, true) => self.undo(),
            (0x79, true) => self.redo(),
            (0x63 | 0x78, true) if self.secret => Effect::Done,
            (0x63, true) => self.selection().map_or(Effect::Done, |(a, b)| Effect::Copy(self.text[a..b].to_string())),
            (0x78, true) => match self.selection() {
                Some((a, b)) => {
                    let cut = self.text[a..b].to_string();
                    self.replace(a, b, "", false);
                    Effect::Copy(cut)
                }
                None => Effect::Done,
            },
            (0x76, true) => Effect::Paste,
            _ => match text.filter(|c| !c.is_control() && !ctrl) {
                Some(c) => {
                    self.insert(c.encode_utf8(&mut [0; 4]), true);
                    Effect::Done
                }
                None => Effect::Unhandled,
            },
        };
        if effect != Effect::Unhandled {
            self.scroll_to_caret();
        }
        effect
    }

    fn undo(&mut self) -> Effect {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(s);
        }
        Effect::Done
    }

    fn redo(&mut self) -> Effect {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(s);
        }
        Effect::Done
    }

    fn scroll_to_caret(&mut self) {
        let lines = self.lines();
        let li = line_of(&lines, self.caret);
        let max = lines.len().saturating_sub(self.rows);
        if li < self.top {
            self.top = li;
        } else if li >= self.top + self.rows {
            self.top = li + 1 - self.rows;
        }
        self.top = self.top.min(max);
    }

    /// Scrolls by wheel steps, the caret staying where it is.
    pub fn wheel(&mut self, steps: i32) {
        let max = self.lines().len().saturating_sub(self.rows) as isize;
        self.top = (self.top as isize + steps as isize * WHEEL_LINES).clamp(0, max) as usize;
    }

    /// The position under a point of the text area, in cells from its
    /// top-left (rows above or below it clamp to the first or last line).
    fn pos_from(&self, row: isize, col: usize) -> usize {
        let lines = self.lines();
        let li = (self.top as isize + row).clamp(0, lines.len() as isize - 1) as usize;
        self.pos_at(lines[li], col)
    }

    /// A point of the field in pixels from its corner, as a row and a column.
    fn cell_at((cw, ch): (i32, i32), x: f64, y: f64) -> (isize, usize) {
        let row = ((y - 2.0) / ch.max(1) as f64).floor() as isize;
        let col = ((x - cw as f64) / cw.max(1) as f64).round().max(0.0) as usize;
        (row, col)
    }

    /// A left press at (x, y) pixels from the field's corner: places the
    /// caret, extends the selection with Shift, selects a word on a double
    /// click.
    pub fn press(&mut self, cell: (i32, i32), x: f64, y: f64, extend: bool, double: bool) {
        let (row, col) = Editor::cell_at(cell, x, y);
        let p = self.pos_from(row, col);
        self.goal = None;
        if double {
            let before = self.text[..p].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(p, |(i, _)| i);
            let after = self.text[p..].find(|c: char| !is_word(c)).map_or(self.text.len(), |i| p + i);
            let (a, b) = if before < after { (before, after) } else { (p, self.next(p)) };
            (self.anchor, self.caret) = (Some(a), b);
            self.press = None;
            return;
        }
        self.move_to(p, extend);
        self.press = Some(self.anchor.unwrap_or(p));
    }

    /// The pointer moved with the button held: the selection follows it.
    pub fn drag(&mut self, cell: (i32, i32), x: f64, y: f64) -> bool {
        let Some(from) = self.press else { return false };
        let (row, col) = Editor::cell_at(cell, x, y);
        let p = self.pos_from(row, col);
        if p == self.caret {
            return false;
        }
        (self.anchor, self.caret) = (Some(from), p);
        if from == p {
            self.anchor = None;
        }
        self.scroll_to_caret();
        true
    }

    pub fn release(&mut self) {
        self.press = None;
    }

    /// Draws the field in the box at (x, y), `placeholder` in it while empty.
    pub fn draw(&self, c: &mut Canvas, g: &mut Glyphs, (x, y, w, h): (i32, i32, i32, i32), focused: bool, placeholder: &str) {
        c.fill(x, y, w, h, theme::BG);
        let border = if focused { theme::ACCENT } else { theme::LINE };
        c.fill(x, y, w, 1, border);
        c.fill(x, y + h - 1, w, 1, border);
        c.fill(x, y, 1, h, border);
        c.fill(x + w - 1, y, 1, h, border);
        self.draw_content(c, g, (x, y), focused, placeholder);
    }

    /// The field as a rounded panel, lit by an outline while focused.
    pub fn draw_round(&self, c: &mut Canvas, g: &mut Glyphs, rect: (i32, i32, i32, i32), focused: bool, placeholder: &str) {
        self.draw_round_in(c, g, rect, focused, placeholder, theme::ACCENT);
    }

    /// `draw_round` with the outline in `accent`.
    pub fn draw_round_in(&self, c: &mut Canvas, g: &mut Glyphs, (x, y, w, h): (i32, i32, i32, i32), focused: bool, placeholder: &str, accent: crate::canvas::Color) {
        if focused {
            c.fill_round(x, y, w, h, 10, corner::ALL, accent);
            c.fill_round(x + 1, y + 1, w - 2, h - 2, 9, corner::ALL, theme::FIELD);
        } else {
            c.fill_round(x, y, w, h, 10, corner::ALL, theme::FIELD);
        }
        self.draw_content(c, g, (x, y), focused, placeholder);
    }

    fn draw_content(&self, c: &mut Canvas, g: &mut Glyphs, (x, y): (i32, i32), focused: bool, placeholder: &str) {
        let (cw, ch) = g.cell;
        let (tx, ty) = (x + cw, y + 2);
        if self.text.is_empty() {
            g.draw_text(c, (tx, ty), placeholder, self.cols, theme::DIM, false);
        }
        if self.secret {
            return self.draw_secret(c, g, (tx, ty), focused);
        }
        let lines = self.lines();
        let sel = self.selection();
        for (row, l) in lines.iter().enumerate().skip(self.top).take(self.rows) {
            let ly = ty + (row - self.top) as i32 * ch;
            if let Some((a, b)) = sel {
                let (sa, sb) = (a.max(l.start), b.min(l.end));
                // A selected newline shows as one more cell.
                let newline = l.hard && l.end < self.text.len() && a <= l.end && b > l.end;
                if sa < sb || newline {
                    let (ca, cb) = if sa < sb { (cells(&self.text[l.start..sa]), cells(&self.text[l.start..sb])) } else { (cells(&self.text[l.start..l.end]), cells(&self.text[l.start..l.end])) };
                    c.fill(tx + ca as i32 * cw, ly, (cb - ca + newline as usize) as i32 * cw, ch, theme::SELECTED);
                }
            }
            g.draw_text(c, (tx, ly), &self.text[l.start..l.end], usize::MAX, theme::FG, false);
        }
        if focused {
            let li = line_of(&lines, self.caret);
            if (self.top..self.top + self.rows).contains(&li) {
                let col = cells(&self.text[lines[li].start..self.caret]) as i32;
                c.fill(tx + col * cw, ty + (li - self.top) as i32 * ch, 2, ch, theme::FG);
            }
        }
    }
}

impl Editor {
    /// A secret's dots, the caret's end of them kept in view.
    fn draw_secret(&self, c: &mut Canvas, g: &mut Glyphs, (tx, ty): (i32, i32), focused: bool) {
        let cw = g.cell.0;
        let n = self.text.chars().count();
        let caret = self.text[..self.caret].chars().count();
        let first = (caret + 1).saturating_sub(self.cols);
        if let Some((a, b)) = self.selection() {
            let (a, b) = (self.text[..a].chars().count().max(first), self.text[..b].chars().count());
            if a < b {
                c.fill(tx + (a - first) as i32 * cw, ty, (b - a) as i32 * cw, g.cell.1, theme::SELECTED);
            }
        }
        g.draw_text(c, (tx, ty), &"•".repeat(n - first), self.cols, theme::FG, false);
        if focused {
            c.fill(tx + (caret - first) as i32 * cw, ty, 2, g.cell.1, theme::FG);
        }
    }
}

/// Text from outside: CRLF to LF, tabs to spaces, no other control
/// characters.
fn clean(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\t', "    ").chars().filter(|c| *c == '\n' || !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str, cols: usize) -> Editor {
        let mut e = Editor::new();
        e.set_size(cols, 5);
        e.insert_text(text);
        e
    }

    fn ranges(text: &str, cols: usize) -> Vec<&str> {
        wrap(text, cols).iter().map(|l| &text[l.start..l.end]).collect()
    }

    #[test]
    fn wraps_after_spaces_and_inside_long_words() {
        assert_eq!(ranges("ciao a tutti quanti", 8), ["ciao a ", "tutti ", "quanti"]);
        assert_eq!(ranges("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(ranges("uno\n\ndue", 10), ["uno", "", "due"]);
        assert_eq!(ranges("abcd efgh", 4), ["abcd ", "efgh"]);
        assert_eq!(ranges("", 4), [""]);
        // Wide characters take two cells.
        assert_eq!(ranges("日本語です", 4), ["日本", "語で", "す"]);
    }

    #[test]
    fn typing_and_undo() {
        let mut e = editor("", 20);
        for c in "ciao mondo".chars() {
            e.key(c as u32, Some(c), 0);
        }
        assert_eq!(e.text, "ciao mondo");
        e.key(0x7a, None, mods::CTRL);
        assert_eq!(e.text, "ciao");
        e.key(0x7a, None, mods::CTRL);
        assert_eq!(e.text, "");
        e.key(0x5a, None, mods::CTRL | mods::SHIFT);
        assert_eq!(e.text, "ciao");
    }

    #[test]
    fn selection_copy_cut_paste() {
        let mut e = editor("ciao mondo", 20);
        e.key(key::HOME, None, 0);
        e.key(key::RIGHT, None, mods::CTRL | mods::SHIFT);
        assert_eq!(e.selection(), Some((0, 4)));
        assert_eq!(e.key(0x63, None, mods::CTRL), Effect::Copy("ciao".into()));
        assert_eq!(e.key(0x78, None, mods::CTRL), Effect::Copy("ciao".into()));
        assert_eq!(e.text, " mondo");
        assert_eq!(e.key(0x76, None, mods::CTRL), Effect::Paste);
        e.insert_text("salve\r\n\tx");
        assert_eq!(e.text, "salve\n    x mondo");
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut e = editor("abcdef\nab\nabcdef", 20);
        e.key(key::HOME, None, mods::CTRL);
        for _ in 0..5 {
            e.key(key::RIGHT, None, 0);
        }
        e.key(key::DOWN, None, 0);
        assert_eq!(e.caret, 9);
        e.key(key::DOWN, None, 0);
        assert_eq!(e.caret, 15);
        e.key(key::DOWN, None, 0);
        assert_eq!(e.caret, e.text.len());
    }

    #[test]
    fn end_of_a_wrapped_line_stays_on_it() {
        let mut e = editor("abcd efgh", 4);
        e.key(key::HOME, None, mods::CTRL);
        e.key(key::END, None, 0);
        assert_eq!(e.caret, 4);
        let lines = e.lines();
        assert_eq!(line_of(&lines, e.caret), 0);
        assert_eq!(line_of(&lines, 5), 1);
    }

    #[test]
    fn backspace_words_and_newlines() {
        let mut e = editor("uno due tre", 40);
        e.key(key::BACKSPACE, None, mods::CTRL);
        assert_eq!(e.text, "uno due ");
        e.key(key::RETURN, None, 0);
        e.key(key::BACKSPACE, None, 0);
        assert_eq!(e.text, "uno due ");
        e.key(key::HOME, None, mods::CTRL);
        e.key(key::DELETE, None, mods::CTRL);
        assert_eq!(e.text, " due ");
    }

    #[test]
    fn scrolls_to_the_caret() {
        let mut e = editor(&"riga\n".repeat(20), 10);
        assert_eq!(e.top, 20 + 1 - 5);
        e.key(key::HOME, None, mods::CTRL);
        assert_eq!(e.top, 0);
        e.wheel(100);
        assert_eq!(e.top, 16);
    }

    #[test]
    fn double_click_selects_a_word() {
        let mut e = editor("ciao mondo", 20);
        e.press((10, 20), 10.0 + 7.0 * 10.0, 5.0, false, true);
        assert_eq!(e.selection(), Some((5, 10)));
    }
}

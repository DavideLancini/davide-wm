//! Shell integration: the OSC 133 prompt marks tell where the command line
//! being typed starts, so the compositor can read what was typed and draw a
//! suggestion after it.
//!
//! `A` starts a prompt, `B` ends it (the command line starts here), `C` is
//! printed once a command is read and `D` when it finished; the shell hook
//! adds `;cmdline=<text>` to `D` for a command that ran.

use crate::cell::{width, Cell};
use crate::history::History;
use crate::terminal::{Point, Terminal};

/// Commands queued for the compositor at most.
const MAX_COMMANDS: usize = 256;
const MAX_CMDLINE: usize = 4096;
/// Rows a command line may span for a suggestion.
const MAX_ROWS: u64 = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Phase {
    /// No prompt known: shells without the hook, or between a prompt and
    /// the next one.
    #[default]
    Idle,
    Prompt,
    Input,
    Running,
}

impl Phase {
    pub(crate) fn code(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_code(c: u8) -> Phase {
        [Phase::Idle, Phase::Prompt, Phase::Input, Phase::Running].get(c as usize).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Prompt {
    pub phase: Phase,
    /// Where the command line starts, while `phase` is `Input`.
    pub start: Point,
}

/// The command line being typed, with the cursor at its end.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InputLine {
    pub text: String,
    /// Cursor cell on screen.
    pub col: usize,
    pub row: usize,
}

impl Terminal {
    pub(crate) fn prompt_mark(&mut self, text: &str) {
        let mut it = text.splitn(3, ';');
        match it.next() {
            Some("A") => self.prompt.phase = Phase::Prompt,
            Some("B") if !self.alt_active => {
                let mut at = Point { line: self.base + self.cur.y as u64, col: self.cur.x };
                if self.cur.pending {
                    at = Point { line: at.line + 1, col: 0 };
                }
                self.prompt = Prompt { phase: Phase::Input, start: at };
            }
            Some("C") => self.prompt.phase = Phase::Running,
            Some("D") => {
                let ran = std::mem::replace(&mut self.prompt.phase, Phase::Idle) == Phase::Running;
                let cmd = it.nth(1).and_then(|r| r.strip_prefix("cmdline=")).filter(|c| c.len() <= MAX_CMDLINE);
                if let (true, Some(c), true) = (ran, cmd, self.commands.len() < MAX_COMMANDS) {
                    self.commands.push(c.to_string());
                }
            }
            _ => {}
        }
    }

    /// Command lines that finished since the last call, for the history.
    pub fn take_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.commands)
    }

    /// What to draw after the cursor: the command line being typed and the
    /// rest of the history's best match for it.
    pub fn suggestion<'a>(&self, history: &'a History) -> Option<(InputLine, &'a str)> {
        let line = self.input_line()?;
        let rest = history.suggest(&line.text)?;
        Some((line, rest))
    }

    /// The command line at the prompt, when the cursor is at its end: not
    /// at a prompt (no marks, a program running, the alternate screen,
    /// scrolled back), the cursor before the start or with text after it,
    /// or a line that is not one soft-wrapped run, give `None`.
    pub fn input_line(&self) -> Option<InputLine> {
        if self.prompt.phase != Phase::Input || self.alt_active || self.view != 0 || self.cur.pending {
            return None;
        }
        let (start, end) = (self.prompt.start, Point { line: self.base + self.cur.y as u64, col: self.cur.x });
        if start > end || end.line - start.line > MAX_ROWS {
            return None;
        }
        let mut text = String::new();
        let mut buf: Vec<Cell> = Vec::new();
        for line in start.line..=end.line {
            let wrapped = self.line(line, &mut buf)?;
            let from = if line == start.line { start.col.min(self.cols) } else { 0 };
            let to = if line == end.line { end.col } else { self.cols };
            if line < end.line && !wrapped {
                return None;
            }
            for c in buf[from..to].iter().filter(|c| !c.is_spacer()) {
                self.clusters.push_str(c, &mut text);
            }
            if line == end.line && (wrapped || buf[to..].iter().any(|c| !c.is_spacer() && c.ch != ' ' as u32)) {
                return None;
            }
        }
        Some(InputLine { text, col: end.col, row: self.cur.y })
    }
}

/// The cells a suggestion takes after the cursor: column offset, character
/// and whether it is wide; whatever does not fit in `avail` cells is cut.
pub fn ghost_cells(rest: &str, avail: usize) -> Vec<(usize, char, bool)> {
    let mut out = Vec::new();
    let mut used = 0;
    for c in rest.chars() {
        let w = width(c);
        if w == 0 {
            continue;
        }
        if used + w > avail {
            break;
        }
        out.push((used, c, w == 2));
        used += w;
    }
    out
}

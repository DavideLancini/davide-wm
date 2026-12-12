//! tod — displays a markdown TODO file with per-state colors.
//!
//! A line's color depends on how the line starts (after the indentation):
//!
//! | prefix    | meaning                  | color        |
//! |-----------|--------------------------|--------------|
//! | `#`       | title                    | blue         |
//! | `##`      | section                  | cyan         |
//! | `- [ ]`   | to do                    | white        |
//! | `- [.]`   | in progress              | yellow       |
//! | `- [-]`   | done but not tested      | light green  |
//! | `- [?]`   | unclear task             | orange       |
//! | `- [~]`   | on hold                  | red          |
//! | `- [x]`   | done and tested          | dark green   |
//! | `NOTE`    | note                     | pink         |
//!
//! The reference format is `~/5Resources/TODO.md`.
//! Colors are disabled automatically when stdout is not a terminal
//! (pipe/redirect), so `tod TODO.md | grep ...` stays clean.

use std::io::{self, Read, Write};
use std::os::raw::{c_int, c_ulong};
use std::os::unix::io::AsRawFd;
use std::path::Path;

#[repr(C)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

// TIOCGWINSZ on Linux (x86-64). The project targets Arch Linux.
const TIOCGWINSZ: c_ulong = 0x5413;

extern "C" {
    fn isatty(fd: c_int) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, arg: *mut Winsize) -> c_int;
}

/// Terminal columns; 0 if undeterminable (output is not a terminal).
fn term_cols() -> usize {
    let mut ws = Winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    let fd = io::stdout().as_raw_fd();
    if unsafe { ioctl(fd, TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
        return ws.ws_col as usize;
    }
    std::env::var("COLUMNS").ok().and_then(|s| s.parse().ok()).unwrap_or(0)
}

// 256-color palette: pink and orange do not exist in the 16 base colors.
const BLUE: &str = "\x1b[38;5;33m"; // #
const CYAN: &str = "\x1b[38;5;51m"; // ##
const WHITE: &str = "\x1b[38;5;255m"; // - [ ]
const YELLOW: &str = "\x1b[38;5;226m"; // - [.]
const LIGHT_GREEN: &str = "\x1b[38;5;120m"; // - [-]
const ORANGE: &str = "\x1b[38;5;208m"; // - [?]
const RED: &str = "\x1b[38;5;196m"; // - [~]
const DARK_GREEN: &str = "\x1b[38;5;28m"; // - [x]
const PINK: &str = "\x1b[38;5;213m"; // NOTE
const DIM: &str = "\x1b[38;5;245m"; // everything else
const RESET: &str = "\x1b[0m";

/// ANSI color for a line, based on its prefix (indentation is ignored).
///
/// The order of the checks matters: `##` must be tested before `#`, otherwise
/// every section would be colored as a title.
fn color_for(line: &str) -> &'static str {
    let t = line.trim_start();
    if t.starts_with("##") {
        CYAN
    } else if t.starts_with('#') {
        BLUE
    } else if t.starts_with("- [ ]") {
        WHITE
    } else if t.starts_with("- [.]") {
        YELLOW
    } else if t.starts_with("- [-]") {
        LIGHT_GREEN
    } else if t.starts_with("- [?]") {
        ORANGE
    } else if t.starts_with("- [~]") {
        RED
    } else if t.starts_with("- [x]") || t.starts_with("- [X]") {
        DARK_GREEN
    } else if t.starts_with("NOTE") {
        PINK
    } else {
        DIM
    }
}

/// How many spaces to use to align the continuation lines of `line`.
///
/// It matches the original indentation plus the width of the marker, so that
/// wrapped text lines up under the text, not under the marker:
///
/// ```text
/// - [.] a line too long that has to
///       wrap onto the next line
/// ```
fn continuation_indent(line: &str) -> usize {
    let lead = line.len() - line.trim_start().len();
    let t = line.trim_start();
    let marker = if t.starts_with("- [") && t.len() >= 6 {
        6 // "- [x] "
    } else if let Some(rest) = t.strip_prefix("NOTE") {
        // "NOTE: " -> 6; "NOTE " -> 5.
        if rest.starts_with(':') {
            6
        } else {
            5
        }
    } else if t.starts_with('#') {
        // "# " / "## " / "### " ...
        t.len() - t.trim_start_matches('#').len() + 1
    } else {
        0
    };
    lead + marker
}

/// Wraps `line` at `width` columns, indenting every line after the first.
///
/// Breaks happen on spaces; a word longer than the available width is left
/// intact (overflowing beats truncating).
/// With `width == 0` (unknown width) nothing is wrapped.
fn wrap(line: &str, width: usize) -> Vec<String> {
    if width == 0 || line.chars().count() <= width {
        return vec![line.to_string()];
    }
    let indent = continuation_indent(line);
    // If the indentation eats the whole line there is no usable room left: do not wrap.
    if indent + 8 > width {
        return vec![line.to_string()];
    }
    let pad = " ".repeat(indent);

    let mut out = Vec::new();
    let mut cur = String::new();
    let mut limit = width;

    for word in line.split_whitespace() {
        let wlen = word.chars().count();
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + wlen <= limit {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push_str(&pad);
            cur.push_str(word);
            limit = width;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    // split_whitespace lost the leading indentation: put it back on the first line.
    let lead = line.len() - line.trim_start().len();
    if lead > 0 {
        if let Some(first) = out.first_mut() {
            first.insert_str(0, &" ".repeat(lead));
        }
    }
    out
}

/// File used when `tod` is invoked without arguments.
const DEFAULT_FILE: &str = "TODO.md";

const HELP: &str = "\
tod — visualizza un TODO markdown colorato per stato.

usage:
  tod [-f|--full] [-n|--next] [-s|--stats] [file.md]
  tod -                      legge da stdin

Senza argomenti usa ./TODO.md nella directory corrente.

opzioni:
  -f, --full    mostra tutto, incluse le sezioni gia' completate
                (di default una sezione i cui task sono tutti \"- [x]\" e' nascosta)
  -n, --next    solo i task ancora da fare: elimina \"- [x]\" e \"- [~]\", le
                sezioni rimaste vuote e il contorno (titolo, legenda, NOTE)
  -s, --stats   al posto del testo stampa il conteggio dei task per stato
  -h, --help    mostra questo aiuto

colori:
  #  blu        ## azzurro     NOTE rosa
  - [ ] bianco       to do
  - [.] giallo       in progress
  - [-] verde chiaro done but not tested
  - [?] arancio      unclear task
  - [~] rosso        on hold
  - [x] verde scuro  done and tested";

/// Help asked for explicitly: stdout, clean exit.
fn help() -> ! {
    println!("{HELP}");
    std::process::exit(0);
}

/// Wrong invocation: help on stderr, exit with an error.
fn usage() -> ! {
    eprintln!("{HELP}");
    std::process::exit(2);
}

/// The task states, in legend order: (marker, label, color).
const STATES: [(&str, &str, &str); 6] = [
    ("- [ ]", "to do", WHITE),
    ("- [.]", "in progress", YELLOW),
    ("- [-]", "done but not tested", LIGHT_GREEN),
    ("- [?]", "unclear task", ORANGE),
    ("- [~]", "on hold", RED),
    ("- [x]", "done and tested", DARK_GREEN),
];

/// Counts the tasks per state, in the order of `STATES`.
///
/// The lines of the legend section (`# LEGEND ...`) are excluded: they describe
/// the format, they are not real tasks and would skew the total.
fn count_states(lines: &[&str]) -> [usize; 6] {
    let mut counts = [0usize; 6];
    let mut in_legend = false;
    for line in lines {
        let t = line.trim_start();
        if t.starts_with('#') {
            // The legend starts with "# LEGEND"; any other title closes it.
            in_legend = t.trim_start_matches('#').trim_start().starts_with("LEGEND");
            continue;
        }
        if in_legend {
            continue;
        }
        for (i, (marker, _, _)) in STATES.iter().enumerate() {
            if t.starts_with(marker) || (*marker == "- [x]" && t.starts_with("- [X]")) {
                counts[i] += 1;
                break;
            }
        }
    }
    counts
}

/// Prints the per-state task counts, aligned and colored.
fn print_stats(lines: &[&str], colored: bool, out: &mut impl Write) -> io::Result<()> {
    let counts = count_states(lines);
    let total: usize = counts.iter().sum();
    let width = STATES.iter().map(|(_, l, _)| l.len()).max().unwrap_or(0);

    for (i, (marker, label, color)) in STATES.iter().enumerate() {
        // With 0 tasks every percentage would be 0/0: show "-" instead of NaN.
        let pct = if total == 0 {
            "     -".to_string()
        } else {
            format!("{:>5.2}%", counts[i] as f64 * 100.0 / total as f64)
        };
        if colored {
            writeln!(out, "{color}{marker} {label:<width$}  {:>3}  {pct}{RESET}", counts[i])?;
        } else {
            writeln!(out, "{marker} {label:<width$}  {:>3}  {pct}", counts[i])?;
        }
    }
    let pad = width + 6; // marker + space
    let total_pct = if total == 0 { "     -" } else { "100.00%" };
    if colored {
        writeln!(out, "{DIM}{:<pad$}  {total:>3}  {total_pct}{RESET}", "total")?;
    } else {
        writeln!(out, "{:<pad$}  {total:>3}  {total_pct}", "total")?;
    }
    Ok(())
}

/// True if the line is a completed task (`- [x]`).
fn is_done_task(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- [x]") || t.starts_with("- [X]")
}

/// True if the line is a task in any state (`- [?]`, with ? being anything).
fn is_task(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- [") && t.len() >= 5 && t.as_bytes()[4] == b']'
}

/// True if the line opens a section (`##` or deeper, not `#`).
///
/// The top-level title (`#`) does not delimit sections: it would take in the
/// whole document, and hiding it would wipe out the entire file.
fn is_section_header(line: &str) -> bool {
    line.trim_start().starts_with("##")
}

/// True if the task is still to be done: neither `- [x]` nor `- [~]`.
fn is_pending_task(line: &str) -> bool {
    let t = line.trim_start();
    is_task(t) && !is_done_task(t) && !t.starts_with("- [~]")
}

/// Keeps only the sections with pending tasks, and of each only those tasks.
///
/// It drops `- [x]` and `- [~]`, the sections left with no tasks (no empty
/// headers) and all the surrounding material: the `#` title, the legend, `NOTE:`
/// and prose. The output is just the list of what is left to do.
fn filter_next(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut header: Option<&str> = None;
    let mut pending: Vec<&str> = Vec::new();

    let flush = |header: &mut Option<&str>, pending: &mut Vec<&str>, out: &mut Vec<String>| {
        if !pending.is_empty() {
            if !out.is_empty() {
                out.push(String::new()); // blank line between sections
            }
            if let Some(h) = header {
                out.push(h.to_string());
            }
            out.extend(pending.iter().map(|s| s.to_string()));
        }
        pending.clear();
    };

    let mut in_legend = false;
    for line in lines {
        let t = line.trim_start();
        if t.starts_with('#') {
            flush(&mut header, &mut pending, &mut out);
            // The legend's tasks are format examples, not work to be done.
            in_legend = t.trim_start_matches('#').trim_start().starts_with("LEGEND");
            header = if is_section_header(line) { Some(line) } else { None };
        } else if !in_legend && is_pending_task(line) {
            pending.push(line);
        }
    }
    flush(&mut header, &mut pending, &mut out);
    out
}

/// Filters out the fully completed sections.
///
/// A section is hidden only if it contains at least one task and **all** of its
/// tasks are `- [x]`: any other state (including `- [~]` on hold) keeps it
/// visible. Sections with no tasks (e.g. the LEGEND) stay.
fn filter_done_sections(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut tasks = 0usize;
    let mut done = 0usize;
    // Lines before the first section: always shown.
    let mut in_section = false;

    let flush = |block: &mut Vec<&str>, tasks: &mut usize, done: &mut usize, out: &mut Vec<String>, in_section: bool| {
        let hide = in_section && *tasks > 0 && *tasks == *done;
        if !hide {
            out.extend(block.iter().map(|s| s.to_string()));
        }
        block.clear();
        *tasks = 0;
        *done = 0;
    };

    for line in lines {
        if is_section_header(line) {
            flush(&mut block, &mut tasks, &mut done, &mut out, in_section);
            in_section = true;
        }
        if is_task(line) {
            tasks += 1;
            if is_done_task(line) {
                done += 1;
            }
        }
        block.push(line);
    }
    flush(&mut block, &mut tasks, &mut done, &mut out, in_section);
    out
}

fn main() {
    let mut full = false;
    let mut next = false;
    let mut stats = false;
    let mut path = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-f" | "--full" => full = true,
            "-n" | "--next" => next = true,
            "-s" | "--stats" => stats = true,
            "-h" | "--help" => help(),
            _ if path.is_none() => path = Some(arg),
            _ => usage(),
        }
    }
    // With no explicit file: ./TODO.md if it exists, otherwise show the help.
    let path = match path {
        Some(p) => p,
        None if Path::new(DEFAULT_FILE).is_file() => DEFAULT_FILE.to_string(),
        None => usage(),
    };

    // "-" reads from stdin, so `cat TODO.md | tod -` works.
    let content = if path == "-" {
        let mut s = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut s) {
            eprintln!("tod: stdin: {e}");
            std::process::exit(1);
        }
        s
    } else {
        match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tod: {path}: {e}");
                std::process::exit(1);
            }
        }
    };

    let stdout = io::stdout();
    let colored = unsafe { isatty(stdout.as_raw_fd()) == 1 };
    // Wrapping only happens towards a terminal: in a pipe the text stays one line per task.
    let width = if colored { term_cols() } else { 0 };
    let mut out = io::BufWriter::new(stdout.lock());

    let lines: Vec<&str> = content.lines().collect();

    // -s: counts only, always over the whole document (the -f filter would hide
    // completed tasks and skew the totals).
    if stats {
        let _ = print_stats(&lines, colored, &mut out);
        let _ = out.flush();
        return;
    }

    // -n is the strictest filter and wins over -f; with no flag only the fully
    // completed sections disappear.
    let shown: Vec<String> = if next {
        filter_next(&lines)
    } else if full {
        lines.iter().map(|s| s.to_string()).collect()
    } else {
        filter_done_sections(&lines)
    };

    for line in &shown {
        let color = color_for(line);
        for piece in wrap(line, width) {
            let res = if colored {
                writeln!(out, "{color}{piece}{RESET}")
            } else {
                writeln!(out, "{piece}")
            };
            // A broken pipe (e.g. `tod TODO.md | head`) is not an error worth reporting.
            if res.is_err() {
                return;
            }
        }
    }
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_wins_over_title() {
        assert_eq!(color_for("## Call 1970-01-01"), CYAN);
        assert_eq!(color_for("# LEGEND"), BLUE);
    }

    #[test]
    fn task_states() {
        assert_eq!(color_for("- [ ] to do"), WHITE);
        assert_eq!(color_for("- [.] in progress"), YELLOW);
        assert_eq!(color_for("- [-] done but not tested"), LIGHT_GREEN);
        assert_eq!(color_for("- [?] unclear task"), ORANGE);
        assert_eq!(color_for("- [~] on hold"), RED);
        assert_eq!(color_for("- [x] done and tested"), DARK_GREEN);
        assert_eq!(color_for("- [X] done and tested"), DARK_GREEN);
    }

    #[test]
    fn note_and_fallback() {
        assert_eq!(color_for("NOTE: an agent can never mark \"x\""), PINK);
        assert_eq!(color_for("plain text"), DIM);
        assert_eq!(color_for(""), DIM);
    }

    fn filtered(input: &str) -> String {
        let lines: Vec<&str> = input.lines().collect();
        filter_done_sections(&lines).join("\n")
    }

    fn nexted(input: &str) -> String {
        let lines: Vec<&str> = input.lines().collect();
        filter_next(&lines).join("\n")
    }

    #[test]
    fn next_drops_done_and_on_hold() {
        let out = nexted("## call\n- [ ] aaa\n- [x] bbb\n- [~] ccc\n- [.] ddd");
        assert!(out.contains("- [ ] aaa"));
        assert!(out.contains("- [.] ddd"));
        assert!(!out.contains("bbb"), "[x] non rimosso:\n{out}");
        assert!(!out.contains("ccc"), "[~] non rimosso:\n{out}");
    }

    #[test]
    fn next_drops_emptied_sections() {
        let out = nexted("## call 21/12\n- [x] aaa\n- [~] bbb\n## call 22/12\n- [ ] ccc");
        assert!(!out.contains("21/12"), "titolo vuoto stampato:\n{out}");
        assert!(out.contains("## call 22/12"));
        assert!(out.contains("- [ ] ccc"));
    }

    #[test]
    fn next_drops_legend_notes_and_prose() {
        let input = "# LEGEND\n- [ ] to do\n\nNOTE: qualcosa\nprosa libera\n\n## call\n- [ ] vero";
        let out = nexted(input);
        assert!(!out.contains("LEGEND"), "legenda tenuta:\n{out}");
        // The legend's "- [ ]" entries are examples, not tasks to do.
        assert!(!out.contains("to do"), "task della legenda tenuto:\n{out}");
        assert!(!out.contains("NOTE"), "NOTE tenuta:\n{out}");
        assert!(!out.contains("prosa"), "prosa tenuta:\n{out}");
        assert!(out.contains("## call") && out.contains("- [ ] vero"));
    }

    #[test]
    fn next_on_nothing_pending_is_empty() {
        assert_eq!(nexted("## call\n- [x] aaa\n- [~] bbb"), "");
    }

    #[test]
    fn next_keeps_unclear_and_untested() {
        // "- [-]" and "- [?]" are not closed: they stay.
        let out = nexted("## call\n- [-] aaa\n- [?] bbb");
        assert!(out.contains("aaa") && out.contains("bbb"));
    }

    #[test]
    fn counts_tasks_by_state() {
        let input = "## a\n- [ ] x\n- [ ] y\n- [.] z\n- [x] w\n- [~] v\n";
        let lines: Vec<&str> = input.lines().collect();
        // order: [ ] . - ? ~ x
        assert_eq!(count_states(&lines), [2, 1, 0, 0, 1, 1]);
    }

    #[test]
    fn stats_skip_the_legend() {
        // The legend lists one task per state: it must not enter the counts.
        let input = "# LEGEND — DO NOT EDIT\n- [ ] to do\n- [x] done\n\n## call\n- [ ] vero\n";
        let lines: Vec<&str> = input.lines().collect();
        assert_eq!(count_states(&lines), [1, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn stats_output_has_all_states_and_total() {
        let input = "## a\n- [ ] x\n- [x] y\n";
        let lines: Vec<&str> = input.lines().collect();
        let mut buf = Vec::new();
        print_stats(&lines, false, &mut buf).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert_eq!(out.lines().count(), STATES.len() + 1, "manca una riga:\n{out}");
        assert!(out.contains("to do"));
        assert!(out.contains("done and tested"));
        let last = out.lines().last().unwrap();
        assert!(last.contains('2') && last.contains("100.00%"), "totale errato: {last}");
    }

    #[test]
    fn stats_percentages_use_two_decimals() {
        // 1 out of 3 = 33.33%
        let input = "## a\n- [ ] x\n- [x] y\n- [x] z\n";
        let lines: Vec<&str> = input.lines().collect();
        let mut buf = Vec::new();
        print_stats(&lines, false, &mut buf).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("33.33%"), "percentuale to do errata:\n{out}");
        assert!(out.contains("66.67%"), "percentuale done errata:\n{out}");
    }

    #[test]
    fn stats_empty_file_has_no_nan() {
        let lines: Vec<&str> = Vec::new();
        let mut buf = Vec::new();
        print_stats(&lines, false, &mut buf).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(!out.contains("NaN"), "divisione 0/0 non gestita:\n{out}");
    }

    #[test]
    fn hides_fully_done_section() {
        let out = filtered("## call 21/12\n- [x] aaa\n- [x] bbb\n## call 22/12\n- [ ] ccc");
        assert!(!out.contains("21/12"), "sezione completata ancora presente:\n{out}");
        assert!(out.contains("22/12"));
        assert!(out.contains("- [ ] ccc"));
    }

    #[test]
    fn keeps_section_with_pending_task() {
        let out = filtered("## call\n- [x] aaa\n- [ ] bbb");
        assert!(out.contains("## call"));
        assert!(out.contains("- [x] aaa"));
    }

    #[test]
    fn on_hold_keeps_section_visible() {
        // "- [~]" does not count as completed: the section stays.
        let out = filtered("## call\n- [x] aaa\n- [~] bbb");
        assert!(out.contains("## call"));
    }

    #[test]
    fn keeps_sections_without_tasks() {
        // A prose-only section is not "completed": it must be shown.
        let out = filtered("## note\nsolo testo\n");
        assert!(out.contains("## note"));
        assert!(out.contains("solo testo"));
    }

    #[test]
    fn keeps_preamble_and_legend() {
        // The "#" title does not delimit sections: the legend (all [x]? no)
        // stays, and in any case the preamble before the first "##" is always shown.
        let input = "# LEGEND\n- [x] done and tested\n## call\n- [ ] aaa";
        let out = filtered(input);
        assert!(out.contains("# LEGEND"), "preambolo perso:\n{out}");
        assert!(out.contains("- [x] done and tested"));
    }

    #[test]
    fn hides_last_section_too() {
        let out = filtered("## a\n- [ ] x\n## b\n- [x] y");
        assert!(out.contains("## a"));
        assert!(!out.contains("## b"), "ultima sezione non filtrata:\n{out}");
    }

    #[test]
    fn continuation_indent_matches_marker() {
        assert_eq!(continuation_indent("- [.] task"), 6);
        assert_eq!(continuation_indent("- [ ] task"), 6);
        assert_eq!(continuation_indent("NOTE: nota"), 6);
        assert_eq!(continuation_indent("# titolo"), 2);
        assert_eq!(continuation_indent("## sezione"), 3);
        assert_eq!(continuation_indent("  - [x] nested"), 8);
        assert_eq!(continuation_indent("testo libero"), 0);
    }

    #[test]
    fn wrap_aligns_under_text() {
        let w = wrap("- [.] riga troppo lunga che deve andare a capo", 30);
        assert_eq!(w, vec!["- [.] riga troppo lunga che", "      deve andare a capo"]);
    }

    #[test]
    fn wrap_note_lines() {
        let w = wrap("NOTE: aaaaaaaaaa bbbbbbbbbb", 20);
        assert_eq!(w, vec!["NOTE: aaaaaaaaaa", "      bbbbbbbbbb"]);
    }

    #[test]
    fn wrap_short_line_untouched() {
        assert_eq!(wrap("- [ ] corta", 80), vec!["- [ ] corta"]);
    }

    #[test]
    fn wrap_disabled_when_width_unknown() {
        let long = "- [ ] ".to_string() + &"x ".repeat(60);
        assert_eq!(wrap(&long, 0), vec![long.clone()]);
    }

    #[test]
    fn wrap_preserves_leading_indent() {
        let w = wrap("  - [x] alfa beta gamma delta", 20);
        assert_eq!(w[0], "  - [x] alfa beta");
        assert!(w[1].starts_with(&" ".repeat(8)));
    }

    #[test]
    fn indentation_is_ignored() {
        assert_eq!(color_for("    - [x] nested done"), DARK_GREEN);
        assert_eq!(color_for("  ## indented section"), CYAN);
    }
}

//! Show a CSV file in the terminal as a table with aligned columns.
//!
//! The delimiter is guessed (`,` `;` tab `|`) unless given, quoted fields
//! follow RFC 4180, and files that are not UTF-8 are read as Latin-1 (what
//! Excel writes on Italian systems). The first row is the header, set off by a
//! `-` rule; columns holding only numbers are right-aligned. On a terminal the
//! table goes through `less -S`, so wide tables scroll sideways instead of
//! wrapping, unless `--fit` is given: then the cells wrap inside the terminal's
//! width (also under `watch`, which gives the child no terminal on stdout).

use std::io::{self, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

const USAGE: &str = "\
usage: csv [options] [file]
Show a CSV file (or stdin) as a table with aligned columns.

  -d, --delimiter C  field separator (default: guessed from , ; tab |)
  -c, --columns LIST show only these columns, 1-based, in this order:
                     e.g. 1-4,6,9 (open ranges too: 5- or -3)
  -w, --width N      cut cells longer than N characters
  -H, --no-header    the first row is data, not a header
  -f, --fit          wrap the cells (at spaces) so the table fits the terminal's
                     width; also under watch (width from the terminal, else $COLUMNS)
  -P, --no-pager     print straight to stdout, never through less
  -h, --help         show this help";

const CANDIDATES: [char; 4] = [',', ';', '\t', '|'];

struct Args {
    file: Option<String>,
    delimiter: Option<char>,
    columns: Option<Vec<Span>>,
    width: Option<usize>,
    header: bool,
    pager: bool,
    fit: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args { file: None, delimiter: None, columns: None, width: None, header: true, pager: true, fit: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| {
            inline.clone().or_else(|| it.next()).ok_or(format!("{name} needs a value"))
        };
        match flag.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-d" | "--delimiter" => args.delimiter = Some(delimiter(&value("--delimiter")?)?),
            "-c" | "--columns" => args.columns = Some(spans(&value("--columns")?)?),
            "-w" | "--width" => {
                let v = value("--width")?;
                let n: usize = v.parse().map_err(|_| format!("bad width: {v}"))?;
                args.width = (n > 0).then_some(n);
            }
            "-H" | "--no-header" => args.header = false,
            "-f" | "--fit" => args.fit = true,
            "-P" | "--no-pager" => args.pager = false,
            "-" => args.file = None,
            f if f.starts_with('-') => return Err(format!("unknown option: {f}")),
            _ if args.file.is_some() => return Err("only one file at a time".into()),
            _ => args.file = Some(arg),
        }
    }
    Ok(args)
}

/// A 1-based inclusive column range; `None` ends are open.
type Span = (Option<usize>, Option<usize>);

fn spans(list: &str) -> Result<Vec<Span>, String> {
    let index = |s: &str| -> Result<Option<usize>, String> {
        if s.is_empty() {
            return Ok(None);
        }
        match s.trim().parse::<usize>() {
            Ok(n) if n > 0 => Ok(Some(n)),
            _ => Err(format!("bad column: {s} (columns start at 1)")),
        }
    };
    list.split(',')
        .map(|part| match part.split_once('-') {
            Some((a, b)) if !(a.is_empty() && b.is_empty()) => Ok((index(a)?, index(b)?)),
            None if !part.is_empty() => index(part).map(|n| (n, n)),
            _ => Err(format!("bad column range: {part:?}")),
        })
        .collect()
}

/// 0-based indices picked by `spans` out of `cols` columns; past the end is skipped.
fn pick(spans: &[Span], cols: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for &(a, b) in spans {
        let (a, b) = (a.unwrap_or(1), b.unwrap_or(cols));
        if a <= b {
            out.extend(a - 1..b.min(cols));
        } else {
            out.extend((b - 1..a.min(cols)).rev());
        }
    }
    out
}

fn delimiter(s: &str) -> Result<char, String> {
    match s {
        "\\t" | "tab" => Ok('\t'),
        _ => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(format!("the delimiter must be one character: {s}")),
            }
        }
    }
}

/// UTF-8 when valid (minus a BOM), Latin-1 otherwise.
fn decode(bytes: Vec<u8>) -> String {
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    };
    text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text)
}

/// The candidate seen most often outside quotes in the first few lines.
fn guess_delimiter(text: &str) -> char {
    let mut counts = [0usize; CANDIDATES.len()];
    let (mut quoted, mut lines) = (false, 0);
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '\n' if !quoted => {
                lines += 1;
                if lines == 20 {
                    break;
                }
            }
            _ if !quoted => {
                if let Some(i) = CANDIDATES.iter().position(|&d| d == c) {
                    counts[i] += 1;
                }
            }
            _ => {}
        }
    }
    let best = (0..CANDIDATES.len()).max_by_key(|&i| (counts[i], usize::MAX - i)).unwrap();
    if counts[best] == 0 { ',' } else { CANDIDATES[best] }
}

/// RFC 4180 records: quoted fields may hold the delimiter, `""` and newlines.
fn parse(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field) = (Vec::new(), String::new());
    let (mut quoted, mut was_quoted) = (false, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() && !was_quoted => (quoted, was_quoted) = (true, true),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut field));
                was_quoted = false;
                rows.push(std::mem::take(&mut row));
            }
            _ if c == delim => {
                row.push(std::mem::take(&mut field));
                was_quoted = false;
            }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() || was_quoted {
        row.push(field);
        rows.push(row);
    }
    // Blank lines carry no data; dropping them keeps the table tight.
    rows.retain(|r| !(r.len() == 1 && r[0].is_empty()));
    rows
}

/// One display line per cell: line breaks become `↵`, tabs a space.
fn clean(cell: &str, width: Option<usize>) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut chars = cell.trim_end_matches(['\r', '\n']).chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => out.push('↵'),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    match width {
        Some(max) if display_width(&out) > max => {
            let mut cut = String::new();
            let mut w = 0;
            for c in out.chars() {
                let cw = char_width(c);
                if w + cw > max.saturating_sub(1) {
                    break;
                }
                w += cw;
                cut.push(c);
            }
            cut.push('…');
            cut
        }
        _ => out,
    }
}

/// Terminal columns taken by a character: 0 for combining marks, 2 for
/// East Asian wide characters and most emoji, 1 otherwise.
fn char_width(c: char) -> usize {
    match c as u32 {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Digits with optional sign, decimal/thousands separators, `%` or currency.
fn is_number(s: &str) -> bool {
    let s = s.trim();
    s.chars().any(|c| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_digit() || "+-.,%€$ eE".contains(c))
        && !s.contains("--")
}

/// The terminal's width in columns: asked of stdout, stderr, stdin or the
/// controlling terminal (a `watch` child has none on stdout), else `$COLUMNS`.
fn terminal_width() -> Option<usize> {
    use std::os::fd::AsRawFd;
    let ask = |fd: i32| {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        (unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0).then_some(ws.ws_col as usize)
    };
    [1, 2, 0]
        .into_iter()
        .find_map(ask)
        .or_else(|| std::fs::File::open("/dev/tty").ok().and_then(|f| ask(f.as_raw_fd())))
        .or_else(|| std::env::var("COLUMNS").ok().and_then(|c| c.trim().parse().ok()).filter(|&c| c > 0))
}

/// Column widths of at most `avail` cells in all: columns keep their natural
/// width up to a common cap, the widest ones are cut down to it.
fn fit_widths(natural: &[usize], avail: usize) -> Vec<usize> {
    const MIN: usize = 4;
    if natural.iter().sum::<usize>() <= avail {
        return natural.to_vec();
    }
    let total = |cap: usize| natural.iter().map(|&w| w.min(cap)).sum::<usize>();
    let mut cap = natural.iter().copied().max().unwrap_or(0);
    while cap > MIN && total(cap) > avail {
        cap -= 1;
    }
    let mut widths: Vec<usize> = natural.iter().map(|&w| w.min(cap)).collect();
    // What the cap leaves over goes to the columns that were cut, widest first.
    let mut spare = avail.saturating_sub(widths.iter().sum());
    let mut cut: Vec<usize> = (0..natural.len()).filter(|&i| natural[i] > widths[i]).collect();
    cut.sort_by_key(|&i| std::cmp::Reverse(natural[i]));
    for i in cut {
        if spare == 0 {
            break;
        }
        widths[i] += 1;
        spare -= 1;
    }
    widths
}

/// A cell as lines of at most `width` columns: broken at spaces, a word longer
/// than a line is split.
fn wrap_cell(cell: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    let mut flush = |line: &mut String, used: &mut usize| {
        lines.push(std::mem::take(line).trim_end().to_string());
        *used = 0;
    };
    for word in cell.split(' ') {
        let w = display_width(word);
        if used > 0 && used + 1 + w > width {
            flush(&mut line, &mut used);
        }
        if used > 0 {
            line.push(' ');
            used += 1;
        }
        for c in word.chars() {
            let cw = char_width(c);
            if used + cw > width && used > 0 {
                flush(&mut line, &mut used);
            }
            line.push(c);
            used += cw;
        }
    }
    flush(&mut line, &mut used);
    lines
}

fn render(rows: &[Vec<String>], header: bool, bold: bool, fit: Option<usize>) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0; cols];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(display_width(cell));
        }
    }
    if let Some(total) = fit {
        // Each column costs its width and three more ("| " and " "), plus the last bar.
        let avail = total.saturating_sub(1 + 3 * cols);
        widths = fit_widths(&widths, avail.max(cols));
    }
    let body = if header { rows.get(1..).unwrap_or(&[]) } else { rows };
    let numeric: Vec<bool> = (0..cols)
        .map(|i| {
            let mut cells = body.iter().filter_map(|r| r.get(i)).filter(|c| !c.trim().is_empty());
            let first = cells.next();
            first.is_some_and(|c| is_number(c)) && cells.all(|c| is_number(c))
        })
        .collect();

    let mut out = String::new();
    let line = |out: &mut String, row: &[String], strong: bool| {
        let cells: Vec<Vec<String>> = (0..cols).map(|i| wrap_cell(row.get(i).map(String::as_str).unwrap_or(""), widths[i])).collect();
        let height = if fit.is_some() { cells.iter().map(Vec::len).max().unwrap_or(1) } else { 1 };
        for n in 0..height {
            out.push('|');
            for i in 0..cols {
                let cell = if fit.is_some() {
                    cells[i].get(n).map(String::as_str).unwrap_or("")
                } else {
                    row.get(i).map(String::as_str).unwrap_or("")
                };
                let pad = " ".repeat(widths[i].saturating_sub(display_width(cell)));
                let text = if strong && !cell.is_empty() { format!("\x1b[1m{cell}\x1b[0m") } else { cell.to_string() };
                if numeric[i] && !strong {
                    out.push_str(&format!(" {pad}{text} |"));
                } else {
                    out.push_str(&format!(" {text}{pad} |"));
                }
            }
            out.push('\n');
        }
    };
    for (n, row) in rows.iter().enumerate() {
        line(&mut out, row, bold && header && n == 0);
        if header && n == 0 {
            out.push('|');
            for w in &widths {
                out.push_str(&"-".repeat(w + 2));
                out.push('|');
            }
            out.push('\n');
        }
    }
    out
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let bytes = match &args.file {
        Some(path) => std::fs::read(path).map_err(|e| format!("{path}: {e}"))?,
        None => {
            if io::stdin().is_terminal() {
                return Err(format!("no file given\n{USAGE}"));
            }
            let mut buf = Vec::new();
            io::stdin().read_to_end(&mut buf).map_err(|e| format!("stdin: {e}"))?;
            buf
        }
    };
    let text = decode(bytes);
    let is_tsv = args.file.as_deref().is_some_and(|f| f.to_lowercase().ends_with(".tsv"));
    let delim = args.delimiter.unwrap_or_else(|| if is_tsv { '\t' } else { guess_delimiter(&text) });
    let mut rows: Vec<Vec<String>> = parse(&text, delim)
        .iter()
        .map(|r| r.iter().map(|c| clean(c, args.width)).collect())
        .collect();
    if let Some(spans) = &args.columns {
        let keep = pick(spans, rows.iter().map(Vec::len).max().unwrap_or(0));
        for row in &mut rows {
            *row = keep.iter().map(|&i| row.get(i).cloned().unwrap_or_default()).collect();
        }
    }
    if rows.is_empty() {
        return Ok(());
    }

    let tty = io::stdout().is_terminal();
    let fit = args.fit.then(|| terminal_width().unwrap_or(80));
    let table = render(&rows, args.header, tty, fit);
    if tty && args.pager {
        let pager = Command::new("less").args(["-SRFX"]).stdin(Stdio::piped()).spawn();
        if let Ok(mut child) = pager {
            // A closed pipe only means the user quit less early.
            let _ = child.stdin.take().unwrap().write_all(table.as_bytes());
            let _ = child.wait();
            return Ok(());
        }
    }
    let mut stdout = io::stdout().lock();
    match stdout.write_all(table.as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(format!("stdout: {e}")),
        _ => Ok(()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("csv: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_fields_keep_delimiters_quotes_and_newlines() {
        let rows = parse("a,\"b,c\",\"say \"\"hi\"\"\"\r\n1,\"two\nlines\",3\r\n", ',');
        assert_eq!(rows, vec![vec!["a", "b,c", "say \"hi\""], vec!["1", "two\nlines", "3"]]);
    }

    #[test]
    fn last_line_without_newline_and_blank_lines() {
        assert_eq!(parse("a;b\n\nc;d", ';'), vec![vec!["a", "b"], vec!["c", "d"]]);
    }

    #[test]
    fn guesses_semicolon_over_decimal_commas() {
        assert_eq!(guess_delimiter("nome;prezzo;qta\nmela;1,50;3\npera;2,10;4\n"), ';');
        assert_eq!(guess_delimiter("a\tb\n1\t2\n"), '\t');
        assert_eq!(guess_delimiter("solo\n"), ',');
    }

    #[test]
    fn latin1_fallback_and_bom() {
        assert_eq!(decode(vec![b'c', b'a', b'f', 0xE8]), "cafè");
        assert_eq!(decode("\u{feff}x".as_bytes().to_vec()), "x");
    }

    #[test]
    fn renders_aligned_with_header_rule_and_right_aligned_numbers() {
        let rows = vec![
            vec!["name".to_string(), "qty".to_string()],
            vec!["apple".to_string(), "3".to_string()],
            vec!["fig".to_string(), "120".to_string()],
        ];
        let expected = "\
| name  | qty |
|-------|-----|
| apple |   3 |
| fig   | 120 |
";
        assert_eq!(render(&rows, true, false, None), expected);
    }

    #[test]
    fn fit_wraps_cells_to_the_width_and_keeps_the_table_inside_it() {
        let rows = vec![
            vec!["id".to_string(), "description".to_string()],
            vec!["1".to_string(), "a long description that needs several lines".to_string()],
            vec!["22".to_string(), "short".to_string()],
        ];
        let table = render(&rows, true, false, Some(24));
        assert!(table.lines().all(|l| display_width(l) <= 24), "{table}");
        assert!(table.lines().count() > 4, "wrapped over several lines: {table}");
        // Nothing was lost: the words are all there, in order.
        let words: Vec<&str> = table.lines().skip(2).flat_map(|l| l.split('|')).flat_map(str::split_whitespace).collect();
        let text = words.join(" ");
        assert!(text.contains("long") && text.contains("several") && text.contains("lines") && text.contains("short"), "{text}");
        // A table that already fits is unchanged.
        assert_eq!(render(&rows, true, false, Some(200)), render(&rows, true, false, None));
    }

    #[test]
    fn widths_are_cut_from_the_widest_and_words_are_split_when_they_do_not_fit() {
        assert_eq!(fit_widths(&[3, 30, 10], 30).len(), 3);
        assert!(fit_widths(&[3, 30, 10], 30).iter().sum::<usize>() <= 30);
        assert_eq!(fit_widths(&[3, 5], 20), vec![3, 5]);
        assert_eq!(wrap_cell("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap_cell("uno due tre", 7), vec!["uno due", "tre"]);
        assert_eq!(wrap_cell("", 5), vec![""]);
    }

    #[test]
    fn ragged_rows_are_padded() {
        let rows = vec![vec!["a".to_string()], vec!["b".to_string(), "c".to_string()]];
        assert_eq!(render(&rows, false, false, None), "| a |   |\n| b | c |\n");
    }

    #[test]
    fn column_lists() {
        assert_eq!(pick(&spans("1-4,6,9").unwrap(), 10), vec![0, 1, 2, 3, 5, 8]);
        assert_eq!(pick(&spans("8-,-2").unwrap(), 9), vec![7, 8, 0, 1]);
        assert_eq!(pick(&spans("3-1,20").unwrap(), 5), vec![2, 1, 0]);
        assert!(spans("0").is_err() && spans("1,,2").is_err() && spans("-").is_err());
    }

    #[test]
    fn cells_are_flattened_and_cut() {
        assert_eq!(clean("one\ntwo\tthree", None), "one↵two three");
        assert_eq!(clean("abcdefgh", Some(5)), "abcd…");
        assert_eq!(display_width("日本"), 4);
    }
}

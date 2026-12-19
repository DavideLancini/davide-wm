//! A light Markdown reading of a note's body, laid out in terminal cells for
//! the window to draw: headings, bold, italic, inline code, links (and bare
//! addresses), bullet, numbered and checklist items, quotes, rules and fenced
//! code. Every source line stays a line (a note is not an essay: its line
//! breaks are meant), wrapped to the width.

use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

/// A piece of a line in one style.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Heading(u8),
    Code,
    Quote,
    Rule,
    Blank,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Marker {
    Bullet,
    Number(String),
    Check(bool),
}

/// Cells the marker takes with its space after.
pub fn marker_width(m: &Marker) -> usize {
    match m {
        Marker::Bullet => 2,
        Marker::Check(_) => 3,
        Marker::Number(n) => n.chars().count() + 1,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// Cells from the left to the marker (or to the text).
    pub indent: usize,
    /// On the first line of an item only; the text of its other lines starts
    /// where the first one's does.
    pub marker: Option<Marker>,
    /// Where the text starts, in cells.
    pub text_at: usize,
    pub runs: Vec<Run>,
    /// The body's line this comes from (to flip a checkbox).
    pub src: usize,
}

struct Atom {
    c: char,
    style: Style,
    link: Option<usize>,
}

fn is_url_start(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// The text of a line as atoms in their styles, and the addresses linked.
fn inline(s: &str) -> (Vec<Atom>, Vec<String>) {
    let chars: Vec<char> = s.chars().collect();
    let mut atoms = Vec::new();
    let mut links: Vec<String> = Vec::new();
    let (mut bold, mut italic) = (false, false);
    let mut i = 0;
    let find = |from: usize, pat: &[char]| (from..chars.len().saturating_sub(pat.len() - 1)).find(|&k| chars[k..k + pat.len()] == *pat);
    let push = |atoms: &mut Vec<Atom>, c: char, bold: bool, italic: bool, code: bool, link: Option<usize>| atoms.push(Atom { c, style: Style { bold, italic, code }, link });
    while i < chars.len() {
        let c = chars[i];
        let prev = if i == 0 { ' ' } else { chars[i - 1] };
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        if c == '`' {
            if let Some(end) = find(i + 1, &['`']).filter(|e| *e > i + 1) {
                for &c in &chars[i + 1..end] {
                    push(&mut atoms, c, bold, italic, true, None);
                }
                i = end + 1;
                continue;
            }
        } else if c == '[' {
            if let Some(mid) = find(i + 1, &[']', '(']) {
                if let Some(end) = find(mid + 2, &[')']) {
                    let url: String = chars[mid + 2..end].iter().collect();
                    links.push(url.trim().to_string());
                    for &c in &chars[i + 1..mid] {
                        push(&mut atoms, c, bold, italic, false, Some(links.len() - 1));
                    }
                    i = end + 1;
                    continue;
                }
            }
        } else if (c == '*' && next == '*') || (c == '_' && next == '_' && !prev.is_alphanumeric()) {
            let pat = [c, c];
            if bold || (!chars.get(i + 2).is_none_or(|n| n.is_whitespace()) && find(i + 2, &pat).is_some()) {
                bold = !bold;
                i += 2;
                continue;
            }
        } else if matches!(c, '*' | '_') && !italic && !next.is_whitespace() && !prev.is_alphanumeric() && find(i + 1, &[c]).is_some_and(|e| e > i + 1 && !chars[e - 1].is_whitespace() && (c == '*' || !chars.get(e + 1).is_some_and(|n| n.is_alphanumeric()))) {
            italic = true;
            i += 1;
            continue;
        } else if matches!(c, '*' | '_') && italic && !prev.is_whitespace() && (c == '*' || !next.is_alphanumeric()) {
            italic = false;
            i += 1;
            continue;
        } else if c == 'h' && (i == 0 || prev.is_whitespace() || prev == '(') && is_url_start(&chars[i..].iter().take(8).collect::<String>()) {
            let mut end = i;
            while end < chars.len() && !chars[end].is_whitespace() {
                end += 1;
            }
            while end > i && matches!(chars[end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | '>') {
                end -= 1;
            }
            links.push(chars[i..end].iter().collect());
            for &c in &chars[i..end] {
                push(&mut atoms, c, bold, italic, false, Some(links.len() - 1));
            }
            i = end;
            continue;
        }
        push(&mut atoms, c, bold, italic, false, None);
        i += 1;
    }
    (atoms, links)
}

/// Atoms broken into lines of at most `room` cells, at spaces where there is
/// one.
fn wrap(atoms: &[Atom], room: usize) -> Vec<&[Atom]> {
    let room = room.max(1);
    let mut lines = Vec::new();
    let (mut start, mut width, mut brk) = (0, 0, None);
    let mut i = 0;
    while i < atoms.len() {
        let w = atoms[i].c.width().unwrap_or(0);
        if width + w > room && i > start {
            match brk.filter(|b| *b > start) {
                Some(b) => {
                    lines.push(&atoms[start..b]);
                    start = b;
                }
                None => {
                    lines.push(&atoms[start..i]);
                    start = i;
                }
            }
            while start < atoms.len() && atoms[start].c == ' ' && start < i {
                start += 1;
            }
            (i, width, brk) = (start, 0, None);
            continue;
        }
        width += w;
        i += 1;
        if atoms[i - 1].c == ' ' {
            brk = Some(i);
        }
    }
    lines.push(&atoms[start..]);
    lines
}

fn runs(atoms: &[Atom], links: &[String]) -> Vec<Run> {
    let end = atoms.iter().rposition(|a| a.c != ' ').map_or(0, |p| p + 1);
    let mut out: Vec<Run> = Vec::new();
    for a in &atoms[..end] {
        let link = a.link.map(|k| links[k].clone());
        match out.last_mut() {
            Some(r) if r.style == a.style && r.link == link => r.text.push(a.c),
            _ => out.push(Run { text: a.c.to_string(), style: a.style, link }),
        }
    }
    out
}

fn list_item(line: &str) -> Option<(usize, Marker, &str)> {
    let t = line.trim_start();
    let indent = (line.len() - t.len()).min(12) / 2 * 2;
    for b in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(b) {
            for (mark, on) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
                if let Some(text) = rest.strip_prefix(mark) {
                    return Some((indent, Marker::Check(on), text));
                }
            }
            if rest.trim() == "[ ]" || rest.trim() == "[x]" {
                return Some((indent, Marker::Check(rest.trim() == "[x]"), ""));
            }
            return Some((indent, Marker::Bullet, rest));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let rest = &t[digits..];
        if let Some(text) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((indent, Marker::Number(format!("{}.", &t[..digits])), text));
        }
    }
    None
}

fn is_rule(t: &str) -> bool {
    let t = t.trim();
    t.len() >= 3 && ['-', '*', '_'].iter().any(|c| t.chars().all(|x| x == *c || x == ' ') && t.chars().filter(|x| x == c).count() >= 3)
}

/// The body in lines of at most `cols` cells.
pub fn layout(body: &str, cols: usize) -> Vec<Line> {
    let cols = cols.max(8);
    let mut out: Vec<Line> = Vec::new();
    let mut fenced = false;
    for (src, line) in body.lines().enumerate() {
        let line = line.trim_end();
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let blank = |out: &mut Vec<Line>| {
            if out.last().is_some_and(|l| l.kind != Kind::Blank) {
                out.push(Line { kind: Kind::Blank, indent: 0, marker: None, text_at: 0, runs: Vec::new(), src });
            }
        };
        if fenced {
            let atoms: Vec<Atom> = line.chars().map(|c| Atom { c, style: Style { code: true, ..Style::default() }, link: None }).collect();
            for piece in wrap(&atoms, cols - 2) {
                let r = runs(piece, &[]);
                out.push(Line { kind: Kind::Code, indent: 0, marker: None, text_at: 1, runs: r, src });
            }
            if atoms.is_empty() {
                out.push(Line { kind: Kind::Code, indent: 0, marker: None, text_at: 1, runs: Vec::new(), src });
            }
            continue;
        }
        if t.is_empty() {
            blank(&mut out);
            continue;
        }
        let (kind, indent, marker, text) = if is_rule(t) {
            out.push(Line { kind: Kind::Rule, indent: 0, marker: None, text_at: 0, runs: Vec::new(), src });
            continue;
        } else if let Some(h) = t.strip_prefix('#').map(|_| t.chars().take_while(|c| *c == '#').count()).filter(|n| *n <= 6 && t[*n..].starts_with(' ')) {
            (Kind::Heading(h as u8), 0, None, t[h..].trim().trim_end_matches('#').trim_end())
        } else if let Some(q) = t.strip_prefix('>') {
            (Kind::Quote, 0, None, q.trim_start())
        } else if let Some((i, m, text)) = list_item(line) {
            (Kind::Text, i, Some(m), text)
        } else {
            (Kind::Text, 0, None, t)
        };
        let text_at = indent + marker.as_ref().map_or(0, marker_width) + if kind == Kind::Quote { 2 } else { 0 };
        let (atoms, links) = inline(text);
        for (k, piece) in wrap(&atoms, cols.saturating_sub(text_at)).into_iter().enumerate() {
            out.push(Line { kind, indent, marker: if k == 0 { marker.clone() } else { None }, text_at, runs: runs(piece, &links), src });
        }
    }
    while out.last().is_some_and(|l| l.kind == Kind::Blank) {
        out.pop();
    }
    out
}

/// The body without its marks: what to paste somewhere that does not read
/// Markdown.
pub fn plain(body: &str) -> String {
    let mut out = String::new();
    for l in layout(body, 10_000) {
        out.push_str(&" ".repeat(l.indent));
        match &l.marker {
            Some(Marker::Bullet) => out.push_str("- "),
            Some(Marker::Number(n)) => out.push_str(&format!("{n} ")),
            Some(Marker::Check(on)) => out.push_str(if *on { "[x] " } else { "[ ] " }),
            None => {}
        }
        for r in &l.runs {
            out.push_str(&r.text);
            if let Some(url) = r.link.as_ref().filter(|u| **u != r.text) {
                out.push_str(&format!(" ({url})"));
            }
        }
        out.push('\n');
    }
    out.trim_end().to_string() + "\n"
}

/// The body with the checkbox on line `src` flipped.
pub fn toggle_check(body: &str, src: usize) -> String {
    let mut lines: Vec<String> = body.split('\n').map(str::to_string).collect();
    if let Some(l) = lines.get_mut(src) {
        if let Some(at) = l.find("[ ]") {
            l.replace_range(at..at + 3, "[x]");
        } else if let Some(at) = l.find("[x]").or_else(|| l.find("[X]")) {
            l.replace_range(at..at + 3, "[ ]");
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(body: &str, cols: usize) -> Vec<String> {
        layout(body, cols).iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect()).collect()
    }

    fn run(text: &str, bold: bool, italic: bool) -> Run {
        Run { text: text.into(), style: Style { bold, italic, code: false }, link: None }
    }

    #[test]
    fn inline_styles_links_and_code() {
        let l = &layout("a **forte** e *corsivo* e `codice` e [sito](https://x.it/a) o https://y.it.", 80)[0];
        assert_eq!(l.runs[0], run("a ", false, false));
        assert_eq!(l.runs[1], run("forte", true, false));
        assert_eq!(l.runs[3], run("corsivo", false, true));
        assert!(l.runs[5].style.code && l.runs[5].text == "codice");
        let links: Vec<_> = l.runs.iter().filter_map(|r| r.link.clone().map(|u| (r.text.clone(), u))).collect();
        assert_eq!(links, vec![("sito".to_string(), "https://x.it/a".to_string()), ("https://y.it".to_string(), "https://y.it".to_string())]);
        let snake = &layout("un_nome_di_variabile e 2*3*4", 80)[0];
        assert_eq!(snake.runs.len(), 1);
    }

    #[test]
    fn blocks() {
        let body = "# Titolo\n\n- uno\n  - due\n1. primo\n- [ ] da fare\n- [x] fatto\n> citazione\n---\n```\nlet x = 1;\n```\nfine";
        let l = layout(body, 40);
        assert_eq!(l[0].kind, Kind::Heading(1));
        assert_eq!(l[1].kind, Kind::Blank);
        assert_eq!((l[2].marker.clone(), l[2].indent), (Some(Marker::Bullet), 0));
        assert_eq!((l[3].marker.clone(), l[3].indent, l[3].text_at), (Some(Marker::Bullet), 2, 4));
        assert_eq!(l[4].marker, Some(Marker::Number("1.".into())));
        assert_eq!((l[5].marker.clone(), l[5].src), (Some(Marker::Check(false)), 5));
        assert_eq!(l[6].marker, Some(Marker::Check(true)));
        assert_eq!(l[7].kind, Kind::Quote);
        assert_eq!(l[8].kind, Kind::Rule);
        assert_eq!((l[9].kind, l[9].runs[0].text.as_str()), (Kind::Code, "let x = 1;"));
        assert_eq!(l[10].runs[0].text, "fine");
    }

    #[test]
    fn long_lines_wrap_under_their_marker() {
        assert_eq!(texts("- uno due tre quattro cinque", 16), ["uno due tre", "quattro cinque"]);
        let l = layout("- uno due tre quattro cinque", 16);
        assert!(l[0].marker.is_some() && l[1].marker.is_none() && l[1].text_at == 2);
        assert_eq!(texts("abcdefghijkl", 8), ["abcdefgh", "ijkl"]);
    }

    #[test]
    fn plain_text_and_checkboxes() {
        assert_eq!(plain("# T\n**b** [x](http://a.it)\n- [ ] k\n- i\n\n\n```\nc\n```\n"), "T\nb x (http://a.it)\n[ ] k\n- i\n\nc\n");
        assert_eq!(toggle_check("a\n- [ ] b\n- [x] c", 1), "a\n- [x] b\n- [x] c");
        assert_eq!(toggle_check("a\n- [ ] b\n- [x] c", 2), "a\n- [ ] b\n- [ ] c");
    }
}

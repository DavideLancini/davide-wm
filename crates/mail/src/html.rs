//! HTML mail as text: a tolerant converter that never loads anything. Tags
//! become line breaks, bullets and quote marks; scripts, styles and the head
//! vanish; links show their address; images show their alternative text;
//! entities are decoded.

fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let v = match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(v);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "euro" => '\u{20ac}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "hellip" => '\u{2026}',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "bull" => '\u{2022}',
        "middot" => '\u{b7}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "agrave" => '\u{e0}',
        "egrave" => '\u{e8}',
        "eacute" => '\u{e9}',
        "igrave" => '\u{ec}',
        "ograve" => '\u{f2}',
        "ugrave" => '\u{f9}',
        "Egrave" => '\u{c8}',
        "Eacute" => '\u{c9}',
        "ccedil" => '\u{e7}',
        "ouml" => '\u{f6}',
        "uuml" => '\u{fc}',
        "auml" => '\u{e4}',
        "szlig" => '\u{df}',
        _ => return None,
    })
}

pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find(';').filter(|&e| e <= 10).and_then(|e| entity(&tail[..e]).map(|c| (c, e))) {
            Some((c, e)) => {
                out.push(c);
                rest = &tail[e + 1..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of attribute `name` in a tag's text.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = tag[at + name.len()..].trim_start();
        let Some(rest) = rest.strip_prefix('=').filter(|_| before_ok) else { continue };
        let rest = rest.trim_start();
        let v = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
            _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or(""),
        };
        return Some(decode_entities(v));
    }
    None
}

const BLOCKS: [&str; 24] = ["p", "div", "tr", "table", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "header", "footer", "pre", "address", "form", "center", "dl", "dd", "dt", "hr"];

pub fn to_text(html: &str) -> String {
    let mut out = String::new();
    let mut href: Vec<Option<String>> = Vec::new();
    let mut quote = 0usize;
    let mut pre = false;
    let mut skip: Option<String> = None;
    let mut rest = html;
    let newline = |out: &mut String, quote: usize, n: usize| {
        let trimmed = out.trim_end_matches([' ', '\t']).len();
        out.truncate(trimmed);
        let have = out.chars().rev().take_while(|c| *c == '\n').count();
        if out.is_empty() {
            return;
        }
        for _ in have..n {
            out.push('\n');
        }
        if quote > 0 {
            out.push_str(&"> ".repeat(quote));
        }
    };
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if skip.is_none() {
                push_text(&mut out, rest, pre);
            }
            break;
        };
        if skip.is_none() {
            push_text(&mut out, &rest[..lt], pre);
        }
        rest = &rest[lt..];
        if let Some(c) = rest.strip_prefix("<!--") {
            rest = c.find("-->").map_or("", |e| &c[e + 3..]);
            continue;
        }
        let Some(gt) = rest.find('>') else {
            if skip.is_none() {
                push_text(&mut out, rest, pre);
            }
            break;
        };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        if let Some(s) = &skip {
            if closing && *s == name {
                skip = None;
            }
            continue;
        }
        match (name.as_str(), closing) {
            ("script" | "style" | "head" | "title" | "template", false) => skip = Some(name),
            ("br", _) => newline(&mut out, quote, 1),
            ("li", false) => {
                newline(&mut out, quote, 1);
                out.push_str("\u{2022} ");
            }
            ("blockquote", false) => {
                quote += 1;
                newline(&mut out, quote, 1);
            }
            ("blockquote", true) => {
                quote = quote.saturating_sub(1);
                newline(&mut out, quote, 1);
            }
            ("pre", false) => {
                pre = true;
                newline(&mut out, quote, 1);
            }
            ("pre", true) => {
                pre = false;
                newline(&mut out, quote, 1);
            }
            ("td" | "th", true) => out.push_str("  "),
            ("a", false) => href.push(attr(tag, "href")),
            ("a", true) => {
                if let Some(Some(url)) = href.pop() {
                    let shown_text = out.rsplit('\n').next().unwrap_or("");
                    if (url.starts_with("http://") || url.starts_with("https://")) && !shown_text.contains(&url) {
                        out.push_str(&format!(" ({url})"));
                    }
                }
            }
            ("img", false) => {
                let alt = attr(tag, "alt").unwrap_or_default();
                if !alt.trim().is_empty() {
                    out.push_str(&format!("[{}]", alt.trim()));
                }
            }
            (n, _) if BLOCKS.contains(&n) => newline(&mut out, quote, if matches!(n, "p" | "h1" | "h2" | "h3" | "table" | "ul" | "ol") { 2 } else { 1 }),
            _ => {}
        }
    }
    let lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    let mut text = String::new();
    let mut blank = 0;
    for l in lines {
        if l.trim_start_matches(['>', ' ']).is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        text.push_str(if l.trim_start_matches(['>', ' ']).is_empty() { "" } else { l });
        text.push('\n');
    }
    text.trim().to_string()
}

fn push_text(out: &mut String, raw: &str, pre: bool) {
    let s = decode_entities(raw);
    if pre {
        out.push_str(&s.replace("\r\n", "\n"));
        return;
    }
    let mut last_space = out.ends_with([' ', '\n']) || out.is_empty();
    for c in s.chars() {
        if c.is_whitespace() || c == '\u{200c}' || c == '\u{200b}' || c == '\u{ad}' {
            if !last_space && !matches!(c, '\u{200c}' | '\u{200b}' | '\u{ad}') {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(c);
            last_space = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_lists_links_and_quotes() {
        let t = to_text("<html><head><title>x</title><style>p{color:red}</style></head><body><h1>Titolo</h1><p>Uno &amp; due&nbsp;tre<br>a capo</p><ul><li>mela</li><li>pera</li></ul><p><a href=\"https://x.it/a?b=1&amp;c=2\">il link</a> <a href=\"https://y.it\">https://y.it</a></p><blockquote>citato<blockquote>due volte</blockquote></blockquote><img src=\"http://tracker/p.gif\" alt=\"\"><img src=cid:1 alt=\"Logo\"></body></html>");
        assert_eq!(t, "Titolo\n\nUno & due tre\na capo\n\n\u{2022} mela\n\u{2022} pera\n\nil link (https://x.it/a?b=1&c=2) https://y.it\n\n> citato\n> > due volte\n\n[Logo]".replace("\n\n\n", "\n\n"), "{t:?}");
    }

    #[test]
    fn tables_comments_and_broken_markup() {
        let t = to_text("<!-- hidden --><table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table><p>1 &lt; 2 &#8364; &#x41; &unknown; <b>forte");
        assert!(t.contains("a  b") && t.contains("c  d"), "{t:?}");
        assert!(t.contains("1 < 2 \u{20ac} A &unknown; forte") && !t.contains("hidden"), "{t:?}");
    }

    #[test]
    fn nothing_is_ever_loaded_or_run() {
        let t = to_text("<script>fetch('http://evil')</script><iframe src=\"http://evil\"></iframe><img src=\"http://tracker/p.gif\"><link rel=stylesheet href=\"http://evil/c.css\">ok");
        assert_eq!(t, "ok");
    }

    #[test]
    fn pre_keeps_its_lines() {
        assert_eq!(to_text("<pre>a  b\n  c</pre>"), "a  b\n  c");
    }
}

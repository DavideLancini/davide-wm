//! A note: one Markdown file. The title, the tags and the pin are read from
//! it, never kept anywhere else, so any other program can edit the folder.

use std::path::Path;

/// A note as the file holds it, split in its front matter (kept verbatim,
/// out of the editor's way) and its body.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// Relative to the notes folder (or to the trash), `/` separated.
    pub path: String,
    /// The `---` block at the top with its delimiters, or empty.
    pub front: String,
    pub body: String,
    pub title: String,
    /// Lowercase, sorted: `#words` of the body and `tags:` of the front matter.
    pub tags: Vec<String>,
    pub pinned: bool,
    pub created: i64,
    pub modified: i64,
    /// Of the file's bytes as read: what a save compares to find a change made
    /// meanwhile by someone else.
    pub hash: u64,
}

/// FNV-1a: stable, and enough to tell two versions of a file apart.
pub fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// Splits a file into front matter and body.
pub fn split_front(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n") else { return ("", text) };
    let mut at = 4;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return (&text[..at], &text[at..]);
        }
    }
    ("", text)
}

fn front_value<'a>(front: &'a str, key: &str) -> Option<&'a str> {
    front.lines().skip(1).find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(|v| v.trim())
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner;
        }
    }
    s
}

/// The title a line gives: its text without heading, quote and list marks.
fn line_title(line: &str) -> String {
    let mut t = line.trim().trim_start_matches('#').trim_start();
    if let Some(rest) = ["> ", "- [ ] ", "- [x] ", "- [X] ", "- ", "* "].iter().find_map(|p| t.strip_prefix(p)) {
        t = rest.trim_start();
    }
    t.trim_end_matches('#').trim().replace("**", "").replace('`', "")
}

fn front_tags(front: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_list = false;
    for l in front.lines().skip(1) {
        let (key, rest) = l.split_once(':').map_or(("", l), |(k, v)| (k.trim(), v));
        if in_list && l.trim_start().starts_with("- ") {
            out.push(unquote(l.trim_start()[2..].trim()).to_string());
            continue;
        }
        in_list = matches!(key, "tags" | "tag") && rest.trim().is_empty();
        if matches!(key, "tags" | "tag") {
            let v = rest.trim().trim_start_matches('[').trim_end_matches(']');
            out.extend(v.split([',', ' ']).map(|t| unquote(t).to_string()));
        }
    }
    out.into_iter().map(|t| t.trim_start_matches('#').to_lowercase()).filter(|t| !t.is_empty()).collect()
}

/// `#tag` words of Markdown text, outside code.
pub fn body_tags(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in body.lines() {
        let l = line.trim_start();
        if l.starts_with("```") || l.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut code = false;
        let mut prev = ' ';
        let mut chars = line.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c == '`' {
                code = !code;
            } else if c == '#' && !code && prev.is_whitespace() {
                let word: String = line[i + 1..].chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/')).collect();
                if word.chars().any(char::is_alphabetic) {
                    out.push(word.trim_end_matches(['-', '/']).to_lowercase());
                }
            }
            prev = c;
        }
    }
    out
}

impl Note {
    /// Reads `raw`, the content of the file at `path`.
    pub fn parse(path: &str, raw: &str, created: i64, modified: i64) -> Note {
        let text = raw.replace("\r\n", "\n");
        let (front, body) = split_front(&text);
        let title = front_value(front, "title").map(|t| unquote(t).to_string()).filter(|t| !t.is_empty()).or_else(|| body.lines().find(|l| !l.trim().is_empty()).map(line_title)).filter(|t| !t.is_empty()).unwrap_or_else(|| stem(path));
        let mut tags = front_tags(front);
        tags.extend(body_tags(body));
        tags.sort();
        tags.dedup();
        let pinned = front_value(front, "pinned").is_some_and(|v| matches!(v, "true" | "yes" | "1"));
        Note { path: path.to_string(), front: front.to_string(), body: body.to_string(), title, tags, pinned, created, modified, hash: hash(raw.as_bytes()) }
    }

    /// The file's text.
    pub fn text(&self) -> String {
        format!("{}{}", self.front, self.body)
    }

    /// The notebook: the folder it is in, `""` at the top.
    pub fn notebook(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(d, _)| d)
    }

    /// The first line of text after the title, for the list.
    pub fn preview(&self) -> String {
        let mut lines = self.body.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = lines.next().unwrap_or("");
        let from_front = !self.front.is_empty() && front_value(&self.front, "title").is_some();
        let skip_first = !from_front && line_title(first) == self.title;
        let line = if skip_first { lines.next() } else { Some(first) };
        line.map(|l| crate::markdown::plain(l.trim_start_matches('#')).trim().to_string()).unwrap_or_default()
    }
}

/// The file name without folder and extension.
pub fn stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    Path::new(name).file_stem().map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned())
}

/// The front matter with `pinned` set or cleared.
pub fn set_pinned(front: &str, on: bool) -> String {
    let mut lines: Vec<&str> = front.lines().collect();
    if lines.is_empty() {
        return if on { "---\npinned: true\n---\n".to_string() } else { String::new() };
    }
    lines.retain(|l| !l.starts_with("pinned:"));
    if on {
        lines.insert(1, "pinned: true");
    }
    if lines.len() <= 2 {
        return String::new();
    }
    lines.join("\n") + "\n"
}

/// The text with its title set to `title`: the front matter's `title:` if it
/// has one, else the first line (a heading keeps its marks).
pub fn set_title(front: &str, body: &str, title: &str) -> (String, String) {
    if front_value(front, "title").is_some() {
        let f: Vec<String> = front.lines().map(|l| if l.starts_with("title:") { format!("title: {title}") } else { l.to_string() }).collect();
        return (f.join("\n") + "\n", body.to_string());
    }
    let mut lines: Vec<String> = body.split('\n').map(str::to_string).collect();
    match lines.iter().position(|l| !l.trim().is_empty()) {
        Some(i) => {
            let marks: String = lines[i].chars().take_while(|c| *c == '#').collect();
            lines[i] = if marks.is_empty() { title.to_string() } else { format!("{marks} {title}") };
            (front.to_string(), lines.join("\n"))
        }
        None => (front.to_string(), format!("# {title}\n")),
    }
}

/// A name that is safe as a file name: no separators, no control characters,
/// not hidden, not too long.
pub fn slug(title: &str) -> String {
    let mut s: String = title.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = s.trim_start_matches('.').trim().to_string();
    while s.len() > 120 {
        s.pop();
    }
    if s.is_empty() {
        "Nota".into()
    } else {
        s
    }
}

/// A notebook name as a safe relative path, or `None` if it is not one.
pub fn clean_notebook(s: &str) -> Option<String> {
    let mut parts = Vec::new();
    for p in s.split('/').map(str::trim).filter(|p| !p.is_empty() && *p != ".") {
        if p == ".." || p.starts_with('.') {
            return None;
        }
        parts.push(slug(p));
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(raw: &str) -> Note {
        Note::parse("Lavoro/idee.md", raw, 1, 2)
    }

    #[test]
    fn the_title_is_the_first_heading_or_line() {
        assert_eq!(note("# Spesa\n\nlatte").title, "Spesa");
        assert_eq!(note("\n\nsolo una riga\naltro").title, "solo una riga");
        assert_eq!(note("- [ ] comprare il pane").title, "comprare il pane");
        assert_eq!(note("---\ntitle: \"Un titolo\"\n---\n# Altro\n").title, "Un titolo");
        assert_eq!(note("").title, "idee");
    }

    #[test]
    fn front_matter_stays_out_of_the_body() {
        let n = note("---\ntags: [uno, Due]\npinned: true\n---\n# Ciao\n");
        assert_eq!(n.front, "---\ntags: [uno, Due]\npinned: true\n---\n");
        assert_eq!(n.body, "# Ciao\n");
        assert_eq!(n.tags, vec!["due", "uno"]);
        assert!(n.pinned);
        assert_eq!(n.text(), "---\ntags: [uno, Due]\npinned: true\n---\n# Ciao\n");
        assert_eq!(note("---\nnot closed\n# Ciao").front, "");
        assert_eq!(note("---\ntags:\n  - a\n  - b\n---\nx").tags, vec!["a", "b"]);
    }

    #[test]
    fn tags_come_from_words_not_from_headings_or_code() {
        let n = note("# Titolo\nuna #idea e #Lavoro/clienti ma non # titolo\n`#codice` e http://x/#frag\n```\n#fenced\n```\n#1 #fine");
        assert_eq!(n.tags, vec!["fine", "idea", "lavoro/clienti"]);
    }

    #[test]
    fn notebook_preview_and_names() {
        let n = note("# Spesa\n\nlatte e pane\n");
        assert_eq!(n.notebook(), "Lavoro");
        assert_eq!(n.preview(), "latte e pane");
        assert_eq!(slug("a/b: c?  d"), "a b c d");
        assert_eq!(slug("..."), "Nota");
        assert_eq!(clean_notebook(" Lavoro / Clienti "), Some("Lavoro/Clienti".into()));
        assert_eq!(clean_notebook("../x"), None);
        assert_eq!(clean_notebook(""), Some(String::new()));
    }

    #[test]
    fn pin_and_rename_edit_only_what_they_mean() {
        assert_eq!(set_pinned("", true), "---\npinned: true\n---\n");
        assert_eq!(set_pinned("---\npinned: true\n---\n", false), "");
        assert_eq!(set_pinned("---\ntags: a\n---\n", true), "---\npinned: true\ntags: a\n---\n");
        assert_eq!(set_title("", "# Vecchio\ncorpo\n", "Nuovo"), (String::new(), "# Nuovo\ncorpo\n".into()));
        assert_eq!(set_title("", "\nvecchio\n", "Nuovo").1, "\nNuovo\n");
        assert_eq!(set_title("---\ntitle: A\n---\n", "x", "B").0, "---\ntitle: B\n---\n");
    }
}

//! md-core — shared Markdown→docx logic for `md2docx` and `md2pdf`.
//!
//! Exposes `markdown_to_docx_bytes()` (produces the bytes of a .docx via comrak +
//! docx-rs, with no external tools) and `resolve_output()` (the `-o` rules, ported
//! faithfully from the original python). Each binary links this lib statically →
//! self-contained, relocatable executables.

use comrak::nodes::{AstNode, ListType, NodeValue};
use comrak::{parse_document, Arena, Options};
use docx_rs::*;
use std::path::{Path, PathBuf};

// Pure-Rust PDF backend, only with the `pdf` feature (used by md2pdf-beta).
#[cfg(feature = "pdf")]
mod pdf;
#[cfg(feature = "pdf")]
pub use pdf::markdown_to_pdf_bytes;

const MONO: &str = "Courier New";
const LINK_COLOR: &str = "0563C1";
const CODE_SIZE: usize = 19; // half-points ≈ 9.5pt
const INDENT_STEP: i32 = 360; // twips per list level

#[derive(Clone, Default)]
struct Fmt {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    size: Option<usize>,
}

enum Elem {
    P(Paragraph),
    T(Table),
}

/// Converts Markdown text into the bytes of a .docx file.
pub fn markdown_to_docx_bytes(md_text: &str, base_dir: &Path) -> Result<Vec<u8>, String> {
    let arena = Arena::new();
    let mut opts = Options::default();
    opts.extension.table = true;
    opts.extension.strikethrough = true;
    opts.extension.autolink = true;
    let root = parse_document(&arena, md_text, &opts);

    let mut elems: Vec<Elem> = Vec::new();
    for node in root.children() {
        render_block(node, base_dir, 0, &Fmt::default(), &mut elems);
    }

    let mut docx = Docx::new();
    for e in elems {
        docx = match e {
            Elem::P(p) => docx.add_paragraph(p),
            Elem::T(t) => docx.add_table(t),
        };
    }

    let mut cursor = std::io::Cursor::new(Vec::new());
    docx.build().pack(&mut cursor).map_err(|e| format!("{e:?}"))?;
    Ok(cursor.into_inner())
}

fn styled_run(text: &str, f: &Fmt) -> Run {
    let mut r = Run::new().add_text(text);
    if f.bold {
        r = r.bold();
    }
    if f.italic {
        r = r.italic();
    }
    if f.strike {
        r = r.strike();
    }
    if f.code {
        r = r.fonts(RunFonts::new().ascii(MONO).hi_ansi(MONO).cs(MONO));
    }
    if let Some(sz) = f.size {
        r = r.size(sz);
    }
    r
}

fn node_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut s = String::new();
    collect_text(node, &mut s);
    s
}

fn collect_text<'a>(node: &'a AstNode<'a>, s: &mut String) {
    match &node.data.borrow().value {
        NodeValue::Text(t) => s.push_str(t.as_ref()),
        NodeValue::Code(c) => s.push_str(&c.literal),
        _ => {
            for c in node.children() {
                collect_text(c, s);
            }
        }
    }
}

/// Appends the inline children of `node` to the paragraph.
fn render_inline<'a>(mut para: Paragraph, node: &'a AstNode<'a>, f: &Fmt, base_dir: &Path) -> Paragraph {
    for child in node.children() {
        match &child.data.borrow().value {
            NodeValue::Text(t) => para = para.add_run(styled_run(t.as_ref(), f)),
            NodeValue::Strong => {
                para = render_inline(para, child, &Fmt { bold: true, ..f.clone() }, base_dir)
            }
            NodeValue::Emph => {
                para = render_inline(para, child, &Fmt { italic: true, ..f.clone() }, base_dir)
            }
            NodeValue::Strikethrough => {
                para = render_inline(para, child, &Fmt { strike: true, ..f.clone() }, base_dir)
            }
            NodeValue::Code(c) => {
                para = para.add_run(styled_run(&c.literal, &Fmt { code: true, ..f.clone() }))
            }
            NodeValue::Link(l) => {
                let text = node_text(child);
                if l.url.is_empty() {
                    para = para.add_run(styled_run(&text, f));
                } else {
                    let run = Run::new()
                        .add_text(text)
                        .color(LINK_COLOR)
                        .underline("single");
                    para = para
                        .add_hyperlink(Hyperlink::new(l.url.clone(), HyperlinkType::External).add_run(run));
                }
            }
            NodeValue::Image(l) => {
                para = add_image_run(para, &l.url, &node_text(child), base_dir);
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {
                para = para.add_run(Run::new().add_break(BreakType::TextWrapping));
            }
            _ => para = render_inline(para, child, f, base_dir),
        }
    }
    para
}

fn add_image_run(para: Paragraph, src: &str, alt: &str, base_dir: &Path) -> Paragraph {
    let label = || format!("[immagine: {}]", if alt.is_empty() { src } else { alt });
    if src.is_empty() {
        return para;
    }
    if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:") {
        return para.add_run(Run::new().add_text(label()));
    }
    let path = if Path::new(src).is_absolute() {
        PathBuf::from(src)
    } else {
        base_dir.join(src)
    };
    match std::fs::read(&path) {
        Ok(bytes) => para.add_run(Run::new().add_image(Pic::new(&bytes))),
        Err(_) => para.add_run(Run::new().add_text(label())),
    }
}

fn render_block<'a>(node: &'a AstNode<'a>, base_dir: &Path, level: i32, f: &Fmt, out: &mut Vec<Elem>) {
    // Pull out the data we need with a short borrow, then release it.
    let kind = node.data.borrow().value.clone();
    match kind {
        NodeValue::Heading(h) => {
            let size = match h.level {
                1 => 36,
                2 => 32,
                3 => 28,
                4 => 26,
                5 => 24,
                _ => 22,
            };
            let hf = Fmt {
                bold: true,
                size: Some(size),
                ..f.clone()
            };
            out.push(Elem::P(render_inline(base_para(level), node, &hf, base_dir)));
        }
        NodeValue::Paragraph => {
            out.push(Elem::P(render_inline(base_para(level), node, f, base_dir)));
        }
        NodeValue::List(list) => render_list(node, base_dir, level, &list, out),
        NodeValue::CodeBlock(cb) => out.push(Elem::P(code_block_para(&cb.literal, level))),
        NodeValue::ThematicBreak => out.push(Elem::P(hr_para())),
        NodeValue::BlockQuote => {
            let qf = Fmt {
                italic: true,
                ..f.clone()
            };
            for child in node.children() {
                render_block(child, base_dir, level + 1, &qf, out);
            }
        }
        NodeValue::Table(_) => out.push(Elem::T(render_table(node, base_dir))),
        NodeValue::Image(l) => {
            out.push(Elem::P(add_image_run(base_para(level), &l.url, &node_text(node), base_dir)));
        }
        _ => {
            out.push(Elem::P(render_inline(base_para(level), node, f, base_dir)));
        }
    }
}

fn base_para(level: i32) -> Paragraph {
    if level > 0 {
        Paragraph::new().indent(Some(level * INDENT_STEP), None, None, None)
    } else {
        Paragraph::new()
    }
}

fn render_list<'a>(node: &'a AstNode<'a>, base_dir: &Path, level: i32, list: &comrak::nodes::NodeList, out: &mut Vec<Elem>) {
    let ordered = list.list_type == ListType::Ordered;
    let mut counter = list.start;
    for item in node.children() {
        if !matches!(item.data.borrow().value, NodeValue::Item(_)) {
            continue;
        }
        let prefix = if ordered {
            format!("{counter}. ")
        } else {
            "• ".to_string()
        };
        counter += 1;

        let mut nested: Vec<&AstNode> = Vec::new();
        let mut first = true;
        for child in item.children() {
            let is_list = matches!(child.data.borrow().value, NodeValue::List(_));
            if is_list {
                nested.push(child);
                continue;
            }
            let mut para = Paragraph::new().indent(Some((level + 1) * INDENT_STEP), None, None, None);
            if first {
                para = para.add_run(Run::new().add_text(prefix.clone()));
                first = false;
            }
            para = render_inline(para, child, &Fmt::default(), base_dir);
            out.push(Elem::P(para));
        }
        for n in nested {
            let nl = match &n.data.borrow().value {
                NodeValue::List(nl) => nl.clone(),
                _ => continue,
            };
            render_list(n, base_dir, level + 1, &nl, out);
        }
    }
}

fn code_block_para(literal: &str, level: i32) -> Paragraph {
    let text = literal.trim_end_matches('\n');
    let mut para = Paragraph::new().indent(Some((level + 1) * INDENT_STEP), None, None, None);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            para = para.add_run(Run::new().add_break(BreakType::TextWrapping));
        }
        para = para.add_run(
            Run::new()
                .add_text(line)
                .fonts(RunFonts::new().ascii(MONO).hi_ansi(MONO).cs(MONO))
                .size(CODE_SIZE),
        );
    }
    para
}

fn hr_para() -> Paragraph {
    Paragraph::new().add_run(Run::new().add_text("―".repeat(40)).color("AAAAAA"))
}

fn render_table<'a>(node: &'a AstNode<'a>, base_dir: &Path) -> Table {
    let mut rows: Vec<TableRow> = Vec::new();
    for tr in node.children() {
        let is_header = match &tr.data.borrow().value {
            NodeValue::TableRow(h) => *h,
            _ => continue,
        };
        let mut cells: Vec<TableCell> = Vec::new();
        for td in tr.children() {
            if !matches!(td.data.borrow().value, NodeValue::TableCell) {
                continue;
            }
            let para = render_inline(
                Paragraph::new(),
                td,
                &Fmt {
                    bold: is_header,
                    ..Default::default()
                },
                base_dir,
            );
            cells.push(TableCell::new().add_paragraph(para));
        }
        rows.push(TableRow::new(cells));
    }
    Table::new(rows)
}

// ----------------------------------------------------------------------------
// resolve_output — the -o rules (faithful port of the original python)
// ----------------------------------------------------------------------------

fn expanduser(s: &str) -> String {
    if s == "~" {
        std::env::var("HOME").unwrap_or_else(|_| s.to_string())
    } else if let Some(rest) = s.strip_prefix("~/") {
        format!("{}/{}", std::env::var("HOME").unwrap_or_default(), rest)
    } else {
        s.to_string()
    }
}

fn abspath(p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

fn join_str(dir: &Path, name: &str) -> String {
    dir.join(name).to_string_lossy().into_owned()
}

/// Resolves the output path per the `-o` rules; the extension is forced to `ext`.
pub fn resolve_output(input_path: &str, o: Option<&str>, ext: &str) -> String {
    let input_abs = abspath(input_path);
    let input_dir = input_abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let in_stem = Path::new(input_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    let o = match o {
        Some(s) if !s.is_empty() => s,
        _ => return join_str(&input_dir, &format!("{in_stem}{ext}")),
    };
    let o = expanduser(o);

    if o.ends_with('/') || Path::new(&o).is_dir() {
        return join_str(Path::new(&o), &format!("{in_stem}{ext}"));
    }

    let op = Path::new(&o);
    let base = op.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let stem = {
        let s = Path::new(base).file_stem().and_then(|x| x.to_str()).unwrap_or("");
        if s.is_empty() {
            in_stem.clone()
        } else {
            s.to_string()
        }
    };
    let dir = match op.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => input_dir,
    };
    join_str(&dir, &format!("{stem}{ext}"))
}

#[cfg(test)]
mod tests {
    use super::resolve_output;

    #[test]
    fn resolve_output_rules() {
        // absolute input → independent of the cwd
        assert_eq!(resolve_output("/tmp/doc.md", None, ".docx"), "/tmp/doc.docx");
        assert_eq!(resolve_output("/tmp/doc.md", None, ".pdf"), "/tmp/doc.pdf");
        // -o bare name → next to the input, under that name
        assert_eq!(resolve_output("/tmp/doc.md", Some("out"), ".docx"), "/tmp/out.docx");
        // -o directory with trailing slash → in that dir, named after the input
        assert_eq!(resolve_output("/tmp/doc.md", Some("/other/"), ".docx"), "/other/doc.docx");
        // -o full path with extension → dir+stem, extension forced
        assert_eq!(resolve_output("/tmp/doc.md", Some("/other/name.pdf"), ".docx"), "/other/name.docx");
        // -o path without a dir but with an extension → next to the input
        assert_eq!(resolve_output("/tmp/doc.md", Some("name.xyz"), ".docx"), "/tmp/name.docx");
    }

    #[test]
    fn produces_valid_docx_bytes() {
        let md = "# Titolo\n\nCiao **mondo** con *corsivo* e `code`.\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n";
        let bytes = super::markdown_to_docx_bytes(md, std::path::Path::new(".")).unwrap();
        // a .docx is a ZIP → starts with "PK"
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..2], b"PK");
    }
}

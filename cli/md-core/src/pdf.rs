//! Pure-Rust PDF backend (feature `pdf`) for md2pdf-beta.
//!
//! Renders Markdown straight to PDF with `genpdf`, with no docx and no external
//! tools. The DejaVu fonts are **embedded** in the binary → no external
//! dependencies (neither LibreOffice nor font files). The styling is deliberately
//! plain.

use comrak::nodes::{AstNode, ListType, NodeList, NodeValue};
use comrak::{parse_document, Arena, Options};
use genpdf::{elements, fonts, style, Document, Margins};
use std::path::Path;

const F_REG: &[u8] = include_bytes!("../fonts/DejaVuSans.ttf");
const F_BOLD: &[u8] = include_bytes!("../fonts/DejaVuSans-Bold.ttf");
const F_ITAL: &[u8] = include_bytes!("../fonts/DejaVuSans-Oblique.ttf");
const F_BI: &[u8] = include_bytes!("../fonts/DejaVuSans-BoldOblique.ttf");
const F_MONO: &[u8] = include_bytes!("../fonts/DejaVuSansMono.ttf");

fn font_family(
    reg: &[u8],
    bold: &[u8],
    ital: &[u8],
    bi: &[u8],
) -> Result<fonts::FontFamily<fonts::FontData>, String> {
    let mk = |b: &[u8]| fonts::FontData::new(b.to_vec(), None).map_err(|e| format!("font: {e}"));
    Ok(fonts::FontFamily {
        regular: mk(reg)?,
        bold: mk(bold)?,
        italic: mk(ital)?,
        bold_italic: mk(bi)?,
    })
}

struct Ctx {
    mono: fonts::FontFamily<fonts::Font>,
}

#[derive(Clone, Default)]
struct PFmt {
    bold: bool,
    italic: bool,
    code: bool,
    link: bool,
    size: Option<u8>,
}

impl PFmt {
    fn to_style(&self, ctx: &Ctx) -> style::Style {
        let mut s = style::Style::new();
        if self.bold {
            s = s.bold();
        }
        if self.italic {
            s = s.italic();
        }
        if let Some(sz) = self.size {
            s = s.with_font_size(sz);
        }
        if self.code {
            s = s.with_font_family(ctx.mono.clone());
        }
        if self.link {
            s = s.with_color(style::Color::Rgb(5, 99, 193));
        }
        s
    }
}

pub fn markdown_to_pdf_bytes(md_text: &str, base_dir: &Path) -> Result<Vec<u8>, String> {
    let sans = font_family(F_REG, F_BOLD, F_ITAL, F_BI)?;
    let mut doc = Document::new(sans);
    let mono = doc.add_font_family(font_family(F_MONO, F_MONO, F_MONO, F_MONO)?);
    doc.set_font_size(11);
    doc.set_line_spacing(1.25);
    let mut deco = genpdf::SimplePageDecorator::new();
    deco.set_margins(Margins::all(18.0));
    doc.set_page_decorator(deco);

    let ctx = Ctx { mono };

    let arena = Arena::new();
    let mut opts = Options::default();
    opts.extension.table = true;
    opts.extension.strikethrough = true;
    opts.extension.autolink = true;
    let root = parse_document(&arena, md_text, &opts);
    for node in root.children() {
        pdf_block(&mut doc, node, base_dir, 0, &PFmt::default(), &ctx);
    }

    let mut buf: Vec<u8> = Vec::new();
    doc.render(&mut buf).map_err(|e| format!("render pdf: {e}"))?;
    Ok(buf)
}

fn push_indented<E: genpdf::Element + 'static>(doc: &mut Document, el: E, level: i32) {
    if level > 0 {
        doc.push(elements::PaddedElement::new(
            el,
            Margins::trbl(0.0, 0.0, 0.0, level as f64 * 6.0),
        ));
    } else {
        doc.push(el);
    }
}

fn pdf_inline<'a>(node: &'a AstNode<'a>, f: &PFmt, ctx: &Ctx) -> elements::Paragraph {
    let mut p = elements::Paragraph::default();
    pdf_inline_into(&mut p, node, f, ctx);
    p
}

fn pdf_inline_into<'a>(p: &mut elements::Paragraph, node: &'a AstNode<'a>, f: &PFmt, ctx: &Ctx) {
    for child in node.children() {
        match &child.data.borrow().value {
            NodeValue::Text(t) => p.push_styled(t.as_ref().to_string(), f.to_style(ctx)),
            NodeValue::Strong => pdf_inline_into(p, child, &PFmt { bold: true, ..f.clone() }, ctx),
            NodeValue::Emph => pdf_inline_into(p, child, &PFmt { italic: true, ..f.clone() }, ctx),
            NodeValue::Strikethrough => pdf_inline_into(p, child, f, ctx),
            NodeValue::Code(c) => {
                p.push_styled(c.literal.clone(), PFmt { code: true, ..f.clone() }.to_style(ctx))
            }
            NodeValue::Link(l) => {
                let text = super::node_text(child);
                let lf = if l.url.is_empty() {
                    f.clone()
                } else {
                    PFmt { link: true, ..f.clone() }
                };
                p.push_styled(text, lf.to_style(ctx));
            }
            NodeValue::Image(l) => {
                let alt = super::node_text(child);
                let label = if alt.is_empty() { l.url.clone() } else { alt };
                p.push_styled(format!("[immagine: {label}]"), f.to_style(ctx));
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {
                p.push_styled(" ".to_string(), f.to_style(ctx))
            }
            _ => pdf_inline_into(p, child, f, ctx),
        }
    }
}

fn pdf_block<'a>(doc: &mut Document, node: &'a AstNode<'a>, base_dir: &Path, level: i32, f: &PFmt, ctx: &Ctx) {
    let kind = node.data.borrow().value.clone();
    match kind {
        NodeValue::Heading(h) => {
            let size = match h.level {
                1 => 20,
                2 => 17,
                3 => 15,
                4 => 13,
                5 => 12,
                _ => 11,
            };
            let hf = PFmt { bold: true, size: Some(size), ..f.clone() };
            push_indented(doc, pdf_inline(node, &hf, ctx), level);
            doc.push(elements::Break::new(0.3));
        }
        NodeValue::Paragraph => {
            push_indented(doc, pdf_inline(node, f, ctx), level);
            doc.push(elements::Break::new(0.3));
        }
        NodeValue::List(list) => pdf_list(doc, node, base_dir, level, &list, f, ctx),
        NodeValue::CodeBlock(cb) => pdf_code_block(doc, &cb.literal, level, ctx),
        NodeValue::ThematicBreak => {
            doc.push(elements::Paragraph::new("—".repeat(30)));
            doc.push(elements::Break::new(0.3));
        }
        NodeValue::BlockQuote => {
            let qf = PFmt { italic: true, ..f.clone() };
            for c in node.children() {
                pdf_block(doc, c, base_dir, level + 1, &qf, ctx);
            }
        }
        NodeValue::Table(_) => pdf_table(doc, node, level, ctx),
        _ => push_indented(doc, pdf_inline(node, f, ctx), level),
    }
}

fn pdf_list<'a>(doc: &mut Document, node: &'a AstNode<'a>, base_dir: &Path, level: i32, list: &NodeList, f: &PFmt, ctx: &Ctx) {
    let ordered = list.list_type == ListType::Ordered;
    let mut counter = list.start;
    for item in node.children() {
        if !matches!(item.data.borrow().value, NodeValue::Item(_)) {
            continue;
        }
        let prefix = if ordered {
            format!("{counter}. ")
        } else {
            "•  ".to_string()
        };
        counter += 1;

        let mut nested: Vec<&AstNode> = Vec::new();
        let mut first = true;
        for child in item.children() {
            if matches!(child.data.borrow().value, NodeValue::List(_)) {
                nested.push(child);
                continue;
            }
            let mut p = elements::Paragraph::default();
            if first {
                p.push_styled(prefix.clone(), f.to_style(ctx));
                first = false;
            }
            pdf_inline_into(&mut p, child, f, ctx);
            push_indented(doc, p, level + 1);
        }
        for n in nested {
            let nl = match &n.data.borrow().value {
                NodeValue::List(nl) => nl.clone(),
                _ => continue,
            };
            pdf_list(doc, n, base_dir, level + 1, &nl, f, ctx);
        }
    }
}

fn pdf_code_block(doc: &mut Document, literal: &str, level: i32, ctx: &Ctx) {
    let text = literal.trim_end_matches('\n');
    let cf = PFmt { code: true, size: Some(9), ..Default::default() };
    for line in text.split('\n') {
        let mut p = elements::Paragraph::default();
        let s = if line.is_empty() { " ".to_string() } else { line.to_string() };
        p.push_styled(s, cf.to_style(ctx));
        push_indented(doc, p, level + 1);
    }
    doc.push(elements::Break::new(0.3));
}

fn pdf_table<'a>(doc: &mut Document, node: &'a AstNode<'a>, level: i32, ctx: &Ctx) {
    for tr in node.children() {
        let is_header = match &tr.data.borrow().value {
            NodeValue::TableRow(h) => *h,
            _ => continue,
        };
        let mut cells: Vec<String> = Vec::new();
        for td in tr.children() {
            if matches!(td.data.borrow().value, NodeValue::TableCell) {
                cells.push(super::node_text(td));
            }
        }
        let mut p = elements::Paragraph::default();
        p.push_styled(
            cells.join("  |  "),
            PFmt { bold: is_header, ..Default::default() }.to_style(ctx),
        );
        push_indented(doc, p, level);
    }
    doc.push(elements::Break::new(0.3));
}

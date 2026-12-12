//! md2pdf-beta — convert a Markdown file to .pdf **with no external dependencies**.
//!
//! Beta variant of `md2pdf`: builds the PDF directly in Rust (through `md-core`
//! with the `pdf` feature = comrak + genpdf and embedded DejaVu fonts), going
//! through neither docx nor LibreOffice. The styling is plainer than LibreOffice's
//! PDF, but the binary is fully self-contained and can be moved anywhere.

use std::path::{Path, PathBuf};

fn arg_error(msg: &str) -> ! {
    eprintln!("md2pdf-beta: error: {msg}");
    std::process::exit(2);
}

fn parse_args() -> (String, Option<String>) {
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "-o" || a == "--output" {
            output = Some(it.next().unwrap_or_else(|| arg_error("argument -o/--output: expected one argument")));
        } else if let Some(v) = a.strip_prefix("--output=") {
            output = Some(v.to_string());
        } else if a.starts_with('-') && a != "-" {
            arg_error(&format!("unrecognized arguments: {a}"));
        } else if input.is_none() {
            input = Some(a);
        } else {
            arg_error(&format!("unrecognized arguments: {a}"));
        }
    }
    (
        input.unwrap_or_else(|| arg_error("the following arguments are required: input")),
        output,
    )
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn main() {
    let (input, output) = parse_args();

    if !Path::new(&input).is_file() {
        fail(&format!("Errore: File non trovato: {input}"));
    }

    let md = std::fs::read_to_string(&input)
        .unwrap_or_else(|e| fail(&format!("Errore durante la conversione: {e}")));

    let input_abs: PathBuf = if Path::new(&input).is_absolute() {
        PathBuf::from(&input)
    } else {
        std::env::current_dir().unwrap_or_default().join(&input)
    };
    let base_dir = input_abs.parent().map(Path::to_path_buf).unwrap_or_default();

    let bytes = md_core::markdown_to_pdf_bytes(&md, &base_dir)
        .unwrap_or_else(|e| fail(&format!("Errore durante la conversione: {e}")));

    let out = md_core::resolve_output(&input, output.as_deref(), ".pdf");
    if let Some(p) = Path::new(&out).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Err(e) = std::fs::write(&out, &bytes) {
        fail(&format!("Errore durante la conversione: {e}"));
    }
    println!("{out}");
}

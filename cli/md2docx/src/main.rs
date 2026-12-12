//! md2docx — convert a Markdown file to .docx (just this binary, no external tools).
//!
//! Rust rewrite of the python3 script `~/7Scripts/md2docx`.
//! Uses the shared `md-core` lib (comrak + docx-rs). The styling is NOT identical
//! to the original (python-docx), but the .docx is valid and readable.

use std::path::{Path, PathBuf};

fn arg_error(msg: &str) -> ! {
    eprintln!("md2docx: error: {msg}");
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

    let bytes = md_core::markdown_to_docx_bytes(&md, &base_dir)
        .unwrap_or_else(|e| fail(&format!("Errore durante la conversione: {e}")));

    let out = md_core::resolve_output(&input, output.as_deref(), ".docx");
    if let Some(p) = Path::new(&out).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Err(e) = std::fs::write(&out, &bytes) {
        fail(&format!("Errore durante la conversione: {e}"));
    }
    println!("{out}");
}

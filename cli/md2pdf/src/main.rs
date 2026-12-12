//! md2pdf — convert a Markdown file to .pdf.
//!
//! Rust rewrite of the python3 script `~/7Scripts/md2pdf`.
//! Builds the .docx **in-process** with the shared `md-core` lib (the same
//! functions md2docx uses, NOT its binary) and then converts it to PDF with
//! headless LibreOffice. The binary stands alone: md-core is linked statically,
//! so `soffice` is the only external dependency at runtime.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn arg_error(msg: &str) -> ! {
    eprintln!("md2pdf: error: {msg}");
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

fn which(cmd: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        let p = dir.join(cmd);
        if let Ok(meta) = std::fs::metadata(&p) {
            use std::os::unix::fs::PermissionsExt;
            if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                return true;
            }
        }
    }
    false
}

fn find_soffice() -> Option<&'static str> {
    ["soffice", "libreoffice"].into_iter().find(|n| which(n))
}

fn main() {
    let (input, output) = parse_args();

    if !Path::new(&input).is_file() {
        fail(&format!("Errore: File non trovato: {input}"));
    }

    let soffice = find_soffice()
        .unwrap_or_else(|| fail("Errore: LibreOffice (soffice) non trovato nel PATH."));

    let out_path = md_core::resolve_output(&input, output.as_deref(), ".pdf");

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

    let out_stem = Path::new(&out_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out")
        .to_string();

    // Temporary directory (cleaned up on the way out of this function).
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("md2pdf_{}_{nanos}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);

    let cleanup = || {
        let _ = std::fs::remove_dir_all(&tmp);
    };

    let docx_tmp = tmp.join(format!("{out_stem}.docx"));
    if let Err(e) = std::fs::write(&docx_tmp, &bytes) {
        cleanup();
        fail(&format!("Errore durante la conversione: {e}"));
    }

    let profile = tmp.join("lo_profile");
    let result = Command::new(soffice)
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .arg("--headless")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&tmp)
        .arg(&docx_tmp)
        .output();

    match result {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            let err = if !o.stderr.is_empty() {
                String::from_utf8_lossy(&o.stderr).into_owned()
            } else {
                String::from_utf8_lossy(&o.stdout).into_owned()
            };
            cleanup();
            fail(&format!("Errore LibreOffice durante la conversione in PDF:\n{err}"));
        }
        Err(e) => {
            cleanup();
            fail(&format!("Errore durante la conversione: {e}"));
        }
    }

    let pdf_tmp = tmp.join(format!("{out_stem}.pdf"));
    if !pdf_tmp.is_file() {
        cleanup();
        fail("Errore: PDF non generato da LibreOffice.");
    }

    if let Some(p) = Path::new(&out_path).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if std::fs::rename(&pdf_tmp, &out_path).is_err() {
        if let Err(e) = std::fs::copy(&pdf_tmp, &out_path) {
            cleanup();
            fail(&format!("Errore durante la conversione: {e}"));
        }
    }

    cleanup();
    println!("{out_path}");
}

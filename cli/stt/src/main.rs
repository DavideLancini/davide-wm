//! Record from the microphone until Enter, transcribe with Whisper, copy to clipboard.
//!
//! The Python version loaded the Whisper model in-process (PyTorch) while
//! recording, so transcription started the moment recording stopped. There is
//! no equivalent binding here, so the `whisper` CLI does the work instead: the
//! model load is paid after recording rather than during it.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DEFAULT_MODEL: &str = "small";
const DEFAULT_LANG: &str = "it";

/// Signal numbers used to stop the recorder the way the shell would.
const SIGINT: i32 = 2;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

struct Args {
    model: String,
    language: String,
    no_copy: bool,
}

/// Parses argv, falling back to `STT_MODEL`/`STT_LANG` then to the defaults.
fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut out = Args {
        model: std::env::var("STT_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string()),
        language: std::env::var("STT_LANG").unwrap_or_else(|_| DEFAULT_LANG.to_string()),
        no_copy: false,
    };
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-m" | "--model" => {
                out.model = it.next().ok_or("argomento -m/--model: manca il valore")?.clone();
            }
            "-l" | "--language" => {
                out.language = it
                    .next()
                    .ok_or("argomento -l/--language: manca il valore")?
                    .clone();
            }
            "--no-copy" => out.no_copy = true,
            "-h" | "--help" => return Err(usage()),
            other => {
                if let Some(v) = other.strip_prefix("--model=") {
                    out.model = v.to_string();
                } else if let Some(v) = other.strip_prefix("--language=") {
                    out.language = v.to_string();
                } else {
                    return Err(format!("argomento non riconosciuto: {other}\n\n{}", usage()));
                }
            }
        }
    }
    Ok(out)
}

fn usage() -> String {
    "stt - registra dal microfono, trascrive con Whisper, copia negli appunti\n\n\
     Opzioni:\n\
     \x20 -m, --model MODEL     modello Whisper (default: small, env STT_MODEL)\n\
     \x20 -l, --language LANG   codice lingua, 'auto' per rilevarla (default: it, env STT_LANG)\n\
     \x20     --no-copy         non copiare negli appunti\n\
     \x20 -h, --help            mostra questo messaggio"
        .to_string()
}

fn has_command(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// Joins Whisper's per-segment lines into the single string the Python version
/// produced from `result["text"]`.
///
/// `--output_format txt` writes one segment per line and no timestamps.
fn clean_transcript(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Removes a temporary directory, ignoring failures (we are already exiting).
fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(msg) => {
            // `--help` prints to stdout and succeeds; a real error does not.
            if argv.iter().any(|a| a == "-h" || a == "--help") {
                println!("{msg}");
                std::process::exit(0);
            }
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    if !has_command("pw-record") {
        eprintln!("✗ pw-record non trovato (serve PipeWire).");
        std::process::exit(1);
    }
    if !has_command("whisper") {
        eprintln!("✗ whisper non trovato nel PATH.");
        std::process::exit(1);
    }

    let tmp = std::env::temp_dir().join(format!("stt-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        eprintln!("✗ impossibile creare la directory temporanea: {e}");
        std::process::exit(1);
    }
    let wav = tmp.join("rec.wav");

    let mut rec = match Command::new("pw-record")
        .args(["--rate", "16000", "--channels", "1", "--format", "s16"])
        .arg(&wav)
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("✗ impossibile avviare pw-record: {e}");
            cleanup(&tmp);
            std::process::exit(1);
        }
    };

    print!("● Registrazione... premi Invio per fermare.");
    use std::io::Write;
    let _ = std::io::stdout().flush();

    // Enter (or EOF/Ctrl-D) stops the recording. Ctrl-C is not caught here:
    // it reaches pw-record too, so the shell's default behaviour is correct.
    let mut line = String::new();
    let interrupted = std::io::stdin().lock().read_line(&mut line).is_err() || line.is_empty();

    // SIGINT, not SIGKILL: pw-record finalises the WAV header on it, and a
    // killed recorder leaves a file Whisper cannot read.
    unsafe { kill(rec.id() as i32, SIGINT) };
    let _ = rec.wait();

    if interrupted {
        println!();
        cleanup(&tmp);
        std::process::exit(130);
    }

    eprintln!("… Trascrizione ({})", args.model);
    let mut cmd = Command::new("whisper");
    cmd.arg(&wav)
        .args(["--model", &args.model])
        .args(["--device", "cpu"])
        .args(["--fp16", "False"])
        .args(["--output_format", "txt"])
        .arg("--output_dir")
        .arg(&tmp)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if args.language != "auto" {
        cmd.args(["--language", &args.language]);
    }

    match cmd.status() {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("✗ whisper è terminato con stato {s}");
            cleanup(&tmp);
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("✗ impossibile eseguire whisper: {e}");
            cleanup(&tmp);
            std::process::exit(1);
        }
    }

    let txt: PathBuf = tmp.join("rec.txt");
    let raw = std::fs::read_to_string(&txt).unwrap_or_default();
    let text = clean_transcript(&raw);
    cleanup(&tmp);

    if text.is_empty() {
        eprintln!("✗ Nessun parlato rilevato.");
        std::process::exit(1);
    }

    println!("{text}");
    if !args.no_copy && has_command("wl-copy") {
        let ok = Command::new("wl-copy")
            .arg(&text)
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            eprintln!("✓ Copiato negli appunti.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_match_the_python_version() {
        let a = parse_args(&[]).unwrap();
        assert_eq!(a.model, "small");
        assert_eq!(a.language, "it");
        assert!(!a.no_copy);
    }

    #[test]
    fn flags_parse_in_both_forms() {
        let a = parse_args(&args(&["-m", "medium", "-l", "en", "--no-copy"])).unwrap();
        assert_eq!(a.model, "medium");
        assert_eq!(a.language, "en");
        assert!(a.no_copy);

        let b = parse_args(&args(&["--model=large-v3-turbo", "--language=auto"])).unwrap();
        assert_eq!(b.model, "large-v3-turbo");
        assert_eq!(b.language, "auto");
    }

    #[test]
    fn missing_value_and_unknown_flag_are_errors() {
        assert!(parse_args(&args(&["-m"])).is_err());
        assert!(parse_args(&args(&["--nope"])).is_err());
    }

    #[test]
    fn transcript_joins_segments_into_one_line() {
        // As whisper --output_format txt does it: one segment per line.
        let raw = " Ciao, come stai?\n Tutto bene.\n";
        assert_eq!(clean_transcript(raw), "Ciao, come stai? Tutto bene.");
        assert_eq!(clean_transcript("Testo semplice.\n"), "Testo semplice.");
        assert_eq!(clean_transcript("\n  \n"), "");
    }
}

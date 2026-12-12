//! Speak text aloud with Piper, a small CPU-only neural TTS engine.
//!
//! The engine lives next to the binary in `tts-engine/`: the `piper/` release
//! directory plus one `.onnx` voice (with its `.onnx.json`). Running `tts` while
//! a previous one is still speaking stops it instead, so one key toggles.
//!
//! Three outcomes: save only (`-n`), save and play (the default), or play and
//! delete (`-d`, the default for `--clipboard`). Saved files go in the current
//! directory; deleted ones never leave the temporary directory.
//!
//! Play-and-delete streams: one Piper process renders the text sentence by
//! sentence and each one plays while the next is rendered, so speech starts
//! after the first sentence instead of after the whole text.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

const ENGINE_DIR: &str = "tts-engine";
const SIGTERM: i32 = 15;
/// Clipboard text can be arbitrarily long; a render (the whole text, or one
/// sentence when streaming) that takes longer than this is abandoned.
const RENDER_TIMEOUT: Duration = Duration::from_secs(30);
/// Piper runs out of memory on very long sentences (std::bad_alloc around
/// 7500 words), so text without full stops is cut: at a comma, semicolon or
/// colon past `SOFT_WORDS`, unconditionally at `HARD_WORDS`.
const SOFT_WORDS: usize = 25;
const HARD_WORDS: usize = 50;
/// Words whose trailing dot does not end a sentence.
const ABBREVIATIONS: &[&str] = &[
    "dott", "dott.ssa", "sig", "sig.ra", "sigg", "prof", "prof.ssa", "ing", "avv", "arch",
    "geom", "on", "sen", "pag", "pagg", "art", "cap", "n", "nr", "tel", "es", "cfr", "ca", "vs",
];
/// "Messaggio troppo lungo.", pre-rendered with the same voice.
const TOO_LONG_WAV: &[u8] = include_bytes!("../assets/too-long.wav");

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Save,
    SaveAndPlay,
    PlayAndDelete,
}

#[derive(Debug, Default)]
struct Args {
    text: Vec<String>,
    clipboard: bool,
    no_play: bool,
    delete: bool,
    output: Option<PathBuf>,
}

impl Args {
    fn mode(&self) -> Mode {
        if self.no_play {
            Mode::Save
        } else if self.delete || (self.clipboard && self.output.is_none()) {
            Mode::PlayAndDelete
        } else {
            Mode::SaveAndPlay
        }
    }
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut out = Args::default();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-c" | "--clipboard" => out.clipboard = true,
            "-n" | "--no-play" => out.no_play = true,
            "-d" | "--delete" => out.delete = true,
            "-o" | "--output" => {
                out.output = Some(it.next().ok_or("argomento -o/--output: manca il valore")?.into());
            }
            "-h" | "--help" => return Err(usage()),
            "--" => out.text.extend(it.by_ref().cloned()),
            other => {
                if let Some(v) = other.strip_prefix("--output=") {
                    out.output = Some(v.into());
                } else if other.starts_with('-') && other.len() > 1 {
                    return Err(format!("argomento non riconosciuto: {other}\n\n{}", usage()));
                } else {
                    out.text.push(other.to_string());
                }
            }
        }
    }
    if out.clipboard && !out.text.is_empty() {
        return Err("✗ testo e --clipboard insieme: scegline uno.".into());
    }
    if out.delete && (out.no_play || out.output.is_some()) {
        return Err("✗ --delete non si combina con --no-play o --output.".into());
    }
    Ok(out)
}

fn usage() -> String {
    "tts - legge un testo ad alta voce (Piper, CPU)\n\n\
     Uso: tts [OPZIONI] [TESTO...]   (senza TESTO legge stdin)\n\n\
     Opzioni:\n\
     \x20 -c, --clipboard       legge il testo dagli appunti attivi\n\
     \x20 -n, --no-play         salva il WAV senza riprodurlo\n\
     \x20 -d, --delete          riproduce e poi elimina il WAV (default con -c)\n\
     \x20 -o, --output FILE     salva il WAV in FILE (default ./tts.wav, poi tts-2.wav...)\n\
     \x20 -h, --help            mostra questo messaggio\n\n\
     Rilanciato mentre parla, interrompe la lettura in corso.\n\
     Voce: primo .onnx in tts-engine/ accanto al binario, o env TTS_VOICE."
        .to_string()
}

/// Locates `tts-engine/` beside the real executable (symlinks resolved).
fn engine_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("✗ percorso del binario non leggibile: {e}"))?;
    let dir = exe.parent().unwrap_or(Path::new(".")).join(ENGINE_DIR);
    if dir.join("piper/piper").is_file() {
        Ok(dir)
    } else {
        Err(format!("✗ Piper non trovato in {}", dir.display()))
    }
}

/// `TTS_VOICE` if set, else the first `.onnx` model in the engine directory.
fn voice(dir: &Path) -> Result<PathBuf, String> {
    if let Some(v) = std::env::var_os("TTS_VOICE") {
        return Ok(v.into());
    }
    let mut models: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("✗ {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "onnx"))
        .collect();
    models.sort();
    models
        .into_iter()
        .next()
        .ok_or_else(|| format!("✗ nessuna voce .onnx in {}", dir.display()))
}

/// Splits text into sentences, one per Piper input line.
///
/// A sentence ends at `.`, `!`, `?` or `…` (closing quotes and brackets may
/// follow), and at every line break, so list items get their own pause. A
/// leading list number (`1.`) and the abbreviations above do not end one,
/// bullet markers are dropped, and fragments with nothing to read are skipped.
/// Overlong sentences are cut, see `SOFT_WORDS`.
fn sentences(raw: &str) -> Vec<String> {
    fn flush(out: &mut Vec<String>, cur: &mut String) {
        if cur.chars().any(char::is_alphanumeric) {
            out.push(std::mem::take(cur));
        }
        cur.clear();
    }
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim_start();
        let line = ["- ", "* ", "• "]
            .iter()
            .find_map(|b| line.strip_prefix(b))
            .unwrap_or(line);
        let mut cur = String::new();
        let mut words = 0;
        for word in line.split_whitespace() {
            let first = cur.is_empty();
            if !first {
                cur.push(' ');
            }
            cur.push_str(word);
            words += 1;
            let clause = words >= SOFT_WORDS && word.ends_with([',', ';', ':']);
            if ends_sentence(word, first) || clause || words >= HARD_WORDS {
                flush(&mut out, &mut cur);
                words = 0;
            }
        }
        flush(&mut out, &mut cur);
    }
    out
}

fn ends_sentence(word: &str, first: bool) -> bool {
    let w = word.trim_end_matches(['"', '\'', ')', ']', '»', '”', '’']);
    if !w.ends_with(['.', '!', '?', '…']) {
        return false;
    }
    if w.ends_with('.') && !w.ends_with("..") {
        let stem = w.trim_end_matches('.');
        let list_number = first && !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit());
        if list_number || ABBREVIATIONS.contains(&stem.to_lowercase().as_str()) {
            return false;
        }
    }
    true
}

fn read_text(args: &Args) -> Result<Vec<String>, String> {
    let raw = if args.clipboard {
        let out = Command::new("wl-paste")
            .args(["--no-newline", "--type", "text"])
            .output()
            .map_err(|e| format!("✗ impossibile eseguire wl-paste: {e}"))?;
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else if !args.text.is_empty() {
        args.text.join(" ")
    } else if !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("✗ stdin: {e}"))?;
        s
    } else {
        return Err(usage());
    };
    let text = sentences(&raw);
    if text.is_empty() {
        return Err("✗ Nessun testo da leggere.".into());
    }
    Ok(text)
}

fn pid_file() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("tts.pid")
}

/// Scratch directory of the `tts` with this pid.
fn work_dir(pid: u32) -> PathBuf {
    std::env::temp_dir().join(format!("tts-{pid}"))
}

/// Stops a previous `tts` still speaking, with its piper and pw-play; true if
/// there was one.
fn stop_previous(pid_file: &Path) -> bool {
    let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return false;
    };
    // The pid may have been recycled: only a live tts counts.
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if comm.trim() != "tts" || pid == std::process::id() {
        return false;
    }
    // Read the children before the parent dies and they are reparented.
    let children: Vec<i32> = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|c| c.parse().ok())
        .collect();
    unsafe { kill(pid as i32, SIGTERM) };
    for c in children {
        unsafe { kill(c, SIGTERM) };
    }
    let _ = std::fs::remove_dir_all(work_dir(pid));
    let _ = std::fs::remove_file(pid_file);
    true
}

/// Owns the pid file and scratch directory of a playing `tts`.
struct Session {
    pid_file: PathBuf,
    work: PathBuf,
}

impl Session {
    fn start(pid_file: PathBuf) -> Result<Self, String> {
        let work = work_dir(std::process::id());
        std::fs::create_dir_all(&work).map_err(|e| format!("✗ {}: {e}", work.display()))?;
        let _ = std::fs::write(&pid_file, std::process::id().to_string());
        Ok(Self { pid_file, work })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
        // Remove only our own pid: a newer `tts` may have replaced it meanwhile.
        let ours = std::process::id().to_string();
        if std::fs::read_to_string(&self.pid_file).is_ok_and(|s| s.trim() == ours) {
            let _ = std::fs::remove_file(&self.pid_file);
        }
    }
}

/// `tts.wav` in the current directory, or the first free `tts-N.wav`.
fn free_name() -> PathBuf {
    let first = PathBuf::from("tts.wav");
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| PathBuf::from(format!("tts-{n}.wav")))
        .find(|p| !p.exists())
        .expect("unbounded range")
}

/// Renders `text` into `wav`; false if `timeout` expired first (piper killed).
fn synthesize(
    dir: &Path,
    voice: &Path,
    text: &[String],
    wav: &Path,
    timeout: Option<Duration>,
) -> Result<bool, String> {
    let mut child = Command::new(dir.join("piper/piper"))
        .arg("--model")
        .arg(voice)
        .arg("--espeak_data")
        .arg(dir.join("piper/espeak-ng-data"))
        .arg("--output_file")
        .arg(wav)
        .arg("--quiet")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("✗ impossibile avviare piper: {e}"))?;
    // Fed from a thread: past the pipe buffer the write blocks until piper
    // reads, and the deadline must keep ticking meanwhile.
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = text.join("\n");
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });

    let deadline = timeout.map(|t| Instant::now() + t);
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| format!("✗ piper: {e}"))? {
            break st;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(wav);
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        return Err(format!("✗ piper è terminato con stato {status}\n{}", err.trim()));
    }
    Ok(true)
}

fn spawn_player(wav: &Path) -> Result<Child, String> {
    Command::new("pw-play")
        .arg(wav)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("✗ impossibile avviare pw-play: {e}"))
}

fn play(wav: &Path) -> Result<(), String> {
    let _ = spawn_player(wav)?.wait();
    Ok(())
}

fn play_too_long(work: &Path) -> Result<(), String> {
    eprintln!("✗ Messaggio troppo lungo.");
    let notice = work.join("too-long.wav");
    std::fs::write(&notice, TOO_LONG_WAV).map_err(|e| format!("✗ {}: {e}", notice.display()))?;
    play(&notice)
}

/// Plays each sentence as soon as Piper has rendered it, deleting it after.
/// A sentence that takes longer than `RENDER_TIMEOUT` stops the rendering:
/// what is ready still plays, then the too-long notice.
fn stream(dir: &Path, voice: &Path, text: &[String], work: &Path) -> Result<(), String> {
    let mut piper = Command::new(dir.join("piper/piper"))
        .arg("--model")
        .arg(voice)
        .arg("--espeak_data")
        .arg(dir.join("piper/espeak-ng-data"))
        .arg("--output_dir")
        .arg(work)
        .arg("--quiet")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("✗ impossibile avviare piper: {e}"))?;
    let mut stdin = piper.stdin.take().expect("piped stdin");
    let input = text.join("\n") + "\n";
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    // Piper prints each file's path once it is written, in input order.
    let stdout = piper.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(PathBuf::from(line.trim())).is_err() {
                break;
            }
        }
    });

    let mut ready: VecDeque<PathBuf> = VecDeque::new();
    let mut player: Option<(Child, PathBuf)> = None;
    let mut rendering = true;
    let mut too_long = false;
    let mut last = Instant::now();
    loop {
        while rendering {
            match rx.try_recv() {
                Ok(p) => {
                    ready.push_back(p);
                    last = Instant::now();
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => rendering = false,
            }
        }
        if rendering && last.elapsed() >= RENDER_TIMEOUT {
            let _ = piper.kill();
            rendering = false;
            too_long = true;
        }
        if let Some((child, wav)) = &mut player {
            if child.try_wait().map_err(|e| format!("✗ pw-play: {e}"))?.is_some() {
                let _ = std::fs::remove_file(wav);
                player = None;
            }
        }
        if player.is_none() {
            match ready.pop_front() {
                Some(wav) => {
                    player = Some((spawn_player(&wav)?, wav));
                }
                None if !rendering => break,
                None => {}
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    let status = piper.wait().map_err(|e| format!("✗ piper: {e}"))?;
    if too_long {
        return play_too_long(work);
    }
    if !status.success() {
        return Err(format!("✗ piper è terminato con stato {status}"));
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), String> {
    let mode = args.mode();
    let pid_file = pid_file();
    if mode != Mode::Save && stop_previous(&pid_file) {
        return Ok(());
    }

    let text = read_text(args)?;
    let dir = engine_dir()?;
    let voice = voice(&dir)?;
    let session = match mode {
        Mode::Save => None,
        _ => Some(Session::start(pid_file)?),
    };

    if let (Mode::PlayAndDelete, Some(s)) = (mode, &session) {
        return stream(&dir, &voice, &text, &s.work);
    }

    let wav = args.output.clone().unwrap_or_else(free_name);
    let timeout = args.clipboard.then_some(RENDER_TIMEOUT);
    if !synthesize(&dir, &voice, &text, &wav, timeout)? {
        return match &session {
            Some(s) => play_too_long(&s.work),
            None => Err("✗ Messaggio troppo lungo.".into()),
        };
    }
    eprintln!("✓ {}", wav.display());
    if mode == Mode::SaveAndPlay {
        play(&wav)?;
    }
    Ok(())
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(msg) => {
            if argv.iter().any(|a| a == "-h" || a == "--help") {
                println!("{msg}");
                std::process::exit(0);
            }
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    if let Err(msg) = run(&args) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn positional_words_become_the_text() {
        let a = parse_args(&args(&["Ciao,", "che", "bella", "giornata!"])).unwrap();
        assert_eq!(a.text.join(" "), "Ciao, che bella giornata!");
        assert!(!a.clipboard && !a.no_play && a.output.is_none());
    }

    #[test]
    fn flags_parse_in_both_forms() {
        let a = parse_args(&args(&["-c", "-n", "-o", "x.wav"])).unwrap();
        assert!(a.clipboard && a.no_play);
        assert_eq!(a.output, Some(PathBuf::from("x.wav")));
        let b = parse_args(&args(&["--no-play", "--output=y.wav", "--", "-ciao"])).unwrap();
        assert_eq!(b.output, Some(PathBuf::from("y.wav")));
        assert_eq!(b.text, ["-ciao"]);
    }

    #[test]
    fn bad_combinations_are_errors() {
        assert!(parse_args(&args(&["-o"])).is_err());
        assert!(parse_args(&args(&["--nope"])).is_err());
        assert!(parse_args(&args(&["-c", "testo"])).is_err());
        assert!(parse_args(&args(&["-d", "-n", "x"])).is_err());
        assert!(parse_args(&args(&["-d", "-o", "x.wav", "x"])).is_err());
    }

    #[test]
    fn mode_defaults_depend_on_the_source() {
        let mode = |v: &[&str]| parse_args(&args(v)).unwrap().mode();
        assert_eq!(mode(&["ciao"]), Mode::SaveAndPlay);
        assert_eq!(mode(&["-n", "ciao"]), Mode::Save);
        assert_eq!(mode(&["-d", "ciao"]), Mode::PlayAndDelete);
        assert_eq!(mode(&["-c"]), Mode::PlayAndDelete);
        assert_eq!(mode(&["-c", "-n"]), Mode::Save);
        assert_eq!(mode(&["-c", "-o", "x.wav"]), Mode::SaveAndPlay);
    }

    #[test]
    fn text_splits_into_sentences() {
        let raw = "Ciao.  Come stai?\nBene,\tgrazie!\n\n  - primo punto\n1. Il dott. Rossi c'è.\n\"Va bene.\" Poi... fine…\n -- \n";
        assert_eq!(
            sentences(raw),
            [
                "Ciao.",
                "Come stai?",
                "Bene, grazie!",
                "primo punto",
                "1. Il dott. Rossi c'è.",
                "\"Va bene.\"",
                "Poi...",
                "fine…",
            ]
        );
        assert_eq!(sentences("Nel 2025. Poi 1.250,50 €."), ["Nel 2025.", "Poi 1.250,50 €."]);
        assert!(sentences("\n \t").is_empty());

        let run_on = vec!["parola"; 120].join(" ");
        assert!(sentences(&run_on).iter().all(|s| s.split(' ').count() == HARD_WORDS || s.split(' ').count() == 20));
        let clauses = format!("{}, altro.", vec!["a"; SOFT_WORDS].join(" "));
        assert_eq!(sentences(&clauses).len(), 2);
    }
}

//! transcribe — transcribes an audio file to text using Replicate (Whisper).
//!
//! Rust rewrite of the python3 script `~/7Scripts/transcribe`.
//! Usage: `transcribe <file|url> [-o OUT] [--language it] [--translate]
//!        [--format txt|srt|vtt] [--model owner/name] [--token T]
//!        [--timeout S] [--stdout]`.
//! Token: `--token` → env `REPLICATE_API_TOKEN` → `~/.config/replicate/token`
//! → `~/0Projects/connie/.env` → `~/0Projects/of/.env`.
//! The token is never in the binary nor in the repo: it stays a local secret.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const API_BASE: &str = "https://api.replicate.com/v1";
const DEFAULT_MODEL: &str = "openai/whisper";
const DATA_URL_MAX_BYTES: u64 = 8 * 1024 * 1024;

fn exit_err(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn arg_err(msg: &str) -> ! {
    eprintln!("transcribe: error: {msg}");
    std::process::exit(2);
}

fn expanduser(s: &str) -> String {
    if s == "~" {
        std::env::var("HOME").unwrap_or_else(|_| s.to_string())
    } else if let Some(rest) = s.strip_prefix("~/") {
        format!("{}/{}", std::env::var("HOME").unwrap_or_default(), rest)
    } else {
        s.to_string()
    }
}

/// Files to look for `REPLICATE_API_TOKEN` in, in order of precedence.
///
/// The first is the dedicated location (project-independent); the others are the
/// `.env` files of the projects that already use the Replicate API.
const TOKEN_FILES: [&str; 3] = [
    "~/.config/replicate/token",
    "~/0Projects/connie/.env",
    "~/0Projects/of/.env",
];

/// Extracts the value of `REPLICATE_API_TOKEN` from a `.env` file.
///
/// Also accepts a file holding just the bare token (no `=`), such as
/// `~/.config/replicate/token`.
fn token_from_file(path: &str) -> Option<String> {
    let text = std::fs::read_to_string(expanduser(path)).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let val = if line.starts_with("REPLICATE_API_TOKEN") && line.contains('=') {
            line.splitn(2, '=').nth(1).unwrap_or("").trim()
        } else if line.contains('=') {
            continue // some other variable
        } else {
            line // bare token
        };
        let val = val.trim_matches(|c| c == '\'' || c == '"');
        if !val.is_empty() {
            return Some(val.to_string());
        }
    }
    None
}

fn first_bytes_lossy(s: &str, n: usize) -> String {
    let end = s.len().min(n);
    String::from_utf8_lossy(&s.as_bytes()[..end]).into_owned()
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ----------------------------------------------------------------------------
// Token
// ----------------------------------------------------------------------------

fn resolve_token(cli: Option<&str>) -> String {
    if let Some(t) = cli {
        if !t.is_empty() {
            return t.trim().to_string();
        }
    }
    if let Ok(env) = std::env::var("REPLICATE_API_TOKEN") {
        let env = env.trim();
        if !env.is_empty() {
            return env.to_string();
        }
    }
    for path in TOKEN_FILES {
        if let Some(t) = token_from_file(path) {
            return t;
        }
    }
    exit_err(&format!(
        "Token Replicate non trovato. Imposta REPLICATE_API_TOKEN, usa --token, \
oppure scrivi il token in {}",
        TOKEN_FILES[0]
    ));
}

// ----------------------------------------------------------------------------
// HTTP (with retry on 429)
// ----------------------------------------------------------------------------

fn request(
    url: &str,
    token: &str,
    data: Option<&[u8]>,
    headers: &[(&str, &str)],
    method: &str,
    timeout_s: u64,
) -> Value {
    for attempt in 0..6 {
        let mut req = if method == "POST" {
            ureq::post(url)
        } else {
            ureq::get(url)
        };
        req = req
            .set("Authorization", &format!("Bearer {token}"))
            .timeout(Duration::from_secs(timeout_s));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let result = match data {
            Some(d) => req.send_bytes(d),
            None => req.call(),
        };
        match result {
            Ok(resp) => {
                let body = resp.into_string().unwrap_or_default();
                return serde_json::from_str(&body).unwrap_or(Value::Null);
            }
            Err(ureq::Error::Status(429, _)) if attempt < 5 => {
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                exit_err(&format!("HTTP {} da {}: {}", code, url, first_bytes_lossy(&body, 500)));
            }
            Err(e) => exit_err(&format!("Errore di rete su {url}: {e}")),
        }
    }
    exit_err(&format!("Rate-limited ripetuto su {url}"));
}

// ----------------------------------------------------------------------------
// Audio → URL/data-URL
// ----------------------------------------------------------------------------

fn guess_mime(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "wav" => "audio/x-wav",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/x-flac",
        "aac" => "audio/aac",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

fn b64encode(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(A[(n >> 18 & 63) as usize] as char);
        out.push(A[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn to_data_url(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ctype = guess_mime(name);
    let bytes = std::fs::read(path).unwrap_or_default();
    format!("data:{};base64,{}", ctype, b64encode(&bytes))
}

fn unique_hex() -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{pid:x}{nanos:x}")
}

fn upload_file(path: &Path, token: &str) -> Result<String, String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ctype = guess_mime(name);
    let boundary = format!("----transcribe{}", unique_hex());
    let pre = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"content\"; filename=\"{name}\"\r\nContent-Type: {ctype}\r\n\r\n"
    );
    let post = format!("\r\n--{boundary}--\r\n");
    let file_bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut body = Vec::with_capacity(pre.len() + file_bytes.len() + post.len());
    body.extend_from_slice(pre.as_bytes());
    body.extend_from_slice(&file_bytes);
    body.extend_from_slice(post.as_bytes());

    let resp = request(
        &format!("{API_BASE}/files"),
        token,
        Some(&body),
        &[("Content-Type", &format!("multipart/form-data; boundary={boundary}"))],
        "POST",
        300,
    );
    resp.get("urls")
        .and_then(|u| u.get("get"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .ok_or_else(|| format!("Upload riuscito ma URL assente: {}", first_bytes_lossy(&resp.to_string(), 300)))
}

fn resolve_audio(arg: &str, token: &str) -> String {
    if arg.starts_with("http://") || arg.starts_with("https://") {
        return arg.to_string();
    }
    let path = PathBuf::from(expanduser(arg));
    if !path.is_file() {
        exit_err(&format!("File non trovato: {}", path.display()));
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size <= DATA_URL_MAX_BYTES {
        return to_data_url(&path);
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    eprintln!("→ upload {} ({} byte) sulla Files API…", name, group_thousands(size));
    match upload_file(&path, token) {
        Ok(url) => url,
        Err(e) => {
            eprintln!("  upload fallito ({e}); fallback a data URL");
            to_data_url(&path)
        }
    }
}

// ----------------------------------------------------------------------------
// Prediction + extraction
// ----------------------------------------------------------------------------

fn run_prediction(model: &str, payload: Value, token: &str, deadline_s: u64) -> Value {
    // Fix relative to the original (which always used /models/{m}/predictions and
    // 404'd on community models): resolve how to run the model.
    // - official model   → POST /v1/models/{owner}/{name}/predictions {"input": …}
    // - community model  → POST /v1/predictions {"version": <latest>, "input": …}
    let info = request(&format!("{API_BASE}/models/{model}"), token, None, &[], "GET", 60);
    let is_official = info.get("is_official").and_then(Value::as_bool).unwrap_or(false);
    let version = info
        .pointer("/latest_version/id")
        .and_then(Value::as_str)
        .map(str::to_string);

    let (url, body_val) = if is_official {
        (format!("{API_BASE}/models/{model}/predictions"), json!({ "input": payload }))
    } else {
        let v = version
            .unwrap_or_else(|| exit_err(&format!("Modello {model}: nessuna versione eseguibile")));
        (format!("{API_BASE}/predictions"), json!({ "version": v, "input": payload }))
    };

    let body = body_val.to_string();
    let mut pred = request(
        &url,
        token,
        Some(body.as_bytes()),
        &[("Content-Type", "application/json")],
        "POST",
        60,
    );
    let pred_id = match pred.get("id").and_then(Value::as_str) {
        Some(id) => id.to_string(),
        None => exit_err(&format!("Risposta inattesa alla creazione: {}", first_bytes_lossy(&pred.to_string(), 300))),
    };

    let deadline = Instant::now() + Duration::from_secs(deadline_s);
    let mut last = String::new();
    while Instant::now() < deadline {
        let status = pred.get("status").and_then(Value::as_str).unwrap_or("");
        if status != last {
            eprintln!("→ {status}…");
            last = status.to_string();
        }
        if status == "succeeded" {
            return pred;
        }
        if status == "failed" || status == "canceled" {
            let err = pred.get("error").and_then(Value::as_str).unwrap_or("errore sconosciuto");
            exit_err(&format!("Predizione {status}: {err}"));
        }
        std::thread::sleep(Duration::from_secs(3));
        pred = request(&format!("{API_BASE}/predictions/{pred_id}"), token, None, &[], "GET", 60);
    }
    exit_err(&format!("Timeout dopo {deadline_s}s (id={pred_id})"));
}

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

fn extract_text(output: &Value) -> String {
    match output {
        Value::String(s) => s.trim().to_string(),
        Value::Array(a) => a.iter().map(py_str).collect::<String>().trim().to_string(),
        Value::Object(_) => {
            for key in ["transcription", "text", "transcript", "translation"] {
                if let Some(v) = output.get(key).and_then(Value::as_str) {
                    if !v.trim().is_empty() {
                        return v.trim().to_string();
                    }
                }
            }
            if let Some(chunks) = output.get("chunks").and_then(Value::as_array) {
                return chunks
                    .iter()
                    .map(|c| c.get("text").and_then(Value::as_str).unwrap_or(""))
                    .collect::<String>()
                    .trim()
                    .to_string();
            }
            String::new()
        }
        _ => String::new(),
    }
}

// ----------------------------------------------------------------------------
// Args
// ----------------------------------------------------------------------------

struct Args {
    audio: String,
    out: Option<String>,
    language: Option<String>,
    translate: bool,
    format: String,
    model: String,
    token: Option<String>,
    timeout: u64,
    stdout: bool,
}

fn parse_args() -> Args {
    let mut audio: Option<String> = None;
    let mut out = None;
    let mut language = None;
    let mut translate = false;
    let mut format = "txt".to_string();
    let mut model = DEFAULT_MODEL.to_string();
    let mut token = None;
    let mut timeout: u64 = 1800;
    let mut stdout = false;

    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let take = |it: &mut dyn Iterator<Item = String>, name: &str| {
            it.next().unwrap_or_else(|| arg_err(&format!("argument {name}: expected one argument")))
        };
        match a.as_str() {
            "--translate" => translate = true,
            "--stdout" => stdout = true,
            "-o" | "--out" => out = Some(take(&mut it, "-o/--out")),
            "--language" => language = Some(take(&mut it, "--language")),
            "--format" => {
                let f = take(&mut it, "--format");
                if !matches!(f.as_str(), "txt" | "srt" | "vtt") {
                    arg_err(&format!("argument --format: invalid choice: '{f}' (choose from 'txt', 'srt', 'vtt')"));
                }
                format = f;
            }
            "--model" => model = take(&mut it, "--model"),
            "--token" => token = Some(take(&mut it, "--token")),
            "--timeout" => {
                let t = take(&mut it, "--timeout");
                timeout = t.parse().unwrap_or_else(|_| arg_err(&format!("argument --timeout: invalid int value: '{t}'")));
            }
            s if s.starts_with('-') && s != "-" => arg_err(&format!("unrecognized arguments: {s}")),
            s => {
                if audio.is_none() {
                    audio = Some(s.to_string());
                } else {
                    arg_err(&format!("unrecognized arguments: {s}"));
                }
            }
        }
    }
    Args {
        audio: audio.unwrap_or_else(|| arg_err("the following arguments are required: audio")),
        out,
        language,
        translate,
        format,
        model,
        token,
        timeout,
        stdout,
    }
}

fn with_suffix(path: &str, ext: &str) -> String {
    // Path.with_suffix(f".{ext}") — replaces the last extension of the basename.
    let p = Path::new(path);
    let parent = p.parent();
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let name = format!("{stem}.{ext}");
    match parent {
        Some(d) if !d.as_os_str().is_empty() => d.join(name).to_string_lossy().into_owned(),
        _ => name,
    }
}

fn main() {
    let args = parse_args();

    let token = resolve_token(args.token.as_deref());
    let audio_url = resolve_audio(&args.audio, &token);

    let fmt_val = match args.format.as_str() {
        "srt" => "srt",
        "vtt" => "vtt",
        _ => "plain text",
    };
    let mut payload = json!({ "audio": audio_url, "transcription": fmt_val });
    if let Some(lang) = &args.language {
        payload["language"] = json!(lang);
    }
    if args.translate {
        payload["translate"] = json!(true);
    }

    eprintln!("→ modello {} (formato {})…", args.model, args.format);
    let pred = run_prediction(&args.model, payload, &token, args.timeout);

    let output = pred.get("output").cloned().unwrap_or(Value::Null);
    if let Some(detected) = output.get("detected_language").and_then(Value::as_str) {
        eprintln!("→ lingua rilevata: {detected}");
    }

    let text = extract_text(&output);
    if text.is_empty() {
        exit_err(&format!("Nessun testo nell'output: {}", first_bytes_lossy(&output.to_string(), 300)));
    }

    if args.stdout && args.out.is_none() {
        if text.ends_with('\n') {
            print!("{text}");
        } else {
            println!("{text}");
        }
        return;
    }

    let out_path: String = if let Some(o) = &args.out {
        expanduser(o)
    } else if args.audio.starts_with("http://") || args.audio.starts_with("https://") {
        let no_query = args.audio.split('?').next().unwrap_or(&args.audio);
        let base = Path::new(no_query).file_name().and_then(|n| n.to_str()).unwrap_or("");
        let base = if base.is_empty() { "trascrizione" } else { base };
        let stem = Path::new(base).file_stem().and_then(|s| s.to_str()).unwrap_or(base);
        format!("{}/{}.{}", std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(), stem, args.format)
    } else {
        with_suffix(&expanduser(&args.audio), &args.format)
    };

    if let Some(parent) = Path::new(&out_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = format!("{text}\n");
    let _ = std::fs::write(&out_path, &content);
    println!("✓ {} ({} byte)", out_path, group_thousands(content.len() as u64));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn base64_matches() {
        assert_eq!(b64encode(b""), "");
        assert_eq!(b64encode(b"f"), "Zg==");
        assert_eq!(b64encode(b"fo"), "Zm8=");
        assert_eq!(b64encode(b"foo"), "Zm9v");
        assert_eq!(b64encode(b"foob"), "Zm9vYg==");
        assert_eq!(b64encode(b"hello world"), "aGVsbG8gd29ybGQ=");
    }

    #[test]
    fn mime_mp3() {
        assert_eq!(guess_mime("audio60.mp3"), "audio/mpeg");
        assert_eq!(guess_mime("x.unknown"), "application/octet-stream");
    }

    #[test]
    fn extract_variants() {
        assert_eq!(extract_text(&json!("  ciao  ")), "ciao");
        assert_eq!(extract_text(&json!(["a", "b", "c"])), "abc");
        assert_eq!(extract_text(&json!({"transcription": " testo "})), "testo");
        assert_eq!(extract_text(&json!({"text": "t2"})), "t2");
        assert_eq!(
            extract_text(&json!({"chunks": [{"text": "a "}, {"text": "b"}]})),
            "a b"
        );
        assert_eq!(extract_text(&json!({"nope": 1})), "");
        // precedence: transcription before text
        assert_eq!(extract_text(&json!({"transcription": "x", "text": "y"})), "x");
    }

    #[test]
    fn with_suffix_replaces_ext() {
        assert_eq!(with_suffix("/tmp/audio60.mp3", "txt"), "/tmp/audio60.txt");
        assert_eq!(with_suffix("audio60.mp3", "srt"), "audio60.srt");
    }
}

//! plaud-get — download the transcript and summary behind a public Plaud.ai link.
//!
//! Rust rewrite of the python3 script `~/7Scripts/plaud-get`.
//! Usage: `plaud-get <url|sharekey> [--out-dir DIR] [--prefix NAME] [--raw]`.
//! Detects the region by following the `status:-302` redirect in the JSON body.

use serde_json::Value;
use std::time::Duration;

const USER_AGENT: &str = "Mozilla/5.0 plaud-get/1.0";
const DEFAULT_API: &str = "https://api.plaud.ai";

fn exit_err(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn arg_err(msg: &str) -> ! {
    eprintln!("plaud-get: error: {msg}");
    std::process::exit(2);
}

// ----------------------------------------------------------------------------

fn parse_sharekey(arg: &str) -> String {
    if arg.starts_with("http") {
        // regex /(?:s|nshare)/(pub_[^/?#]+): take the leftmost match
        let mut best: Option<usize> = None;
        for pat in ["/s/pub_", "/nshare/pub_"] {
            if let Some(pos) = arg.find(pat) {
                let key_start = pos + pat.len() - 4; // "pub_"
                best = Some(best.map_or(key_start, |b| b.min(key_start)));
            }
        }
        if let Some(start) = best {
            let rest = &arg[start..];
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            return rest[..end].to_string();
        }
        exit_err(&format!(
            "URL non valida: nessun /s/pub_... o /nshare/pub_... trovato in {arg}"
        ));
    }
    if arg.starts_with("pub_") {
        return arg.to_string();
    }
    exit_err(&format!("Atteso URL o sharekey 'pub_...', ricevuto: {arg}"));
}

fn first_bytes_lossy(s: &str, n: usize) -> String {
    let end = s.len().min(n);
    String::from_utf8_lossy(&s.as_bytes()[..end]).into_owned()
}

fn fetch_share(sharekey: &str, api_base: &str) -> Value {
    let url = format!("{api_base}/share/access/{sharekey}");
    let resp = ureq::get(&url)
        .set("User-Agent", USER_AGENT)
        .set("X-Web-Version", "3.0.0")
        .timeout(Duration::from_secs(30))
        .call();

    let body = match resp {
        Ok(r) => r.into_string().unwrap_or_default(),
        Err(ureq::Error::Status(code, r)) => {
            let b = r.into_string().unwrap_or_default();
            exit_err(&format!("HTTP {}: {}", code, first_bytes_lossy(&b, 300)));
        }
        Err(e) => exit_err(&format!("Errore di rete su {url}: {e}")),
    };

    let payload: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => exit_err(&format!("Risposta inattesa: {}", first_bytes_lossy(&body, 300))),
    };

    // Region redirect: status -302 with data.domains.api
    if payload.is_object() && payload.get("status").and_then(Value::as_i64) == Some(-302) {
        match payload.pointer("/data/domains/api").and_then(Value::as_str) {
            None => exit_err(&format!("Region mismatch ma no domain redirect: {payload}")),
            Some(next) if next == api_base => exit_err("Loop redirect bloccato."),
            Some(next) => return fetch_share(sharekey, next),
        }
    }

    if !payload.is_object() || payload.get("data_file").is_none() {
        exit_err(&format!(
            "Risposta inattesa: {}",
            first_bytes_lossy(&payload.to_string(), 300)
        ));
    }

    payload
}

fn fmt_ts(ms: i64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// Segments: `transaction_polish` or `trans_result` (first non-empty array), else empty.
fn pick_segments(df: &Value) -> Vec<&Value> {
    for key in ["transaction_polish", "trans_result"] {
        if let Some(arr) = df.get(key).and_then(Value::as_array) {
            if !arr.is_empty() {
                return arr.iter().collect();
            }
        }
    }
    Vec::new()
}

fn build_transcript(payload: &Value) -> String {
    let df = &payload["data_file"];
    let filename = df.get("filename").and_then(Value::as_str).unwrap_or("meeting");
    let duration_ms = df.get("duration").and_then(Value::as_i64).unwrap_or(0);
    let file_language = df.get("file_language").and_then(Value::as_str).unwrap_or("n/d");
    let owner_name = payload.get("owner_name").and_then(Value::as_str).unwrap_or("n/d");
    let segments = pick_segments(df);

    let mut lines: Vec<String> = vec![
        format!("# {filename}"),
        format!(
            "Durata: {} min {} sec",
            duration_ms / 60000,
            (duration_ms / 1000) % 60
        ),
        format!("Lingua: {file_language}"),
        format!("Owner: {owner_name}"),
        format!("Segmenti: {}", segments.len()),
        String::new(),
        "---".to_string(),
    ];

    let mut last_speaker: Option<String> = None;
    for seg in segments {
        let sp = seg.get("speaker").and_then(Value::as_str).unwrap_or("?").to_string();
        if last_speaker.as_deref() != Some(sp.as_str()) {
            lines.push(String::new());
            let st = seg.get("start_time").and_then(Value::as_i64).unwrap_or(0);
            lines.push(format!("[{}] {}:", fmt_ts(st), sp));
            last_speaker = Some(sp);
        }
        let content = seg.get("content").and_then(Value::as_str).unwrap_or("");
        lines.push(content.to_string());
    }

    lines.join("\n") + "\n"
}

fn build_summary(payload: &Value) -> String {
    let df = &payload["data_file"];
    let mut out: Vec<String> = Vec::new();
    if let Some(notes) = df.get("notes_list").and_then(Value::as_array) {
        for n in notes {
            let dt = n.get("data_type").and_then(Value::as_str).unwrap_or("");
            if dt == "auto_sum_note" || dt == "summary_note" {
                out.push(format!(
                    "# {}",
                    n.get("data_title").and_then(Value::as_str).unwrap_or("Riassunto")
                ));
                out.push(String::new());
                out.push(n.get("data_content").and_then(Value::as_str).unwrap_or("").to_string());
                out.push(String::new());
            }
        }
    }
    if out.is_empty() {
        out.push("(nessun riassunto disponibile)".to_string());
    }
    out.join("\n")
}

fn slugify(text: &str, maxlen: usize) -> String {
    // drop everything but word chars/whitespace/dash, then strip and lowercase
    let cleaned: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || c.is_whitespace() || *c == '-')
        .collect();
    let lowered = cleaned.trim().to_lowercase();
    // [-\s]+ -> "-"
    let mut slug = String::new();
    let mut prev_dash = false;
    for c in lowered.chars() {
        if c == '-' || c.is_whitespace() {
            if !prev_dash {
                slug.push('-');
                prev_dash = true;
            }
        } else {
            slug.push(c);
            prev_dash = false;
        }
    }
    let truncated: String = slug.chars().take(maxlen).collect();
    if truncated.is_empty() {
        "plaud".to_string()
    } else {
        truncated
    }
}

fn group_thousands(n: usize) -> String {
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

fn expanduser(s: &str) -> String {
    if s == "~" {
        std::env::var("HOME").unwrap_or_else(|_| s.to_string())
    } else if let Some(rest) = s.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/{rest}")
    } else {
        s.to_string()
    }
}

/// Mimics `str(PurePosixPath(dir) / name)`: "." is a no-op, a trailing slash collapses.
fn path_display(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir == "." {
        return name.to_string();
    }
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        format!("/{name}") // dir era "/"
    } else {
        format!("{trimmed}/{name}")
    }
}

struct Args {
    link: String,
    out_dir: String,
    prefix: String,
    raw: bool,
}

fn parse_args() -> Args {
    let mut link: Option<String> = None;
    let mut out_dir = ".".to_string();
    let mut prefix = String::new();
    let mut raw = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--raw" {
            raw = true;
        } else if a == "--out-dir" {
            out_dir = it.next().unwrap_or_else(|| arg_err("argument --out-dir: expected one argument"));
        } else if a == "--prefix" {
            prefix = it.next().unwrap_or_else(|| arg_err("argument --prefix: expected one argument"));
        } else if let Some(v) = a.strip_prefix("--out-dir=") {
            out_dir = v.to_string();
        } else if let Some(v) = a.strip_prefix("--prefix=") {
            prefix = v.to_string();
        } else if a.starts_with('-') && a != "-" {
            arg_err(&format!("unrecognized arguments: {a}"));
        } else if link.is_none() {
            link = Some(a);
        } else {
            arg_err(&format!("unrecognized arguments: {a}"));
        }
    }
    Args {
        link: link.unwrap_or_else(|| arg_err("the following arguments are required: link")),
        out_dir,
        prefix,
        raw,
    }
}

fn main() {
    let args = parse_args();

    let sharekey = parse_sharekey(&args.link);
    let short: String = sharekey.chars().take(24).collect();
    eprintln!("→ sharekey: {short}…");
    let payload = fetch_share(&sharekey, DEFAULT_API);

    let out_dir = expanduser(&args.out_dir);
    let _ = std::fs::create_dir_all(&out_dir);

    let prefix = if args.prefix.is_empty() {
        let fname = payload["data_file"]
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("plaud");
        slugify(fname, 60)
    } else {
        args.prefix.clone()
    };

    let write_out = |name: String, content: String| {
        let disp = path_display(&out_dir, &name);
        let _ = std::fs::write(&disp, &content);
        println!("✓ {} ({} bytes)", disp, group_thousands(content.len()));
    };

    write_out(format!("{prefix}-trascrizione.txt"), build_transcript(&payload));
    write_out(format!("{prefix}-riassunto.txt"), build_summary(&payload));

    if args.raw {
        let raw = serde_json::to_string_pretty(&payload).unwrap_or_default();
        write_out(format!("{prefix}-raw.json"), raw);
    }
}

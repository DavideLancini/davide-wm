//! Logging for the whole session: everything goes to journald, nothing to a
//! file. There is one `log` logger per process and the apps all live in the
//! compositor's process, so it is installed once, at the start, and maps each
//! record's target to a journal identifier (`journalctl -t davide-wa`).
//!
//! Records go over journald's native protocol (a datagram per record). A
//! record bigger than `MAX_MESSAGE` is cut there with a marker rather than
//! sent through a memfd: lines this long are a bug in the caller. Without a
//! journal socket the records go to stderr, still never to a file.
//!
//! `redirect_stderr` connects fd 2 to a journald stream, so that panics, the
//! `eprintln!`s and the children's stderr land in the journal too.

use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::{Mutex, OnceLock};

const SOCKET: &str = "/run/systemd/journal/socket";
const STREAM: &str = "/run/systemd/journal/stdout";
/// A message longer than this is cut.
const MAX_MESSAGE: usize = 32 * 1024;
const MARKER: &str = " [cut]";
/// The identifier of everything that is not an app's.
pub const DEFAULT: &str = "davide-wm";

/// Journal identifier of a `log` target (or module path).
pub fn identifier(target: &str) -> &'static str {
    let head = target.split("::").next().unwrap_or(target);
    match head {
        "wa" | "wacore" | "waproto" | "whatsapp_rust" => "davide-wa",
        h if h.starts_with("whatsapp_rust") || h.starts_with("wacore") => "davide-wa",
        "mail" => "davide-mail",
        "tasks" => "davide-tasks",
        "notes" => "davide-notes",
        "contacts" => "davide-contacts",
        "tg" => "davide-tg",
        "files" => "davide-files",
        "cast" => "davide-cast",
        _ => DEFAULT,
    }
}

static VERBOSE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While a guard lives, the libraries' targets log from `debug` too: wrap a
/// call that is known to fail in a way only their detail explains.
pub struct Verbose;

pub fn verbose() -> Verbose {
    VERBOSE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Verbose
}

impl Drop for Verbose {
    fn drop(&mut self) {
        VERBOSE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Our own targets log from `debug`, the libraries' from `info`.
fn ours(target: &str) -> bool {
    let head = target.split("::").next().unwrap_or(target);
    matches!(head, "wa" | "mail" | "tasks" | "notes" | "contacts" | "tg" | "files" | "cast" | "davide_wm" | "apps")
}

fn priority(l: log::Level) -> u8 {
    match l {
        log::Level::Error => 3,
        log::Level::Warn => 4,
        log::Level::Info => 6,
        log::Level::Debug | log::Level::Trace => 7,
    }
}

fn field(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    out.extend_from_slice(name.as_bytes());
    if value.contains(&b'\n') {
        out.push(b'\n');
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    } else {
        out.push(b'=');
    }
    out.extend_from_slice(value);
    out.push(b'\n');
}

fn cut(msg: &str) -> String {
    if msg.len() <= MAX_MESSAGE {
        return msg.to_string();
    }
    let mut end = MAX_MESSAGE - MARKER.len();
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{MARKER}", &msg[..end])
}

/// A record as a native-protocol datagram. Values with a newline use the
/// binary form (name, newline, length as 64 bit little endian, value).
pub fn encode(ident: &str, level: log::Level, target: &str, code: (Option<&str>, Option<u32>, Option<&str>), msg: &str) -> Vec<u8> {
    let (file, line, func) = code;
    let mut out = Vec::with_capacity(msg.len() + 128);
    field(&mut out, "MESSAGE", cut(msg).as_bytes());
    field(&mut out, "PRIORITY", priority(level).to_string().as_bytes());
    field(&mut out, "SYSLOG_IDENTIFIER", ident.as_bytes());
    field(&mut out, "TARGET", target.as_bytes());
    if let Some(f) = file {
        field(&mut out, "CODE_FILE", f.as_bytes());
    }
    if let Some(l) = line {
        field(&mut out, "CODE_LINE", l.to_string().as_bytes());
    }
    if let Some(f) = func {
        field(&mut out, "CODE_FUNC", f.as_bytes());
    }
    out
}

enum Sink {
    Journal(UnixDatagram),
    Stderr,
}

struct Logger {
    sink: Sink,
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        ours(m.target()) || m.level() <= log::Level::Info || (m.level() == log::Level::Debug && VERBOSE.load(std::sync::atomic::Ordering::Relaxed) > 0)
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let msg = r.args().to_string();
        match &self.sink {
            Sink::Journal(s) => {
                let d = encode(identifier(r.target()), r.level(), r.target(), (r.file(), r.line(), r.module_path()), &msg);
                if s.send(&d).is_err() {
                    let _ = writeln!(std::io::stderr(), "{} {}: {msg}", r.level(), r.target());
                }
            }
            Sink::Stderr => {
                let _ = writeln!(std::io::stderr(), "{} {}: {msg}", r.level(), r.target());
            }
        }
    }

    fn flush(&self) {}
}

fn journal() -> Option<UnixDatagram> {
    let s = UnixDatagram::unbound().ok()?;
    s.connect(SOCKET).ok()?;
    Some(s)
}

/// Installs the process's logger (once; later calls do nothing).
pub fn init() {
    let sink = journal().map_or(Sink::Stderr, Sink::Journal);
    let logger = Box::leak(Box::new(Logger { sink }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

/// One line straight to the journal under `ident` (for programs that do not
/// use the `log` crate); on stderr if there is no journal.
pub fn send(ident: &str, level: log::Level, msg: &str) {
    match journal() {
        Some(s) => {
            let _ = s.send(&encode(ident, level, ident, (None, None, None), msg));
        }
        None => {
            let _ = writeln!(std::io::stderr(), "{ident}: {msg}");
        }
    }
}

/// What a journald stream wants to hear first. With `level_prefix` a line
/// starting with `<N>` has priority N.
pub fn stream_header(ident: &str, priority: u8) -> String {
    format!("{ident}\n\n{priority}\n1\n0\n0\n0\n")
}

/// Connects fd `fd` (2, and optionally 1) to a journald stream named `ident`.
/// Nothing changes if the journal is not there or the fd already is a socket
/// (a stream of ours, kept across a live upgrade).
pub fn redirect(fd: i32, ident: &str) -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } == 0 && st.st_mode & libc::S_IFMT == libc::S_IFSOCK {
        return false;
    }
    let Ok(mut s) = UnixStream::connect(STREAM) else { return false };
    if s.write_all(stream_header(ident, 6).as_bytes()).is_err() {
        return false;
    }
    let _ = s.shutdown(std::net::Shutdown::Read);
    unsafe { libc::dup2(s.as_raw_fd(), fd) >= 0 }
}

/// Stderr to the journal as `ident`.
pub fn redirect_stderr(ident: &str) -> bool {
    redirect(2, ident)
}

/// Logs every panic (message, place, thread, backtrace) as an error before
/// the default hook runs. Panics caught by `catch_unwind` are logged too.
pub fn panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let t = std::thread::current();
        let msg = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".into());
        let at = info.location().map_or("?".to_string(), |l| format!("{}:{}", l.file(), l.line()));
        let bt = std::backtrace::Backtrace::force_capture();
        send("davide-wm", log::Level::Error, &format!("panic in thread {:?} at {at}: {msg}\n{bt}", t.name().unwrap_or("?")));
        default(info);
    }));
}

static MEMORY: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();

struct Memory;

impl log::Log for Memory {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, r: &log::Record) {
        if let Some(m) = MEMORY.get() {
            m.lock().unwrap().push((r.target().to_string(), r.args().to_string()));
        }
    }

    fn flush(&self) {}
}

/// For tests: keeps every record in memory instead of sending it. Returns the
/// lines (`target`, message) so far; the first call installs the logger.
pub fn memory() -> Vec<(String, String)> {
    let m = MEMORY.get_or_init(Mutex::default);
    if log::set_logger(&Memory).is_ok() {
        log::set_max_level(log::LevelFilter::Trace);
    }
    m.lock().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_record_is_name_equals_value_lines() {
        let d = encode("davide-wa", log::Level::Warn, "wa", (Some("a.rs"), Some(7), Some("wa::x")), "hello");
        let s = String::from_utf8(d).unwrap();
        assert_eq!(s, "MESSAGE=hello\nPRIORITY=4\nSYSLOG_IDENTIFIER=davide-wa\nTARGET=wa\nCODE_FILE=a.rs\nCODE_LINE=7\nCODE_FUNC=wa::x\n");
    }

    #[test]
    fn a_value_with_newlines_is_length_prefixed() {
        let d = encode("x", log::Level::Info, "t", (None, None, None), "a\nb=c\n");
        let head = b"MESSAGE\n";
        assert!(d.starts_with(head));
        assert_eq!(&d[head.len()..head.len() + 8], &6u64.to_le_bytes());
        assert_eq!(&d[head.len() + 8..head.len() + 14], b"a\nb=c\n");
        assert_eq!(d[head.len() + 14], b'\n');
        assert!(d[head.len() + 15..].starts_with(b"PRIORITY=6\n"));
    }

    #[test]
    fn priorities_follow_syslog() {
        let p = |l| priority(l);
        assert_eq!([p(log::Level::Error), p(log::Level::Warn), p(log::Level::Info), p(log::Level::Debug), p(log::Level::Trace)], [3, 4, 6, 7, 7]);
    }

    #[test]
    fn a_huge_message_is_cut_on_a_character_boundary_with_a_marker() {
        let m = "è".repeat(MAX_MESSAGE);
        let c = cut(&m);
        assert!(c.len() <= MAX_MESSAGE && c.ends_with(MARKER));
        assert_eq!(cut("short"), "short");
    }

    #[test]
    fn targets_map_to_identifiers() {
        for (t, i) in [
            ("wa", "davide-wa"),
            ("whatsapp_rust::client", "davide-wa"),
            ("whatsapp_rust_tokio_transport", "davide-wa"),
            ("wacore::x", "davide-wa"),
            ("mail", "davide-mail"),
            ("tasks", "davide-tasks"),
            ("notes", "davide-notes"),
            ("contacts", "davide-contacts"),
            ("tg", "davide-tg"),
            ("files", "davide-files"),
            ("davide_wm::apps", "davide-wm"),
            ("rustls::client", "davide-wm"),
        ] {
            assert_eq!(identifier(t), i, "{t}");
        }
    }

    #[test]
    fn the_stream_header_asks_for_level_prefixes() {
        assert_eq!(stream_header("davide-wm", 6), "davide-wm\n\n6\n1\n0\n0\n0\n");
    }

    #[test]
    fn our_targets_log_from_debug_and_libraries_from_info() {
        let l = Logger { sink: Sink::Stderr };
        let m = |t, lv| log::Metadata::builder().target(t).level(lv).build();
        assert!(log::Log::enabled(&l, &m("wa", log::Level::Debug)));
        assert!(log::Log::enabled(&l, &m("rustls", log::Level::Info)));
        assert!(!log::Log::enabled(&l, &m("rustls", log::Level::Debug)));
    }

    #[test]
    fn a_datagram_reaches_a_listener() {
        let dir = std::env::temp_dir().join(format!("jlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s");
        let l = UnixDatagram::bind(&path).unwrap();
        let s = UnixDatagram::unbound().unwrap();
        s.connect(&path).unwrap();
        s.send(&encode("i", log::Level::Info, "t", (None, None, None), "m")).unwrap();
        let mut b = [0; 256];
        let n = l.recv(&mut b).unwrap();
        assert!(b[..n].starts_with(b"MESSAGE=m\n"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Nothing of ours writes a log file: no source names one. (Data files
    /// that are not logs are listed here.)
    #[test]
    fn no_crate_opens_a_log_file() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let allowed = ["crates/tg/src/secret.rs", "crates/tg/src/secret_link.rs", "crates/files/src/mime.rs", "crates/tg/src/lib.rs", "crates/jlog/src/lib.rs"];
        let mut bad = Vec::new();
        let mut dirs = vec![root.join("crates"), root.join("cli")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace("../", "");
                    if allowed.iter().any(|a| rel.ends_with(a)) {
                        continue;
                    }
                    for (n, l) in std::fs::read_to_string(&p).unwrap().lines().enumerate() {
                        if ["\"log\"", ".log\"", "log.1", "log.old", "wa.log", "mail.log"].iter().any(|k| l.contains(k)) && !l.trim_start().starts_with("//") {
                            bad.push(format!("{rel}:{}: {}", n + 1, l.trim()));
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "log files: {bad:#?}");
    }
}

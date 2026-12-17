//! mail's log: what the back end does, one line each, in `mail.log` in the
//! data directory (readable by the owner only), so that what was done and why
//! it did not work can be read later. Never written: passwords and tokens,
//! message headers and bodies, addresses; counts and lengths only.
//!
//! Our own lines use the target `mail` (all levels); the libraries' (rustls)
//! come with their own targets from `info` up. The file is renamed to `mail.log.1` at
//! 4 MiB, the one before it dropped.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

const LIMIT: u64 = 4 << 20;

struct FileLog {
    path: PathBuf,
    file: Mutex<(File, u64)>,
}

fn open(path: &PathBuf) -> std::io::Result<(File, u64)> {
    let f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((f, len))
}

/// `2026-12-17 15:44:03.123`, local time.
fn stamp() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = now.as_secs() as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, now.subsec_millis())
}

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target() == "mail" || m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("{} {:5} {} {}\n", stamp(), r.level(), r.target(), r.args());
        let Ok(mut g) = self.file.lock() else { return };
        if g.1 > LIMIT {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
            if let Ok(f) = open(&self.path) {
                *g = f;
            }
        }
        if g.0.write_all(line.as_bytes()).is_ok() {
            g.1 += line.len() as u64;
        }
    }

    fn flush(&self) {}
}

/// Starts logging to `dir/mail.log` (once per process; later calls do nothing).
pub fn init(dir: &std::path::Path) {
    let path = dir.join("mail.log");
    let Ok(file) = open(&path) else { return };
    let logger = Box::leak(Box::new(FileLog { path, file: Mutex::new(file) }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

#[doc(hidden)]
pub fn line(args: std::fmt::Arguments) {
    ::log::info!(target: "mail", "{args}");
}

/// Our own line: what the back end (or the window) did.
#[macro_export]
macro_rules! note {
    ($($t:tt)*) => { $crate::log::line(format_args!($($t)*)) };
}

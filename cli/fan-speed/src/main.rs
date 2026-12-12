//! fan-speed — reads the fan RPMs via huawei-wmi debugfs and prints their average.
//!
//! Rust rewrite of the bash script `~/7Scripts/fan-speed`.
//! Requires root: if it is not, it re-executes itself under `sudo`. It reads the
//! two fans by writing the WMI argument to `.../arg` and reading `.../call`,
//! parses the response and prints `(fan0 + fan1) / 2`.

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int};
use std::os::unix::process::CommandExt;
use std::process::Command;

const ARG_PATH: &str = "/sys/kernel/debug/huawei-wmi/arg";
const CALL_PATH: &str = "/sys/kernel/debug/huawei-wmi/call";

const R_OK: c_int = 4;
const W_OK: c_int = 2;

extern "C" {
    fn geteuid() -> u32;
    fn access(path: *const c_char, mode: c_int) -> c_int;
}

fn access_ok(path: &str, mode: c_int) -> bool {
    match CString::new(path) {
        Ok(c) => unsafe { access(c.as_ptr(), mode) == 0 },
        Err(_) => false,
    }
}

/// WMI argument for fan `index`: `(index << 16) | 0x0802`, as 16 hex digits.
fn fan_arg(index: u64) -> String {
    format!("0x{:016x}", (index << 16) | 0x0802)
}

/// Extracts the RPMs from the WMI response.
/// Equivalent of `\},\{0x<hex>,0x(<lo>),0x(<hi>)` → `hi*256 + lo` (first match).
fn parse_rpm(response: &str) -> Option<u64> {
    let b = response.as_bytes();
    for start in 0..b.len() {
        if let Some((lo, hi)) = try_match(b, start) {
            return Some(hi * 256 + lo);
        }
    }
    None
}

fn try_match(b: &[u8], start: usize) -> Option<(u64, u64)> {
    let mut j = start;
    if !lit(b, &mut j, b"},{0x") {
        return None;
    }
    hexrun(b, &mut j)?; // first field, ignored
    if !lit(b, &mut j, b",0x") {
        return None;
    }
    let lo_start = j;
    hexrun(b, &mut j)?;
    let lo = u64::from_str_radix(std::str::from_utf8(&b[lo_start..j]).ok()?, 16).ok()?;
    if !lit(b, &mut j, b",0x") {
        return None;
    }
    let hi_start = j;
    hexrun(b, &mut j)?;
    let hi = u64::from_str_radix(std::str::from_utf8(&b[hi_start..j]).ok()?, 16).ok()?;
    Some((lo, hi))
}

fn lit(b: &[u8], j: &mut usize, s: &[u8]) -> bool {
    if *j + s.len() <= b.len() && &b[*j..*j + s.len()] == s {
        *j += s.len();
        true
    } else {
        false
    }
}

/// Consumes one or more hex digits; None if there are none.
fn hexrun(b: &[u8], j: &mut usize) -> Option<()> {
    let start = *j;
    while *j < b.len() && b[*j].is_ascii_hexdigit() {
        *j += 1;
    }
    if *j > start {
        Some(())
    } else {
        None
    }
}

fn read_fan_rpm(index: u64) -> u64 {
    let arg = fan_arg(index);
    if fs::write(ARG_PATH, &arg).is_err() {
        std::process::exit(1); // like `set -e` on a failed redirect
    }
    let response = match fs::read_to_string(CALL_PATH) {
        Ok(r) => r,
        Err(_) => std::process::exit(1),
    };
    match parse_rpm(&response) {
        Some(v) => v,
        None => {
            eprintln!("unable to parse huawei-wmi fan response");
            std::process::exit(1);
        }
    }
}

fn main() {
    // If not root, re-execute under sudo (like `exec sudo -- "$0" "$@"`).
    if unsafe { geteuid() } != 0 {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(_) => std::process::exit(1),
        };
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        let err = Command::new("sudo").arg("--").arg(&exe).args(&args).exec();
        eprintln!("fan-speed: unable to re-exec via sudo: {err}");
        std::process::exit(1);
    }

    if !access_ok(ARG_PATH, W_OK) || !access_ok(CALL_PATH, R_OK) {
        eprintln!("huawei-wmi debugfs interface is not available");
        std::process::exit(1);
    }

    let fan0 = read_fan_rpm(0);
    let fan1 = read_fan_rpm(1);

    println!("{}", (fan0 + fan1) / 2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_encoding() {
        assert_eq!(fan_arg(0), "0x0000000000000802");
        assert_eq!(fan_arg(1), "0x0000000000010802");
    }

    #[test]
    fn parse_basic() {
        // lo=0x2a=42, hi=0x0f=15 -> 15*256+42 = 3882
        assert_eq!(parse_rpm("},{0x0,0x2a,0x0f"), Some(3882));
        // lo=0xff=255, hi=0 -> 255
        assert_eq!(parse_rpm("},{0x1,0xff,0x0"), Some(255));
        // lo=0, hi=0x10=16 -> 4096
        assert_eq!(parse_rpm("},{0x0,0x00,0x10"), Some(4096));
    }

    #[test]
    fn parse_leftmost_with_junk() {
        // junk before, trailing data after -> lo=1, hi=2 -> 513
        assert_eq!(parse_rpm("prefix},{0x0,0x01,0x02, more"), Some(513));
    }

    #[test]
    fn parse_uppercase_hex() {
        // lo=0xAB=171, hi=0xCD=205 -> 205*256+171 = 52651
        assert_eq!(parse_rpm("},{0x0,0xAB,0xCD"), Some(52651));
    }

    #[test]
    fn parse_no_match() {
        assert_eq!(parse_rpm("nothing here"), None);
        assert_eq!(parse_rpm("},{0x0,0x2a"), None); // third field missing
        assert_eq!(parse_rpm(""), None);
    }
}

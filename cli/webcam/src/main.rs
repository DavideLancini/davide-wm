//! webcam — pins the external C920's image parameters to fixed values.
//!
//! The office has controlled, unchanging lighting, so every automatic
//! adjustment (exposure, white balance, focus) only introduces drift. This
//! disables them and applies one saved profile.
//!
//! Only the external camera is touched, matched by USB id through
//! `/dev/v4l/by-id`: the laptop's built-in camera must keep auto-adjusting,
//! since it gets used in unpredictable lighting.
//!
//! V4L2 offers no way to lock a control — whoever can open the device can
//! write it. Persistence comes from the camera's own firmware, which keeps
//! values across stream open/close, plus a udev rule that reapplies the
//! profile whenever the camera reappears (the dock reconnects often).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Stable path of the external camera's capture device. The `/dev/videoN`
/// number shifts with enumeration order, so never match on it.
const C920_BY_ID: &str = "/dev/v4l/by-id/usb-046d_HD_Pro_Webcam_C920-video-index0";

/// One control and the value to pin it to.
struct Ctrl {
    name: &'static str,
    value: i32,
}

/// Controls that disable automatic adjustment. Applied before the manual
/// values: a manual control reads as `inactive` while its automation is on,
/// and writes to it are silently dropped.
const AUTO_OFF: &[Ctrl] = &[
    Ctrl { name: "auto_exposure", value: 1 },             // 1 = Manual Mode
    Ctrl { name: "white_balance_automatic", value: 0 },
    Ctrl { name: "focus_automatic_continuous", value: 0 },
    Ctrl { name: "exposure_dynamic_framerate", value: 0 },
    Ctrl { name: "backlight_compensation", value: 0 },
];

/// Fixed image profile. Starting values — tuned by eye against the office
/// lighting, then written here.
const PROFILE: &[Ctrl] = &[
    Ctrl { name: "brightness", value: 128 },
    Ctrl { name: "contrast", value: 128 },
    Ctrl { name: "saturation", value: 128 },
    Ctrl { name: "sharpness", value: 128 },
    Ctrl { name: "gain", value: 0 },
    Ctrl { name: "power_line_frequency", value: 1 },      // 1 = 50 Hz (EU)
    Ctrl { name: "white_balance_temperature", value: 4500 },
    Ctrl { name: "exposure_time_absolute", value: 250 },
    Ctrl { name: "focus_absolute", value: 0 },            // 0 = infinity
    Ctrl { name: "zoom_absolute", value: 100 },
    Ctrl { name: "pan_absolute", value: 0 },
    Ctrl { name: "tilt_absolute", value: 0 },
];

/// Resolves the external camera, following the by-id symlink.
///
/// Returns `None` when the camera is absent — the normal case away from the
/// dock, not an error.
fn device() -> Option<PathBuf> {
    let p = Path::new(C920_BY_ID);
    p.exists().then(|| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

fn v4l2(dev: &Path, args: &[String]) -> bool {
    Command::new("v4l2-ctl")
        .arg("-d")
        .arg(dev)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Applies `ctrls` in one `v4l2-ctl` call. Returns false if the call failed.
fn set_ctrls(dev: &Path, ctrls: &[Ctrl]) -> bool {
    let args: Vec<String> =
        ctrls.iter().map(|c| format!("--set-ctrl={}={}", c.name, c.value)).collect();
    v4l2(dev, &args)
}

/// Current value of one control, as reported by the driver.
fn get_ctrl(dev: &Path, name: &str) -> Option<i32> {
    let out = Command::new("v4l2-ctl")
        .arg("-d")
        .arg(dev)
        .arg(format!("--get-ctrl={name}"))
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_get_ctrl(&String::from_utf8_lossy(&out.stdout))
}

/// Parses `v4l2-ctl --get-ctrl` output: `"brightness: 200"` -> `200`.
///
/// Menu controls append their label (`"auto_exposure: 1 (Manual Mode)"`), so
/// only the first whitespace-separated token after the colon is the value.
fn parse_get_ctrl(s: &str) -> Option<i32> {
    s.split(':').nth(1)?.split_whitespace().next()?.parse().ok()
}

fn apply() -> i32 {
    let Some(dev) = device() else {
        eprintln!("webcam: C920 not connected");
        return 1;
    };
    // Order matters: automation off first, or the manual controls stay inactive.
    if !set_ctrls(&dev, AUTO_OFF) {
        eprintln!("webcam: failed to disable automatic controls on {}", dev.display());
        return 1;
    }
    if !set_ctrls(&dev, PROFILE) {
        eprintln!("webcam: failed to apply profile on {}", dev.display());
        return 1;
    }
    println!("webcam: profile applied to {}", dev.display());
    0
}

fn status() -> i32 {
    let Some(dev) = device() else {
        println!("C920: not connected");
        return 0;
    };
    println!("C920: {}", dev.display());
    let mut out = String::new();
    for c in AUTO_OFF.iter().chain(PROFILE) {
        let actual = get_ctrl(&dev, c.name);
        let mark = match actual {
            Some(v) if v == c.value => "ok  ",
            Some(_) => "DRIFT",
            None => "?   ",
        };
        let shown = actual.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
        let _ = writeln!(out, "  {mark} {:<28} {shown} (want {})", c.name, c.value);
    }
    print!("{out}");
    0
}

/// Restores the camera's own automatic behaviour, for when the fixed profile
/// is in the way (different lighting, troubleshooting).
fn auto() -> i32 {
    let Some(dev) = device() else {
        eprintln!("webcam: C920 not connected");
        return 1;
    };
    let on = [
        Ctrl { name: "auto_exposure", value: 3 },
        Ctrl { name: "white_balance_automatic", value: 1 },
        Ctrl { name: "focus_automatic_continuous", value: 1 },
    ];
    if !set_ctrls(&dev, &on) {
        eprintln!("webcam: failed to restore automatic controls");
        return 1;
    }
    println!("webcam: automatic controls restored");
    0
}

fn usage() -> ! {
    eprintln!("usage: webcam <apply|status|auto|device>");
    std::process::exit(2);
}

fn main() {
    let code = match std::env::args().nth(1).as_deref() {
        Some("apply") => apply(),
        Some("status") => status(),
        Some("auto") => auto(),
        Some("device") => match device() {
            Some(d) => {
                println!("{}", d.display());
                0
            }
            None => {
                eprintln!("webcam: C920 not connected");
                1
            }
        },
        _ => usage(),
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_ctrl_output_parsed() {
        assert_eq!(parse_get_ctrl("brightness: 200"), Some(200));
        assert_eq!(parse_get_ctrl("exposure_time_absolute: 3\n"), Some(3));
        assert_eq!(parse_get_ctrl("pan_absolute: -36000"), Some(-36000));
        // Menu controls carry a trailing label.
        assert_eq!(parse_get_ctrl("auto_exposure: 1 (Manual Mode)"), Some(1));
        assert_eq!(parse_get_ctrl("power_line_frequency: 1 (50 Hz)"), Some(1));
        assert_eq!(parse_get_ctrl("garbage"), None);
        assert_eq!(parse_get_ctrl(""), None);
    }

    #[test]
    fn automation_is_disabled_before_manual_values() {
        // A manual control reads `inactive` while its automation is on, so the
        // pairs must not be reordered into a single list.
        for pair in [
            ("auto_exposure", "exposure_time_absolute"),
            ("white_balance_automatic", "white_balance_temperature"),
            ("focus_automatic_continuous", "focus_absolute"),
        ] {
            assert!(AUTO_OFF.iter().any(|c| c.name == pair.0), "{} must be in AUTO_OFF", pair.0);
            assert!(PROFILE.iter().any(|c| c.name == pair.1), "{} must be in PROFILE", pair.1);
        }
    }

    #[test]
    fn profile_values_are_in_hardware_range() {
        // Ranges as reported by the C920; a value outside them is dropped by
        // the driver without an error.
        for c in PROFILE {
            let ok = match c.name {
                "brightness" | "contrast" | "saturation" | "sharpness" | "gain" => {
                    (0..=255).contains(&c.value)
                }
                "power_line_frequency" => (0..=2).contains(&c.value),
                "white_balance_temperature" => (2800..=7500).contains(&c.value),
                "exposure_time_absolute" => (3..=2047).contains(&c.value),
                "focus_absolute" => (0..=250).contains(&c.value),
                "zoom_absolute" => (100..=500).contains(&c.value),
                "pan_absolute" | "tilt_absolute" => (-36000..=36000).contains(&c.value),
                _ => true,
            };
            assert!(ok, "{} = {} out of range", c.name, c.value);
        }
    }

    #[test]
    fn external_camera_matched_by_usb_id_not_device_number() {
        assert!(C920_BY_ID.contains("046d_HD_Pro_Webcam_C920"));
        assert!(!C920_BY_ID.contains("/dev/video"));
    }
}

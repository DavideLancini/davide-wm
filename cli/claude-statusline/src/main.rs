//! Claude Code status line: model/effort, cwd, and remaining rate-limit quota.
//!
//! Reads the status JSON Claude Code writes to stdin and prints one line.

use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Formats a number of seconds as the largest non-zero units, e.g. `2d3h`.
///
/// Rounds up to the next whole minute, so a reset that is seconds away still
/// reads as `1m` rather than `0m`.
fn fmt_reset(seconds: i64) -> String {
    let mins = ((seconds.max(0)) + 59) / 60;
    let (d, h, m) = (mins / 1440, (mins % 1440) / 60, mins % 60);
    let mut out = String::new();
    if d > 0 {
        out.push_str(&format!("{d}d"));
    }
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if out.is_empty() {
        "0m".to_string()
    } else {
        out
    }
}

/// Percentage left of a rate limit window, plus how long until it resets.
fn limit(data: &Value, key: &str, now: i64) -> (i64, String) {
    let lim = &data["rate_limits"][key];
    let used = lim["used_percentage"].as_f64().unwrap_or(0.0);
    let remaining = (100.0 - used).round() as i64;
    let resets_at = lim["resets_at"].as_i64().unwrap_or(now);
    (remaining, fmt_reset(resets_at - now))
}

/// Renders the status line from the parsed payload.
fn render(data: &Value, now: i64) -> String {
    let model = data["model"]["display_name"].as_str().unwrap_or("?");
    let effort = data["effort"]["level"].as_str().unwrap_or("?");
    let cwd = data["workspace"]["current_dir"].as_str().unwrap_or("");
    let dirname = match cwd.trim_end_matches('/').rsplit('/').next() {
        Some(d) if !d.is_empty() => d,
        _ => "/",
    };

    let (five, five_reset) = limit(data, "five_hour", now);
    let (week, week_reset) = limit(data, "seven_day", now);

    let ctx = &data["context_window"];
    let ctx_used = ctx["total_input_tokens"].as_i64().unwrap_or(0)
        + ctx["total_output_tokens"].as_i64().unwrap_or(0);
    let ctx_pct = ctx["used_percentage"].as_f64().unwrap_or(0.0).round() as i64;
    let ctx_used_str = if ctx_used >= 1000 {
        format!("{}k", ctx_used / 1000)
    } else {
        ctx_used.to_string()
    };

    format!(
        "{model}/{effort} {dirname} - {five}% [{five_reset}] - {week}% [{week_reset}] - {ctx_used_str} ({ctx_pct}%)"
    )
}

fn main() {
    let mut buf = String::new();
    if std::io::stdin().read_to_string(&mut buf).is_err() {
        return;
    }
    let data: Value = serde_json::from_str(&buf).unwrap_or(Value::Null);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    println!("{}", render(&data, now));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_formats_largest_units_first() {
        assert_eq!(fmt_reset(0), "0m");
        assert_eq!(fmt_reset(1), "1m"); // rounds up: never shows 0m while time is left
        assert_eq!(fmt_reset(60), "1m");
        assert_eq!(fmt_reset(3600), "1h");
        assert_eq!(fmt_reset(3660), "1h1m");
        assert_eq!(fmt_reset(86400), "1d");
        assert_eq!(fmt_reset(90060), "1d1h1m");
        assert_eq!(fmt_reset(-5), "0m"); // a reset already in the past
    }

    #[test]
    fn limit_reports_remaining_not_used() {
        let data: Value = serde_json::from_str(
            r#"{"rate_limits":{"five_hour":{"used_percentage":12.4,"resets_at":1000}}}"#,
        )
        .unwrap();
        assert_eq!(limit(&data, "five_hour", 400), (88, "10m".to_string()));
    }

    #[test]
    fn limit_defaults_to_full_when_absent() {
        let data = Value::Null;
        assert_eq!(limit(&data, "five_hour", 500), (100, "0m".to_string()));
    }

    #[test]
    fn full_line_matches_python_output() {
        let data: Value = serde_json::from_str(
            r#"{
                "model": {"display_name": "Opus 5"},
                "effort": {"level": "high"},
                "workspace": {"current_dir": "/home/d/0Projects/dawn/"},
                "rate_limits": {
                    "five_hour": {"used_percentage": 25, "resets_at": 4600},
                    "seven_day": {"used_percentage": 60.6, "resets_at": 90600}
                },
                "context_window": {
                    "total_input_tokens": 41000,
                    "total_output_tokens": 1500,
                    "used_percentage": 21.3
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            render(&data, 1000),
            "Opus 5/high dawn - 75% [1h] - 39% [1d54m] - 42k (21%)"
        );
    }

    #[test]
    fn empty_payload_degrades_to_placeholders() {
        assert_eq!(render(&Value::Null, 0), "?/? / - 100% [0m] - 100% [0m] - 0 (0%)");
    }
}

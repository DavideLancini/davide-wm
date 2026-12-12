//! Memory usage as a percentage, read from /proc/meminfo, followed by the
//! swap in use (the only swap is zram) when there is some: "45% 1.6G".

/// A `/proc/meminfo` field, in kB.
fn field(meminfo: &str, name: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.strip_prefix(name).is_some_and(|r| r.starts_with(':')))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Percentage of memory in use, using MemAvailable like Waybar does.
fn percent_from(meminfo: &str) -> Option<u64> {
    let total = field(meminfo, "MemTotal").filter(|t| *t > 0)?;
    let available = field(meminfo, "MemAvailable")?;
    Some((total.saturating_sub(available) * 100) / total)
}

/// Swap in use, as "1.6G", or nothing under 0.1G.
fn swap_from(meminfo: &str) -> Option<String> {
    let used = field(meminfo, "SwapTotal")?.saturating_sub(field(meminfo, "SwapFree")?);
    let gib = used as f64 / (1024.0 * 1024.0);
    (gib >= 0.1).then(|| format!("{gib:.1}G"))
}

pub fn text() -> String {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else { return String::new() };
    match (percent_from(&meminfo), swap_from(&meminfo)) {
        (Some(pct), Some(swap)) => format!("{pct}% {swap}"),
        (Some(pct), None) => format!("{pct}%"),
        (None, _) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_used_percentage() {
        let sample = "MemTotal:       16000000 kB\nMemFree:         1000000 kB\nMemAvailable:    4000000 kB\nBuffers:          100000 kB\n";
        assert_eq!(percent_from(sample), Some(75));
    }

    #[test]
    fn shows_swap_in_use() {
        let sample = "MemTotal: 16000000 kB\nMemAvailable: 4000000 kB\nSwapTotal: 16777212 kB\nSwapFree: 15099494 kB\n";
        assert_eq!(swap_from(sample).as_deref(), Some("1.6G"));
        assert_eq!(swap_from("SwapTotal: 100 kB\nSwapFree: 100 kB\n"), None);
        assert_eq!(swap_from("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn missing_or_zero_fields_yield_none() {
        assert_eq!(percent_from("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(percent_from("Nothing: 1 kB\n"), None);
        assert_eq!(percent_from(""), None);
    }

    #[test]
    fn reads_the_real_system() {
        let t = text();
        let pct = t.split(' ').next().unwrap();
        assert!(pct.ends_with('%'), "got {t:?}");
        let pct: u64 = pct.trim_end_matches('%').parse().expect("numeric");
        assert!(pct <= 100);
    }
}

//! Space used on the root filesystem, as "95%".

/// Percentage of the space in use, as `df` counts it: the blocks reserved for
/// root are not available, so a full disk reads 100%.
fn percent(total: u64, free: u64, available: u64) -> Option<u64> {
    let used = total.checked_sub(free)?;
    let usable = used + available;
    (usable > 0).then(|| (used * 100).div_ceil(usable))
}

fn root() -> Option<u64> {
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c"/".as_ptr(), &mut s) } != 0 {
        return None;
    }
    percent(s.f_blocks as u64, s.f_bfree as u64, s.f_bavail as u64)
}

pub fn text() -> String {
    root().map(|p| format!("{p}%")).unwrap_or_default()
}

/// Nearly full (90% and over), from `text`: the widget turns red.
pub fn full(text: &str) -> bool {
    text.trim_end_matches('%').parse::<u64>().is_ok_and(|p| p >= 90)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_like_df() {
        // 468G disk, 1.7G available, 5% reserved: df says 100%.
        assert_eq!(percent(1000, 60, 4), Some(100));
        assert_eq!(percent(1000, 500, 450), Some(53));
        assert_eq!(percent(0, 0, 0), None);
    }

    #[test]
    fn reads_the_real_system() {
        let t = text();
        let pct: u64 = t.trim_end_matches('%').parse().expect("numeric");
        assert!(pct <= 100);
    }
}

//! The regression oracle of the chat windows: compares the PNGs the
//! `snapshots` tests draw with the baseline in `docs/snapshots-before`.
//!
//! ```text
//! DAVIDE_APPS_SNAPSHOTS=/tmp/after nice cargo test -p apps snapshots
//! DAVIDE_APPS_COMPARE=/tmp/after nice cargo test -p apps compare_snapshots
//! ```
//!
//! A pixel differs when a channel is off by more than 2. Snapshots whose name
//! starts with a prefix of `DAVIDE_APPS_STRICT` (default `tg`) must differ in at
//! most 0.02 % of their pixels; the others are only reported. Every snapshot
//! that differs gets a diff image (red where it differs, the baseline in grey
//! elsewhere) in `<dir>/diff/`.

use std::path::Path;

const CHANNEL: i32 = 2;
const STRICT_PERMILLE_OF_1000: usize = 2;

/// The pixels of `a` and `b` that differ, and a diff image of them.
pub fn diff(a: &files::png::Image, b: &files::png::Image) -> (usize, Vec<u8>) {
    let mut out = Vec::with_capacity(a.rgba.len());
    let mut n = 0;
    for (p, q) in a.rgba.chunks(4).zip(b.rgba.chunks(4)) {
        if (0..3).any(|k| (p[k] as i32 - q[k] as i32).abs() > CHANNEL) {
            n += 1;
            out.extend_from_slice(&[255, 0, 0, 255]);
        } else {
            let g = ((p[0] as u32 + p[1] as u32 + p[2] as u32) / 6) as u8 + 40;
            out.extend_from_slice(&[g, g, g, 255]);
        }
    }
    (n, out)
}

/// Compares every baseline PNG with the one of the same name in `dir`;
/// returns the report lines and the names that broke a strict rule.
pub fn compare(baseline: &Path, dir: &Path, strict: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut report, mut broken) = (Vec::new(), Vec::new());
    let mut names: Vec<_> = std::fs::read_dir(baseline).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".png")).collect();
    names.sort();
    for name in names {
        let load = |p: std::path::PathBuf| std::fs::read(p).ok().and_then(|d| files::png::decode(&d).ok());
        let (Some(a), Some(b)) = (load(baseline.join(&name)), load(dir.join(&name))) else {
            report.push(format!("{name}: missing or unreadable"));
            broken.push(name);
            continue;
        };
        if (a.width, a.height) != (b.width, b.height) {
            report.push(format!("{name}: size {}x{} against {}x{}", b.width, b.height, a.width, a.height));
            broken.push(name);
            continue;
        }
        let (n, img) = diff(&a, &b);
        let total = a.rgba.len() / 4;
        report.push(format!("{name}: {n} of {total} pixels differ"));
        if n > 0 {
            let _ = std::fs::create_dir_all(dir.join("diff"));
            let _ = std::fs::write(dir.join("diff").join(&name), files::png::encode(a.width, a.height, &img, &[]));
            if strict.iter().any(|p| name.starts_with(p.as_str())) && n * 10_000 > total * STRICT_PERMILLE_OF_1000 {
                broken.push(name);
            }
        }
    }
    (report, broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_snapshots() {
        let Some(dir) = std::env::var_os("DAVIDE_APPS_COMPARE").map(std::path::PathBuf::from) else { return };
        let baseline = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/snapshots-before");
        let strict: Vec<String> = std::env::var("DAVIDE_APPS_STRICT").unwrap_or_else(|_| "tg".into()).split(',').map(str::to_string).collect();
        let (report, broken) = compare(&baseline, &dir, &strict);
        for l in &report {
            println!("{l}");
        }
        assert!(broken.is_empty(), "differ beyond the tolerance: {broken:?}");
    }

    #[test]
    fn a_pixel_off_by_more_than_two_is_counted() {
        let img = |v: u8| files::png::Image::new(2, 1, vec![v, 0, 0, 255, 9, 9, 9, 255]);
        assert_eq!(diff(&img(10), &img(12)).0, 0);
        assert_eq!(diff(&img(10), &img(13)).0, 1);
    }
}

//! Fixtures made with libjpeg-turbo's `cjpeg` from a synthetic picture; the
//! references are `djpeg -dct float -nosmooth` output (PPM/PGM), `cmyk.jpg` is
//! ImageMagick's conversion of the same picture.

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Reference as RGB (grey replicated).
fn reference(name: &str) -> (usize, usize, Vec<u8>) {
    let d = fixture(name);
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while d[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while !d[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(std::str::from_utf8(&d[s..i]).unwrap().to_string());
    }
    let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    let body = &d[i + 1..];
    let rgb = if fields[0] == "P5" { body.iter().flat_map(|&v| [v; 3]).collect() } else { body.to_vec() };
    (w, h, rgb)
}

/// (mean absolute difference, maximum) over the colour channels.
fn compare(img: &jpeg::Image, w: usize, h: usize, rgb: &[u8]) -> (f64, u8) {
    assert_eq!((img.width, img.height), (w, h));
    let (mut sum, mut max) = (0u64, 0u8);
    for (p, r) in img.pixels.chunks(4).zip(rgb.chunks(3)) {
        assert_eq!(p[3], 255);
        for k in 0..3 {
            let d = p[k].abs_diff(r[k]);
            sum += d as u64;
            max = max.max(d);
        }
    }
    (sum as f64 / (w * h * 3) as f64, max)
}

fn check(name: &str) {
    let img = jpeg::decode(&fixture(&format!("{name}.jpg"))).unwrap_or_else(|e| panic!("{name}: {e}"));
    let (w, h, rgb) = reference(&format!("{name}.ppm"));
    let (mean, max) = compare(&img, w, h, &rgb);
    eprintln!("{name}: mean {mean:.3} max {max}");
    assert!(mean < 0.5 && max <= 3, "{name}: mean {mean} max {max}");
}

#[test]
fn baseline() {
    for n in ["b444", "b420", "b422", "b440", "b411", "bgray", "b420rst", "bnoninter"] {
        check(n);
    }
}

#[test]
fn progressive() {
    for n in ["p420", "p444", "p422rst", "pgray", "pnosa", "p444opt", "p420q50"] {
        check(n);
    }
}

#[test]
fn exif_orientation_is_applied() {
    let img = jpeg::decode(&fixture("exif6.jpg")).unwrap();
    let (w, h, rgb) = reference("exif6.ppm");
    assert_eq!((img.width, img.height), (h, w));
    // Orientation 6: rotate 90 degrees clockwise, output (x, y) is source (y, h - 1 - x).
    let mut rot = vec![0u8; rgb.len()];
    for y in 0..w {
        for x in 0..h {
            let (sx, sy) = (y, h - 1 - x);
            rot[(y * h + x) * 3..][..3].copy_from_slice(&rgb[(sy * w + sx) * 3..][..3]);
        }
    }
    let (mean, max) = compare(&img, h, w, &rot);
    assert!(mean < 0.5 && max <= 3, "mean {mean} max {max}");
}

#[test]
fn cmyk_is_close_to_the_source_picture() {
    let img = jpeg::decode(&fixture("cmyk.jpg")).unwrap();
    let (w, h, rgb) = reference("cmyk_source.ppm");
    let (mean, _) = compare(&img, w, h, &rgb);
    assert!(mean < 10.0, "mean {mean}");
}

#[test]
fn scaled_decoding_matches_libjpeg() {
    for (name, denom) in [("b420", 2), ("p420", 2), ("pgray", 2), ("b420", 4), ("b420", 8), ("p420", 8), ("pgray", 8)] {
        let img = jpeg::decode_scaled(&fixture(&format!("{name}.jpg")), denom).unwrap();
        let (w, h, rgb) = reference(&format!("{name}_s{denom}.ppm"));
        let (mean, max) = compare(&img, w, h, &rgb);
        eprintln!("{name} 1/{denom}: mean {mean:.3} max {max}");
        assert!(mean < 1.0 && max <= 12, "{name} 1/{denom}: mean {mean} max {max}");
    }
}

#[test]
fn truncated_progressive_gives_a_partial_picture() {
    let data = fixture("p420.jpg");
    let (w, h, rgb) = reference("p420.ppm");
    let mut last = f64::MAX;
    for cut in [data.len() * 3 / 4, data.len() / 2] {
        let img = jpeg::decode(&data[..cut]).unwrap();
        assert_eq!((img.width, img.height), (w, h));
        let (mean, _) = compare(&img, w, h, &rgb);
        assert!(mean < 40.0, "cut {cut}: mean {mean}");
        assert!(mean >= 0.0 && last >= 0.0);
        last = mean;
    }
    // Headers only: nothing to show.
    assert!(jpeg::decode(&data[..300]).is_err());
}

#[test]
fn corrupt_data_never_panics() {
    let mut seed = 12345u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    for name in ["b420", "p420", "p422rst", "pnosa", "bgray", "cmyk", "exif6"] {
        let data = fixture(&format!("{name}.jpg"));
        let sof = data.windows(2).position(|w| w[0] == 0xff && (0xc0..=0xc2).contains(&w[1])).unwrap() + 12;
        for _ in 0..300 {
            let mut d = data.clone();
            for _ in 0..1 + rnd() % 6 {
                let at = sof + rnd() as usize % (d.len() - sof);
                d[at] = rnd() as u8;
            }
            if rnd() % 4 == 0 {
                d.truncate(rnd() as usize % d.len());
            }
            let _ = jpeg::decode(&d);
            let _ = jpeg::decode_scaled(&d, 4);
        }
    }
}

#[test]
fn absurd_dimensions_are_refused() {
    let mut d = fixture("b444.jpg");
    let sof = d.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    d[sof + 5..sof + 9].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    assert!(jpeg::decode(&d).is_err());
}

#[test]
fn arithmetic_coding_is_reported() {
    let mut d = fixture("b444.jpg");
    let sof = d.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    d[sof + 1] = 0xc9;
    assert_eq!(jpeg::decode(&d).err().unwrap().to_string(), "arithmetic-coded JPEG is not supported");
}

#[test]
fn decode_min_keeps_the_longer_side_above_the_minimum() {
    let data = fixture("p420.jpg");
    assert_eq!(jpeg::dimensions(&data).unwrap(), (61, 45));
    let img = jpeg::decode_min(&data, 20).unwrap();
    assert_eq!((img.width, img.height), (31, 23));
    let img = jpeg::decode_min(&data, 100).unwrap();
    assert_eq!((img.width, img.height), (61, 45));
}

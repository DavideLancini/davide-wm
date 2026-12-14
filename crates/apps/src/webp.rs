//! WebP pictures (the static stickers), decoded by libavcodec, loaded with
//! `dlopen` the first time one arrives (ADR-056): the system has no libwebp,
//! but FFmpeg's library carries a WebP decoder. Only the leading fields of
//! `AVPacket` and `AVFrame` are read, which no FFmpeg release has moved.

use std::ffi::{c_char, c_int, c_void, CString};

use files::png::Image;

type Codec = *const c_void;

struct Lib(*mut c_void);

impl Lib {
    fn open() -> Option<Lib> {
        ["libavcodec.so.63", "libavcodec.so.62", "libavcodec.so.61", "libavcodec.so.60", "libavcodec.so.59", "libavcodec.so.58"].iter().find_map(|n| {
            let name = CString::new(*n).ok()?;
            let h = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            (!h.is_null()).then_some(Lib(h))
        })
    }

    fn sym<T: Copy>(&self, name: &str) -> Option<T> {
        let name = CString::new(name).ok()?;
        let p = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
    }
}

/// The pixel formats a WebP decodes to (FFmpeg's `AVPixelFormat` numbers).
mod pix {
    pub const YUV420P: i32 = 0;
    pub const ARGB: i32 = 25;
    pub const RGBA: i32 = 26;
    pub const BGRA: i32 = 28;
    pub const YUVA420P: i32 = 33;
}

/// Where the fields we use sit in `AVPacket` and `AVFrame`.
const PACKET_DATA: usize = 24;
const PACKET_SIZE: usize = 32;
const FRAME_LINESIZE: usize = 64;
const FRAME_WIDTH: usize = 104;
const FRAME_HEIGHT: usize = 108;
const FRAME_FORMAT: usize = 116;
/// Zero bytes FFmpeg wants after the data it reads.
const PADDING: usize = 64;

unsafe fn field<T: Copy>(p: *const u8, at: usize) -> T {
    unsafe { std::ptr::read_unaligned(p.add(at).cast()) }
}

/// A WebP picture as RGBA, at most `max` pixels on a side (halved until it is).
pub fn decode(data: &[u8], max: u32) -> Option<Image> {
    let lib = Lib::open()?;
    unsafe {
        let find: unsafe extern "C" fn(*const c_char) -> Codec = lib.sym("avcodec_find_decoder_by_name")?;
        let alloc: unsafe extern "C" fn(Codec) -> *mut c_void = lib.sym("avcodec_alloc_context3")?;
        let open: unsafe extern "C" fn(*mut c_void, Codec, *mut c_void) -> c_int = lib.sym("avcodec_open2")?;
        let send: unsafe extern "C" fn(*mut c_void, *const u8) -> c_int = lib.sym("avcodec_send_packet")?;
        let receive: unsafe extern "C" fn(*mut c_void, *mut u8) -> c_int = lib.sym("avcodec_receive_frame")?;
        let free_context: unsafe extern "C" fn(*mut *mut c_void) = lib.sym("avcodec_free_context")?;
        let packet_alloc: unsafe extern "C" fn() -> *mut u8 = lib.sym("av_packet_alloc")?;
        let packet_free: unsafe extern "C" fn(*mut *mut u8) = lib.sym("av_packet_free")?;
        let frame_alloc: unsafe extern "C" fn() -> *mut u8 = lib.sym("av_frame_alloc")?;
        let frame_free: unsafe extern "C" fn(*mut *mut u8) = lib.sym("av_frame_free")?;
        // FFmpeg's complaints about a file that is no picture are for no one here.
        let quiet = ["libavutil.so.61", "libavutil.so.60", "libavutil.so.59", "libavutil.so.58", "libavutil.so.57", "libavutil.so.56"].iter().find_map(|n| {
            let name = CString::new(*n).ok()?;
            let h = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            (!h.is_null()).then_some(Lib(h))
        });
        if let Some(set_level) = quiet.as_ref().and_then(|l| l.sym::<unsafe extern "C" fn(c_int)>("av_log_set_level")) {
            set_level(-8);
        }
        let name = CString::new("webp").ok()?;
        let codec = find(name.as_ptr());
        if codec.is_null() {
            return None;
        }
        let mut ctx = alloc(codec);
        if ctx.is_null() {
            return None;
        }
        let mut packet = packet_alloc();
        let mut frame = frame_alloc();
        let mut padded = data.to_vec();
        padded.extend([0u8; PADDING]);
        let image = (|| {
            if open(ctx, codec, std::ptr::null_mut()) < 0 {
                return None;
            }
            std::ptr::write_unaligned(packet.add(PACKET_DATA).cast::<*const u8>(), padded.as_ptr());
            std::ptr::write_unaligned(packet.add(PACKET_SIZE).cast::<c_int>(), data.len() as c_int);
            if send(ctx, packet) < 0 || receive(ctx, frame) < 0 {
                return None;
            }
            to_rgba(frame)
        })();
        packet_free(&mut packet);
        frame_free(&mut frame);
        free_context(&mut ctx);
        let mut img = image?;
        while img.width.max(img.height) > max && img.width.min(img.height) >= 2 {
            img = halve(&img);
        }
        Some(img)
    }
}

/// The frame's pixels as RGBA.
unsafe fn to_rgba(frame: *const u8) -> Option<Image> {
    unsafe {
        let (w, h, format): (c_int, c_int, c_int) = (field(frame, FRAME_WIDTH), field(frame, FRAME_HEIGHT), field(frame, FRAME_FORMAT));
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
            return None;
        }
        let (w, h) = (w as usize, h as usize);
        let plane = |i: usize| -> *const u8 { field(frame, 8 * i) };
        let stride = |i: usize| -> usize { field::<c_int>(frame, FRAME_LINESIZE + 4 * i).max(0) as usize };
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let out = &mut rgba[(y * w + x) * 4..][..4];
                match format {
                    pix::YUV420P | pix::YUVA420P => {
                        let luma = *plane(0).add(y * stride(0) + x) as f32;
                        let u = *plane(1).add(y / 2 * stride(1) + x / 2) as f32 - 128.0;
                        let v = *plane(2).add(y / 2 * stride(2) + x / 2) as f32 - 128.0;
                        let clamp = |f: f32| f.round().clamp(0.0, 255.0) as u8;
                        // Full-range BT.601, which is what WebP's encoder uses.
                        out[0] = clamp(luma + 1.402 * v);
                        out[1] = clamp(luma - 0.344_136 * u - 0.714_136 * v);
                        out[2] = clamp(luma + 1.772 * u);
                        out[3] = if format == pix::YUVA420P { *plane(3).add(y * stride(3) + x) } else { 255 };
                    }
                    pix::ARGB | pix::RGBA | pix::BGRA => {
                        let p = std::slice::from_raw_parts(plane(0).add(y * stride(0) + x * 4), 4);
                        out.copy_from_slice(&match format {
                            pix::ARGB => [p[1], p[2], p[3], p[0]],
                            pix::BGRA => [p[2], p[1], p[0], p[3]],
                            _ => [p[0], p[1], p[2], p[3]],
                        });
                    }
                    _ => return None,
                }
            }
        }
        Some(Image { width: w as u32, height: h as u32, rgba })
    }
}

/// `img` at half the size, each pixel the average of four (by opacity).
fn halve(img: &Image) -> Image {
    let (w, h) = ((img.width as usize / 2).max(1), (img.height as usize / 2).max(1));
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = ((2 * x + dx).min(img.width as usize - 1), (2 * y + dy).min(img.height as usize - 1));
                let p = &img.rgba[(sy * img.width as usize + sx) * 4..][..4];
                let al = p[3] as u32;
                (r, g, b, a) = (r + p[0] as u32 * al, g + p[1] as u32 * al, b + p[2] as u32 * al, a + al);
            }
            let out = &mut rgba[(y * w + x) * 4..][..4];
            if let (Some(r), Some(g), Some(b)) = (r.checked_div(a), g.checked_div(a), b.checked_div(a)) {
                out.copy_from_slice(&[r as u8, g as u8, b as u8, (a / 4) as u8]);
            }
        }
    }
    Image { width: w as u32, height: h as u32, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 64×48 pictures made with PIL: red, its top left quarter blue (lossy and
    // lossless), and a half-transparent green (lossy with an alpha plane).
    const LOSSY: [u8; 122] = [0x52, 0x49, 0x46, 0x46, 0x72, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20, 0x66, 0x00, 0x00, 0x00, 0xd0, 0x05, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x00, 0x30, 0x00, 0x3e, 0x6d, 0x2e, 0x93, 0x46, 0x24, 0x22, 0xa1, 0xa1, 0x2d, 0x48, 0x00, 0x80, 0x0d, 0x89, 0x40, 0x19, 0xb7, 0xb8, 0x1f, 0xc0, 0x3f, 0x0a, 0xf6, 0x2c, 0x78, 0x07, 0xe1, 0x9f, 0xea, 0x05, 0x77, 0xe0, 0x2a, 0x44, 0x2e, 0x89, 0xb5, 0xac, 0x20, 0x08, 0x65, 0x96, 0xa2, 0x00, 0x00, 0xfe, 0xf9, 0x1d, 0xb6, 0xfc, 0xa8, 0xa9, 0x1f, 0xf2, 0x13, 0x03, 0x12, 0x16, 0x98, 0xf9, 0xe7, 0xb5, 0x78, 0x2f, 0xc7, 0x05, 0x64, 0xef, 0xed, 0xfd, 0x88, 0xff, 0x8f, 0x44, 0xa8, 0x65, 0x60, 0xe0, 0x8d, 0x62, 0x1d, 0x13, 0x35, 0x1e, 0x4c, 0xe7, 0x38, 0xc1, 0xe0, 0x00, 0x00];
    const LOSSLESS: [u8; 48] = [0x52, 0x49, 0x46, 0x46, 0x28, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x4c, 0x1c, 0x00, 0x00, 0x00, 0x2f, 0x3f, 0xc0, 0x0b, 0x00, 0x0f, 0x10, 0xf3, 0xbf, 0xff, 0xf3, 0x1f, 0x0e, 0xc4, 0x82, 0xc9, 0xfc, 0xa5, 0x33, 0xe8, 0x8e, 0xe8, 0xff, 0x04, 0x40, 0xd5, 0xb7, 0xff];
    const ALPHA: [u8; 130] = [0x52, 0x49, 0x46, 0x46, 0x7a, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x2f, 0x00, 0x00, 0x41, 0x4c, 0x50, 0x48, 0x10, 0x00, 0x00, 0x00, 0x01, 0x07, 0x50, 0xc0, 0x88, 0x08, 0x00, 0x09, 0xe1, 0xff, 0x7a, 0x31, 0xa2, 0xff, 0xa9, 0x1f, 0x56, 0x50, 0x38, 0x20, 0x44, 0x00, 0x00, 0x00, 0x10, 0x04, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x00, 0x30, 0x00, 0x3e, 0x6d, 0x36, 0x98, 0x49, 0x24, 0x23, 0x22, 0xa1, 0x22, 0xa8, 0x00, 0x80, 0x0d, 0x89, 0x67, 0x00, 0x76, 0x00, 0xfc, 0x00, 0xfc, 0x00, 0x00, 0x32, 0xf0, 0x8f, 0xac, 0x79, 0xb2, 0xc0, 0x00, 0xfe, 0xe5, 0x87, 0x3f, 0xff, 0xed, 0x68, 0x0e, 0x0d, 0x57, 0xfa, 0x76, 0x7f, 0xff, 0xdf, 0x7c, 0x32, 0xde, 0xed, 0xff, 0x98, 0xa0, 0x00, 0x00, 0x00, 0x00];

    fn at(img: &Image, x: usize, y: usize) -> [u8; 4] {
        img.rgba[(y * img.width as usize + x) * 4..][..4].try_into().unwrap()
    }

    fn near(a: [u8; 4], b: [u8; 4], tolerance: i32) -> bool {
        a.iter().zip(b).all(|(x, y)| (*x as i32 - y as i32).abs() <= tolerance)
    }

    /// Skipped without FFmpeg's library.
    #[test]
    fn decodes_lossy_lossless_and_transparent_pictures() {
        let Some(lossless) = decode(&LOSSLESS, 512) else { return eprintln!("webp: no libavcodec, skipped") };
        assert_eq!((lossless.width, lossless.height), (64, 48));
        assert_eq!(at(&lossless, 4, 4), [0, 0, 255, 255]);
        assert_eq!(at(&lossless, 50, 40), [255, 0, 0, 255]);
        let lossy = decode(&LOSSY, 512).expect("lossy");
        assert!(near(at(&lossy, 4, 4), [0, 0, 255, 255], 40), "{:?}", at(&lossy, 4, 4));
        assert!(near(at(&lossy, 50, 40), [255, 0, 0, 255], 40), "{:?}", at(&lossy, 50, 40));
        let alpha = decode(&ALPHA, 512).expect("alpha");
        let p = at(&alpha, 20, 20);
        assert!(p[1] > 200 && p[3] > 100 && p[3] < 160, "{p:?}");
        // Larger than asked for: halved.
        assert_eq!(decode(&LOSSLESS, 40).map(|i| (i.width, i.height)), Some((32, 24)));
        // Not a picture.
        assert!(decode(b"definitely not webp", 512).is_none());
    }
}

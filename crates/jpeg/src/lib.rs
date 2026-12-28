//! JPEG decoder: 8-bit precision, Huffman coding, baseline, extended
//! sequential and progressive (spectral selection, successive approximation),
//! one, three (YCbCr or RGB) or four (CMYK, YCCK) components, any sampling
//! factors, interleaved and non-interleaved scans, restart intervals, EXIF
//! orientation. Arithmetic-coded, lossless and 12-bit files are rejected.
//! A truncated or corrupt file yields what was decoded up to the damage.

use std::fmt;

#[derive(Debug)]
pub struct Error(&'static str);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

pub struct Image {
    pub width: usize,
    pub height: usize,
    /// RGBA, row-major, opaque.
    pub pixels: Vec<u8>,
}

/// Larger images are refused: the coefficients and the pixels take 10 bytes each.
const MAX_PIXELS: usize = 64 << 20;

/// The most pixels one byte of data can describe (a progressive scan of flat blocks), with a margin.
const PIXELS_PER_BYTE: usize = 2048;

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42,
    49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone)]
struct Huffman {
    /// (code length, code) -> symbol, as canonical tables.
    maxcode: [i32; 18],
    valptr: [i32; 17],
    mincode: [i32; 17],
    values: Vec<u8>,
    /// Fast path: 9-bit prefix -> (length, symbol); length 0 means slow path.
    fast: Vec<(u8, u8)>,
}

const FAST_BITS: u32 = 9;

impl Huffman {
    fn new(counts: &[u8; 16], values: Vec<u8>) -> Result<Huffman, Error> {
        let mut h = Huffman {
            maxcode: [-1; 18],
            valptr: [0; 17],
            mincode: [0; 17],
            values,
            fast: vec![(0, 0); 1 << FAST_BITS],
        };
        let mut code = 0i32;
        let mut k = 0i32;
        for len in 1..=16 {
            let n = counts[len - 1] as i32;
            if code + n > 1 << len {
                return Err(Error("bad Huffman table"));
            }
            h.valptr[len] = k;
            h.mincode[len] = code;
            for i in 0..n {
                if len as u32 <= FAST_BITS {
                    let shift = FAST_BITS - len as u32;
                    let base = ((code + i) << shift) as usize;
                    for j in 0..(1usize << shift) {
                        h.fast[base + j] = (len as u8, h.values[(k + i) as usize]);
                    }
                }
            }
            code += n;
            k += n;
            h.maxcode[len] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        h.maxcode[17] = i32::MAX;
        Ok(h)
    }

    fn empty() -> Huffman {
        Huffman::new(&[0; 16], Vec::new()).unwrap()
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    count: u32,
    /// Zero bits supplied after the data ran out or hit a marker.
    fake: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 56 {
            let mut byte = 0u8;
            let mut real = false;
            if self.pos < self.data.len() {
                byte = self.data[self.pos];
                if byte == 0xff {
                    let next = self.data.get(self.pos + 1).copied().unwrap_or(0);
                    if next == 0 {
                        self.pos += 2;
                        real = true;
                    } else {
                        // A marker: feed zeros, do not consume it.
                        byte = 0;
                    }
                } else {
                    self.pos += 1;
                    real = true;
                }
            }
            if !real {
                self.fake += 8;
            }
            self.acc |= (byte as u64) << (56 - self.count);
            self.count += 8;
        }
    }

    /// True once a bit that is not in the file has been consumed.
    fn overrun(&self) -> bool {
        self.fake > self.count
    }

    fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.fill();
        }
        (self.acc >> (64 - n)) as u32
    }

    fn skip(&mut self, n: u32) {
        self.acc <<= n;
        self.count -= n;
    }

    fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek(n);
        self.skip(n);
        v
    }

    fn decode(&mut self, h: &Huffman) -> Result<u8, Error> {
        let p = self.peek(FAST_BITS) as usize;
        let (len, sym) = h.fast[p];
        if len > 0 {
            self.skip(len as u32);
            return Ok(sym);
        }
        let mut code = self.get(FAST_BITS) as i32;
        let mut len = FAST_BITS as usize;
        while code > h.maxcode[len] {
            code = (code << 1) | self.get(1) as i32;
            len += 1;
            if len > 16 {
                return Err(Error("bad Huffman code"));
            }
        }
        h.values.get((h.valptr[len] + code - h.mincode[len]) as usize).copied().ok_or(Error("bad Huffman code"))
    }

    fn receive_extend(&mut self, s: u8) -> i32 {
        if s == 0 {
            return 0;
        }
        let v = self.get(s as u32) as i32;
        if v < (1 << (s - 1)) {
            v - (1 << s) + 1
        } else {
            v
        }
    }

    /// Skips to the byte after the next RSTn marker.
    fn restart(&mut self) {
        self.acc = 0;
        self.count = 0;
        self.fake = 0;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xff && (0xd0..=0xd7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return;
            }
            self.pos += 1;
        }
        self.pos = self.data.len();
    }
}

struct Component {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    /// Blocks per row and column, padded to whole MCUs.
    bw: usize,
    bh: usize,
    /// Blocks that hold image samples, for non-interleaved scans.
    real_bw: usize,
    real_bh: usize,
    /// 64 coefficients per block, natural order, quantised.
    coefs: Vec<i16>,
}

struct Scan {
    /// Indices into the frame's components.
    comps: Vec<usize>,
    tables: Vec<(usize, usize)>,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
}

/// Row x of the table is the 8-point inverse DCT basis averaged over the 8 / N samples that
/// make pixel x of a picture N/8 the size.
fn idct_table<const N: usize>() -> [[f32; 8]; N] {
    let basis = |x: usize, u: usize| -> f32 {
        let c = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
        c * (((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI) / 16.0).cos() / 2.0
    };
    let g = 8 / N;
    let mut t = [[0f32; 8]; N];
    for (x, row) in t.iter_mut().enumerate() {
        for (u, v) in row.iter_mut().enumerate() {
            *v = if g == 1 { basis(x, u) } else { (0..g).map(|j| basis(x * g + j, u)).sum::<f32>() / g as f32 };
        }
    }
    t
}

/// The inverse DCT of a block, box-filtered to N x N samples.
fn idct<const N: usize>(blk: &[i16], q: &[u16; 64], t: &[[f32; 8]; N], out: &mut [u8], stride: usize) {
    let mut tmp = [[0f32; N]; 8];
    for y in 0..8 {
        let mut deq = [0f32; 8];
        let mut any = false;
        for u in 0..8 {
            let v = blk[y * 8 + u] as i32 * q[y * 8 + u] as i32;
            deq[u] = v as f32;
            any |= v != 0;
        }
        if !any {
            continue;
        }
        for x in 0..N {
            let mut s = 0.0;
            for u in 0..8 {
                s += t[x][u] * deq[u];
            }
            tmp[y][x] = s;
        }
    }
    for x in 0..N {
        for y in 0..N {
            let mut s = 0.0;
            for v in 0..8 {
                s += t[y][v] * tmp[v][x];
            }
            out[y * stride + x] = (s + 128.5).clamp(0.0, 255.0) as u8;
        }
    }
}

fn component_plane<const N: usize>(c: &Component, q: &[u16; 64]) -> Vec<u8> {
    let t = idct_table::<N>();
    let stride = c.bw * N;
    let mut plane = vec![0u8; stride * c.bh * N];
    for by in 0..c.bh {
        for bx in 0..c.bw {
            let blk = &c.coefs[(by * c.bw + bx) * 64..][..64];
            idct::<N>(blk, q, &t, &mut plane[by * N * stride + bx * N..], stride);
        }
    }
    plane
}

fn be16(d: &[u8], i: usize) -> Result<usize, Error> {
    Ok(u16::from_be_bytes([*d.get(i).ok_or(Error("truncated"))?, *d.get(i + 1).ok_or(Error("truncated"))?]) as usize)
}

#[derive(Clone, Copy, PartialEq)]
enum Colour {
    Gray,
    YCbCr,
    Rgb,
    Cmyk { inverted: bool },
    Ycck,
}

struct Frame {
    width: usize,
    height: usize,
    progressive: bool,
    hmax: usize,
    vmax: usize,
    mcux: usize,
    mcuy: usize,
    comps: Vec<Component>,
    /// MCUs (or blocks) completed over all scans.
    progress: usize,
}

/// Decodes a JPEG at full size, rotated as its EXIF orientation says.
pub fn decode(data: &[u8]) -> Result<Image, Error> {
    decode_scaled(data, 1)
}

/// Decodes shrunk by the largest scale (1, 2, 4, 8) that leaves the longer side at least
/// `min_side` pixels, or at full size if it is shorter already.
pub fn decode_min(data: &[u8], min_side: usize) -> Result<Image, Error> {
    let (w, h) = dimensions(data)?;
    let longer = w.max(h);
    let denom = [8, 4, 2].into_iter().find(|d| longer.div_ceil(*d) >= min_side).unwrap_or(1);
    decode_scaled(data, denom)
}

/// Width and height as the frame header says, before any orientation.
pub fn dimensions(data: &[u8]) -> Result<(usize, usize), Error> {
    if data.get(..2) != Some(&[0xff, 0xd8]) {
        return Err(Error("not a JPEG file"));
    }
    let mut i = 2;
    loop {
        if data.get(i) != Some(&0xff) {
            return Err(Error("marker expected"));
        }
        let marker = *data.get(i + 1).ok_or(Error("truncated"))?;
        if marker == 0xff {
            i += 1;
            continue;
        }
        if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            i += 2;
            continue;
        }
        if matches!(marker, 0xc0..=0xc2) {
            return Ok((be16(data, i + 7)?, be16(data, i + 5)?));
        }
        if marker == 0xd9 || marker == 0xda {
            return Err(Error("no frame"));
        }
        i += 2 + be16(data, i + 2)?;
    }
}

/// Decodes at 1/`denom` of the size (1, 2, 4 or 8), much faster than decoding
/// and shrinking: the picture is `ceil(width / denom)` across.
pub fn decode_scaled(data: &[u8], denom: usize) -> Result<Image, Error> {
    if !matches!(denom, 1 | 2 | 4 | 8) {
        return Err(Error("scale must be 1, 2, 4 or 8"));
    }
    if data.get(..2) != Some(&[0xff, 0xd8]) {
        return Err(Error("not a JPEG file"));
    }
    let mut qt = [[0u16; 64]; 4];
    let mut dc: [Huffman; 4] = std::array::from_fn(|_| Huffman::empty());
    let mut ac: [Huffman; 4] = std::array::from_fn(|_| Huffman::empty());
    let mut frame: Option<Frame> = None;
    let (mut adobe, mut jfif, mut orientation) = (None, false, 1u8);
    let mut restart_interval = 0;
    let mut scans = 0;
    let mut i = 2;
    loop {
        while data.get(i) == Some(&0xff) && data.get(i + 1) == Some(&0xff) {
            i += 1;
        }
        if data.get(i) != Some(&0xff) {
            if scans > 0 {
                break;
            }
            return Err(Error("marker expected"));
        }
        let Some(&marker) = data.get(i + 1) else { break };
        if marker == 0xd9 {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            i += 2;
            continue;
        }
        let len = be16(data, i + 2)?;
        let Some(seg) = data.get(i + 4..i + 2 + len) else {
            if scans > 0 {
                break;
            }
            return Err(Error("truncated segment"));
        };
        match marker {
            0xdb => {
                let mut p = 0;
                while p < seg.len() {
                    let (precision, id) = (seg[p] >> 4, (seg[p] & 3) as usize);
                    p += 1;
                    for k in 0..64 {
                        let v = if precision == 0 {
                            p += 1;
                            *seg.get(p - 1).ok_or(Error("bad DQT"))? as u16
                        } else {
                            p += 2;
                            u16::from_be_bytes([*seg.get(p - 2).ok_or(Error("bad DQT"))?, *seg.get(p - 1).ok_or(Error("bad DQT"))?])
                        };
                        qt[id][ZIGZAG[k]] = v;
                    }
                }
            }
            0xc4 => {
                let mut p = 0;
                while p < seg.len() {
                    let (class, id) = (seg[p] >> 4, (seg[p] & 3) as usize);
                    let counts: [u8; 16] = seg.get(p + 1..p + 17).ok_or(Error("bad DHT"))?.try_into().unwrap();
                    let n: usize = counts.iter().map(|c| *c as usize).sum();
                    let values = seg.get(p + 17..p + 17 + n).ok_or(Error("bad DHT"))?.to_vec();
                    p += 17 + n;
                    let h = Huffman::new(&counts, values)?;
                    if class == 0 {
                        dc[id] = h;
                    } else {
                        ac[id] = h;
                    }
                }
            }
            0xc0..=0xc2 => {
                if frame.is_some() {
                    return Err(Error("more than one frame"));
                }
                let f = read_frame(seg, marker == 0xc2)?;
                if f.width * f.height > data.len().saturating_mul(PIXELS_PER_BYTE) {
                    return Err(Error("image too large for its data"));
                }
                frame = Some(f);
            }
            0xc3 | 0xc5..=0xc7 | 0xcd..=0xcf => return Err(Error("lossless and hierarchical JPEG are not supported")),
            0xc9..=0xcb => return Err(Error("arithmetic-coded JPEG is not supported")),
            0xdd => restart_interval = be16(seg, 0)?,
            0xe0 if seg.starts_with(b"JFIF\0") => jfif = true,
            0xe1 if seg.starts_with(b"Exif\0\0") => orientation = exif_orientation(&seg[6..]).unwrap_or(1),
            0xee if seg.starts_with(b"Adobe") && seg.len() >= 12 => adobe = Some(seg[11]),
            0xda => {
                let f = frame.as_mut().ok_or(Error("scan before frame"))?;
                let scan = read_scan(seg, f)?;
                let entropy = &data[i + 2 + len..];
                let mut bits = Bits { data: entropy, pos: 0, acc: 0, count: 0, fake: 0 };
                if let Err(e) = decode_scan(&mut bits, f, &scan, &dc, &ac, restart_interval) {
                    if f.progress == 0 {
                        return Err(e);
                    }
                    break;
                }
                scans += 1;
                i += 2 + len + next_marker(entropy, bits.pos);
                continue;
            }
            _ => {}
        }
        i += 2 + len;
    }
    let f = frame.ok_or(Error("no image data"))?;
    if scans == 0 {
        return Err(Error("no image data"));
    }
    let colour = match f.comps.len() {
        1 => Colour::Gray,
        3 => match adobe {
            Some(0) => Colour::Rgb,
            Some(_) => Colour::YCbCr,
            None if jfif => Colour::YCbCr,
            None if f.comps.iter().map(|c| c.id).eq(*b"RGB") => Colour::Rgb,
            None => Colour::YCbCr,
        },
        _ => match adobe {
            Some(2) => Colour::Ycck,
            Some(_) => Colour::Cmyk { inverted: true },
            None => Colour::Cmyk { inverted: false },
        },
    };
    let img = render(&f, &qt, colour, denom);
    Ok(orient(img, orientation))
}

fn read_frame(seg: &[u8], progressive: bool) -> Result<Frame, Error> {
    if seg.len() < 6 {
        return Err(Error("bad SOF"));
    }
    if seg[0] != 8 {
        return Err(Error("only 8-bit precision is supported"));
    }
    let (height, width) = (be16(seg, 1)?, be16(seg, 3)?);
    let n = seg[5] as usize;
    if width == 0 || height == 0 {
        return Err(Error("empty image"));
    }
    if width * height > MAX_PIXELS {
        return Err(Error("image too large"));
    }
    if !matches!(n, 1 | 3 | 4) || seg.len() < 6 + 3 * n {
        return Err(Error("only grey, YCbCr, RGB and CMYK images are supported"));
    }
    let mut comps = Vec::new();
    for k in 0..n {
        let c = &seg[6 + 3 * k..9 + 3 * k];
        let (h, v) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
            return Err(Error("bad sampling factors"));
        }
        comps.push(Component {
            id: c[0],
            h,
            v,
            tq: (c[2] & 3) as usize,
            bw: 0,
            bh: 0,
            real_bw: 0,
            real_bh: 0,
            coefs: Vec::new(),
        });
    }
    let hmax = comps.iter().map(|c| c.h).max().unwrap();
    let vmax = comps.iter().map(|c| c.v).max().unwrap();
    let mcux = width.div_ceil(8 * hmax);
    let mcuy = height.div_ceil(8 * vmax);
    for c in comps.iter_mut() {
        c.bw = mcux * c.h;
        c.bh = mcuy * c.v;
        c.real_bw = (width * c.h).div_ceil(hmax).div_ceil(8);
        c.real_bh = (height * c.v).div_ceil(vmax).div_ceil(8);
        c.coefs = vec![0; c.bw * c.bh * 64];
    }
    Ok(Frame { width, height, progressive, hmax, vmax, mcux, mcuy, comps, progress: 0 })
}

fn read_scan(seg: &[u8], f: &Frame) -> Result<Scan, Error> {
    let n = *seg.first().ok_or(Error("bad SOS"))? as usize;
    if !(1..=4).contains(&n) || seg.len() < 1 + 2 * n + 3 {
        return Err(Error("bad SOS"));
    }
    let mut comps = Vec::new();
    let mut tables = Vec::new();
    for k in 0..n {
        let (id, t) = (seg[1 + 2 * k], seg[2 + 2 * k]);
        let idx = f.comps.iter().position(|c| c.id == id).ok_or(Error("unknown component in scan"))?;
        if comps.contains(&idx) {
            return Err(Error("component repeated in scan"));
        }
        comps.push(idx);
        tables.push(((t >> 4) as usize & 3, (t & 15) as usize & 3));
    }
    let p = 1 + 2 * n;
    let (mut ss, mut se, mut ah, mut al) = (0, 63, 0, 0);
    if f.progressive {
        (ss, se, ah, al) = (seg[p] as usize, seg[p + 1] as usize, (seg[p + 2] >> 4) as u32, (seg[p + 2] & 15) as u32);
        if ss > se || se > 63 || al > 13 || (ss == 0 && se != 0) || (ss > 0 && n != 1) {
            return Err(Error("bad progressive scan parameters"));
        }
    }
    Ok(Scan { comps, tables, ss, se, ah, al })
}

/// Offset of the first marker that ends the entropy-coded data (not a stuffed byte or a restart).
fn next_marker(d: &[u8], from: usize) -> usize {
    let mut i = from;
    while i + 1 < d.len() {
        if d[i] == 0xff && d[i + 1] != 0 && d[i + 1] != 0xff && !(0xd0..=0xd7).contains(&d[i + 1]) {
            return i;
        }
        i += 1;
    }
    d.len()
}

fn decode_scan(
    bits: &mut Bits,
    f: &mut Frame,
    scan: &Scan,
    dc: &[Huffman; 4],
    ac: &[Huffman; 4],
    restart_interval: usize,
) -> Result<(), Error> {
    let single = scan.comps.len() == 1;
    let (ux, uy) = if single {
        let c = &f.comps[scan.comps[0]];
        (c.real_bw, c.real_bh)
    } else {
        (f.mcux, f.mcuy)
    };
    let mut pred = [0i32; 4];
    let mut eobrun = 0u32;
    let mut units = 0;
    for my in 0..uy {
        for mx in 0..ux {
            if restart_interval > 0 && units > 0 && units % restart_interval == 0 {
                bits.restart();
                pred = [0; 4];
                eobrun = 0;
            }
            units += 1;
            for (k, &ci) in scan.comps.iter().enumerate() {
                let c = &mut f.comps[ci];
                let (td, ta) = scan.tables[k];
                let (bh, bv) = if single { (1, 1) } else { (c.h, c.v) };
                for by in 0..bv {
                    for bx in 0..bh {
                        let (x, y) = (mx * bh + bx, my * bv + by);
                        let blk = &mut c.coefs[(y * c.bw + x) * 64..][..64];
                        if f.progressive {
                            progressive_block(bits, blk, scan, &dc[td], &ac[ta], &mut pred[k], &mut eobrun)?;
                        } else {
                            baseline_block(bits, blk, &dc[td], &ac[ta], &mut pred[k])?;
                        }
                    }
                }
            }
            if bits.overrun() {
                return Err(Error("truncated scan"));
            }
            f.progress += 1;
        }
    }
    Ok(())
}

fn dc_size(bits: &mut Bits, dc: &Huffman) -> Result<u8, Error> {
    match bits.decode(dc)? {
        s @ 0..=15 => Ok(s),
        _ => Err(Error("bad DC size")),
    }
}

fn baseline_block(bits: &mut Bits, blk: &mut [i16], dc: &Huffman, ac: &Huffman, pred: &mut i32) -> Result<(), Error> {
    let s = dc_size(bits, dc)?;
    *pred = pred.wrapping_add(bits.receive_extend(s));
    blk[0] = *pred as i16;
    let mut k = 1;
    while k < 64 {
        let rs = bits.decode(ac)?;
        let (r, s) = ((rs >> 4) as usize, rs & 15);
        if s == 0 {
            if r != 15 {
                break;
            }
            k += 16;
            continue;
        }
        k += r;
        if k > 63 {
            return Err(Error("coefficient out of range"));
        }
        blk[ZIGZAG[k]] = bits.receive_extend(s) as i16;
        k += 1;
    }
    Ok(())
}

fn progressive_block(
    bits: &mut Bits,
    blk: &mut [i16],
    scan: &Scan,
    dc: &Huffman,
    ac: &Huffman,
    pred: &mut i32,
    eobrun: &mut u32,
) -> Result<(), Error> {
    let (ss, se, al) = (scan.ss, scan.se, scan.al);
    if ss == 0 {
        if scan.ah == 0 {
            let s = dc_size(bits, dc)?;
            *pred = pred.wrapping_add(bits.receive_extend(s));
            blk[0] = pred.wrapping_shl(al) as i16;
        } else if bits.get(1) == 1 {
            blk[0] |= 1 << al;
        }
        return Ok(());
    }
    if scan.ah == 0 {
        if *eobrun > 0 {
            *eobrun -= 1;
            return Ok(());
        }
        let mut k = ss;
        while k <= se {
            let rs = bits.decode(ac)?;
            let (r, s) = ((rs >> 4) as usize, rs & 15);
            if s == 0 {
                if r < 15 {
                    *eobrun = (1 << r) - 1 + bits.get(r as u32);
                    break;
                }
                k += 16;
                continue;
            }
            k += r;
            if k > se {
                return Err(Error("coefficient out of range"));
            }
            blk[ZIGZAG[k]] = (bits.receive_extend(s) << al) as i16;
            k += 1;
        }
        return Ok(());
    }
    let (p1, m1) = (1i16 << al, -1i16 << al);
    let mut k = ss;
    if *eobrun == 0 {
        while k <= se {
            let rs = bits.decode(ac)?;
            let (mut r, s) = ((rs >> 4) as usize, rs & 15);
            let mut val = 0;
            if s != 0 {
                val = if bits.get(1) == 1 { p1 } else { m1 };
            } else if r != 15 {
                *eobrun = (1 << r) + bits.get(r as u32);
                break;
            }
            while k <= se {
                let c = &mut blk[ZIGZAG[k]];
                if *c != 0 {
                    if bits.get(1) == 1 && *c & p1 == 0 {
                        *c = c.wrapping_add(if *c >= 0 { p1 } else { m1 });
                    }
                } else {
                    if r == 0 {
                        break;
                    }
                    r -= 1;
                }
                k += 1;
            }
            if val != 0 && k <= se {
                blk[ZIGZAG[k]] = val;
            }
            k += 1;
        }
    }
    if *eobrun > 0 {
        while k <= se {
            let c = &mut blk[ZIGZAG[k]];
            if *c != 0 && bits.get(1) == 1 && *c & p1 == 0 {
                *c = c.wrapping_add(if *c >= 0 { p1 } else { m1 });
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    Ok(())
}

fn render(f: &Frame, qt: &[[u16; 64]; 4], colour: Colour, denom: usize) -> Image {
    let n_out = 8 / denom;
    // A subsampled component gets a larger inverse DCT where that saves upsampling it.
    let sizes: Vec<usize> = f
        .comps
        .iter()
        .map(|c| {
            let mut nc = n_out;
            while nc < 8 && (f.hmax * n_out).is_multiple_of(c.h * nc * 2) && (f.vmax * n_out).is_multiple_of(c.v * nc * 2) {
                nc *= 2;
            }
            nc
        })
        .collect();
    let planes: Vec<Vec<u8>> = f
        .comps
        .iter()
        .zip(&sizes)
        .map(|(c, &nc)| match nc {
            8 => component_plane::<8>(c, &qt[c.tq]),
            4 => component_plane::<4>(c, &qt[c.tq]),
            2 => component_plane::<2>(c, &qt[c.tq]),
            _ => component_plane::<1>(c, &qt[c.tq]),
        })
        .collect();
    let (width, height) = (f.width.div_ceil(denom), f.height.div_ceil(denom));
    let xmaps: Vec<Vec<usize>> =
        f.comps.iter().zip(&sizes).map(|(c, &nc)| (0..width).map(|x| x * c.h * nc / (f.hmax * n_out)).collect()).collect();
    let mut pixels = vec![255u8; width * height * 4];
    let n = f.comps.len();
    for y in 0..height {
        let rows: Vec<&[u8]> = f
            .comps
            .iter()
            .zip(&planes)
            .zip(&sizes)
            .map(|((c, p), &nc)| {
                let stride = c.bw * nc;
                &p[(y * c.v * nc / (f.vmax * n_out)) * stride..][..stride]
            })
            .collect();
        let out = &mut pixels[y * width * 4..][..width * 4];
        for x in 0..width {
            let mut s = [0u8; 4];
            for k in 0..n {
                s[k] = rows[k][xmaps[k][x]];
            }
            let p = &mut out[x * 4..][..3];
            match colour {
                Colour::Gray => p.copy_from_slice(&[s[0]; 3]),
                Colour::Rgb => p.copy_from_slice(&s[..3]),
                Colour::YCbCr => p.copy_from_slice(&ycc(s[0], s[1], s[2])),
                Colour::Ycck => {
                    let rgb = ycc(s[0], s[1], s[2]);
                    for k in 0..3 {
                        p[k] = ((255 - rgb[k] as u32) * s[3] as u32 / 255) as u8;
                    }
                }
                Colour::Cmyk { inverted } => {
                    for k in 0..3 {
                        p[k] = if inverted {
                            (s[k] as u32 * s[3] as u32 / 255) as u8
                        } else {
                            ((255 - s[k] as u32) * (255 - s[3] as u32) / 255) as u8
                        };
                    }
                }
            }
        }
    }
    Image { width, height, pixels }
}

fn ycc(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let (y, cb, cr) = (y as f32, cb as f32 - 128.0, cr as f32 - 128.0);
    [
        (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8,
        (y - 0.344136 * cb - 0.714136 * cr).round().clamp(0.0, 255.0) as u8,
        (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8,
    ]
}

/// The orientation tag (1..=8) of the TIFF block of an EXIF segment.
fn exif_orientation(t: &[u8]) -> Option<u8> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let r16 = |o: usize| -> Option<usize> {
        let b = [*t.get(o)?, *t.get(o + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) } as usize)
    };
    let r32 = |o: usize| -> Option<usize> {
        let b = [*t.get(o)?, *t.get(o + 1)?, *t.get(o + 2)?, *t.get(o + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    };
    let ifd = r32(4)?;
    for k in 0..r16(ifd)? {
        let e = ifd + 2 + 12 * k;
        if r16(e)? == 0x112 {
            let v = r16(e + 8)?;
            return (1..=8).contains(&v).then_some(v as u8);
        }
    }
    None
}

/// Applies an EXIF orientation so that the picture is upright.
fn orient(img: Image, o: u8) -> Image {
    if o <= 1 {
        return img;
    }
    let (w, h) = (img.width, img.height);
    let (nw, nh) = if o >= 5 { (h, w) } else { (w, h) };
    let mut pixels = vec![255u8; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            // Source pixel of output (x, y).
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            pixels[(y * nw + x) * 4..][..4].copy_from_slice(&img.pixels[(sy * w + sx) * 4..][..4]);
        }
    }
    Image { width: nw, height: nh, pixels }
}

/// Halves the image with a 2x2 box filter.
pub fn halve(img: &Image) -> Image {
    let (w, h) = (img.width / 2, img.height / 2);
    let mut pixels = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            for ch in 0..3 {
                let at = |dx: usize, dy: usize| img.pixels[((2 * y + dy) * img.width + 2 * x + dx) * 4 + ch] as u32;
                pixels[(y * w + x) * 4 + ch] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
            }
        }
    }
    Image { width: w, height: h, pixels }
}

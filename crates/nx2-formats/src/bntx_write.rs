//! Writing textures: an image (RGBA8) becomes a BNTX like one of the game,
//! with the same name, size, channel mapping and number of mip levels.
//!
//! Formats that can be encoded here (BC1, BC4, BC7, RGBA8) are kept; the
//! others (ASTC, BC3, BC5...) become BC7, sRGB when the original was: the
//! format is a field of the texture header, which the GPU follows. BC7 uses
//! mode 6 (one RGBA subset, 4-bit indices), with endpoints along the
//! block's main color axis. Mip levels are box-filtered (in linear light
//! for sRGB textures) and laid out block-linear like the game's (see
//! [`crate::tex::swizzle`]).
//!
//! The file is the original up to its texture data (`BRTD`), the new data,
//! and the original relocation table (`_RLT`), with the header, the `BRTI`
//! (format, image size, mip pointers) and the table's section sizes
//! updated. Only single-texture files are written.

use crate::error::{Error, Result};
use crate::tex::{self, Format, Kind};

/// Decodes a PNG to RGBA8: (width, height, pixels).
pub fn read_png(data: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let mut dec = png::Decoder::new(data);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec
        .read_info()
        .map_err(|e| Error::Invalid(format!("PNG: {e}")))?;
    let mut buf = vec![0u8; r.output_buffer_size()];
    let info = r
        .next_frame(&mut buf)
        .map_err(|e| Error::Invalid(format!("PNG: {e}")))?;
    let (w, h) = (info.width as usize, info.height as usize);
    let px = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => px
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err(Error::Invalid("PNG: palette not expanded".into())),
    };
    Ok((w, h, rgba))
}

fn to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let v = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0 + 0.5) as u8
}

/// Resamples an image to `w`x`h` (box filter when shrinking, nearest
/// sample when growing).
pub fn resize(src: &[u8], sw: usize, sh: usize, w: usize, h: usize, srgb: bool) -> Vec<u8> {
    let lin: Vec<f32> = src
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if srgb && i % 4 != 3 {
                to_linear(v)
            } else {
                v as f32 / 255.0
            }
        })
        .collect();
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let (y0, y1) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1).min(sh));
        for x in 0..w {
            let (x0, x1) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1).min(sw));
            let mut acc = [0f32; 4];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += lin[(yy * sw + xx) * 4 + c];
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f32;
            for c in 0..4 {
                let v = acc[c] / n;
                out[(y * w + x) * 4 + c] = if srgb && c != 3 {
                    to_srgb(v)
                } else {
                    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                };
            }
        }
    }
    out
}

/// The 4x4 block at (bx, by), edges repeated.
fn block(px: &[u8], w: usize, h: usize, bx: usize, by: usize) -> [[u8; 4]; 16] {
    let mut b = [[0u8; 4]; 16];
    for (i, p) in b.iter_mut().enumerate() {
        let x = (bx * 4 + i % 4).min(w - 1);
        let y = (by * 4 + i / 4).min(h - 1);
        p.copy_from_slice(&px[(y * w + x) * 4..(y * w + x) * 4 + 4]);
    }
    b
}

/// Extremes of the block along its main axis (first `n` channels).
fn axis_ends(b: &[[u8; 4]; 16], n: usize) -> ([f32; 4], [f32; 4]) {
    let mut mean = [0f32; 4];
    for p in b {
        for c in 0..n {
            mean[c] += p[c] as f32 / 16.0;
        }
    }
    let mut cov = [[0f32; 4]; 4];
    for p in b {
        for i in 0..n {
            for j in 0..n {
                cov[i][j] += (p[i] as f32 - mean[i]) * (p[j] as f32 - mean[j]);
            }
        }
    }
    let mut axis = [1f32, 1.0, 1.0, 1.0];
    for _ in 0..8 {
        let mut v = [0f32; 4];
        for i in 0..n {
            for j in 0..n {
                v[i] += cov[i][j] * axis[j];
            }
        }
        let len = v[..n].iter().map(|x| x * x).sum::<f32>().sqrt();
        if len < 1e-6 {
            break;
        }
        for i in 0..n {
            axis[i] = v[i] / len;
        }
    }
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for p in b {
        let t: f32 = (0..n).map(|c| (p[c] as f32 - mean[c]) * axis[c]).sum();
        lo = lo.min(t);
        hi = hi.max(t);
    }
    let mut a = [0f32; 4];
    let mut z = [0f32; 4];
    for c in 0..n {
        a[c] = mean[c] + axis[c] * lo;
        z[c] = mean[c] + axis[c] * hi;
    }
    (a, z)
}

fn dist(a: &[u8; 4], b: &[i32; 4], n: usize) -> i32 {
    (0..n).map(|c| (a[c] as i32 - b[c]).pow(2)).sum()
}

const W4: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

struct Bits {
    v: u128,
    at: u32,
}

impl Bits {
    fn put(&mut self, value: u32, n: u32) {
        self.v |= ((value as u128) & ((1u128 << n) - 1)) << self.at;
        self.at += n;
    }
}

/// One BC7 block, mode 6.
pub fn bc7_block(b: &[[u8; 4]; 16]) -> [u8; 16] {
    let (lo, hi) = axis_ends(b, 4);
    let mut best: Option<(i64, [u8; 16])> = None;
    for p0 in 0..2u32 {
        for p1 in 0..2u32 {
            let q = |v: f32, p: u32| ((v - p as f32) / 2.0).round().clamp(0.0, 127.0) as u32;
            let e0: [u32; 4] = std::array::from_fn(|c| q(lo[c], p0));
            let e1: [u32; 4] = std::array::from_fn(|c| q(hi[c], p1));
            let c0: [i32; 4] = std::array::from_fn(|c| ((e0[c] << 1) | p0) as i32);
            let c1: [i32; 4] = std::array::from_fn(|c| ((e1[c] << 1) | p1) as i32);
            let pal: Vec<[i32; 4]> = W4
                .iter()
                .map(|&w| std::array::from_fn(|c| ((64 - w) * c0[c] + w * c1[c] + 32) >> 6))
                .collect();
            let mut idx = [0u32; 16];
            let mut err = 0i64;
            for (i, p) in b.iter().enumerate() {
                let (k, d) = pal
                    .iter()
                    .enumerate()
                    .map(|(k, c)| (k, dist(p, c, 4)))
                    .min_by_key(|x| x.1)
                    .unwrap();
                idx[i] = k as u32;
                err += d as i64;
            }
            // The first index has an implicit top bit of 0.
            let (mut e0, mut e1, mut p0, mut p1) = (e0, e1, p0, p1);
            if idx[0] >= 8 {
                std::mem::swap(&mut e0, &mut e1);
                std::mem::swap(&mut p0, &mut p1);
                for i in idx.iter_mut() {
                    *i = 15 - *i;
                }
            }
            let mut bits = Bits { v: 0, at: 0 };
            bits.put(1 << 6, 7);
            for c in 0..4 {
                bits.put(e0[c], 7);
                bits.put(e1[c], 7);
            }
            bits.put(p0, 1);
            bits.put(p1, 1);
            for (i, &k) in idx.iter().enumerate() {
                bits.put(k, if i == 0 { 3 } else { 4 });
            }
            if best.as_ref().is_none_or(|(e, _)| err < *e) {
                best = Some((err, bits.v.to_le_bytes()));
            }
        }
    }
    best.unwrap().1
}

fn rgb565(c: &[f32; 4]) -> u16 {
    let r = (c[0].clamp(0.0, 255.0) * 31.0 / 255.0).round() as u16;
    let g = (c[1].clamp(0.0, 255.0) * 63.0 / 255.0).round() as u16;
    let b = (c[2].clamp(0.0, 255.0) * 31.0 / 255.0).round() as u16;
    r << 11 | g << 5 | b
}

fn unpack565(v: u16) -> [i32; 4] {
    let r = (v >> 11) as i32 & 31;
    let g = (v >> 5) as i32 & 63;
    let b = v as i32 & 31;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}

/// One BC1 block (four colors, opaque).
pub fn bc1_block(b: &[[u8; 4]; 16]) -> [u8; 8] {
    let (lo, hi) = axis_ends(b, 3);
    let (mut c0, mut c1) = (rgb565(&hi), rgb565(&lo));
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut out = [0u8; 8];
    out[..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    if c0 == c1 {
        return out;
    }
    let (a, z) = (unpack565(c0), unpack565(c1));
    let pal: [[i32; 4]; 4] = [
        a,
        z,
        std::array::from_fn(|c| (2 * a[c] + z[c]) / 3),
        std::array::from_fn(|c| (a[c] + 2 * z[c]) / 3),
    ];
    let mut bits = 0u32;
    for (i, p) in b.iter().enumerate() {
        let k = (0..4).min_by_key(|&k| dist(p, &pal[k], 3)).unwrap();
        bits |= (k as u32) << (2 * i);
    }
    out[4..].copy_from_slice(&bits.to_le_bytes());
    out
}

/// One BC4 block of channel `ch` (eight levels).
pub fn bc4_block(b: &[[u8; 4]; 16], ch: usize) -> [u8; 8] {
    let lo = b.iter().map(|p| p[ch]).min().unwrap() as i32;
    let hi = b.iter().map(|p| p[ch]).max().unwrap() as i32;
    let mut out = [0u8; 8];
    out[0] = hi as u8;
    out[1] = lo as u8;
    if hi == lo {
        return out;
    }
    let pal: Vec<i32> = (0..8)
        .map(|k| match k {
            0 => hi,
            1 => lo,
            _ => ((8 - k) * hi + (k - 1) * lo) / 7,
        })
        .collect();
    let mut bits = 0u64;
    for (i, p) in b.iter().enumerate() {
        let v = p[ch] as i32;
        let k = (0..8).min_by_key(|&k| (pal[k] - v).abs()).unwrap();
        bits |= (k as u64) << (3 * i);
    }
    out[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    out
}

/// Encodes an image in a format of [`can_encode`].
pub fn encode(fmt: &Format, w: usize, h: usize, px: &[u8]) -> Result<Vec<u8>> {
    if fmt.kind == Kind::Rgba8 {
        return Ok(px.to_vec());
    }
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = Vec::with_capacity(bw * bh * fmt.bytes);
    for by in 0..bh {
        for bx in 0..bw {
            let b = block(px, w, h, bx, by);
            match fmt.kind {
                Kind::Bc7 => out.extend_from_slice(&bc7_block(&b)),
                Kind::Bc1 => out.extend_from_slice(&bc1_block(&b)),
                Kind::Bc4 => out.extend_from_slice(&bc4_block(&b, 0)),
                _ => return Err(Error::Unsupported(format!("encoding {}", fmt.name))),
            }
        }
    }
    Ok(out)
}

pub fn can_encode(fmt: &Format) -> bool {
    matches!(fmt.kind, Kind::Bc7 | Kind::Bc1 | Kind::Bc4 | Kind::Rgba8) && fmt.name != "BC4S"
}

fn u32_at(d: &[u8], o: usize) -> usize {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as usize
}
fn u64_at(d: &[u8], o: usize) -> usize {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap()) as usize
}
fn put32(d: &mut [u8], o: usize, v: usize) {
    d[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
}
fn put64(d: &mut [u8], o: usize, v: usize) {
    d[o..o + 8].copy_from_slice(&(v as u64).to_le_bytes());
}

/// What [`build_like`] did.
#[derive(Debug)]
pub struct Written {
    pub format: &'static str,
    pub original_format: String,
    pub width: usize,
    pub height: usize,
    pub mips: usize,
    pub resized_from: Option<(usize, usize)>,
}

/// A BNTX like `original` (one texture) with the image `rgba` (`w`x`h`,
/// resampled to the original's size when it differs).
pub fn build_like(original: &[u8], w: usize, h: usize, rgba: &[u8]) -> Result<(Vec<u8>, Written)> {
    let texs = tex::parse_bntx(original)?;
    let [t] = texs.as_slice() else {
        return Err(Error::Unsupported(format!(
            "BNTX with {} textures",
            texs.len()
        )));
    };
    if t.tile_mode == 1 || t.layers() != 1 || t.dimension != 2 {
        return Err(Error::Unsupported(
            "only single 2D block-linear textures".into(),
        ));
    }
    let ofmt = t.format().ok_or(Error::Format("unknown texture format"))?;
    let srgb = t.format_value & 0xFF == 0x06;
    let value = if can_encode(&ofmt) {
        t.format_value
    } else if srgb {
        0x2006
    } else {
        0x2001
    };
    let fmt = tex::format(value).unwrap();
    let (tw, th) = (t.width as usize, t.height as usize);
    let mut level = if (w, h) == (tw, th) {
        rgba.to_vec()
    } else {
        resize(rgba, w, h, tw, th, srgb)
    };
    let mips = t.mips.max(1) as usize;
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    let (mut lw, mut lh) = (tw, th);
    for m in 0..mips {
        if m > 0 {
            let (nw, nh) = ((lw / 2).max(1), (lh / 2).max(1));
            level = resize(&level, lw, lh, nw, nh, srgb);
            (lw, lh) = (nw, nh);
        }
        let bh = tex::mip_block_height(&fmt, th, m, t.block_height_log2);
        let enc = encode(&fmt, lw, lh, &level)?;
        offsets.push(data.len());
        data.extend(tex::swizzle(lw, lh, &fmt, bh, t.gob_layout, &enc));
    }

    // Original layout: header .. BRTD (+0x10 header) .. data .. _RLT.
    let brti = original
        .windows(4)
        .position(|x| x == b"BRTI")
        .ok_or(Error::Format("BNTX without BRTI"))?;
    let o = brti + 16;
    let ptrs = u64_at(original, o + 96);
    let first = u64_at(original, ptrs);
    let brtd = original
        .windows(4)
        .position(|x| x == b"BRTD")
        .ok_or(Error::Format("BNTX without BRTD"))?;
    let rlt = u32_at(original, 0x18);
    if first != brtd + 0x10 || rlt <= first || &original[rlt..rlt + 4] != b"_RLT" {
        return Err(Error::Format("BNTX: unexpected data layout"));
    }
    let mut out = original[..first].to_vec();
    out.extend_from_slice(&data);
    // The table starts on a 4 KiB boundary, like the game's.
    while !out.len().is_multiple_of(0x1000) {
        out.push(0);
    }
    let new_rlt = out.len();
    out.extend_from_slice(&original[rlt..]);
    put32(&mut out, 0x18, new_rlt);
    let len = out.len();
    put32(&mut out, 0x1C, len);
    put32(&mut out, brtd + 8, new_rlt - brtd);
    put32(&mut out, new_rlt + 4, new_rlt);
    // Relocation sections: the one that covers BRTD grows with it.
    let sections = u32_at(&out, new_rlt + 8);
    for s in 0..sections {
        let e = new_rlt + 0x10 + 0x18 * s;
        let pos = u32_at(&out, e + 8);
        if pos == brtd {
            put32(&mut out, e + 12, new_rlt - brtd);
        }
    }
    out[o + 12..o + 16].copy_from_slice(&value.to_le_bytes());
    put32(&mut out, o + 64, data.len());
    for (m, off) in offsets.iter().enumerate() {
        put64(&mut out, ptrs + 8 * m, first + off);
    }
    Ok((
        out,
        Written {
            format: fmt.name,
            original_format: ofmt.name.to_string(),
            width: tw,
            height: th,
            mips,
            resized_from: ((w, h) != (tw, th)).then_some((w, h)),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(fmt: u32, w: usize, h: usize, data: &[u8]) -> Vec<u8> {
        tex::decode(&tex::format(fmt).unwrap(), w, h, data).unwrap()
    }

    fn image() -> Vec<u8> {
        (0..16 * 16)
            .flat_map(|i| {
                // Colors along a line inside each block, as BC formats need.
                let v = (i % 16 + i / 16) * 7;
                [
                    v as u8,
                    (v / 2 + 20) as u8,
                    (230 - v) as u8,
                    255 - (v / 3) as u8,
                ]
            })
            .collect()
    }

    fn error(a: &[u8], b: &[u8], channels: usize) -> f64 {
        let mut e = 0f64;
        for (p, q) in a.chunks(4).zip(b.chunks(4)) {
            for c in 0..channels {
                e += (p[c] as f64 - q[c] as f64).powi(2);
            }
        }
        (e / (a.len() / 4 * channels) as f64).sqrt()
    }

    #[test]
    fn bc7_gradient_decodes_close() {
        let img = image();
        let enc = encode(&tex::format(0x2001).unwrap(), 16, 16, &img).unwrap();
        assert!(error(&img, &decode(0x2001, 16, 16, &enc), 4) < 4.0);
    }

    #[test]
    fn bc1_and_bc4_decode_close() {
        let img = image();
        let enc = encode(&tex::format(0x1A01).unwrap(), 16, 16, &img).unwrap();
        assert!(error(&img, &decode(0x1A01, 16, 16, &enc), 3) < 6.0);
        let enc = encode(&tex::format(0x1D01).unwrap(), 16, 16, &img).unwrap();
        let dec = decode(0x1D01, 16, 16, &enc);
        let worst = img
            .chunks(4)
            .zip(dec.chunks(4))
            .map(|(p, q)| (p[0] as i32 - q[0] as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 10);
    }

    #[test]
    fn resize_averages() {
        let img = [0u8, 0, 0, 255, 255, 255, 255, 255];
        assert_eq!(resize(&img, 2, 1, 1, 1, false), [128, 128, 128, 255]);
    }
}

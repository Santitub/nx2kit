//! Textures: BNTX containers, the FTEX section of BFRES files and the BNTX
//! embedded in BFFNT fonts. Surfaces are de-swizzled from the Tegra
//! block-linear layout and decoded to RGBA8.
//!
//! References: Tegra X1 TRM (block-linear addressing), BNTX-Editor by
//! AboodXD (BRTI layout, format table).

use crate::bytes::{Endian, Reader};
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc6Signed,
    Bc6Unsigned,
    Bc7,
    Astc,
    Rgba8,
    Bgra8,
    R8,
    Rg8,
    R5G6B5,
    B5G6R5,
    R5G5B5A1,
    A1B5G5R5,
    B5G5R5A1,
    /// One 16-bit channel, unsigned normalized (shadow and height maps).
    R16,
    /// One 16-bit unsigned integer channel (vertex animation indices).
    R16Uint,
    R11G11B10F,
    /// Four half floats (vertex animation positions).
    Rgba16F,
    /// Two 16-bit unsigned normalized channels.
    Rg16,
    /// Known layout, no decoder.
    Raw,
}

#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub name: &'static str,
    pub kind: Kind,
    /// Bytes per block (per pixel for non-block formats).
    pub bytes: usize,
    pub block_w: usize,
    pub block_h: usize,
}

const fn f(name: &'static str, kind: Kind, bytes: usize, block_w: usize, block_h: usize) -> Format {
    Format {
        name,
        kind,
        bytes,
        block_w,
        block_h,
    }
}

/// BRTI format value (`type << 8 | variant`).
pub fn format(value: u32) -> Option<Format> {
    use Kind::*;
    Some(match value {
        0x0101 => f("R4_G4", Raw, 1, 1, 1),
        0x0201 => f("R8", R8, 1, 1, 1),
        0x0301 => f("R4_G4_B4_A4", Raw, 2, 1, 1),
        0x0401 => f("A4_B4_G4_R4", Raw, 2, 1, 1),
        0x0501 => f("R5_G5_B5_A1", R5G5B5A1, 2, 1, 1),
        0x0601 => f("A1_B5_G5_R5", A1B5G5R5, 2, 1, 1),
        0x0701 => f("R5_G6_B5", R5G6B5, 2, 1, 1),
        0x0801 => f("B5_G6_R5", B5G6R5, 2, 1, 1),
        0x0901 => f("R8_G8", Rg8, 2, 1, 1),
        // Type 0x0A is R16 (2 bytes per pixel in every OoT/MKW texture).
        0x0A01 => f("R16", R16, 2, 1, 1),
        0x0A03 => f("R16_UInt", R16Uint, 2, 1, 1),
        0x0B01 => f("R8_G8_B8_A8", Rgba8, 4, 1, 1),
        0x0B06 => f("R8_G8_B8_A8_sRGB", Rgba8, 4, 1, 1),
        0x0C01 => f("B8_G8_R8_A8", Bgra8, 4, 1, 1),
        0x0C06 => f("B8_G8_R8_A8_sRGB", Bgra8, 4, 1, 1),
        0x0E01 => f("R10_G10_B10_A2", Raw, 4, 1, 1),
        0x0F01 | 0x0F05 => f("R11_G11_B10_F", R11G11B10F, 4, 1, 1),
        0x1201 => f("R16_G16", Rg16, 4, 1, 1),
        0x1401 => f("R32_UInt", Raw, 4, 1, 1),
        // Type 0x15 is RGBA16 (8 bytes per pixel; OoT's are half floats).
        0x1501 => f("R16_G16_B16_A16", Raw, 8, 1, 1),
        0x1505 => f("R16_G16_B16_A16_F", Rgba16F, 8, 1, 1),
        0x1A01 => f("BC1", Bc1, 8, 4, 4),
        0x1A06 => f("BC1_sRGB", Bc1, 8, 4, 4),
        0x1B01 => f("BC2", Bc2, 16, 4, 4),
        0x1B06 => f("BC2_sRGB", Bc2, 16, 4, 4),
        0x1C01 => f("BC3", Bc3, 16, 4, 4),
        0x1C06 => f("BC3_sRGB", Bc3, 16, 4, 4),
        0x1D01 => f("BC4", Bc4, 8, 4, 4),
        0x1D02 => f("BC4S", Bc4, 8, 4, 4),
        0x1E01 => f("BC5", Bc5, 16, 4, 4),
        0x1E02 => f("BC5S", Bc5, 16, 4, 4),
        0x1F05 => f("BC6H_SF16", Bc6Signed, 16, 4, 4),
        0x1F0A => f("BC6H_UF16", Bc6Unsigned, 16, 4, 4),
        0x2001 => f("BC7", Bc7, 16, 4, 4),
        0x2006 => f("BC7_sRGB", Bc7, 16, 4, 4),
        0x3B01 => f("B5_G5_R5_A1", B5G5R5A1, 2, 1, 1),
        0x2D01..=0x3A06 => {
            const ASTC: [(&str, &str, usize, usize); 14] = [
                ("ASTC_4x4", "ASTC_4x4_sRGB", 4, 4),
                ("ASTC_5x4", "ASTC_5x4_sRGB", 5, 4),
                ("ASTC_5x5", "ASTC_5x5_sRGB", 5, 5),
                ("ASTC_6x5", "ASTC_6x5_sRGB", 6, 5),
                ("ASTC_6x6", "ASTC_6x6_sRGB", 6, 6),
                ("ASTC_8x5", "ASTC_8x5_sRGB", 8, 5),
                ("ASTC_8x6", "ASTC_8x6_sRGB", 8, 6),
                ("ASTC_8x8", "ASTC_8x8_sRGB", 8, 8),
                ("ASTC_10x5", "ASTC_10x5_sRGB", 10, 5),
                ("ASTC_10x6", "ASTC_10x6_sRGB", 10, 6),
                ("ASTC_10x8", "ASTC_10x8_sRGB", 10, 8),
                ("ASTC_10x10", "ASTC_10x10_sRGB", 10, 10),
                ("ASTC_12x10", "ASTC_12x10_sRGB", 12, 10),
                ("ASTC_12x12", "ASTC_12x12_sRGB", 12, 12),
            ];
            let (linear, srgb, w, h) = ASTC[(value >> 8) as usize - 0x2D];
            let name = match value & 0xFF {
                0x01 => linear,
                0x06 => srgb,
                _ => return None,
            };
            f(name, Astc, 16, w, h)
        }
        _ => return None,
    })
}

// ------------------------------------------------------------ swizzle ----

/// Byte order of the 16-byte sectors inside a 512-byte GOB.
///
/// Address bits 4..=8 of a GOB come from these coordinates (x in bytes,
/// y in rows):
///
/// | layout   | bit 4 | bit 5 | bit 6 | bit 7 | bit 8 |
/// |----------|-------|-------|-------|-------|-------|
/// | `Tegra`  | y0    | x4    | y1    | y2    | x5    |
/// | `Ounce`  | y0    | y1    | x4    | y2    | x5    |
///
/// `Tegra` is the Switch (Tegra X1) layout. `Ounce` is the one found in
/// Switch 2 BNTX files (platform tag `Ounc`); it was recovered by checking
/// every bit order against block-edge continuity on ASTC, BC1, BC4 and BC7
/// textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GobLayout {
    #[default]
    Tegra,
    Ounce,
}

impl GobLayout {
    /// Offset inside a GOB of byte `xb` (0..64) of row `y` (0..8).
    #[inline]
    pub(crate) fn offset(self, xb: usize, y: usize) -> usize {
        let (x4, x5) = ((xb >> 4) & 1, (xb >> 5) & 1);
        let (y0, y1, y2) = (y & 1, (y >> 1) & 1, (y >> 2) & 1);
        let (b5, b6) = match self {
            GobLayout::Tegra => (x4, y1),
            GobLayout::Ounce => (y1, x4),
        };
        (x5 << 8) | (y2 << 7) | (b6 << 6) | (b5 << 5) | (y0 << 4) | (xb & 15)
    }
}

/// Converts one surface from the block-linear (or pitch-linear) layout to a
/// tightly packed one. Missing source bytes are left as zero.
pub fn deswizzle(
    width: usize,
    height: usize,
    fmt: &Format,
    tile_mode: u16,
    block_height_log2: u32,
    layout: GobLayout,
    data: &[u8],
) -> Vec<u8> {
    let w = width.div_ceil(fmt.block_w);
    let h = height.div_ceil(fmt.block_h);
    let bpp = fmt.bytes;
    let row = w * bpp;
    let mut out = vec![0u8; row * h];

    if tile_mode == 1 {
        let pitch = (row + 31) & !31;
        for y in 0..h {
            let src = y * pitch;
            if src >= data.len() {
                break;
            }
            let n = row.min(data.len() - src);
            out[y * row..y * row + n].copy_from_slice(&data[src..src + n]);
        }
        return out;
    }

    let gob_h = 1usize << block_height_log2;
    let w_gobs = row.div_ceil(64);
    let slab = 512 * gob_h * w_gobs;
    for y in 0..h {
        let y_part = (y / (8 * gob_h)) * slab + (y % (8 * gob_h) / 8) * 512;
        for x in 0..w {
            let xb = x * bpp;
            let addr = y_part + (xb / 64) * 512 * gob_h + layout.offset(xb % 64, y % 8);
            if addr >= data.len() {
                continue;
            }
            let n = bpp.min(data.len() - addr);
            let dst = y * row + xb;
            out[dst..dst + n].copy_from_slice(&data[addr..addr + n]);
        }
    }
    out
}

/// Block height (log2, in GOBs) of mip level `level` of a surface whose
/// first level uses `block_height_log2`: it halves while the level's block
/// rows fit in half of it.
pub fn mip_block_height(fmt: &Format, height: usize, level: usize, block_height_log2: u32) -> u32 {
    let rows = (height >> level).max(1).div_ceil(fmt.block_h);
    let mut g = block_height_log2;
    while g > 0 && rows <= (8usize << g) / 2 {
        g -= 1;
    }
    g
}

/// Size in bytes of one block-linear surface.
pub fn surface_size(width: usize, height: usize, fmt: &Format, block_height_log2: u32) -> usize {
    let row = width.div_ceil(fmt.block_w) * fmt.bytes;
    let rows = height.div_ceil(fmt.block_h);
    let gob_h = 1usize << block_height_log2;
    row.div_ceil(64) * 512 * gob_h * rows.div_ceil(8 * gob_h)
}

/// The inverse of [`deswizzle`] for block-linear surfaces: tightly packed
/// blocks to the layout the GPU reads.
pub fn swizzle(
    width: usize,
    height: usize,
    fmt: &Format,
    block_height_log2: u32,
    layout: GobLayout,
    linear: &[u8],
) -> Vec<u8> {
    let w = width.div_ceil(fmt.block_w);
    let h = height.div_ceil(fmt.block_h);
    let bpp = fmt.bytes;
    let row = w * bpp;
    let mut out = vec![0u8; surface_size(width, height, fmt, block_height_log2)];
    let gob_h = 1usize << block_height_log2;
    let w_gobs = row.div_ceil(64);
    let slab = 512 * gob_h * w_gobs;
    for y in 0..h {
        let y_part = (y / (8 * gob_h)) * slab + (y % (8 * gob_h) / 8) * 512;
        for x in 0..w {
            let xb = x * bpp;
            let addr = y_part + (xb / 64) * 512 * gob_h + layout.offset(xb % 64, y % 8);
            let src = y * row + xb;
            if src + bpp <= linear.len() && addr + bpp <= out.len() {
                out[addr..addr + bpp].copy_from_slice(&linear[src..src + bpp]);
            }
        }
    }
    out
}

// ------------------------------------------------------------ texture ----

#[derive(Debug, Clone)]
pub struct Texture {
    pub name: String,
    pub format_value: u32,
    pub width: u32,
    pub height: u32,
    pub tile_mode: u16,
    pub block_height_log2: u32,
    pub gob_layout: GobLayout,
    pub mips: u16,
    /// 0 undefined, 1 1D, 2 2D, 3 3D.
    pub dimension: u8,
    /// View type: 0 1D, 1 2D, 2 3D, 3 cube, 4 1D array, 5 2D array,
    /// 6/7 multisample, 8 cube array.
    pub view: u32,
    pub array_len: u32,
    /// Source channel for R, G, B, A: 0 zero, 1 one, 2..=5 R, G, B, A.
    pub channels: [u8; 4],
    pub mip_offsets: Vec<u64>,
    pub data: Vec<u8>,
}

impl Texture {
    pub fn format(&self) -> Option<Format> {
        format(self.format_value)
    }

    pub fn format_name(&self) -> String {
        self.format()
            .map(|f| f.name.to_string())
            .unwrap_or_else(|| format!("unknown {:#06x}", self.format_value))
    }

    pub fn is_cube(&self) -> bool {
        matches!(self.view, 3 | 8) && self.layers().is_multiple_of(6)
    }

    pub fn layers(&self) -> u32 {
        self.array_len.max(1)
    }

    pub fn mip_size(&self, mip: u32) -> (usize, usize) {
        (
            (self.width >> mip).max(1) as usize,
            (self.height >> mip).max(1) as usize,
        )
    }

    /// Block height of a mip level: it shrinks for levels shorter than one
    /// block row of GOBs, as the driver does.
    fn mip_block_height(&self, fmt: &Format, mip: u32) -> u32 {
        if self.tile_mode != 0 {
            return self.block_height_log2;
        }
        let lines = (1usize << self.block_height_log2) * 8;
        let shift = (0..=mip)
            .filter(|&m| {
                let rows = ((self.height >> m).max(1) as usize).div_ceil(fmt.block_h);
                rows.max(1).next_power_of_two() < lines
            })
            .count() as u32;
        self.block_height_log2.saturating_sub(shift)
    }

    /// Size in bytes of a swizzled mip level (whole GOBs).
    fn surface_size(&self, fmt: &Format, mip: u32, block_height_log2: u32) -> usize {
        let (w, h) = self.mip_size(mip);
        let gob = 1usize << block_height_log2;
        let w_gobs = (w.div_ceil(fmt.block_w) * fmt.bytes).div_ceil(64);
        let slabs = h.div_ceil(fmt.block_h).div_ceil(8 * gob);
        w_gobs * 512 * gob * slabs
    }

    fn layer_stride(&self, fmt: &Format) -> usize {
        if self.array_len <= 1 {
            return self.data.len();
        }
        let mips = self.mips as usize;
        if mips > 1 && self.mip_offsets.len() >= mips {
            let last = mips - 1;
            let bh = self.mip_block_height(fmt, last as u32);
            return self.mip_offsets[last] as usize + self.surface_size(fmt, last as u32, bh);
        }
        if !self.data.is_empty() && self.data.len().is_multiple_of(self.array_len as usize) {
            return self.data.len() / self.array_len as usize;
        }
        self.surface_size(fmt, 0, self.mip_block_height(fmt, 0))
    }

    /// For single-mip arrays the declared block height is not always the one
    /// used: pick the one whose surface fills the layer stride exactly.
    fn block_height_for_stride(&self, fmt: &Format, stride: usize, mip: u32) -> u32 {
        let base = self.mip_block_height(fmt, mip);
        if self.mips == 1 && stride > self.surface_size(fmt, mip, base) {
            for extra in 1..=2 {
                if self.surface_size(fmt, mip, base + extra) == stride {
                    return base + extra;
                }
            }
        }
        base
    }

    /// De-swizzled data of one mip level of one layer.
    pub fn surface(&self, mip: u32, layer: u32) -> Result<Vec<u8>> {
        let fmt = self
            .format()
            .ok_or_else(|| Error::Unsupported(self.format_name()))?;
        let (w, h) = self.mip_size(mip);
        let stride = self.layer_stride(&fmt);
        let offset = self.mip_offsets.get(mip as usize).copied().unwrap_or(0) as usize
            + stride * layer as usize;
        let bh = if self.array_len > 1 {
            self.block_height_for_stride(&fmt, stride, mip)
        } else {
            self.mip_block_height(&fmt, mip)
        };
        let src = self.data.get(offset..).unwrap_or_default();
        Ok(deswizzle(
            w,
            h,
            &fmt,
            self.tile_mode,
            bh,
            self.gob_layout,
            src,
        ))
    }

    /// One mip level of one layer as 16-bit grey, for the single-channel
    /// 16-bit formats (`None` for the others).
    pub fn gray16(&self, mip: u32, layer: u32) -> Option<Result<Vec<u16>>> {
        let fmt = self.format()?;
        if !matches!(fmt.kind, Kind::R16 | Kind::R16Uint) {
            return None;
        }
        let (w, h) = self.mip_size(mip);
        Some(self.surface(mip, layer).and_then(|d| {
            need(&d, w * h * 2, &fmt)?;
            Ok(d[..w * h * 2]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect())
        }))
    }

    /// One mip level of one layer as RGBA8, channel mapping applied.
    pub fn rgba(&self, mip: u32, layer: u32) -> Result<Vec<u8>> {
        let fmt = self
            .format()
            .ok_or_else(|| Error::Unsupported(self.format_name()))?;
        let (w, h) = self.mip_size(mip);
        let linear = self.surface(mip, layer)?;
        let mut px = decode(&fmt, w, h, &linear)?;
        remap_channels(&mut px, self.channels);
        Ok(px)
    }
}

// ------------------------------------------------------------- decode ----

fn need(data: &[u8], len: usize, fmt: &Format) -> Result<()> {
    if data.len() < len {
        return Err(Error::Invalid(format!(
            "{}: surface has {} bytes, {len} needed",
            fmt.name,
            data.len()
        )));
    }
    Ok(())
}

/// Decodes a linear surface to RGBA8.
pub fn decode(fmt: &Format, w: usize, h: usize, data: &[u8]) -> Result<Vec<u8>> {
    use Kind::*;
    let n = w * h;
    let mut out = vec![0u8; n * 4];
    let u16_at = |i: usize| u16::from_le_bytes([data[2 * i], data[2 * i + 1]]) as u32;
    let u32_at = |i: usize| u32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap());
    let pixels = |out: &mut [u8], f: &dyn Fn(usize) -> [u8; 4]| {
        for (i, px) in out.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&f(i));
        }
    };
    match fmt.kind {
        Rgba8 => {
            need(data, n * 4, fmt)?;
            out.copy_from_slice(&data[..n * 4]);
        }
        Bgra8 => {
            need(data, n * 4, fmt)?;
            pixels(&mut out, &|i| {
                [
                    data[4 * i + 2],
                    data[4 * i + 1],
                    data[4 * i],
                    data[4 * i + 3],
                ]
            });
        }
        R8 => {
            need(data, n, fmt)?;
            pixels(&mut out, &|i| [data[i]; 4]);
        }
        Rg8 => {
            need(data, n * 2, fmt)?;
            pixels(&mut out, &|i| [data[2 * i], data[2 * i + 1], 255, 255]);
        }
        Rg16 => {
            need(data, n * 4, fmt)?;
            pixels(&mut out, &|i| {
                [
                    (u16_at(2 * i) >> 8) as u8,
                    (u16_at(2 * i + 1) >> 8) as u8,
                    0,
                    255,
                ]
            });
        }
        // 8-bit previews; `gray16` keeps the full precision.
        R16 => {
            need(data, n * 2, fmt)?;
            pixels(&mut out, &|i| [(u16_at(i) >> 8) as u8; 4]);
        }
        R16Uint => {
            need(data, n * 2, fmt)?;
            pixels(&mut out, &|i| [u16_at(i).min(255) as u8; 4]);
        }
        Rgba16F => {
            need(data, n * 8, fmt)?;
            let unorm = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels(&mut out, &|i| {
                std::array::from_fn(|c| unorm(half(u16_at(4 * i + c) as u16)))
            });
        }
        R5G6B5 | B5G6R5 => {
            need(data, n * 2, fmt)?;
            let swap = fmt.kind == B5G6R5;
            pixels(&mut out, &|i| {
                let v = u16_at(i);
                let (hi, g, lo) = (((v >> 11) & 31) << 3, ((v >> 5) & 63) << 2, (v & 31) << 3);
                let (r, b) = if swap { (lo, hi) } else { (hi, lo) };
                [r as u8, g as u8, b as u8, 255]
            });
        }
        R5G5B5A1 | A1B5G5R5 | B5G5R5A1 => {
            need(data, n * 2, fmt)?;
            let kind = fmt.kind;
            pixels(&mut out, &|i| {
                let v = u16_at(i);
                let (r, g, b, a) = match kind {
                    A1B5G5R5 => (v & 31, v >> 5 & 31, v >> 10 & 31, v >> 15 & 1),
                    B5G5R5A1 => (v >> 10 & 31, v >> 5 & 31, v & 31, v >> 15 & 1),
                    _ => (v >> 11 & 31, v >> 6 & 31, v >> 1 & 31, v & 1),
                };
                [
                    (r << 3) as u8,
                    (g << 3) as u8,
                    (b << 3) as u8,
                    (a * 255) as u8,
                ]
            });
        }
        R11G11B10F => {
            need(data, n * 4, fmt)?;
            pixels(&mut out, &|i| {
                let v = u32_at(i);
                let unorm = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
                [
                    unorm(small_float(v & 0x7FF, 6)),
                    unorm(small_float(v >> 11 & 0x7FF, 6)),
                    unorm(small_float(v >> 22 & 0x3FF, 5)),
                    255,
                ]
            });
        }
        Raw => return Err(Error::Unsupported(format!("decoding {}", fmt.name))),
        _ => return decode_compressed(fmt, w, h, data),
    }
    Ok(out)
}

/// IEEE half float.
pub fn half(v: u16) -> f32 {
    let (s, e, m) = (
        v >> 15,
        (v >> 10 & 31) as i32,
        f32::from(v & 0x3FF) / 1024.0,
    );
    let x = match e {
        0 => m * 2f32.powi(-14),
        31 => {
            if m == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + m) * 2f32.powi(e - 15),
    };
    if s == 1 {
        -x
    } else {
        x
    }
}

/// Unsigned 10/11-bit float: 5-bit exponent (bias 15), `mantissa_bits` mantissa.
fn small_float(bits: u32, mantissa_bits: u32) -> f32 {
    let e = (bits >> mantissa_bits) as i32;
    let m = (bits & ((1 << mantissa_bits) - 1)) as f32 / (1 << mantissa_bits) as f32;
    match e {
        0 => m * 2f32.powi(-14),
        31 => f32::INFINITY,
        _ => (1.0 + m) * 2f32.powi(e - 15),
    }
}

fn decode_compressed(fmt: &Format, w: usize, h: usize, data: &[u8]) -> Result<Vec<u8>> {
    use texture2ddecoder as t2d;
    use Kind::*;
    // Signed BC4/BC5: endpoints are i8. Flipping their top bit maps them to
    // u8 (v + 128) in the same order, so the unsigned decoder gives the
    // signed values offset by 128 (0 at mid grey, as normal maps expect).
    let signed;
    let data = if matches!(fmt.kind, Bc4 | Bc5) && fmt.name.ends_with('S') {
        let mut d = data.to_vec();
        for block in d.chunks_exact_mut(8) {
            block[0] ^= 0x80;
            block[1] ^= 0x80;
        }
        signed = d;
        &signed[..]
    } else {
        data
    };
    let mut image = vec![0u32; w * h];
    let result = match fmt.kind {
        Bc1 => t2d::decode_bc1(data, w, h, &mut image),
        Bc2 => t2d::decode_bc2(data, w, h, &mut image),
        Bc3 => t2d::decode_bc3(data, w, h, &mut image),
        Bc4 => t2d::decode_bc4(data, w, h, &mut image),
        Bc5 => t2d::decode_bc5(data, w, h, &mut image),
        Bc6Signed | Bc6Unsigned => {
            // Our decoder: texture2ddecoder mixes up signed endpoints.
            let px = crate::bc6::decode(data, w, h, fmt.kind == Bc6Signed);
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
            for (o, p) in image.iter_mut().zip(px) {
                *o = 0xFF00_0000 | q(p[0]) << 16 | q(p[1]) << 8 | q(p[2]);
            }
            Ok(())
        }
        Bc7 => t2d::decode_bc7(data, w, h, &mut image),
        Astc => t2d::decode_astc(data, w, h, fmt.block_w, fmt.block_h, &mut image),
        _ => unreachable!(),
    };
    result.map_err(|e| Error::Invalid(format!("{}: {e}", fmt.name)))?;

    // The decoder packs pixels as BGRA.
    let mut out = Vec::with_capacity(w * h * 4);
    for p in &image {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend_from_slice(&[r, g, b, a]);
    }

    // All-zero ASTC blocks are padding the game leaves in unused areas: show
    // them as transparent black instead of the decoder's error colour.
    if fmt.kind == Astc {
        let (bw, bh) = (w.div_ceil(fmt.block_w), h.div_ceil(fmt.block_h));
        for by in 0..bh {
            for bx in 0..bw {
                let block = &data[(by * bw + bx) * 16..][..16];
                if block.iter().any(|&b| b != 0) {
                    continue;
                }
                for y in by * fmt.block_h..((by + 1) * fmt.block_h).min(h) {
                    let row = &mut out[(y * w + bx * fmt.block_w) * 4..];
                    let cols = fmt.block_w.min(w - bx * fmt.block_w);
                    row[..cols * 4].fill(0);
                }
            }
        }
    }
    Ok(out)
}

fn remap_channels(px: &mut [u8], mut sel: [u8; 4]) {
    // An alpha wired to zero (data textures such as height maps) would make
    // the whole image invisible; export those opaque.
    if sel[3] == 0 {
        sel[3] = 1;
    }
    if sel == [2, 3, 4, 5] {
        return;
    }
    for p in px.chunks_exact_mut(4) {
        let src = [p[0], p[1], p[2], p[3]];
        for (dst, s) in sel.iter().enumerate() {
            p[dst] = match s {
                0 => 0,
                1 => 255,
                2..=5 => src[*s as usize - 2],
                _ => 0,
            };
        }
    }
}

// ---------------------------------------------------------- containers ----

/// Textures of a BNTX, BFRES (FTEX section) or BFFNT file.
pub fn load(data: &[u8]) -> Result<Vec<Texture>> {
    match data.get(..4) {
        Some(b"BNTX") => parse_bntx(data),
        Some(b"FRES") => parse_bfres(data),
        Some(b"FFNT") => {
            let at = find(data, b"BNTX").ok_or(Error::Format("BFFNT without an embedded BNTX"))?;
            parse_bntx(&data[at..])
        }
        _ => Err(Error::Format("not a BNTX, BFRES or BFFNT file")),
    }
}

fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

fn endian_from_bom(data: &[u8], at: usize) -> Result<Endian> {
    match data.get(at..at + 2) {
        Some([0xFF, 0xFE]) => Ok(Endian::Little),
        Some([0xFE, 0xFF]) => Ok(Endian::Big),
        _ => Err(Error::Format("invalid byte-order mark")),
    }
}

/// `_STR` entries are `u16 length, bytes, NUL`, 2-aligned. Names are
/// referenced by the address of the length field.
fn string_table(r: &Reader, mut p: usize) -> std::collections::HashMap<u64, String> {
    let mut table = std::collections::HashMap::new();
    while let Ok(len) = r.u16(p) {
        if len == 0 {
            break;
        }
        let Ok(bytes) = r.bytes(p + 2, len as usize) else {
            break;
        };
        let s = String::from_utf8_lossy(bytes).into_owned();
        table.insert(p as u64, s.clone());
        table.insert(p as u64 + 2, s);
        p = (p + 2 + len as usize + 1 + 1) & !1;
    }
    table
}

pub fn parse_bntx(data: &[u8]) -> Result<Vec<Texture>> {
    if !data.starts_with(b"BNTX") {
        return Err(Error::Format("not a BNTX file"));
    }
    let r = Reader::new(data, endian_from_bom(data, 12)?);
    let first_block = r.u16(0x16)? as usize;
    let count = r.u32(0x24)? as usize;
    let info_ptrs = r.u64(0x28)? as usize;
    if r.bytes(first_block, 4)? != b"_STR" {
        return Err(Error::Format("BNTX: _STR section not found"));
    }
    let strings = string_table(&r, first_block + 24);
    let gob_layout = if data.get(0x20..0x24) == Some(b"Ounc") {
        GobLayout::Ounce
    } else {
        GobLayout::Tegra
    };
    (0..count)
        .map(|i| {
            let brti = r.u64(info_ptrs + 8 * i)? as usize;
            if r.bytes(brti, 4)? != b"BRTI" {
                return Err(Error::Invalid(format!(
                    "BNTX: texture {i} has no BRTI at {brti:#x}"
                )));
            }
            let mut tex = brti_info(&r, brti + 16, &strings, false)?
                .ok_or(Error::Invalid(format!("BNTX: texture {i} is invalid")))?;
            tex.gob_layout = gob_layout;
            Ok(tex)
        })
        .collect()
}

/// The 0x90-byte texture info shared by BRTI and FTEX.
fn brti_info(
    r: &Reader,
    off: usize,
    strings: &std::collections::HashMap<u64, String>,
    lenient: bool,
) -> Result<Option<Texture>> {
    let dimension = r.u8(off + 1)?;
    let tile_mode = r.u16(off + 2)?;
    let mips = r.u16(off + 6)?;
    let format_value = r.u32(off + 12)?;
    let width = r.i32(off + 20)?;
    let height = r.i32(off + 24)?;
    let array_len = r.u32(off + 32)?;
    let layout = r.u32(off + 36)?;
    let image_size = r.u32(off + 64)? as usize;
    let sel = r.u32(off + 72)?.to_le_bytes();
    let view = r.u32(off + 76)?;
    let name_addr = r.u64(off + 80)?;
    let ptrs = r.u64(off + 96)? as usize;

    if lenient
        && (!(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || format(format_value).is_none())
    {
        return Ok(None);
    }
    let mut name = strings.get(&name_addr).cloned();
    if name.is_none() && lenient {
        // FTEX: the name may follow the struct.
        let p = off + 0x90;
        if let (Ok(len), Ok(first)) = (r.u16(p), r.u8(p + 2)) {
            if (1..256).contains(&len) && first.is_ascii_alphabetic() {
                name = r
                    .bytes(p + 2, len as usize)
                    .ok()
                    .map(|b| String::from_utf8_lossy(b).into_owned());
            }
        }
    }
    let first = if ptrs != 0 { r.u64(ptrs)? } else { 0 };
    let mut mip_offsets = vec![0u64];
    for m in 1..mips as usize {
        mip_offsets.push(r.u64(ptrs + 8 * m)?.wrapping_sub(first));
    }
    let start = (first as usize).min(r.len());
    let end = start.saturating_add(image_size).min(r.len());
    Ok(Some(Texture {
        name: name.unwrap_or_else(|| format!("tex_{off:#x}")),
        format_value,
        width: width.max(0) as u32,
        height: height.max(0) as u32,
        tile_mode,
        block_height_log2: layout & 7,
        gob_layout: GobLayout::Tegra,
        mips,
        dimension,
        view,
        array_len,
        channels: sel,
        mip_offsets,
        data: r.data[start..end].to_vec(),
    }))
}

pub fn parse_bfres(data: &[u8]) -> Result<Vec<Texture>> {
    if !data.starts_with(b"FRES") {
        return Err(Error::Format("not a BFRES file"));
    }
    let r = Reader::new(data, endian_from_bom(data, 8)?);
    let mut ftex = None;
    let mut pos = 0x28;
    while pos + 2 <= data.len().min(0x28 + 0x30) {
        let sec = r.u16(pos)? as usize;
        if sec != 0 && data.get(sec..sec + 4) == Some(b"FTEX") {
            ftex = Some(sec);
            break;
        }
        pos += 2;
    }
    let off = ftex.or_else(|| find(data, b"FTEX")).ok_or_else(|| {
        let found: Vec<&str> = ["FMDL", "FSHU", "FSKA", "FMDB"]
            .into_iter()
            .filter(|m| find(data, m.as_bytes()).is_some())
            .collect();
        Error::Invalid(format!(
            "BFRES has no FTEX section, so no textures (sections: {})",
            if found.is_empty() {
                "none known".into()
            } else {
                found.join(", ")
            }
        ))
    })?;
    let count = r.u32(off + 8)? as usize;
    let dict = off + 16;
    let d = if r.bytes(dict, 4)? == b"_DIC" {
        dict + 4
    } else {
        dict
    };
    let entries = r.u32(d)? as usize;
    let ptrs = (dict + 8 + 16 * (entries + 1) + 7) & !7;
    let strings = Default::default();
    let mut out = Vec::new();
    for i in 0..count {
        let t = r.u64(ptrs + 8 * i)? as usize;
        if let Ok(Some(tex)) = brti_info(&r, t, &strings, true) {
            out.push(tex);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deswizzle_round_trip_matches_reference_formula() {
        // Swizzle a known 64x16 RGBA8 surface with the TRM formula, then undo it.
        let (w, h, bpp, gob_h) = (64usize, 16usize, 4usize, 2usize);
        let fmt = format(0x0B01).unwrap();
        let linear: Vec<u8> = (0..w * h * bpp).map(|i| (i * 7 % 251) as u8).collect();
        let w_gobs = (w * bpp).div_ceil(64);
        let size = w_gobs * 512 * gob_h * h.div_ceil(8 * gob_h);
        let mut swizzled = vec![0u8; size];
        for y in 0..h {
            for x in 0..w {
                let xb = x * bpp;
                let addr = (y / (8 * gob_h)) * 512 * gob_h * w_gobs
                    + (xb / 64) * 512 * gob_h
                    + (y % (8 * gob_h) / 8) * 512
                    + (xb % 64 / 32) * 256
                    + (y % 8 / 2) * 64
                    + (xb % 32 / 16) * 32
                    + (y % 2) * 16
                    + xb % 16;
                let src = (y * w + x) * bpp;
                swizzled[addr..addr + bpp].copy_from_slice(&linear[src..src + bpp]);
            }
        }
        assert_eq!(
            deswizzle(w, h, &fmt, 0, 1, GobLayout::Tegra, &swizzled),
            linear
        );
    }

    #[test]
    fn ounce_gob_swaps_x4_and_y1() {
        // Row 2 (y1 set), byte 0 sits at 32 in the Ounce layout and at 64 in
        // Tegra's; byte 16 of row 0 (x4 set) the other way round.
        assert_eq!(GobLayout::Ounce.offset(0, 2), 32);
        assert_eq!(GobLayout::Tegra.offset(0, 2), 64);
        assert_eq!(GobLayout::Ounce.offset(16, 0), 64);
        assert_eq!(GobLayout::Tegra.offset(16, 0), 32);
        // Both layouts are permutations of the 512 bytes of a GOB.
        for layout in [GobLayout::Tegra, GobLayout::Ounce] {
            let mut seen = [false; 512];
            for y in 0..8 {
                for xb in 0..64 {
                    let o = layout.offset(xb, y);
                    assert!(!seen[o]);
                    seen[o] = true;
                }
            }
        }
    }

    #[test]
    fn format_table() {
        assert_eq!(format(0x3406).unwrap().name, "ASTC_8x8_sRGB");
        assert_eq!(format(0x3A01).unwrap().block_w, 12);
        assert!(format(0x2D02).is_none());
        assert_eq!(format(0x1A01).unwrap().bytes, 8);
    }

    #[test]
    fn decodes_bgra_and_565() {
        let bgra = format(0x0C01).unwrap();
        assert_eq!(decode(&bgra, 1, 1, &[1, 2, 3, 4]).unwrap(), [3, 2, 1, 4]);
        let rgb565 = format(0x0701).unwrap();
        assert_eq!(
            decode(&rgb565, 1, 1, &0xF800u16.to_le_bytes()).unwrap(),
            [248, 0, 0, 255]
        );
    }

    #[test]
    fn decodes_packed_float() {
        // 1.0 = exponent 15, mantissa 0, in each channel.
        let one = 15u32 << 6 | (15u32 << 6) << 11 | (15u32 << 5) << 22;
        let fmt = format(0x0F05).unwrap();
        assert_eq!(
            decode(&fmt, 1, 1, &one.to_le_bytes()).unwrap(),
            [255, 255, 255, 255]
        );
        assert_eq!(small_float(14 << 6, 6), 0.5);
    }

    #[test]
    fn sixteen_bit_formats() {
        // Type 0x0A is R16 and 0x15 RGBA16 (2 and 8 bytes per pixel).
        assert_eq!(format(0x0A01).unwrap().bytes, 2);
        assert_eq!(format(0x0A03).unwrap().kind, Kind::R16Uint);
        let f = format(0x1505).unwrap();
        assert_eq!(f.bytes, 8);
        assert_eq!(
            (half(0x3C00), half(0xB800), half(0x3555)),
            (1.0, -0.5, 0.33325195)
        );
        let px = [0x3C00u16, 0x3800, 0, 0x3C00]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        assert_eq!(decode(&f, 1, 1, &px).unwrap(), [255, 128, 0, 255]);
    }

    #[test]
    fn remaps_channels() {
        let mut px = vec![10, 20, 30, 40];
        remap_channels(&mut px, [2, 2, 2, 1]);
        assert_eq!(px, [10, 10, 10, 255]);
    }
}

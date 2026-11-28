//! The NDVE model file (`Movie/Ndve/*.dat`): a U-Net working on 2x2-packed
//! half-float tensors, a small per-block resampler network and a 512x512
//! dither texture. Together they turn a 1920x1080 frame into 2560x1440.
//!
//! Data map (offsets from the start of the file):
//!   0x228          dither, 512x512 RGBA8
//!   0x101F28       resampler weights, 6 blocks x 1024 f16
//!   40 + A + 0xA0  U-Net weights, 12 layers (0x3C320 bytes)
//! where A is the size of section A (u32 at 0x0C).

use half::f16;

use crate::error::{Error, Result};

pub const IN_W: usize = 1920;
pub const IN_H: usize = 1080;
pub const OUT_W: usize = 2560;
pub const OUT_H: usize = 1440;
pub const DITHER_N: usize = 512;

const DITHER_OFFSET: usize = 0x228;
const RESAMPLER_OFFSET: usize = 0x101F28;
const RESAMPLER_BLOCKS: usize = 6;
const UNET_LEN: usize = 0x3C320;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 3x3, stride 1, zero padding.
    Conv,
    /// 2x2, stride 2.
    Down,
    /// 2x2 transposed, stride 1/2, accumulating onto a skip tensor.
    Up,
}

/// (name, op, input channels, output channels).
pub const LAYERS: [(&str, Op, usize, usize); 12] = [
    ("C16a", Op::Conv, 16, 16),
    ("C16b", Op::Conv, 16, 16),
    ("D16", Op::Down, 16, 32),
    ("C32a", Op::Conv, 32, 32),
    ("D32", Op::Down, 32, 64),
    ("C64a", Op::Conv, 64, 64),
    ("C64b", Op::Conv, 64, 64),
    ("U64", Op::Up, 64, 32),
    ("C32b", Op::Conv, 32, 32),
    ("U32", Op::Up, 32, 16),
    ("C16c", Op::Conv, 16, 16),
    ("OUT", Op::Conv, 16, 16),
];

impl Op {
    pub fn taps(self) -> usize {
        if self == Op::Conv {
            9
        } else {
            4
        }
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub name: &'static str,
    pub op: Op,
    pub k: usize,
    pub n: usize,
    /// `[tap][k][n]`, f16 values widened to f32.
    pub weights: Vec<f32>,
    pub bias: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub layers: Vec<Layer>,
    /// `[block][g][k][m]` (transposed), 6 x 2 x 16 x 16.
    pub resampler_w1: Vec<f32>,
    /// `[block][g][k][n]`, 6 x 2 x 16 x 16.
    pub resampler_w2: Vec<f32>,
    /// Dither offset per pixel and channel, `byte / 255 * 2 - 1`, 512 x 512 x 3.
    pub dither: Vec<f32>,
}

fn f16s(data: &[u8], offset: usize, count: usize) -> Result<Vec<f32>> {
    let bytes = data
        .get(offset..offset + count * 2)
        .ok_or(Error::Model("file is shorter than the model"))?;
    let v: Vec<f32> = bytes
        .chunks_exact(2)
        .map(|b| f16::from_le_bytes([b[0], b[1]]).to_f32())
        .collect();
    if v.iter().any(|x| x.is_nan()) {
        return Err(Error::Model("weights contain NaN"));
    }
    Ok(v)
}

impl Model {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if !data.starts_with(b"NDVE") || data.len() < 0x28 {
            return Err(Error::Model("not an NDVE model (bad magic)"));
        }
        let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
        let (a, b) = (u32_at(0x0C), u32_at(0x10));
        if 40 + a + b != data.len() {
            return Err(Error::Model("section sizes do not add up to the file size"));
        }

        // Each layer: weights, then bias, each 256-byte aligned except the
        // last bias. The total must be exactly UNET_LEN.
        let base = 40 + a + 0xA0;
        let mut layers = Vec::with_capacity(LAYERS.len());
        let mut o = 0;
        for (i, &(name, op, k, n)) in LAYERS.iter().enumerate() {
            let count = op.taps() * k * n;
            let weights = f16s(data, base + o, count)?;
            o += (count * 2 + 255) & !255;
            let bias = f16s(data, base + o, n)?;
            o += if i + 1 == LAYERS.len() {
                n * 2
            } else {
                (n * 2 + 255) & !255
            };
            layers.push(Layer {
                name,
                op,
                k,
                n,
                weights,
                bias,
            });
        }
        if o != UNET_LEN {
            return Err(Error::Model(
                "layer table does not add up to the U-Net size",
            ));
        }

        // Resampler: per block, W1 then W2, each two 16x16 matrices stored as
        // 8x8 tiles. W1[m][k] = st[256g + 128(k>>3) + 64(m>>3) + 8(m&7) + (k&7)],
        // W2[k][n] = st[512 + 256g + 128(n>>3) + 64(k>>3) + 8(k&7) + (n&7)].
        let rs = f16s(data, RESAMPLER_OFFSET, RESAMPLER_BLOCKS * 1024)?;
        let mut w1 = Vec::with_capacity(RESAMPLER_BLOCKS * 512);
        let mut w2 = Vec::with_capacity(RESAMPLER_BLOCKS * 512);
        for blk in 0..RESAMPLER_BLOCKS {
            let st = &rs[blk * 1024..(blk + 1) * 1024];
            for g in 0..2 {
                for k in 0..16 {
                    for m in 0..16 {
                        w1.push(
                            st[256 * g + 128 * (k >> 3) + 64 * (m >> 3) + 8 * (m & 7) + (k & 7)],
                        );
                    }
                }
            }
            for g in 0..2 {
                for k in 0..16 {
                    for n in 0..16 {
                        w2.push(
                            st[512
                                + 256 * g
                                + 128 * (n >> 3)
                                + 64 * (k >> 3)
                                + 8 * (k & 7)
                                + (n & 7)],
                        );
                    }
                }
            }
        }

        let raw = data
            .get(DITHER_OFFSET..DITHER_OFFSET + DITHER_N * DITHER_N * 4)
            .ok_or(Error::Model("file is shorter than the dither texture"))?;
        let dither = raw
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .map(|v| (v as f32 / 255.0) * 2.0 - 1.0)
            .collect();

        Ok(Model {
            layers,
            resampler_w1: w1,
            resampler_w2: w2,
            dither,
        })
    }
}

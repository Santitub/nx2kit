//! Clustered meshes: the vertex format of OoT's `Displaced_Model_*` shapes
//! whose FVTX declares no vertices. Each LOD level is a list of clusters
//! of at most 64 vertices, every vertex bit-packed with per-cluster
//! widths, followed by its triangles.
//!
//! ```text
//! block    f32[3] origin, f32 step, u32 flags, u32[16] cumulative
//!          cluster count per level (finest first), then the cluster
//!          records (32 bytes + 8 per UV or color set) and the bitstreams
//! flags    0x1021 always; 0x40 tangents, 0x10000 / 0x2000 second / third
//!          UV set, 0x400 / 0x800 color sets
//! cluster  +0x00 u64 minimum (3 x 21 bits, in steps), +0x08 u64 extent,
//!          +0x12 u8 triangles, +0x13 u8 vertices,
//!          +0x14 u32 stream offset from the records << 4 | extra normal bits,
//!          +0x18 u32 bits per vertex (9 bits) | x, y, z bits << 16/21/26,
//!          +0x20 UV sets then color sets: u16 base u, u16 base v, u8 exponent u
//!          (low nibble), u8 exponent v (high nibble), u8 0,
//!          u8 bits - 1 (u low nibble, v high nibble),
//!          color set: u8 mask, u8[3], u8[4] constant RGBA
//! vertex   x, y, z (offsets from the minimum); normal, octahedral, two
//!          components of 6 + extra bits; tangent (if any): sign bit and
//!          an octahedral 8 + 8 bits; color channels whose mask bit (0-3) is
//!          clear, 8 bits each, or f32 if any of mask bits 4-7 is clear;
//!          UV sets: u, v as offsets from the base, value
//!          `(i16 base + offset) * 2^(exponent - 14)`
//! faces    3 indices per triangle, as many bits as the vertex count needs
//! ```
//!
//! Bitstreams are little-endian, least significant bit first. The layout
//! was worked out from the data: every cluster of the 264 such shapes in
//! OoT matches its declared size, normals agree with the faces and
//! tangents are perpendicular to them.

use crate::error::{Error, Result};

/// One LOD level, its vertices and its triangles.
#[derive(Debug, Clone, Default)]
pub struct Level {
    pub positions: Vec<[f64; 4]>,
    pub normals: Vec<[f64; 4]>,
    /// xyz and the bitangent sign in w; empty without tangents.
    pub tangents: Vec<[f64; 4]>,
    /// One list per color set.
    pub colors: Vec<Vec<[f64; 4]>>,
    /// One list per UV set.
    pub uvs: Vec<Vec<[f64; 4]>>,
    pub faces: Vec<[u32; 3]>,
}

const HEADER: usize = 0x54;
const BASE_FLAGS: u32 = 0x1021;
const TANGENT: u32 = 0x40;
const COLOR_0: u32 = 0x400;
const COLOR_1: u32 = 0x800;
const UV_2: u32 = 0x2000;
const UV_1: u32 = 0x10000;
const KNOWN_FLAGS: u32 = BASE_FLAGS | TANGENT | COLOR_0 | COLOR_1 | UV_2 | UV_1;

/// What a block stores, from its flags.
#[derive(Debug, Clone, Copy)]
struct Layout {
    tangents: bool,
    uv_sets: usize,
    color_sets: usize,
}

impl Layout {
    fn new(flags: u32) -> Self {
        let has = |f: u32| usize::from(flags & f != 0);
        Layout {
            tangents: flags & TANGENT != 0,
            uv_sets: 1 + has(UV_1) + has(UV_2),
            color_sets: has(COLOR_0) + has(COLOR_1),
        }
    }

    fn stride(&self) -> usize {
        32 + 8 * (self.uv_sets + self.color_sets)
    }
}

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Format("clustered mesh: truncated"))
}

/// `n` (at most 32) bits at bit `pos`.
fn bits(d: &[u8], pos: usize, n: u32) -> u64 {
    let byte = pos / 8;
    let mut buf = [0u8; 8];
    if byte < d.len() {
        let end = (byte + 8).min(d.len());
        buf[..end - byte].copy_from_slice(&d[byte..end]);
    }
    (u64::from_le_bytes(buf) >> (pos % 8)) & ((1u64 << n) - 1)
}

fn octahedral(u: f64, v: f64) -> [f64; 3] {
    let (mut x, mut y) = (u * 2.0 - 1.0, v * 2.0 - 1.0);
    let z = 1.0 - x.abs() - y.abs();
    if z < 0.0 {
        (x, y) = ((1.0 - y.abs()).copysign(x), (1.0 - x.abs()).copysign(y));
    }
    let len = (x * x + y * y + z * z).sqrt().max(1e-12);
    [x / len, y / len, z / len]
}

/// Whether `d` starts like a clustered mesh block.
pub fn is_cluster_block(d: &[u8]) -> bool {
    d.len() >= HEADER
        && u32_at(d, 16).is_ok_and(|f| f & BASE_FLAGS == BASE_FLAGS && f & !KNOWN_FLAGS == 0)
}

/// Decodes every LOD level of a block (finest first).
pub fn decode(d: &[u8]) -> Result<Vec<Level>> {
    if !is_cluster_block(d) {
        return Err(Error::Format("not a clustered mesh block"));
    }
    let f = |o: usize| u32_at(d, o).map(f32::from_bits).map(f64::from);
    let origin = [f(0)?, f(4)?, f(8)?];
    let step = f(12)?;
    let layout = Layout::new(u32_at(d, 16)?);
    let stride = layout.stride();
    let cum: Vec<usize> = (0..16)
        .map(|k| u32_at(d, 20 + 4 * k).map(|v| v as usize))
        .collect::<Result<_>>()?;
    if cum.windows(2).any(|w| w[1] < w[0]) || HEADER + cum[15] * stride > d.len() {
        return Err(Error::Format("clustered mesh: bad cluster table"));
    }
    let mut levels = Vec::new();
    let mut first = 0;
    for &last in &cum {
        if last == first {
            continue;
        }
        let mut lv = Level {
            colors: vec![Vec::new(); layout.color_sets],
            uvs: vec![Vec::new(); layout.uv_sets],
            ..Default::default()
        };
        for i in first..last {
            cluster(d, HEADER + i * stride, layout, origin, step, &mut lv)?;
        }
        levels.push(lv);
        first = last;
    }
    Ok(levels)
}

fn cluster(
    d: &[u8],
    rec: usize,
    layout: Layout,
    origin: [f64; 3],
    step: f64,
    lv: &mut Level,
) -> Result<()> {
    let b = &d[rec..rec + layout.stride()];
    let lo = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let min = [0, 21, 42].map(|s| (lo >> s) & 0x1F_FFFF);
    let (tris, verts) = (b[18] as usize, b[19] as usize);
    let w5 = u32::from_le_bytes(b[20..24].try_into().unwrap());
    let w6 = u32::from_le_bytes(b[24..28].try_into().unwrap());
    let per_vertex = (w6 & 0x1FF) as usize;
    let pos_bits = [16, 21, 26].map(|s| (w6 >> s) & 31);
    let nbits = 6 + (w5 & 15);
    // (stored channels, bits per channel, constant RGBA) per color set.
    let colors_at = 32 + 8 * layout.uv_sets;
    let colors: Vec<(Vec<usize>, u32, [u8; 4])> = (0..layout.color_sets)
        .map(|c| {
            let h = &b[colors_at + 8 * c..colors_at + 8 * c + 8];
            let stored = (0..4).filter(|ch| h[0] >> ch & 1 == 0).collect();
            let width = if h[0] >> 4 == 0xF { 8 } else { 32 };
            (stored, width, h[4..8].try_into().unwrap())
        })
        .collect();
    // (base u, base v, exponent u, exponent v, bits u, bits v) per UV set.
    let uvs: Vec<[i32; 6]> = (0..layout.uv_sets)
        .map(|k| {
            let h = &b[32 + 8 * k..40 + 8 * k];
            [
                i16::from_le_bytes([h[0], h[1]]) as i32,
                i16::from_le_bytes([h[2], h[3]]) as i32,
                (h[4] & 15) as i32,
                (h[5] >> 4) as i32,
                (h[7] & 15) as i32 + 1,
                (h[7] >> 4) as i32 + 1,
            ]
        })
        .collect();
    let declared = pos_bits.iter().sum::<u32>() as usize
        + 2 * nbits as usize
        + if layout.tangents { 17 } else { 0 }
        + colors
            .iter()
            .map(|(s, w, _)| s.len() * *w as usize)
            .sum::<usize>()
        + uvs.iter().map(|u| (u[4] + u[5]) as usize).sum::<usize>();
    if declared != per_vertex || verts == 0 {
        return Err(Error::Format("clustered mesh: unknown vertex layout"));
    }
    let index_bits = (usize::BITS - (verts - 1).leading_zeros()).max(1);
    let start = HEADER + (w5 >> 4) as usize;
    let len = (verts * per_vertex + tris * 3 * index_bits as usize).div_ceil(8);
    let s = d
        .get(start..start + len)
        .ok_or(Error::Format("clustered mesh: stream outside the block"))?;

    let base = lv.positions.len() as u32;
    let nmax = ((1u64 << nbits) - 1) as f64;
    for j in 0..verts {
        let mut p = j * per_vertex;
        let mut take = |n: u32| {
            let v = bits(s, p, n);
            p += n as usize;
            v
        };
        let mut pos = [0.0, 0.0, 0.0, 1.0];
        for a in 0..3 {
            pos[a] = origin[a] + (min[a] + take(pos_bits[a])) as f64 * step;
        }
        let n = octahedral(take(nbits) as f64 / nmax, take(nbits) as f64 / nmax);
        lv.positions.push(pos);
        lv.normals.push([n[0], n[1], n[2], 0.0]);
        if layout.tangents {
            let sign = if take(1) == 1 { -1.0 } else { 1.0 };
            let t = octahedral(take(8) as f64 / 255.0, take(8) as f64 / 255.0);
            lv.tangents.push([t[0], t[1], t[2], sign]);
        }
        for (c, (stored, width, constant)) in colors.iter().enumerate() {
            let mut rgba = constant.map(|x| x as f64 / 255.0);
            for &ch in stored {
                let v = take(*width);
                rgba[ch] = if *width == 32 {
                    f32::from_bits(v as u32) as f64
                } else {
                    v as f64 / 255.0
                };
            }
            lv.colors[c].push(rgba);
        }
        for (k, u) in uvs.iter().enumerate() {
            let qu = take(u[4] as u32) as i32;
            let qv = take(u[5] as u32) as i32;
            lv.uvs[k].push([
                f64::from(u[0] + qu) * 2f64.powi(u[2] - 14),
                f64::from(u[1] + qv) * 2f64.powi(u[3] - 14),
                0.0,
                0.0,
            ]);
        }
    }
    let mut p = verts * per_vertex;
    for _ in 0..tris {
        let mut tri = [0u32; 3];
        for x in &mut tri {
            let i = bits(s, p, index_bits) as u32;
            p += index_bits as usize;
            if i as usize >= verts {
                return Err(Error::Format("clustered mesh: index out of range"));
            }
            *x = base + i;
        }
        lv.faces.push(tri);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lsb_first_bits() {
        let d = [0b1011_0110, 0b0000_0001];
        assert_eq!(bits(&d, 0, 3), 0b110);
        assert_eq!(bits(&d, 5, 4), 0b1101);
        assert_eq!(bits(&d, 15, 8), 0);
    }

    #[test]
    fn octahedral_axes() {
        let up = octahedral(0.5, 0.5);
        assert!((up[2] - 1.0).abs() < 1e-9);
        let x = octahedral(1.0, 0.5);
        assert!((x[0] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn layout_from_flags() {
        let l = Layout::new(0x13C61);
        assert!(l.tangents);
        assert_eq!((l.uv_sets, l.color_sets, l.stride()), (3, 2, 72));
        let l = Layout::new(0x1021);
        assert!(!l.tangents);
        assert_eq!(l.stride(), 40);
    }

    /// One cluster with one triangle: flags 0x1021 (no tangents, one UV
    /// set, no colors), 2 bits per coordinate, 1 bit per UV component.
    #[test]
    fn decodes_a_block() {
        let mut d = Vec::new();
        for v in [10.0f32, 0.0, 0.0, 0.5] {
            d.extend(v.to_le_bytes());
        }
        d.extend(0x1021u32.to_le_bytes());
        d.extend([1u32; 16].iter().flat_map(|v| v.to_le_bytes()));
        let mut rec = [0u8; 40];
        rec[18] = 1;
        rec[19] = 3;
        rec[20..24].copy_from_slice(&(40u32 << 4).to_le_bytes());
        let per_vertex: u32 = 6 + 2 * 6 + 2;
        let w6 = per_vertex | 2 << 16 | 2 << 21 | 2 << 26;
        rec[24..28].copy_from_slice(&w6.to_le_bytes());
        rec[32..36].copy_from_slice(&[4, 0, 0, 0]); // base u 4, base v 0
        rec[36] = 13; // u: 2^-1
        rec[37] = 14 << 4; // v: 2^0
        d.extend(rec);
        // (x, y, z, normal u, normal v, uv u, uv v) per vertex.
        let verts = [
            [0, 0, 0, 31, 31, 0, 0],
            [3, 0, 0, 31, 31, 1, 0],
            [0, 2, 1, 31, 31, 0, 1],
        ];
        let widths = [2, 2, 2, 6, 6, 1, 1];
        let mut stream: Vec<(u64, u32)> = Vec::new();
        for v in verts {
            stream.extend(v.iter().zip(widths).map(|(&x, w)| (x, w)));
        }
        stream.extend([0, 1, 2].map(|i| (i, 2)));
        let (mut acc, mut n) = (0u128, 0);
        for (v, w) in stream {
            acc |= u128::from(v) << n;
            n += w;
        }
        d.extend(&acc.to_le_bytes()[..(n as usize).div_ceil(8)]);

        let levels = decode(&d).unwrap();
        assert_eq!(levels.len(), 1);
        let lv = &levels[0];
        assert_eq!(lv.faces, [[0, 1, 2]]);
        assert_eq!(lv.positions[1], [11.5, 0.0, 0.0, 1.0]);
        assert_eq!(lv.positions[2], [10.0, 1.0, 0.5, 1.0]);
        assert!(lv.normals[0][2] > 0.99);
        assert!(lv.tangents.is_empty() && lv.colors.is_empty());
        assert_eq!(lv.uvs[0][1][..2], [2.5, 0.0]);
        assert_eq!(lv.uvs[0][2][..2], [2.0, 1.0]);
    }

    #[test]
    fn rejects_other_data() {
        assert!(decode(&[0; 0x60]).is_err());
        assert!(!is_cluster_block(b"FRES"));
    }
}

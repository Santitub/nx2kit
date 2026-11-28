//! Terrain of `TerrainArc/<Scene>/` (OoT, Switch 2 engine).
//!
//! * `<Scene>.tscb`: scene header. +0x10 f32 world half extent (500),
//!   +0x14 f32 height scale (800), +0x34 u32 material count, +0x74 the
//!   material table (see [`scene_materials`]); tile records are not
//!   decoded.
//! * Tile files are named `1<L><index:08x>.<kind>`: `L` is the quadtree
//!   level (a 2^L x 2^L grid over the scene) and `index` is the tile's
//!   Morton code (x in the even bits, y in the odd ones). Every tile has
//!   257 x 257 samples; neighbours share their border samples.
//! * `.hght`, `.mate`, `.extm` are `TARB` containers: "TARB", u32 1,
//!   u16 1, u16 header size (0x14), u32 decompressed size, u32 compressed
//!   size, then one zstd frame.
//! * Decompressed, a 0x34-byte header holds two section slots, each a
//!   self-relative u32 offset and a u32 size, at 0x1C and 0x2C.
//!   - `hght` slot B: heights, 257 x 257 f32 (0..1, times the height
//!     scale), block linear with the Switch 2 GOB layout, 16 GOBs high.
//!     Slot A: 16 layers of 65 x 65 RGBA8, linear (masks; unknown use).
//!   - `bake_ao.extm` slot B: 257 x 257 BC5 (8 GOBs high), R = ambient
//!     occlusion.
//!   - `mate` slot B: 2 layers of 257 x 257 RGBA8, 16 GOBs high: up to 4
//!     material indices per sample (127 = none) and their blend weights
//!     (summing to ~255). Index `i` is layer `i` of `Tex/MaterialAlb.bntx`.
//!   - `bake_gi.extm` slot B: 6 layers of 257 x 257 BC6H (signed, 8 GOBs
//!     high; [`gi_layers`]). Layers 0, 2 and 4 are non-negative colours
//!     (2 is grey), 1, 3 and 5 signed vectors of length < 1 (probably the
//!     direction of each of the three lighting terms).
//!
//! Patches of different levels do not share border vertices; [`stitch`]
//! closes the cracks between them.
//!
//! Heights are placed with x -> columns and z -> rows, with no flips; the
//! level-0 tile spans [-extent, extent] in both.

use crate::error::{Error, Result};
use crate::tex::{GobLayout, Texture};
use crate::zs;

/// Samples per tile side.
pub const SIZE: usize = 257;

/// Payload of a `TARB` container.
pub fn tarb(data: &[u8]) -> Result<Vec<u8>> {
    if !data.starts_with(b"TARB") || data.len() < 0x14 {
        return Err(Error::Format("not a TARB container"));
    }
    let header = u16::from_le_bytes([data[0xA], data[0xB]]) as usize;
    let size = u32::from_le_bytes(data[0xC..0x10].try_into().unwrap()) as usize;
    let out = zs::decompress(data.get(header..).ok_or(Error::Format("short TARB"))?)?;
    if out.len() != size {
        return Err(Error::Format("TARB size mismatch"));
    }
    Ok(out)
}

/// Section A or B of a decompressed tile file.
pub fn section(raw: &[u8], b: bool) -> Option<&[u8]> {
    let at = if b { 0x2C } else { 0x1C };
    let rd = |o: usize| -> Option<usize> {
        Some(u32::from_le_bytes(raw.get(o..o + 4)?.try_into().ok()?) as usize)
    };
    let (off, size) = (rd(at)?, rd(at + 4)?);
    if size == 0 {
        return None;
    }
    raw.get(at + off..at + off + size)
}

fn surface(format_value: u32, block_height_log2: u32, data: &[u8]) -> Texture {
    layers(format_value, block_height_log2, data, 1)
}

fn layers(format_value: u32, block_height_log2: u32, data: &[u8], array_len: u32) -> Texture {
    Texture {
        name: String::new(),
        format_value,
        width: SIZE as u32,
        height: SIZE as u32,
        tile_mode: 0,
        block_height_log2,
        gob_layout: GobLayout::Ounce,
        mips: 1,
        dimension: 2,
        view: 1,
        array_len,
        channels: [2, 3, 4, 5],
        mip_offsets: vec![0],
        data: data.to_vec(),
    }
}

/// Normalised heights (row major, 257 x 257) of a decompressed `.hght`.
pub fn heights(raw: &[u8]) -> Result<Vec<f32>> {
    let b = section(raw, true).ok_or(Error::Format("hght without height section"))?;
    let lin = surface(0x1401, 4, b).surface(0, 0)?;
    Ok(lin
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect())
}

/// Ambient occlusion (row major, 257 x 257, 0..255) of a decompressed
/// `bake_ao.extm`.
pub fn ambient_occlusion(raw: &[u8]) -> Result<Vec<u8>> {
    let b = section(raw, true).ok_or(Error::Format("extm without data section"))?;
    let rgba = surface(0x1E01, 3, b).rgba(0, 0)?;
    Ok(rgba.chunks_exact(4).map(|p| p[0]).collect())
}

/// The two RGBA8 layers (row major, 257 x 257 each) of a decompressed
/// `.mate`: up to four material indices per sample ([`NO_MATERIAL`] when
/// unused) and their weights (summing to 255).
pub fn material_layers(raw: &[u8]) -> Result<[Vec<u8>; 2]> {
    let b = section(raw, true).ok_or(Error::Format("mate without data section"))?;
    let t = layers(0x0B01, 4, b, 2);
    Ok([t.surface(0, 0)?, t.surface(0, 1)?])
}

/// The 6 layers of a decompressed `bake_gi.extm` (257 x 257 BC6H, 8 GOBs
/// high), as linear RGB.
pub fn gi_layers(raw: &[u8], signed: bool) -> Result<Vec<Vec<[f32; 3]>>> {
    let b = section(raw, true).ok_or(Error::Format("bake_gi without data section"))?;
    let fmt = if signed { 0x1F05 } else { 0x1F0A };
    let t = layers(fmt, 3, b, 6);
    (0..6)
        .map(|l| Ok(crate::bc6::decode(&t.surface(0, l)?, SIZE, SIZE, signed)))
        .collect()
}

/// Unused material slot in a `.mate` sample.
pub const NO_MATERIAL: u8 = 127;

/// Up to four (material, weight) pairs per sample of a `.mate`, row major.
#[derive(Debug, Clone)]
pub struct MaterialMap {
    pub indices: Vec<u8>,
    pub weights: Vec<u8>,
}

impl MaterialMap {
    pub fn parse(raw: &[u8]) -> Result<MaterialMap> {
        let [indices, weights] = material_layers(raw)?;
        Ok(MaterialMap { indices, weights })
    }

    /// The (material, weight 0..1) pairs of sample `(r, c)`.
    pub fn at(&self, r: usize, c: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        let o = 4 * (r.min(SIZE - 1) * SIZE + c.min(SIZE - 1));
        (o..o + 4)
            .filter(|&i| self.indices[i] != NO_MATERIAL && self.weights[i] > 0)
            .map(|i| (self.indices[i] as usize, f32::from(self.weights[i]) / 255.0))
    }
}

/// One terrain material of the scene (`ShareMaterialInfo`); material `i`
/// is layer `i` of `Tex/MaterialAlb.bntx` (albedo) and
/// `Tex/MaterialCmb.bntx`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerrainMaterial {
    /// Texture repeats per metre.
    pub uv_scale: [f32; 2],
    /// Average albedo (linear RGB), for distant terrain.
    pub color: [f32; 3],
}

/// The materials of a `.tscb`: +0x34 u32 count, +0x74 self-relative
/// offset to a table of self-relative u32 offsets to 0x3C-byte records
/// (+0x00 u32 index, +0x10 f32 x2 UV scale, +0x30 f32 x3 colour).
pub fn scene_materials(tscb: &[u8]) -> Vec<TerrainMaterial> {
    let u = |o: usize| Some(u32::from_le_bytes(tscb.get(o..o + 4)?.try_into().ok()?) as usize);
    let f = |o: usize| Some(f32::from_le_bytes(tscb.get(o..o + 4)?.try_into().ok()?));
    let read = || -> Option<Vec<TerrainMaterial>> {
        if !tscb.starts_with(b"TSCB") {
            return None;
        }
        let n = u(0x34)?.min(4096);
        let table = 0x74 + u(0x74)?;
        (0..n)
            .map(|i| {
                let e = table + 4 * i;
                let r = e + u(e)?;
                Some(TerrainMaterial {
                    uv_scale: [f(r + 0x10)?, f(r + 0x14)?],
                    color: [f(r + 0x30)?, f(r + 0x34)?, f(r + 0x38)?],
                })
            })
            .collect()
    };
    read().unwrap_or_default()
}

/// Scene extent and height scale from a `.tscb`.
pub fn scene_scale(tscb: &[u8]) -> Option<(f32, f32)> {
    if !tscb.starts_with(b"TSCB") {
        return None;
    }
    let f = |o: usize| Some(f32::from_le_bytes(tscb.get(o..o + 4)?.try_into().ok()?));
    let (e, h) = (f(0x10)?, f(0x14)?);
    (e > 0.0 && h > 0.0).then_some((e, h))
}

/// A tile position in the quadtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tile {
    pub level: u8,
    pub x: u32,
    pub y: u32,
}

impl Tile {
    /// Parses a tile file stem such as `1200000003`.
    pub fn parse(stem: &str) -> Option<Tile> {
        let b = stem.as_bytes();
        if b.len() != 10 || b[0] != b'1' || !b[1].is_ascii_digit() {
            return None;
        }
        let level = b[1] - b'0';
        let code = u32::from_str_radix(&stem[2..], 16).ok()?;
        let (mut x, mut y) = (0, 0);
        for i in 0..16 {
            x |= ((code >> (2 * i)) & 1) << i;
            y |= ((code >> (2 * i + 1)) & 1) << i;
        }
        let n = 1u32 << level;
        (x < n && y < n).then_some(Tile { level, x, y })
    }

    pub fn name(&self) -> String {
        let mut code = 0u32;
        for i in 0..16 {
            code |= ((self.x >> i) & 1) << (2 * i) | ((self.y >> i) & 1) << (2 * i + 1);
        }
        format!("1{}{code:08x}", self.level)
    }

    pub fn child(&self, q: u32) -> Tile {
        Tile {
            level: self.level + 1,
            x: self.x * 2 + (q & 1),
            y: self.y * 2 + (q >> 1),
        }
    }
}

/// A rectangle of one tile's samples to turn into geometry: rows and
/// columns `r0..=r1`, `c0..=c1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patch {
    pub tile: Tile,
    pub c0: usize,
    pub r0: usize,
    pub c1: usize,
    pub r1: usize,
}

/// Covers the scene with the finest tiles available: a tile is used where
/// none of its children exists, quadrant by quadrant. Levels above
/// `max_level` are ignored.
pub fn cover(has: &dyn Fn(Tile) -> bool, max_level: u8) -> Vec<Patch> {
    fn walk(
        t: Tile,
        c0: usize,
        r0: usize,
        span: usize,
        has: &dyn Fn(Tile) -> bool,
        max: u8,
        out: &mut Vec<Patch>,
    ) {
        let half = span / 2;
        for q in 0..4u32 {
            let (qc, qr) = (c0 + (q as usize & 1) * half, r0 + (q as usize >> 1) * half);
            let child = t.child(q);
            if t.level < max && span == SIZE - 1 && has(child) {
                walk(child, 0, 0, SIZE - 1, has, max, out);
            } else {
                out.push(Patch {
                    tile: t,
                    c0: qc,
                    r0: qr,
                    c1: qc + half,
                    r1: qr + half,
                });
            }
        }
    }
    let root = Tile {
        level: 0,
        x: 0,
        y: 0,
    };
    let mut out = Vec::new();
    if has(root) {
        walk(root, 0, 0, SIZE - 1, has, max_level, &mut out);
    }
    // Merge the four quadrants of a tile that is used whole.
    let mut merged: Vec<Patch> = Vec::new();
    for p in out {
        match merged.last_mut() {
            Some(m)
                if m.tile == p.tile
                    && p.c0 == m.c1
                    && p.r0 == m.r0
                    && m.r1 - m.r0 == p.r1 - p.r0 =>
            {
                m.c1 = p.c1
            }
            _ => merged.push(p),
        }
    }
    let mut out: Vec<Patch> = Vec::new();
    for p in merged {
        match out.last_mut() {
            Some(m) if m.tile == p.tile && p.r0 == m.r1 && p.c0 == m.c0 && p.c1 == m.c1 => {
                m.r1 = p.r1
            }
            _ => out.push(p),
        }
    }
    out
}

/// Geometry of one patch.
#[derive(Debug, Default)]
pub struct Grid {
    pub positions: Vec<f32>,
    pub normals: Vec<f32>,
    pub colors: Vec<f32>,
    /// Patch-local UVs: (0, 0) at the first column and row, (1, 1) at the
    /// last.
    pub uvs: Vec<f32>,
    pub indices: Vec<u32>,
}

/// Side of a tile and of one sample cell in metres, and the tile's
/// corner (x, z).
pub fn tile_geometry(tile: Tile, extent: f32) -> (f32, f32, f32, f32) {
    let tile_size = 2.0 * extent / (1u32 << tile.level) as f32;
    let cell = tile_size / (SIZE - 1) as f32;
    (
        tile_size,
        cell,
        -extent + tile.x as f32 * tile_size,
        -extent + tile.y as f32 * tile_size,
    )
}

/// Builds a patch mesh from its tile's heights, taking every `step`-th
/// sample; `color(row, col)` gives the vertex colours. `extent` and
/// `scale` come from the `.tscb`.
pub fn patch_mesh(
    p: &Patch,
    heights: &[f32],
    color: Option<&dyn Fn(usize, usize) -> [f32; 3]>,
    step: usize,
    extent: f32,
    scale: f32,
) -> Grid {
    let (cols, rows) = (axis(p.c0, p.c1, step), axis(p.r0, p.r1, step));
    let (_, cell, ox, oz) = tile_geometry(p.tile, extent);
    let h = |r: usize, c: usize| heights[r.min(SIZE - 1) * SIZE + c.min(SIZE - 1)] * scale;
    let mut g = Grid::default();
    for &r in &rows {
        for &c in &cols {
            g.positions
                .extend([ox + c as f32 * cell, h(r, c), oz + r as f32 * cell]);
            let (cl, cr) = (c.saturating_sub(1), (c + 1).min(SIZE - 1));
            let (ru, rd) = (r.saturating_sub(1), (r + 1).min(SIZE - 1));
            let dx = (h(r, cr) - h(r, cl)) / ((cr - cl) as f32 * cell);
            let dz = (h(rd, c) - h(ru, c)) / ((rd - ru) as f32 * cell);
            let len = (dx * dx + 1.0 + dz * dz).sqrt();
            g.normals.extend([-dx / len, 1.0 / len, -dz / len]);
            if let Some(color) = color {
                g.colors.extend(color(r, c));
            }
            g.uvs.extend([
                (c - p.c0) as f32 / (p.c1 - p.c0).max(1) as f32,
                (r - p.r0) as f32 / (p.r1 - p.r0).max(1) as f32,
            ]);
        }
    }
    let w = cols.len() as u32;
    for i in 0..rows.len() as u32 - 1 {
        for j in 0..w - 1 {
            let a = i * w + j;
            // Counter-clockwise seen from above (+Y), with z growing down rows.
            g.indices.extend([a, a + w, a + 1, a + 1, a + w, a + w + 1]);
        }
    }
    g
}

/// Sample positions (rows or columns) of a patch side taken every
/// `step` samples, always ending at `b`.
fn axis(a: usize, b: usize, step: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (a..b).step_by(step.max(1)).collect();
    v.push(b);
    v
}

/// Height of a patch mesh at world `(x, z)`, interpolated between its
/// vertices (`positions` as built by [`patch_mesh`] with `step`); `None`
/// outside the patch. `exact` only accepts points on a vertex.
fn grid_height(
    p: &Patch,
    positions: &[f32],
    step: usize,
    extent: f32,
    x: f32,
    z: f32,
    exact: bool,
) -> Option<f32> {
    let (_, cell, ox, oz) = tile_geometry(p.tile, extent);
    let (c, r) = ((x - ox) / cell, (z - oz) / cell);
    let eps = 1e-3;
    if c < p.c0 as f32 - eps
        || c > p.c1 as f32 + eps
        || r < p.r0 as f32 - eps
        || r > p.r1 as f32 + eps
    {
        return None;
    }
    let (cols, rows) = (axis(p.c0, p.c1, step), axis(p.r0, p.r1, step));
    let bracket = |v: &[usize], t: f32| -> (usize, usize, f32) {
        let k = v
            .partition_point(|&a| (a as f32) <= t + eps)
            .clamp(1, v.len() - 1);
        let (a, b) = (v[k - 1] as f32, v[k] as f32);
        (k - 1, k, ((t - a) / (b - a).max(1.0)).clamp(0.0, 1.0))
    };
    let (c0, c1, fc) = bracket(&cols, c);
    let (r0, r1, fr) = bracket(&rows, r);
    let on = |f: f32| f < 1e-3 || f > 1.0 - 1e-3;
    if exact && !(on(fc) && on(fr)) {
        return None;
    }
    let w = cols.len();
    let h = |i: usize, j: usize| positions[3 * (i * w + j) + 1];
    let top = h(r0, c0) + (h(r0, c1) - h(r0, c0)) * fc;
    let bottom = h(r1, c0) + (h(r1, c1) - h(r1, c0)) * fc;
    Some(top + (bottom - top) * fr)
}

/// Closes the cracks between patches of different levels. Vertices that
/// two patches share take the finer patch's height (it has more detail);
/// then the other border vertices of the finer patch are put on the
/// coarser patch's edge, which is straight between its vertices.
/// `grids[k]` is the mesh of `patches[k]` built with `step`.
pub fn stitch(patches: &[Patch], grids: &mut [Grid], step: usize, extent: f32) {
    let spacing = |p: &Patch| tile_geometry(p.tile, extent).1 * step.max(1) as f32;
    let bounds: Vec<[f32; 4]> = patches
        .iter()
        .map(|p| {
            let (_, cell, ox, oz) = tile_geometry(p.tile, extent);
            [
                ox + p.c0 as f32 * cell,
                ox + p.c1 as f32 * cell,
                oz + p.r0 as f32 * cell,
                oz + p.r1 as f32 * cell,
            ]
        })
        .collect();
    let touching = |k: usize, j: usize| {
        let (a, b) = (bounds[k], bounds[j]);
        j != k
            && b[0] <= a[1] + 1e-3
            && b[1] >= a[0] - 1e-3
            && b[2] <= a[3] + 1e-3
            && b[3] >= a[2] - 1e-3
    };
    let border = |p: &Patch| -> Vec<usize> {
        let cols = axis(p.c0, p.c1, step).len();
        let rows = axis(p.r0, p.r1, step).len();
        (0..rows)
            .flat_map(|i| (0..cols).map(move |j| (i, j)))
            .filter(|&(i, j)| i == 0 || j == 0 || i == rows - 1 || j == cols - 1)
            .map(|(i, j)| 3 * (i * cols + j))
            .collect()
    };
    // Pass 1: shared vertices take the finest height.
    let original: Vec<Vec<f32>> = grids.iter().map(|g| g.positions.clone()).collect();
    for (k, p) in patches.iter().enumerate() {
        let finer: Vec<usize> = (0..patches.len())
            .filter(|&j| touching(k, j) && spacing(&patches[j]) < spacing(p) * 0.999)
            .collect();
        if finer.is_empty() {
            continue;
        }
        for v in border(p) {
            let pos = &grids[k].positions;
            let (x, z) = (pos[v], pos[v + 2]);
            let best = finer
                .iter()
                .filter_map(|&j| {
                    let h = grid_height(&patches[j], &original[j], step, extent, x, z, true)?;
                    Some((spacing(&patches[j]), h))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, h)) = best {
                grids[k].positions[v + 1] = h;
            }
        }
    }
    // Pass 2: the rest of a finer border follows the coarsest neighbour.
    let updated: Vec<Vec<f32>> = grids.iter().map(|g| g.positions.clone()).collect();
    for (k, p) in patches.iter().enumerate() {
        let coarser: Vec<usize> = (0..patches.len())
            .filter(|&j| touching(k, j) && spacing(&patches[j]) > spacing(p) * 1.001)
            .collect();
        if coarser.is_empty() {
            continue;
        }
        for v in border(p) {
            let pos = &grids[k].positions;
            let (x, z) = (pos[v], pos[v + 2]);
            let best = coarser
                .iter()
                .filter_map(|&j| {
                    let h = grid_height(&patches[j], &updated[j], step, extent, x, z, false)?;
                    Some((spacing(&patches[j]), h))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, h)) = best {
                grids[k].positions[v + 1] = h;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_names_are_morton_codes() {
        let t = Tile::parse("1200000003").unwrap();
        assert_eq!((t.level, t.x, t.y), (2, 1, 1));
        assert_eq!(Tile::parse("1200000006").map(|t| (t.x, t.y)), Some((2, 1)));
        assert_eq!(t.name(), "1200000003");
        assert!(Tile::parse("1100000004").is_none());
    }

    #[test]
    fn cover_uses_finest_tiles() {
        let root = Tile {
            level: 0,
            x: 0,
            y: 0,
        };
        let only_root = cover(&|t| t == root, 8);
        assert_eq!(only_root.len(), 1);
        assert_eq!((only_root[0].c1, only_root[0].r1), (256, 256));
        // One child: three quadrants of the root plus that whole child.
        let c = root.child(3);
        let p = cover(&|t| t == root || t == c, 8);
        assert_eq!(p.iter().filter(|p| p.tile == c).count(), 1);
        assert_eq!(p.iter().filter(|p| p.tile == root).count(), 2);
        assert_eq!(cover(&|t| t == root || t == c, 0).len(), 1);
    }

    #[test]
    fn sections_are_self_relative() {
        let mut raw = vec![0u8; 0x40];
        raw[0x2C..0x30].copy_from_slice(&8u32.to_le_bytes());
        raw[0x30..0x34].copy_from_slice(&4u32.to_le_bytes());
        raw[0x34..0x38].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(section(&raw, true), Some(&[1u8, 2, 3, 4][..]));
        assert_eq!(section(&raw, false), None);
    }

    #[test]
    fn flat_patch_mesh() {
        let p = Patch {
            tile: Tile {
                level: 0,
                x: 0,
                y: 0,
            },
            c0: 0,
            r0: 0,
            c1: 256,
            r1: 256,
        };
        let g = patch_mesh(&p, &vec![0.5; SIZE * SIZE], None, 128, 500.0, 800.0);
        assert_eq!(g.positions.len(), 9 * 3);
        assert_eq!(&g.positions[..3], &[-500.0, 400.0, -500.0]);
        assert_eq!(&g.positions[24..], &[500.0, 400.0, 500.0]);
        assert_eq!(g.indices.len(), 4 * 6);
        assert_eq!(&g.normals[..3], &[0.0, 1.0, 0.0]);
        assert_eq!(&g.uvs[..2], &[0.0, 0.0]);
        assert_eq!(&g.uvs[16..], &[1.0, 1.0]);
    }

    #[test]
    fn scene_material_table() {
        let mut t = vec![0u8; 0x100];
        t[..4].copy_from_slice(b"TSCB");
        t[0x34..0x38].copy_from_slice(&1u32.to_le_bytes());
        // +0x74 -> table at 0x80 -> record at 0x90.
        t[0x74..0x78].copy_from_slice(&0xCu32.to_le_bytes());
        t[0x80..0x84].copy_from_slice(&0x10u32.to_le_bytes());
        for (o, v) in [
            (0xA0, 0.25f32),
            (0xA4, 0.5),
            (0xC0, 0.1),
            (0xC4, 0.2),
            (0xC8, 0.3),
        ] {
            t[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        let m = scene_materials(&t);
        assert_eq!(
            m,
            vec![TerrainMaterial {
                uv_scale: [0.25, 0.5],
                color: [0.1, 0.2, 0.3]
            }]
        );
        assert!(scene_materials(b"nope").is_empty());
    }

    #[test]
    fn material_map_skips_empty_slots() {
        let mut indices = vec![NO_MATERIAL; 4 * SIZE * SIZE];
        let mut weights = vec![0u8; 4 * SIZE * SIZE];
        indices[..4].copy_from_slice(&[3, 7, NO_MATERIAL, 9]);
        weights[..4].copy_from_slice(&[204, 51, 0, 0]);
        let m = MaterialMap { indices, weights };
        let v: Vec<(usize, f32)> = m.at(0, 0).collect();
        assert_eq!(v, vec![(3, 0.8), (7, 0.2)]);
    }

    #[test]
    fn stitch_snaps_fine_border_to_coarse_edge() {
        let tile = |level, x| Tile { level, x, y: 0 };
        // Left half of the scene as one level-0 patch, a level-1 tile to
        // its right: they share the line x = 0.
        let coarse = Patch {
            tile: tile(0, 0),
            c0: 0,
            r0: 0,
            c1: 128,
            r1: 256,
        };
        let fine = Patch {
            tile: tile(1, 1),
            c0: 0,
            r0: 0,
            c1: 256,
            r1: 256,
        };
        let mut flat = vec![0.0; SIZE * SIZE];
        let mut bumpy = flat.clone();
        for r in 0..SIZE {
            bumpy[r * SIZE] = (r % 2) as f32 * 0.01;
        }
        flat[128] = 0.0;
        let patches = [coarse, fine];
        let mut grids = [
            patch_mesh(&coarse, &flat, None, 128, 500.0, 800.0),
            patch_mesh(&fine, &bumpy, None, 128, 500.0, 800.0),
        ];
        stitch(&patches, &mut grids, 128, 500.0);
        // Fine border column (j = 0) of a 3x3 grid now lies on the coarse edge.
        for i in 0..3 {
            assert_eq!(grids[1].positions[3 * (i * 3) + 1], 0.0);
        }
    }
}

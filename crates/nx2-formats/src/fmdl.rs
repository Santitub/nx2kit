//! FMDL models inside BFRES files: geometry to Wavefront OBJ, materials to
//! MTL, plus a structural summary (meshes, materials, skeleton).
//!
//! Layout (all pointers are absolute u64 offsets into the BFRES):
//!
//! ```text
//! FMDL  +0x10 10 x u64: strings, FSKL, FVTX, FSHP, shape dict, FMAT,
//!             material dict, LODs, buffer dict, shader dict
//!       +0x68 u16 counts: shapes, vertex formats, materials
//!       +0x80 u64 G: base of the index and vertex data
//! FVTX  (0x58 bytes each) +0x08 attributes {u64 name, u32 format,
//!       u32 (buffer << 16 | offset)}; +0x30 buffer sizes, +0x38 strides
//!       (16-byte entries); +0x48 u32 data offset from G; +0x4C u8
//!       attribute count; +0x50 u32 vertex count
//! FSHP  (0x60 bytes each) +0x08 name, +0x10 FVTX, +0x18 LODs (0x38 bytes:
//!       +0x00 submeshes {u32 byte offset, u32 count}, +0x20 index offset
//!       from G, +0x2C index count, +0x30 first vertex, +0x34 submesh
//!       count), +0x52 u16 material, +0x5B u8 LOD count
//!       count), +0x20 skin bones (u16 each), +0x50 u16 index, material,
//!       bone, vertex format, skin bone count, u8 skin count, LOD count
//! FMAT  (0xB0 bytes each) +0x08 name, +0x10 shader assign ([3] = sampler
//!       names), +0x20 texture names
//! FSKL  +0x04 flags (0x1000: Euler XYZ rotations), +0x10 bones, +0x18
//!       matrix table (u16 bone per skinning matrix), +0x20 inverse bind
//!       matrices (3x4 f32, smooth ones only), +0x38 u16 bone count,
//!       smooth matrix count, rigid matrix count
//! bone  (0x58 bytes) +0x00 name, +0x20 u16 index, parent, smooth matrix,
//!       rigid matrix, +0x30 scale, +0x3C rotation (xyzw, or Euler + 1),
//!       +0x4C translation
//! ```
//!
//! Skinning: `_iN` attributes index the matrix table. A shape with skin
//! count 0 or 1 stores its vertices in the space of one bone (the shape's,
//! or the vertex's); [`parse`] moves them to model space so every shape
//! shares the bind pose. Smooth vertices are already in model space.
//!
//! Each LOD uses the vertex range `[first_i, first_{i+1})` of the shared
//! buffer, and its u16 indices are relative to that range.

use std::collections::HashMap;
use std::fmt::Write;

use crate::cluster;
use crate::error::{Error, Result};
use crate::math::{Mat4, Quat};

const SHAPE_SIZE: usize = 0x60;
const FVTX_SIZE: usize = 0x58;
const FMAT_SIZE: usize = 0xB0;
const LOD_SIZE: usize = 0x38;

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}
pub(crate) fn ptr(d: &[u8], o: usize) -> usize {
    u64_at(d, o).map_or(0, |v| usize::try_from(v).unwrap_or(usize::MAX))
}
fn truncated(o: usize) -> Error {
    Error::Truncated { offset: o, len: 0 }
}

/// The string pool: `[u16 length][bytes]\0`, 2-byte aligned, after a
/// zero-length root entry. Pointers may target the length or the text.
pub(crate) fn strings(d: &[u8], start: usize) -> HashMap<usize, String> {
    let mut t = HashMap::new();
    let mut p = start;
    let mut first = true;
    while let Some(len) = u16_at(d, p) {
        let len = len as usize;
        if len == 0 {
            if first {
                first = false;
                p += 4;
                continue;
            }
            break;
        }
        first = false;
        if len > 512 {
            break;
        }
        let Some(b) = d.get(p + 2..p + 2 + len) else {
            break;
        };
        let s = String::from_utf8_lossy(b).into_owned();
        t.insert(p, s.clone());
        t.insert(p + 2, s);
        p = (p + 2 + len + 1 + 1) & !1;
    }
    t
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    strings: usize,
    skeleton: usize,
    vertex_formats: usize,
    pub(crate) shapes: usize,
    pub(crate) materials: usize,
    pub(crate) shape_count: usize,
    vertex_format_count: usize,
    pub(crate) material_count: usize,
    pub(crate) data_base: usize,
}

pub(crate) fn header(d: &[u8]) -> Result<Header> {
    if !d.starts_with(b"FRES") {
        return Err(Error::Format("not a BFRES file"));
    }
    let pos = d
        .windows(4)
        .position(|w| w == b"FMDL")
        .ok_or(Error::Format("BFRES without a model (no FMDL)"))?;
    let s = |i: usize| ptr(d, pos + 0x10 + 8 * i);
    let c = |i: usize| u16_at(d, pos + 0x68 + 2 * i).unwrap_or(0) as usize;
    Ok(Header {
        strings: s(0),
        skeleton: s(1),
        vertex_formats: s(2),
        shapes: s(3),
        materials: s(5),
        shape_count: c(0),
        vertex_format_count: c(1),
        material_count: c(2),
        data_base: ptr(d, pos + 0x80),
    })
}

fn find(d: &[u8], magic: &[u8; 4], from: usize) -> Option<usize> {
    d.get(from..)?
        .windows(4)
        .position(|w| w == magic)
        .map(|i| i + from)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Unorm,
    Snorm,
    Uint,
    Sint,
    Float,
    Snorm10,
}

/// Attribute format codes are `layout << 8 | type`. Layouts: 0x02 8, 0x09
/// 8x2, 0x0A 16, 0x0B 8x4, 0x0E 10.10.10.2, 0x12 16x2, 0x14 32, 0x15
/// 16x4, 0x17 32x2, 0x18 32x3, 0x19 32x4. Types: 1 unorm, 2 snorm,
/// 3 uint, 4 sint, 5 float. Returns (type, bytes per component, count).
pub(crate) fn attribute_format(code: u32) -> Option<(Kind, usize, usize)> {
    let kind = match code & 0xFF {
        1 => Kind::Unorm,
        2 => Kind::Snorm,
        3 => Kind::Uint,
        4 => Kind::Sint,
        5 => Kind::Float,
        _ => return None,
    };
    let (bytes, n) = match code >> 8 {
        0x02 => (1, 1),
        0x09 => (1, 2),
        0x0A => (2, 1),
        0x0B => (1, 4),
        0x0E => return (kind == Kind::Snorm).then_some((Kind::Snorm10, 4, 4)),
        0x12 => (2, 2),
        0x14 => (4, 1),
        0x15 => (2, 4),
        0x17 => (4, 2),
        0x18 => (4, 3),
        0x19 => (4, 4),
        _ => return None,
    };
    if kind == Kind::Float && bytes == 1 {
        return None;
    }
    Some((kind, bytes, n))
}

pub(crate) fn f16(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10 & 0x1F) as i32;
    let man = (h & 0x3FF) as f64;
    sign * match exp {
        0 => man * 2f64.powi(-24),
        31 if man == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + man / 1024.0) * 2f64.powi(exp - 15),
    }
}

fn snorm10(bits: u32) -> f64 {
    let v = if bits >= 512 {
        bits as i32 - 1024
    } else {
        bits as i32
    };
    v as f64 / 511.0
}

fn snorm2(bits: u32) -> f64 {
    let v = if bits >= 2 {
        bits as i32 - 4
    } else {
        bits as i32
    };
    (v as f64).max(-1.0)
}

fn decode_attribute(
    d: &[u8],
    base: usize,
    stride: usize,
    count: usize,
    code: u32,
    offset: usize,
) -> Option<Vec<[f64; 4]>> {
    let (kind, bytes, n) = attribute_format(code)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = base + i * stride + offset;
        let mut v = [0.0; 4];
        if kind == Kind::Snorm10 {
            let w = u32_at(d, p)?;
            v = [
                snorm10(w & 0x3FF),
                snorm10(w >> 10 & 0x3FF),
                snorm10(w >> 20 & 0x3FF),
                snorm2(w >> 30),
            ];
            out.push(v);
            continue;
        }
        for (k, x) in v.iter_mut().enumerate().take(n) {
            let at = p + bytes * k;
            let raw = match bytes {
                1 => *d.get(at)? as u32,
                2 => u16_at(d, at)? as u32,
                _ => u32_at(d, at)?,
            };
            let bits = 8 * bytes as u32;
            let signed = || ((raw << (32 - bits)) as i32 >> (32 - bits)) as f64;
            let max = ((1u64 << bits) - 1) as f64;
            *x = match kind {
                Kind::Unorm => raw as f64 / max,
                Kind::Snorm => (signed() / (max / 2.0).floor()).max(-1.0),
                Kind::Uint => raw as f64,
                Kind::Sint => signed(),
                Kind::Float if bytes == 2 => f16(raw as u16),
                _ => f32::from_bits(raw) as f64,
            };
        }
        out.push(v);
    }
    Some(out)
}

struct VertexFormat {
    offset: usize,
    /// (name pointer, format, buffer << 16 | offset).
    attributes: Vec<(usize, u32, u32)>,
    sizes: Vec<Option<usize>>,
    strides: Vec<usize>,
    count: usize,
    data_offset: usize,
}

/// Buffer sizes and strides. Interleaved formats have one buffer; others
/// have one buffer per attribute, `(strides - sizes) / 16` of them.
fn buffers(d: &[u8], p: usize) -> (Vec<Option<usize>>, Vec<usize>) {
    let sizes_at = ptr(d, p + 0x30);
    let strides_at = ptr(d, p + 0x38);
    if sizes_at != 0
        && strides_at > sizes_at
        && (strides_at - sizes_at).is_multiple_of(0x10)
        && strides_at < d.len()
    {
        let n = (strides_at - sizes_at) / 0x10;
        let sizes: Vec<usize> = (0..n).map(|i| ptr(d, sizes_at + 0x10 * i)).collect();
        let strides: Vec<usize> = (0..n).map(|i| ptr(d, strides_at + 0x10 * i)).collect();
        if sizes.iter().all(|&s| s > 0 && s <= d.len())
            && strides.iter().all(|&s| s > 0 && s <= 1024)
        {
            return (sizes.into_iter().map(Some).collect(), strides);
        }
    }
    let stride = if sizes_at != 0 {
        ptr(d, sizes_at + 0x10)
    } else {
        0
    };
    (vec![None], vec![stride])
}

fn plausible_fvtx(d: &[u8], p: usize) -> bool {
    if p == 0 || p + FVTX_SIZE > d.len() || &d[p..p + 4] != b"FVTX" {
        return false;
    }
    let attrs = d[p + 0x4C] as usize;
    let count = u32_at(d, p + 0x50).unwrap_or(0) as usize;
    let attrs_at = ptr(d, p + 8);
    let stride = buffers(d, p).1[0];
    u32_at(d, p + 4).unwrap_or(u32::MAX) <= 0x100
        && (1..=16).contains(&attrs)
        && count > 0
        && count <= 10_000_000
        && attrs_at != 0
        && attrs_at < d.len()
        && stride > 0
        && stride <= 1024
}

fn vertex_formats(d: &[u8], h: &Header) -> Result<Vec<VertexFormat>> {
    let mut out = Vec::new();
    let mut p = h.vertex_formats;
    for _ in 0..h.vertex_format_count {
        if p == 0 || p + FVTX_SIZE > d.len() || &d[p..p + 4] != b"FVTX" {
            let mut q = find(d, b"FVTX", if p == 0 { 0 } else { p + 1 });
            while let Some(c) = q {
                if plausible_fvtx(d, c) {
                    break;
                }
                q = find(d, b"FVTX", c + 1);
            }
            match q {
                Some(c) => p = c,
                None => break,
            }
        }
        let attrs_at = ptr(d, p + 8);
        let attributes = (0..d[p + 0x4C] as usize)
            .map(|a| {
                let e = attrs_at + a * 0x10;
                Ok((
                    ptr(d, e),
                    u32_at(d, e + 8).ok_or(truncated(e))?,
                    u32_at(d, e + 12).ok_or(truncated(e))?,
                ))
            })
            .collect::<Result<_>>()?;
        let (sizes, strides) = buffers(d, p);
        out.push(VertexFormat {
            offset: p,
            attributes,
            sizes,
            strides,
            count: u32_at(d, p + 0x50).ok_or(truncated(p))? as usize,
            data_offset: u32_at(d, p + 0x48).ok_or(truncated(p))? as usize,
        });
        p += FVTX_SIZE;
    }
    Ok(out)
}

/// Start of each vertex buffer of a format.
fn buffer_bases(fv: &VertexFormat, h: &Header) -> Vec<usize> {
    let base0 = h.data_base + fv.data_offset;
    let mut bases = vec![base0];
    for s in &fv.sizes[..fv.sizes.len() - 1] {
        match s {
            Some(s) => bases.push(bases.last().unwrap() + s),
            None => return vec![base0],
        }
    }
    bases
}

/// Offsets of the FSHP structures, in order (searched for when the shape
/// array pointer does not lead to one).
pub(crate) fn shape_offsets(d: &[u8], h: &Header) -> Vec<usize> {
    let mut out = Vec::new();
    let mut p = h.shapes;
    for _ in 0..h.shape_count {
        if p == 0 || p + SHAPE_SIZE > d.len() || &d[p..p + 4] != b"FSHP" {
            match find(d, b"FSHP", if p == 0 { 0 } else { p + 1 }) {
                Some(c) => p = c,
                None => break,
            }
        }
        out.push(p);
        p += SHAPE_SIZE;
    }
    out
}

/// Where one vertex attribute of a shape is stored.
#[derive(Debug, Clone)]
pub(crate) struct AttributeLocation {
    pub name: String,
    pub code: u32,
    /// Address of the attribute in the first vertex.
    pub at: usize,
    pub stride: usize,
    pub count: usize,
}

/// FSHP offset and vertex attributes of one shape.
pub(crate) type ShapeLayout = (usize, Vec<AttributeLocation>);

/// FMDL offset, FSHP offsets and the vertex attributes of each shape
/// (empty for clustered shapes), in the order of [`Model::shapes`].
pub(crate) fn shape_layout(d: &[u8]) -> Result<(usize, Vec<ShapeLayout>)> {
    let h = header(d)?;
    let fmdl = d.windows(4).position(|w| w == b"FMDL").unwrap_or(0);
    let strtab = if h.strings != 0 {
        strings(d, h.strings)
    } else {
        HashMap::new()
    };
    let formats = vertex_formats(d, &h)?;
    let by_offset: HashMap<usize, &VertexFormat> = formats.iter().map(|f| (f.offset, f)).collect();
    let shapes = shape_offsets(d, &h)
        .into_iter()
        .map(|p| {
            let mut attrs = Vec::new();
            if let Some(fv) = by_offset.get(&ptr(d, p + 0x10)) {
                let bases = buffer_bases(fv, &h);
                for &(name_at, code, off) in &fv.attributes {
                    let b = ((off >> 16) as usize).min(fv.strides.len() - 1);
                    let base = bases.get(b).copied().unwrap_or(bases[0]);
                    let stride = fv.strides[b];
                    if stride == 0 || base + stride * fv.count > d.len() {
                        continue;
                    }
                    attrs.push(AttributeLocation {
                        name: strtab.get(&name_at).cloned().unwrap_or_default(),
                        code,
                        at: base + (off & 0xFFFF) as usize,
                        stride,
                        count: fv.count,
                    });
                }
            }
            (p, attrs)
        })
        .collect();
    Ok((fmdl, shapes))
}

/// Decodes one value (see [`decode_attribute`]).
pub(crate) fn read_value(d: &[u8], at: usize, code: u32) -> Option<[f64; 4]> {
    decode_attribute(d, at, 0, 1, code, 0)?.pop()
}

fn to_f16(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xFF) as i32 - 127 + 15;
    let man = b & 0x7F_FFFF;
    if x.is_nan() {
        return sign | 0x7E00;
    }
    if exp >= 31 {
        return sign | 0x7C00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (14 - exp);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let v = ((exp as u32) << 10 | man >> 13) + ((man >> 12) & 1);
    sign | v.min(0x7C00) as u16
}

/// Encodes one value in place: the inverse of [`read_value`].
pub(crate) fn write_value(d: &mut [u8], at: usize, code: u32, v: [f64; 4]) -> Option<()> {
    let (kind, bytes, n) = attribute_format(code)?;
    if kind == Kind::Snorm10 {
        let q = |x: f64| ((x.clamp(-1.0, 1.0) * 511.0).round() as i32 & 0x3FF) as u32;
        let w = (v[3].clamp(-1.0, 1.0).round() as i32 & 3) as u32;
        let word = q(v[0]) | q(v[1]) << 10 | q(v[2]) << 20 | w << 30;
        d.get_mut(at..at + 4)?.copy_from_slice(&word.to_le_bytes());
        return Some(());
    }
    let bits = 8 * bytes as u32;
    let max = ((1u64 << bits) - 1) as f64;
    let mask = ((1u64 << bits) - 1) as u32;
    for (k, &x) in v.iter().enumerate().take(n) {
        let raw = match kind {
            Kind::Unorm => (x.clamp(0.0, 1.0) * max).round() as u32,
            Kind::Snorm => {
                let h = (max / 2.0).floor();
                ((x.clamp(-1.0, 1.0) * h).round() as i32 as u32) & mask
            }
            Kind::Uint => (x.max(0.0).round() as u32).min(mask),
            Kind::Sint => (x.round() as i32 as u32) & mask,
            Kind::Float if bytes == 2 => u32::from(to_f16(x as f32)),
            _ => (x as f32).to_bits(),
        };
        let at = at + bytes * k;
        d.get_mut(at..at + bytes)?
            .copy_from_slice(&raw.to_le_bytes()[..bytes]);
    }
    Some(())
}

#[derive(Debug, Clone)]
pub struct Lod {
    pub index_offset: usize,
    pub index_count: u32,
    pub first_vertex: usize,
    /// Whether indices are u32 (index format 2) rather than u16.
    pub wide: bool,
    /// (byte offset in the LOD's index data, index count).
    pub submeshes: Vec<(u32, u32)>,
}

/// Most bone influences per vertex that are kept.
pub const MAX_INFLUENCES: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub name: String,
    pub material: u16,
    /// Bone of the whole shape when its skin count is 0.
    pub bone: u16,
    /// Influences per vertex: 0 (bound to `bone`), 1 (rigid) or more.
    pub skin_count: u8,
    /// Bones used by the shape.
    pub skin_bones: Vec<u16>,
    pub lods: Vec<Lod>,
    pub vertex_count: usize,
    /// (attribute name, format code).
    pub attributes: Vec<(String, u32)>,
    pub positions: Option<Vec<[f64; 4]>>,
    pub normals: Option<Vec<[f64; 4]>>,
    pub tangents: Option<Vec<[f64; 4]>>,
    /// The first vertex color set (`_c0`, else the lowest one).
    pub colors: Option<Vec<[f64; 4]>>,
    /// The first UV set; same as `uv_sets[0]`.
    pub uvs: Option<Vec<[f64; 4]>>,
    /// Every UV set, by set number (`_u0`, `_u1`, ...).
    pub uv_sets: Vec<Vec<[f64; 4]>>,
    /// Skinning matrix indices (`_i0`, `_i1`), `skin_count` used per vertex.
    pub indices: Option<Vec<[u16; MAX_INFLUENCES]>>,
    /// Weights (`_w0`, `_w1`); missing ones are 1 for the first influence.
    pub weights: Option<Vec<[f32; MAX_INFLUENCES]>>,
    /// Triangles per LOD of a clustered shape ([`cluster`]), relative to
    /// the LOD's first vertex; empty for shapes with index buffers.
    pub cluster_faces: Vec<Vec<[u32; 3]>>,
}

/// Fills a shape from the levels of its clustered mesh, one LOD per level.
fn clustered(shape: &mut Shape, levels: Vec<cluster::Level>) {
    let mut uv_sets: Vec<Vec<[f64; 4]>> = Vec::new();
    let (mut pos, mut nrm, mut tan, mut col) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    shape.lods.clear();
    for lv in levels {
        let faces = lv.faces;
        shape.lods.push(Lod {
            index_offset: 0,
            index_count: 3 * faces.len() as u32,
            first_vertex: pos.len(),
            wide: false,
            submeshes: vec![(0, 3 * faces.len() as u32)],
        });
        shape.cluster_faces.push(faces);
        pos.extend(lv.positions);
        nrm.extend(lv.normals);
        tan.extend(lv.tangents);
        if let Some(c) = lv.colors.into_iter().next() {
            col.extend(c);
        }
        uv_sets.resize(lv.uvs.len().max(uv_sets.len()), Vec::new());
        for (k, set) in lv.uvs.into_iter().enumerate() {
            uv_sets[k].extend(set);
        }
    }
    shape.vertex_count = pos.len();
    let mut names = vec!["_p0".to_string(), "_n0".to_string()];
    if !tan.is_empty() {
        names.push("_t0".into());
    }
    names.extend((0..uv_sets.len()).map(|k| format!("_u{k}")));
    if !col.is_empty() {
        names.push("_c0".into());
    }
    shape.attributes = names.into_iter().map(|n| (n, 0)).collect();
    shape.positions = Some(pos);
    shape.normals = Some(nrm);
    shape.tangents = (!tan.is_empty()).then_some(tan);
    shape.colors = (!col.is_empty()).then_some(col);
    shape.uvs = uv_sets.first().cloned();
    shape.uv_sets = uv_sets;
}

fn shapes(d: &[u8], h: &Header, strtab: &HashMap<usize, String>) -> Result<Vec<Shape>> {
    let mut out = Vec::new();
    if h.data_base == 0 || h.shapes == 0 {
        return Ok(out);
    }
    let formats = vertex_formats(d, h)?;
    let by_offset: HashMap<usize, &VertexFormat> = formats.iter().map(|f| (f.offset, f)).collect();
    // Clustered shapes keep their blocks one after another from G.
    let mut cluster_base = h.data_base;
    for p in shape_offsets(d, h) {
        let skin_bone_count = u16_at(d, p + 0x58).unwrap_or(0) as usize;
        let skin_at = ptr(d, p + 0x20);
        let mut shape = Shape {
            name: strtab
                .get(&ptr(d, p + 8))
                .cloned()
                .unwrap_or_else(|| format!("shape@{p:#x}")),
            material: u16_at(d, p + 0x52).ok_or(truncated(p))?,
            bone: u16_at(d, p + 0x54).unwrap_or(0),
            skin_count: d.get(p + 0x5A).copied().unwrap_or(0),
            skin_bones: (0..skin_bone_count.min(1024))
                .map_while(|k| u16_at(d, skin_at + 2 * k).filter(|_| skin_at != 0))
                .collect(),
            ..Default::default()
        };
        let lods_at = ptr(d, p + 0x18);
        let mut lod_count = d[p + 0x5B] as usize;
        let bounds_at = ptr(d, p + 0x38);
        if lod_count == 0 && lods_at != 0 && lods_at < bounds_at && bounds_at <= d.len() {
            lod_count = (bounds_at - lods_at) / LOD_SIZE;
        }
        for j in 0..lod_count {
            let e = lods_at + LOD_SIZE * j;
            if e + LOD_SIZE > d.len() {
                break;
            }
            let sub_at = ptr(d, e);
            let n = u32_at(d, e + 0x34).unwrap_or(0) as usize;
            let submeshes = (0..n)
                .filter(|k| sub_at + 8 * k + 8 <= d.len())
                .map(|k| {
                    (
                        u32_at(d, sub_at + 8 * k).unwrap(),
                        u32_at(d, sub_at + 8 * k + 4).unwrap(),
                    )
                })
                .collect();
            shape.lods.push(Lod {
                index_offset: u32_at(d, e + 0x20).unwrap() as usize,
                index_count: u32_at(d, e + 0x2C).unwrap(),
                first_vertex: u32_at(d, e + 0x30).unwrap() as usize,
                wide: u32_at(d, e + 0x28) == Some(2),
                submeshes,
            });
        }
        if let Some(fv) = by_offset.get(&ptr(d, p + 0x10)) {
            shape.vertex_count = fv.count;
            let base0 = h.data_base + fv.data_offset;
            let bases = buffer_bases(fv, h);
            let mut uv_sets: Vec<(u32, Vec<[f64; 4]>)> = Vec::new();
            let mut colors: Vec<(u32, Vec<[f64; 4]>)> = Vec::new();
            let mut skin: [Option<Vec<[f64; 4]>>; 4] = Default::default();
            let mut skin_width = [0usize; 2];
            for &(name_at, code, off) in &fv.attributes {
                let name = strtab.get(&name_at).cloned().unwrap_or_default();
                shape.attributes.push((
                    strtab
                        .get(&name_at)
                        .cloned()
                        .unwrap_or_else(|| format!("@{name_at:#x}")),
                    code,
                ));
                let b = ((off >> 16) as usize).min(fv.strides.len() - 1);
                let base = bases.get(b).copied().unwrap_or(base0);
                let stride = fv.strides[b];
                if stride == 0 || fv.count == 0 || base + stride * fv.count > d.len() {
                    continue;
                }
                let decode =
                    || decode_attribute(d, base, stride, fv.count, code, (off & 0xFFFF) as usize);
                let set = name.get(2..).and_then(|n| n.parse::<u32>().ok());
                if name.starts_with("_p") {
                    if let Some(v) = decode() {
                        shape.positions = Some(v);
                    }
                } else if name.starts_with("_n") && code == 0x0E02 {
                    shape.normals = decode();
                } else if name == "_t0" {
                    shape.tangents = decode();
                } else if let (true, Some(set)) = (name.starts_with("_u"), set) {
                    if let Some(v) = decode() {
                        uv_sets.push((set, v));
                    }
                } else if let (true, Some(set)) = (name.starts_with("_c"), set) {
                    if let Some(v) = decode() {
                        colors.push((set, v));
                    }
                } else if let (Some(kind @ ('i' | 'w')), Some(set @ 0..=1)) =
                    (name.strip_prefix('_').and_then(|n| n.chars().next()), set)
                {
                    let slot = 2 * set as usize + usize::from(kind == 'w');
                    skin[slot] = decode();
                    if kind == 'i' {
                        skin_width[set as usize] = attribute_format(code).map_or(0, |f| f.2);
                    }
                }
            }
            uv_sets.sort_by_key(|(set, _)| *set);
            shape.uv_sets = uv_sets.into_iter().map(|(_, v)| v).collect();
            shape.uvs = shape.uv_sets.first().cloned();
            colors.sort_by_key(|(set, _)| *set);
            shape.colors = colors.into_iter().next().map(|(_, v)| v);
            skin_data(&mut shape, &skin, skin_width);
        }
        let info = ptr(d, lods_at + 0x10);
        if shape.vertex_count == 0
            && shape.lods.len() == 1
            && shape.lods[0].submeshes.is_empty()
            && info != 0
        {
            if let (Some(size), Some(align)) = (u32_at(d, info), u32_at(d, info + 4)) {
                let align = (align as usize).max(1);
                let start = cluster_base.div_ceil(align) * align;
                if let Some(block) = d.get(start..start + size as usize) {
                    cluster_base = start + size as usize;
                    if let Ok(levels) = cluster::decode(block) {
                        clustered(&mut shape, levels);
                    }
                }
            }
        }
        out.push(shape);
    }
    Ok(out)
}

/// Packs `_i0/_i1` and `_w0/_w1` into fixed-size influence lists.
fn skin_data(shape: &mut Shape, skin: &[Option<Vec<[f64; 4]>>; 4], width: [usize; 2]) {
    let (Some(i0), n) = (&skin[0], shape.vertex_count) else {
        return;
    };
    let used = (shape.skin_count as usize).clamp(1, MAX_INFLUENCES);
    let mut indices = vec![[0u16; MAX_INFLUENCES]; n];
    let mut weights = vec![[0f32; MAX_INFLUENCES]; n];
    for v in 0..n.min(i0.len()) {
        let mut k = 0;
        for set in 0..2 {
            let (Some(ix), w) = (&skin[2 * set], &skin[2 * set + 1]) else {
                continue;
            };
            for c in 0..width[set].min(4) {
                if k >= used {
                    break;
                }
                indices[v][k] = ix[v][c] as u16;
                weights[v][k] = match w {
                    Some(w) => w[v][c] as f32,
                    None if k == 0 => 1.0,
                    None => 0.0,
                };
                k += 1;
            }
        }
        let sum: f32 = weights[v].iter().sum();
        if sum > 0.0 {
            weights[v].iter_mut().for_each(|w| *w /= sum);
        }
    }
    shape.indices = Some(indices);
    shape.weights = Some(weights);
}

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub samplers: Vec<String>,
    pub textures: Vec<String>,
    /// Shader parameters stored in the material: (name hash, value).
    /// Scalars fill only `[0]`; the rest keep the shader defaults.
    pub params: Vec<(u64, [f32; 4])>,
    /// Shader archive and model (e.g. `Model`, `model`).
    pub shader: Option<(String, String)>,
    /// Static shader options set by the material: (name hash, value);
    /// booleans are `0` / `1`. The names are in
    /// `Shader/ExternalBinaryString.bfres` ([`crate::ebs`]).
    pub options: Vec<(u64, String)>,
}

/// Name hashes of shader parameters (the names are kept in
/// `Shader/ExternalBinaryString.bfres`; the hashes are stable).
pub mod param {
    /// `ns_param_scalar0..7` (float).
    pub const SCALAR: [u64; 8] = [
        0x5562_b907_8406_6738,
        0xc8fe_5105_f75a_d71f,
        0xb61b_3b19_f9ef_d69f,
        0x3851_331d_68fb_d697,
        0xa086_6be5_fc9e_e4f8,
        0xa2be_69e1_fe91_cba0,
        0xec7b_a6d0_7597_f339,
        0x6044_2a57_0f8c_92cd,
    ];
    /// `ns_param_color0..5` (float4, linear RGBA).
    pub const COLOR: [u64; 6] = [
        0x68e1_31e7_2bcd_91ad,
        0xe647_277d_46e8_c1d8,
        0x0187_464e_c654_1f6e,
        0x9613_83b7_9667_f911,
        0x655d_0214_6f17_b429,
        0xf981_7348_1c0c_bf24,
    ];
    /// `ns_param_vector0..1` (float4).
    pub const VECTOR: [u64; 2] = [0xd3e8_3f1e_e98e_d582, 0xd005_3dae_af42_a587];
}

impl Material {
    /// A scalar parameter (the first component of a vector one).
    pub fn param(&self, hash: u64) -> Option<f32> {
        self.param4(hash).map(|v| v[0])
    }

    /// A vector parameter; unused components are 0.
    pub fn param4(&self, hash: u64) -> Option<[f32; 4]> {
        self.params.iter().find(|p| p.0 == hash).map(|p| p.1)
    }

    /// Texture bound to a sampler slot (`_a0`, `_gn3`, ...).
    pub fn texture(&self, slot: &str) -> Option<String> {
        pair_slots(self)
            .into_iter()
            .find(|(s, _)| s == slot)
            .map(|(_, t)| t)
    }
}

/// FMAT +0x10 shader info -> +0x00 shader assign: +0x20 parameter infos
/// (0x18 bytes: +0x08 u64 name hash, +0x10 u16 offset, +0x12 u16 type:
/// 12 float, 13 float2, 14 float3, 15 float4), +0x4A u16 count. The
/// values are the material uniform block, from FMAT +0x58 up to the
/// remap table at +0x60.
fn material_params(d: &[u8], fmat: usize) -> Vec<(u64, [f32; 4])> {
    let info = ptr(d, fmat + 0x10);
    let assign = if info != 0 { ptr(d, info) } else { 0 };
    let data = ptr(d, fmat + 0x58);
    let remap = ptr(d, fmat + 0x60);
    let size = if remap > data {
        remap - data
    } else {
        u32_at(d, fmat + 0xA8).unwrap_or(0) as usize
    };
    if assign == 0 || data == 0 || assign + 0x50 > d.len() {
        return Vec::new();
    }
    let table = ptr(d, assign + 0x20);
    let count = u16_at(d, assign + 0x4A).unwrap_or(0) as usize;
    (0..count.min(4096))
        .filter_map(|i| {
            let e = table + 0x18 * i;
            let hash = u64_at(d, e + 8)?;
            let off = u16_at(d, e + 0x10)? as usize;
            let n = match u16_at(d, e + 0x12)? {
                13 => 2,
                14 => 3,
                15 => 4,
                _ => 1,
            };
            (off + 4 * n <= size).then_some(())?;
            let mut v = [0f32; 4];
            for (k, c) in v.iter_mut().enumerate().take(n) {
                *c = f32::from_bits(u32_at(d, data + off + 4 * k)?);
            }
            Some((hash, v))
        })
        .collect()
}

/// FMAT +0x10 shader info -> +0x00 shader assign: +0x00 archive name,
/// +0x08 model name.
fn material_shader(
    d: &[u8],
    strtab: &HashMap<usize, String>,
    info: usize,
) -> Option<(String, String)> {
    let assign = if info != 0 { ptr(d, info) } else { 0 };
    if assign == 0 {
        return None;
    }
    Some((
        strtab.get(&ptr(d, assign))?.clone(),
        strtab.get(&ptr(d, assign + 8))?.clone(),
    ))
}

/// Shader info: +0x28 -> u64 bit words of the boolean options, +0x30 ->
/// string pointers of the others, +0x38 -> u16 option index of each
/// value, +0x46 u8 boolean count, +0x48 u8 total. The option names are
/// hashes in the shader assign's dict at +0x40 (0x10-byte nodes after a
/// 0x20 header, hash at +0x00 of each).
fn material_options(d: &[u8], strtab: &HashMap<usize, String>, info: usize) -> Vec<(u64, String)> {
    let assign = if info != 0 { ptr(d, info) } else { 0 };
    if assign == 0 || info + 0x50 > d.len() {
        return Vec::new();
    }
    let dict = ptr(d, assign + 0x40);
    let names = if dict != 0 {
        u32_at(d, dict + 4).unwrap_or(0) as usize
    } else {
        0
    };
    let bits = ptr(d, info + 0x28);
    let strings = ptr(d, info + 0x30);
    let index = ptr(d, info + 0x38);
    let bools = d[info + 0x46] as usize;
    let total = d[info + 0x48] as usize;
    if index == 0 {
        return Vec::new();
    }
    (0..total)
        .filter_map(|k| {
            let i = u16_at(d, index + 2 * k)? as usize;
            if i >= names.min(4096) {
                return None;
            }
            let hash = u64_at(d, dict + 0x20 + 0x10 * i)?;
            let value = if k < bools {
                let word = u64_at(d, bits + 8 * (k / 64))?;
                if word >> (k % 64) & 1 == 1 { "1" } else { "0" }.to_string()
            } else {
                strtab.get(&ptr(d, strings + 8 * (k - bools)))?.clone()
            };
            Some((hash, value))
        })
        .collect()
}

/// A u64 array of string pointers, up to the first one that is not a string.
fn string_array(d: &[u8], strtab: &HashMap<usize, String>, mut p: usize) -> Vec<String> {
    let mut out = Vec::new();
    while p != 0 && p + 8 <= d.len() && out.len() < 64 {
        match strtab.get(&ptr(d, p)) {
            Some(s) => out.push(s.clone()),
            None => break,
        }
        p += 8;
    }
    out
}

fn materials(d: &[u8], h: &Header, strtab: &HashMap<usize, String>) -> Vec<Material> {
    let mut out = Vec::new();
    let mut p = h.materials;
    if p == 0 {
        return out;
    }
    for _ in 0..h.material_count {
        if p == 0 || p + FMAT_SIZE > d.len() || &d[p..p + 4] != b"FMAT" {
            match find(d, b"FMAT", if p == 0 { 0 } else { p + 1 }) {
                Some(c) if c + FMAT_SIZE <= d.len() => p = c,
                _ => break,
            }
        }
        let assign = ptr(d, p + 0x10);
        let samplers = if assign != 0 && assign + 0x20 <= d.len() {
            string_array(d, strtab, ptr(d, assign + 0x18))
        } else {
            Vec::new()
        };
        out.push(Material {
            name: strtab
                .get(&ptr(d, p + 8))
                .cloned()
                .unwrap_or_else(|| format!("FMAT@{p:#x}")),
            samplers,
            textures: string_array(d, strtab, ptr(d, p + 0x20)),
            params: material_params(d, p),
            shader: material_shader(d, strtab, assign),
            options: material_options(d, strtab, assign),
        });
        p += FMAT_SIZE;
    }
    out
}

#[derive(Debug, Clone)]
pub struct Bone {
    pub name: String,
    pub parent: Option<u16>,
    /// Index of its inverse bind matrix, for bones used by smooth skinning.
    pub smooth_matrix: Option<u16>,
    pub scale: [f32; 3],
    /// Euler XYZ in radians (and 1.0) when [`Skeleton::euler`], else a
    /// quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    pub translation: [f32; 3],
}

impl Bone {
    pub fn quaternion(&self, euler: bool) -> Quat {
        let r = self.rotation;
        if euler {
            Quat::from_euler_xyz(r[0] as f64, r[1] as f64, r[2] as f64)
        } else {
            Quat([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64]).normalized()
        }
    }

    /// Parent-relative transform: T * R * S.
    pub fn local(&self, euler: bool) -> Mat4 {
        let f = |v: [f32; 3]| v.map(f64::from);
        Mat4::from_trs(f(self.translation), self.quaternion(euler), f(self.scale))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    /// Bone rotations are Euler XYZ (otherwise quaternions).
    pub euler: bool,
    /// Bone of each skinning matrix: the smooth ones, then the rigid ones.
    pub matrix_bones: Vec<u16>,
    pub smooth_count: usize,
}

impl Skeleton {
    /// Model-space bind pose of every bone.
    pub fn world(&self) -> Vec<Mat4> {
        let locals: Vec<Mat4> = self.bones.iter().map(|b| b.local(self.euler)).collect();
        self.compose(&locals)
    }

    /// Model-space matrices from parent-relative ones (parents may come
    /// after their children; cycles are cut at the root).
    pub fn compose(&self, locals: &[Mat4]) -> Vec<Mat4> {
        let n = self.bones.len();
        let mut world: Vec<Option<Mat4>> = vec![None; n];
        fn solve(
            i: usize,
            sk: &Skeleton,
            l: &[Mat4],
            w: &mut [Option<Mat4>],
            depth: usize,
        ) -> Mat4 {
            if let Some(m) = w[i] {
                return m;
            }
            let m = match sk.bones[i].parent.map(usize::from) {
                Some(p) if p < sk.bones.len() && p != i && depth < 1024 => {
                    solve(p, sk, l, w, depth + 1).mul(&l[i])
                }
                _ => l[i],
            };
            w[i] = Some(m);
            m
        }
        (0..n)
            .map(|i| solve(i, self, locals, &mut world, 0))
            .collect()
    }

    /// Bone driven by skinning matrix `m`.
    pub fn matrix_bone(&self, m: u16) -> Option<usize> {
        self.matrix_bones
            .get(m as usize)
            .map(|&b| b as usize)
            .filter(|&b| b < self.bones.len())
    }
}

fn skeleton(d: &[u8], h: &Header, strtab: &HashMap<usize, String>) -> Skeleton {
    let sk = h.skeleton;
    if sk == 0 || sk + 0x40 > d.len() || &d[sk..sk + 4] != b"FSKL" {
        return Skeleton::default();
    }
    let count = u16_at(d, sk + 0x38).unwrap_or(0) as usize;
    let smooth = u16_at(d, sk + 0x3A).unwrap_or(0) as usize;
    let rigid = u16_at(d, sk + 0x3C).unwrap_or(0) as usize;
    let at = ptr(d, sk + 0x10);
    if at == 0 || count > 4096 {
        return Skeleton::default();
    }
    let f32_at = |o: usize| u32_at(d, o).map_or(0.0, f32::from_bits);
    let vec = |o: usize, n: usize| -> Vec<f32> { (0..n).map(|k| f32_at(o + 4 * k)).collect() };
    let bones = (0..count)
        .map(|i| at + 0x58 * i)
        .take_while(|b| b + 0x58 <= d.len())
        .enumerate()
        .map(|(i, b)| Bone {
            name: strtab
                .get(&ptr(d, b))
                .cloned()
                .unwrap_or_else(|| format!("bone{i}")),
            parent: u16_at(d, b + 0x22).filter(|&p| p != 0xFFFF),
            smooth_matrix: u16_at(d, b + 0x24).filter(|&p| p != 0xFFFF),
            scale: vec(b + 0x30, 3).try_into().unwrap(),
            rotation: vec(b + 0x3C, 4).try_into().unwrap(),
            translation: vec(b + 0x4C, 3).try_into().unwrap(),
        })
        .collect();
    let table = ptr(d, sk + 0x18);
    let matrix_bones = if table == 0 {
        Vec::new()
    } else {
        (0..(smooth + rigid).min(8192))
            .map_while(|k| u16_at(d, table + 2 * k))
            .collect()
    };
    Skeleton {
        bones,
        euler: u32_at(d, sk + 4).unwrap_or(0) & 0x3000 == 0x1000,
        matrix_bones,
        smooth_count: smooth,
    }
}

/// Moves the vertices of shapes bound to one bone per vertex (or per
/// shape) from bone space to model space.
fn to_model_space(shapes: &mut [Shape], sk: &Skeleton) {
    if sk.bones.is_empty() {
        return;
    }
    let world = sk.world();
    for shape in shapes.iter_mut().filter(|s| s.skin_count <= 1) {
        let n = shape.vertex_count;
        let bone_of = |v: usize| -> Option<usize> {
            if shape.skin_count == 0 {
                Some(shape.bone as usize).filter(|&b| b < world.len())
            } else {
                sk.matrix_bone(shape.indices.as_ref()?.get(v)?[0])
            }
        };
        let bones: Vec<Option<usize>> = (0..n).map(bone_of).collect();
        let apply = |data: &mut Option<Vec<[f64; 4]>>, point: bool| {
            let Some(data) = data else { return };
            for (v, x) in data.iter_mut().enumerate() {
                let Some(Some(b)) = bones.get(v) else {
                    continue;
                };
                let m = &world[*b];
                let p = if point {
                    m.transform_point([x[0], x[1], x[2]])
                } else {
                    m.transform_vector([x[0], x[1], x[2]])
                };
                x[..3].copy_from_slice(&p);
            }
        };
        apply(&mut shape.positions, true);
        apply(&mut shape.normals, false);
        apply(&mut shape.tangents, false);
    }
}

#[derive(Debug, Clone)]
pub struct Model {
    pub shapes: Vec<Shape>,
    pub materials: Vec<Material>,
    pub skeleton: Skeleton,
    /// False when the file declares no index/vertex data (G = 0).
    pub has_data: bool,
    data: Vec<u8>,
    data_base: usize,
}

/// Whether a BFRES holds a model (animation-only files do not).
pub fn has_model(data: &[u8]) -> bool {
    data.starts_with(b"FRES") && data.windows(4).any(|w| w == b"FMDL")
}

pub fn parse(data: &[u8]) -> Result<Model> {
    let h = header(data)?;
    let strtab = if h.strings != 0 {
        strings(data, h.strings)
    } else {
        HashMap::new()
    };
    let skeleton = skeleton(data, &h, &strtab);
    let mut shapes = shapes(data, &h, &strtab)?;
    to_model_space(&mut shapes, &skeleton);
    Ok(Model {
        shapes,
        materials: materials(data, &h, &strtab),
        skeleton,
        has_data: h.data_base != 0,
        data: data.to_vec(),
        data_base: h.data_base,
    })
}

/// Which LODs to export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LodSelection {
    One(usize),
    All,
}

/// One exportable mesh: one LOD of one shape.
#[derive(Debug, Clone)]
pub struct Mesh<'a> {
    pub shape: &'a Shape,
    pub lod: usize,
    pub positions: &'a [[f64; 4]],
    pub normals: Option<&'a [[f64; 4]]>,
    pub uvs: Option<&'a [[f64; 4]]>,
    pub faces: Vec<[u32; 3]>,
    /// (first face, face count) per submesh.
    pub submeshes: Vec<(usize, usize)>,
}

impl Model {
    /// Skeleton bones and weights of each vertex of a shape (model space,
    /// so rigid and per-shape bindings become one influence of weight 1).
    /// Empty when the shape has no usable binding.
    pub fn influences(&self, shape: &Shape) -> Vec<Vec<(u16, f32)>> {
        let sk = &self.skeleton;
        let n = shape.vertex_count;
        if sk.bones.is_empty() {
            return Vec::new();
        }
        if shape.skin_count == 0 {
            if (shape.bone as usize) < sk.bones.len() {
                return vec![vec![(shape.bone, 1.0)]; n];
            }
            return Vec::new();
        }
        let (Some(ix), Some(w)) = (&shape.indices, &shape.weights) else {
            return Vec::new();
        };
        ix.iter()
            .zip(w)
            .map(|(ix, w)| {
                let mut out: Vec<(u16, f32)> = Vec::new();
                for k in 0..(shape.skin_count as usize).min(MAX_INFLUENCES) {
                    if w[k] <= 0.0 {
                        continue;
                    }
                    if let Some(b) = sk.matrix_bone(ix[k]) {
                        match out.iter_mut().find(|(x, _)| *x as usize == b) {
                            Some(e) => e.1 += w[k],
                            None => out.push((b as u16, w[k])),
                        }
                    }
                }
                out
            })
            .collect()
    }

    pub fn meshes<'a>(&'a self, lods: LodSelection) -> Result<Vec<Mesh<'a>>> {
        if !self.has_data {
            return Err(Error::Format("model has no geometry data"));
        }
        let d = &self.data;
        let mut out = Vec::new();
        for shape in &self.shapes {
            let Some(pos) = shape.positions.as_deref() else {
                continue;
            };
            for (j, lod) in shape.lods.iter().enumerate() {
                if lods != LodSelection::All && lods != LodSelection::One(j) {
                    continue;
                }
                let start = lod.first_vertex;
                // A LOD's vertices run up to the next LOD's first vertex;
                // LODs may also share vertices (same first vertex).
                let end = shape
                    .lods
                    .iter()
                    .map(|n| n.first_vertex)
                    .filter(|&f| f > start)
                    .min()
                    .unwrap_or(pos.len());
                if !(start < end && end <= pos.len()) {
                    continue;
                }
                let base = self.data_base + lod.index_offset;
                let mut faces = Vec::new();
                let mut submeshes = Vec::new();
                if let Some(f) = shape.cluster_faces.get(j) {
                    faces = f.clone();
                    submeshes.push((0, f.len()));
                }
                for &(off, count) in lod
                    .submeshes
                    .iter()
                    .filter(|_| shape.cluster_faces.is_empty())
                {
                    let tris = count as usize / 3;
                    submeshes.push((faces.len(), tris));
                    let size = if lod.wide { 4 } else { 2 };
                    for k in 0..tris {
                        let at = base + off as usize + 3 * size * k;
                        let t = [0, 1, 2].map(|i| {
                            if lod.wide {
                                u32_at(d, at + 4 * i)
                            } else {
                                u16_at(d, at + 2 * i).map(u32::from)
                            }
                        });
                        let [Some(a), Some(b), Some(c)] = t else {
                            return Err(truncated(at));
                        };
                        if a.max(b).max(c) as usize >= end - start {
                            return Err(Error::Invalid(format!(
                                "index {} out of the vertex range of LOD {j} of {}",
                                a.max(b).max(c),
                                shape.name
                            )));
                        }
                        faces.push([a, b, c]);
                    }
                }
                if faces.is_empty() {
                    continue;
                }
                let slice = |v: Option<&'a [[f64; 4]]>| {
                    v.filter(|v| v.len() == pos.len()).map(|v| &v[start..end])
                };
                out.push(Mesh {
                    shape,
                    lod: j,
                    positions: &pos[start..end],
                    normals: slice(shape.normals.as_deref()),
                    uvs: slice(shape.uvs.as_deref()),
                    faces,
                    submeshes,
                });
            }
        }
        if out.is_empty() {
            return Err(Error::Format("model has no exportable meshes"));
        }
        Ok(out)
    }
}

fn obj_name(s: &str) -> String {
    s.replace(' ', "_")
}

/// Wavefront OBJ: one `o` per shape and LOD (`_LODn` for n > 0), one `g`
/// per submesh, `usemtl` with the shape's material when `mtllib` is set.
pub fn to_obj(model: &Model, meshes: &[Mesh<'_>], title: &str, mtllib: Option<&str>) -> String {
    let mut s = String::with_capacity(1 << 20);
    writeln!(s, "# {title}").unwrap();
    if let Some(m) = mtllib {
        writeln!(s, "mtllib {m}").unwrap();
    }
    let (mut v0, mut t0, mut n0) = (0, 0, 0);
    let mut index: HashMap<&str, usize> = HashMap::new();
    for m in meshes {
        let next = index.len();
        let mi = *index.entry(&m.shape.name).or_insert(next);
        let suffix = if m.lod == 0 {
            String::new()
        } else {
            format!("_LOD{}", m.lod)
        };
        writeln!(s, "o mesh{mi}_{}{suffix}\ns off", obj_name(&m.shape.name)).unwrap();
        let material = mtllib
            .and(model.materials.get(m.shape.material as usize))
            .map(|x| obj_name(&x.name));
        for p in m.positions {
            writeln!(s, "v {:.6} {:.6} {:.6}", p[0], p[1], p[2]).unwrap();
        }
        if let Some(uvs) = m.uvs {
            // OBJ's V = 0 is the bottom row of the image; FMDL's is the top.
            for t in uvs {
                writeln!(s, "vt {:.6} {:.6}", t[0], 1.0 - t[1]).unwrap();
            }
        }
        if let Some(normals) = m.normals {
            for n in normals {
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                let len = if len == 0.0 { 1.0 } else { len };
                writeln!(
                    s,
                    "vn {:.6} {:.6} {:.6}",
                    n[0] / len,
                    n[1] / len,
                    n[2] / len
                )
                .unwrap();
            }
        }
        let vref = |i: u32| {
            let i = i as usize + 1;
            match (m.uvs.is_some(), m.normals.is_some()) {
                (true, true) => format!("{}/{}/{}", v0 + i, t0 + i, n0 + i),
                (true, false) => format!("{}/{}", v0 + i, t0 + i),
                (false, true) => format!("{}//{}", v0 + i, n0 + i),
                (false, false) => format!("{}", v0 + i),
            }
        };
        for (si, &(first, count)) in m.submeshes.iter().enumerate() {
            writeln!(s, "g {}_s{si}", obj_name(&m.shape.name)).unwrap();
            if let Some(mat) = &material {
                writeln!(s, "usemtl {mat}").unwrap();
            }
            for f in &m.faces[first..first + count] {
                writeln!(s, "f {} {} {}", vref(f[0]), vref(f[1]), vref(f[2])).unwrap();
            }
        }
        v0 += m.positions.len();
        t0 += m.uvs.map_or(0, <[_]>::len);
        n0 += m.normals.map_or(0, <[_]>::len);
    }
    s
}

/// Splits `_rgh0` / `Stone_Rgh` / `Noise_Gn2` into a lowercase key and an
/// optional number: `("rgh", Some(0))`, `("rgh", None)`, `("gn", Some(2))`.
fn split_key(s: &str) -> (String, Option<u32>) {
    let tail = s.rsplit('_').next().unwrap_or(s);
    let letters = tail.trim_end_matches(|c: char| c.is_ascii_digit());
    (
        letters.to_ascii_lowercase(),
        tail[letters.len()..].parse().ok(),
    )
}

/// How well a texture suffix (`alb`, `thc`, `emc`) fits a slot key (`a`,
/// `th`, `ec`): 3 same name, 2 prefix, 1 same letters in order, 0 none.
fn affinity(slot: &str, texture: &str) -> u8 {
    let alias = match slot {
        "a" => "alb",
        "n" => "nrm",
        "mt" => "mtl",
        _ => slot,
    };
    if slot.is_empty() {
        0
    } else if texture == alias || texture == slot {
        3
    } else if slot.len() < 2 || texture.as_bytes()[0] != slot.as_bytes()[0] {
        0
    } else if texture.starts_with(slot) {
        2
    } else {
        let mut rest = texture.chars();
        u8::from(slot.chars().all(|c| rest.any(|t| t == c)))
    }
}

/// Pairs sampler slots with texture names.
///
/// Slots are sorted by texture set (`_a0, _n0, _rgh0, _a1, ...`) and
/// references by type (`Alb, Alb, Nrm, ...`), so pairing by index mixes
/// them up. Each slot instead ranks the textures of its family (`_a` ->
/// `_Alb`, `_th` -> `_Thc`, `_ec` -> `_Emc`): best name match first, then
/// the same number (`_gn2` -> `_Gn2`), then the set-th one of its kind
/// (`_a1` -> the second `_Alb`). Slots are matched so that as many as
/// possible get a texture of their family; slots left over (`bake0`, ...)
/// take the unused textures in reference order.
pub fn pair_slots(m: &Material) -> Vec<(String, String)> {
    let slots: Vec<_> = m.samplers.iter().map(|s| split_key(s)).collect();
    let textures: Vec<_> = m.textures.iter().map(|t| split_key(t)).collect();
    // Position of each texture among the textures with the same suffix.
    let rank: Vec<usize> = (0..textures.len())
        .map(|i| (0..i).filter(|&j| textures[j].0 == textures[i].0).count())
        .collect();
    let prefs: Vec<Vec<usize>> = slots
        .iter()
        .map(|(key, set)| {
            let mut c: Vec<usize> = (0..textures.len())
                .filter(|&i| affinity(key, &textures[i].0) > 0)
                .collect();
            c.sort_by_key(|&i| {
                let (tkey, tnum) = &textures[i];
                let numbered = tnum.is_some() && tnum == set;
                let distance = rank[i].abs_diff(set.unwrap_or(0) as usize);
                (
                    std::cmp::Reverse(affinity(key, tkey)),
                    !numbered,
                    distance,
                    i,
                )
            });
            c
        })
        .collect();

    // Augmenting-path bipartite matching (Kuhn), slots in shader order.
    fn assign(
        s: usize,
        prefs: &[Vec<usize>],
        owner: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for &t in &prefs[s] {
            if !seen[t] {
                seen[t] = true;
                if owner[t].is_none_or(|o| assign(o, prefs, owner, seen)) {
                    owner[t] = Some(s);
                    return true;
                }
            }
        }
        false
    }
    // A numbered texture (`Noise_Gn2`) belongs to the slot with that number.
    let mut owner = vec![None; textures.len()];
    let mut prefs = prefs;
    for (s, (_, set)) in slots.iter().enumerate() {
        let exact = prefs[s]
            .iter()
            .copied()
            .find(|&t| owner[t].is_none() && textures[t].1.is_some() && textures[t].1 == *set);
        if let Some(t) = exact {
            owner[t] = Some(s);
            prefs[s] = vec![t];
        }
    }
    for (s, p) in prefs.iter_mut().enumerate() {
        p.retain(|&t| owner[t].is_none_or(|o| o == s));
    }
    let fixed: Vec<bool> = (0..slots.len()).map(|s| owner.contains(&Some(s))).collect();
    for s in (0..slots.len()).filter(|&s| !fixed[s]) {
        assign(s, &prefs, &mut owner, &mut vec![false; textures.len()]);
    }
    let mut pick = vec![None; slots.len()];
    for (t, o) in owner.iter().enumerate() {
        if let Some(s) = *o {
            pick[s] = Some(t);
        }
    }
    let mut free = (0..textures.len()).filter(|&t| owner[t].is_none());
    for p in pick.iter_mut().filter(|p| p.is_none()) {
        *p = free.next();
    }
    m.samplers
        .iter()
        .zip(pick)
        .filter_map(|(s, p)| Some((s.clone(), m.textures[p?].clone())))
        .collect()
}

/// Replacement diffuse map of a material in the MTL: a composed texture
/// (`diffuse`, a PNG name without extension, also used as the alpha map
/// when `alpha`), or fully transparent when `diffuse` is `None`. `tint`
/// becomes `Kd` (it multiplies the map).
#[derive(Debug, Clone, Default)]
pub struct MtlOverride {
    pub diffuse: Option<String>,
    pub alpha: bool,
    pub tint: Option<[f32; 3]>,
}

/// Wavefront MTL. Albedo, normal, roughness and specular of the first
/// texture set become `map_Kd`, `map_bump`, `map_Pr` and `map_Ps`
/// (textures are expected as `<name>.png`); every other slot is listed as
/// a comment, since MTL cannot blend a second set or describe the rest.
pub fn to_mtl(model: &Model) -> String {
    to_mtl_with(model, "", &[])
}

/// MTL with texture paths prefixed by `prefix` (e.g. `dir/`) and the
/// diffuse maps of some materials replaced (indexed like the materials).
pub fn to_mtl_with(model: &Model, prefix: &str, overrides: &[Option<MtlOverride>]) -> String {
    const MAPS: [(&str, &str, &str); 4] = [
        ("a", "alb", "map_Kd"),
        ("n", "nrm", "map_bump"),
        ("rgh", "rgh", "map_Pr"),
        ("s", "", "map_Ps"),
    ];
    let mut s = String::from("# Materials; textures are referenced by name as <texture>.png\n");
    for (i, m) in model.materials.iter().enumerate() {
        writeln!(s, "newmtl {}", obj_name(&m.name)).unwrap();
        let over = overrides.get(i).and_then(Option::as_ref);
        match over {
            Some(MtlOverride {
                diffuse: Some(t),
                alpha,
                tint,
            }) => {
                if let Some([r, g, b]) = tint {
                    writeln!(s, "Kd {r:.4} {g:.4} {b:.4}").unwrap();
                }
                writeln!(s, "map_Kd {prefix}{t}.png").unwrap();
                if *alpha {
                    writeln!(s, "map_d {prefix}{t}.png").unwrap();
                }
            }
            Some(MtlOverride { diffuse: None, .. }) => writeln!(s, "d 0.0").unwrap(),
            None => {}
        }
        let first_set = |key: &str| {
            m.samplers
                .iter()
                .map(|x| split_key(x))
                .filter(|(k, _)| k == key)
                .filter_map(|(_, n)| n)
                .min()
        };
        let mut written = Vec::new();
        for (slot, tex) in pair_slots(m) {
            let (key, set) = split_key(&slot);
            let map = MAPS.iter().find(|(k, want, _)| {
                slot.starts_with('_')
                    && *k == key
                    && set == first_set(k)
                    && (want.is_empty() || split_key(&tex).0 == *want)
            });
            let line = match map {
                Some((_, _, "map_Kd")) if over.is_some() => format!("# {slot}: {tex}"),
                Some((_, _, directive)) => format!("{directive} {prefix}{tex}.png"),
                None => format!("# {slot}: {tex}"),
            };
            if !written.contains(&line) {
                writeln!(s, "{line}").unwrap();
                written.push(line);
            }
        }
        if m.samplers.is_empty() {
            for t in &m.textures {
                writeln!(s, "# texture: {t}").unwrap();
            }
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(samplers: &[&str], textures: &[&str]) -> Material {
        Material {
            name: "m".into(),
            samplers: samplers.iter().map(|s| s.to_string()).collect(),
            textures: textures.iter().map(|s| s.to_string()).collect(),
            params: Vec::new(),
            shader: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn pairs_two_texture_sets() {
        let m = mat(
            &["_a0", "_n0", "_rgh0", "_a1", "_n1", "_rgh1", "bake0"],
            &[
                "Stone_Alb",
                "Moss_Alb",
                "Stone_Nrm",
                "Moss_Nrm",
                "Stone_Rgh",
                "Moss_Rgh",
                "CmnTex_BakeDefault",
            ],
        );
        let p: HashMap<_, _> = pair_slots(&m).into_iter().collect();
        assert_eq!(p["_a1"], "Moss_Alb");
        assert_eq!(p["_n0"], "Stone_Nrm");
        assert_eq!(p["bake0"], "CmnTex_BakeDefault");
    }

    #[test]
    fn pairs_by_suffix_not_order() {
        // Mt_Boots from Player_Adult: AO before Gn3 in the references.
        let m = mat(
            &["_a0", "_n0", "_rgh0", "_gn3", "_ao0"],
            &["B_Alb", "B_Nrm", "B_Rgh", "B_AO", "B_Gn3"],
        );
        let p: HashMap<_, _> = pair_slots(&m).into_iter().collect();
        assert_eq!(p["_gn3"], "B_Gn3");
        assert_eq!(p["_ao0"], "B_AO");
    }

    #[test]
    fn pairs_numbered_and_prefixed_suffixes() {
        let m = mat(
            &["_a0", "_gn0", "_gn2", "_trs0", "_th0"],
            &["X_Alb", "Noise_Gn2", "X_Thc", "X_Trs", "Glass_Hdr"],
        );
        let p: HashMap<_, _> = pair_slots(&m).into_iter().collect();
        assert_eq!(p["_gn2"], "Noise_Gn2");
        assert_eq!(p["_gn0"], "Glass_Hdr");
        assert_eq!(p["_trs0"], "X_Trs");
        assert_eq!(p["_th0"], "X_Thc");
    }

    #[test]
    fn matching_keeps_every_family() {
        // `_em` fits both, `_ec` only `_Emc`.
        let m = mat(&["_em0", "_ec0", "_mt0"], &["X_Emc", "X_Emm", "X_Mtl"]);
        let p: HashMap<_, _> = pair_slots(&m).into_iter().collect();
        assert_eq!(p["_em0"], "X_Emm");
        assert_eq!(p["_ec0"], "X_Emc");
        assert_eq!(p["_mt0"], "X_Mtl");
    }

    #[test]
    fn snorm_edges() {
        assert_eq!(snorm10(511), 1.0);
        assert_eq!(snorm10(513), -1.0);
        assert_eq!(snorm2(1), 1.0);
        assert_eq!(snorm2(2), -1.0);
    }
}

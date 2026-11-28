//! Phive physics files (`.bphsh` shapes, `.bphsc` static compounds,
//! `.bphnm` navmeshes): Havok tagfiles behind a small `Phive` header,
//! turned into triangle meshes.
//!
//! * `hknpMeshShape`: geometry sections of at most 256 vertices. Each
//!   vertex is three u16 added to the section's `sectionOffset` (i32) and
//!   scaled by `vertexConversionUtil.bitScale16Inv`; sections whose offset
//!   is `i32::MAX` store plain f32 triples instead. Primitives are four u8
//!   indices: a quad (a, b, c, d) or a triangle when c == d.
//! * `hknpCompoundShape`: instances (rotation quaternion, translation,
//!   scale, relative pointer to a child shape), possibly nested.
//! * Convex shapes (box, cylinder, capsule, convex polytope): their
//!   `hknpConvexHull` (f32 vertices, faces as runs of u8 indices).
//! * `hkaiNavMesh`: polygons of edges whose `a` is a vertex index.
//!
//! Surface materials: every `Phive` header (+0xC tagfile, +0x10
//! material table, +0x14 collision-filter table, +0x1C/+0x20/+0x24
//! their sizes) lists 16-byte [`Surface`] entries, padded with
//! `0xFFFFFFFF`. A mesh's `shapeTagTable` is sorted by primitive key
//! (`section << 9 | primitive << 1`) and gives the table index for every
//! primitive from that key up to the next entry; a final `0xFFFF` tag
//! closes it.
//!
//! Static compounds (`<Scene>[_X<i>_Z<j>].bphsc`) hold several compound
//! tagfiles in world space plus, for cells with ground, one mesh shape
//! with its own `Phive` header and a placement record before it.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::havok::Tag;

/// One shape's triangles, in the file's space.
#[derive(Debug, Clone, Default)]
pub struct Part {
    /// Havok class of the leaf shape (`hknpMeshShape`, `hknpBoxShape`...).
    pub kind: String,
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// Shape tag of each triangle (`u16::MAX` when the shape has none):
    /// an index into `surfaces`.
    pub tags: Vec<u16>,
    /// Material table of the `Phive` header the shape belongs to.
    pub surfaces: Vec<Surface>,
}

impl Part {
    /// Surface material of triangle `i`.
    pub fn surface(&self, i: usize) -> Option<&Surface> {
        self.surfaces.get(*self.tags.get(i)? as usize)
    }
}

/// Names of the material indices (OoT's executable, in enum order).
pub const MATERIAL_NAMES: [&str; 46] = [
    "Undefined",
    "Soil",
    "Grass",
    "Sand",
    "HeavySand",
    "Snow",
    "HeavySnow",
    "Stone",
    "StoneSlip",
    "StoneNoSlip",
    "Metal",
    "MetalSlip",
    "MetalNoSlip",
    "WireNet",
    "Wood",
    "Ice",
    "Cloth",
    "Glass",
    "Bone",
    "Rope",
    "Character",
    "Ragdoll",
    "Meat",
    "Vegetable",
    "Bomb",
    "MagicBall",
    "Barrier",
    "AirWall",
    "Water",
    "HotWater",
    "IceWater",
    "Lava",
    "Bog",
    "ContaminatedWater",
    "Gas",
    "InvalidateRestartPos",
    "HorseSpeedLimit",
    "ForbidDynamicCuttingAreaForHugeCharacter",
    "ForbidHorseReturnToSafePosByClimate",
    "WaterSlip",
    "HorseDeleteImmediatelyOnDeath",
    "DropItem",
    "Skulltula",
    "PoisonBog",
    "WoodSlip",
    "IceNoSlip",
];

/// Name of a material index (`material<n>` when unknown).
pub fn material_name(id: u32) -> String {
    MATERIAL_NAMES
        .get(id as usize)
        .map_or_else(|| format!("material{id}"), |s| (*s).to_string())
}

/// One entry of a `Phive` material table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Surface {
    /// Game material index ([`material_name`]).
    pub material: u32,
    /// Sub-material or variation.
    pub variant: u32,
    /// Flag words (0x200 is common on terrain-like surfaces).
    pub flags: [u32; 2],
}

/// Material table of the `Phive` header at `header`.
pub fn surfaces(d: &[u8], header: usize) -> Vec<Surface> {
    let u =
        |o: usize| -> Option<u32> { Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?)) };
    let (Some(off), Some(size)) = (u(header + 0x10), u(header + 0x20)) else {
        return Vec::new();
    };
    let base = header + off as usize;
    (0..size as usize / 16)
        .map_while(|k| {
            let e = base + k * 16;
            let s = Surface {
                material: u(e)?,
                variant: u(e + 4)?,
                flags: [u(e + 8)?, u(e + 12)?],
            };
            (s.material != u32::MAX).then_some(s)
        })
        .collect()
}

/// `Phive` header right before the tagfile at `tag_start`, if any.
fn header_of(d: &[u8], tag_start: usize) -> Option<usize> {
    let header = (tag_start.saturating_sub(0x100)..tag_start)
        .rev()
        .find(|&h| d[h..].starts_with(b"Phive\0"))?;
    let tag_off = u32::from_le_bytes(d.get(header + 0xC..header + 0x10)?.try_into().ok()?);
    (header + tag_off as usize == tag_start).then_some(header)
}

/// Placement of a shape embedded in a static compound: its tagfile sits
/// behind its own `Phive` header (whose u32 at +0xC is the tagfile
/// offset), preceded by a 0x30-byte record with the scale (f32 x3 at 0)
/// and the translation (f32 x3 at 0x18).
fn embedded_transform(d: &[u8], tag_start: usize) -> Option<Xform> {
    let f = |o: usize| Some(f32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?));
    let header = header_of(d, tag_start).filter(|&h| h != 0)?;
    let r = header.checked_sub(0x30)?;
    let scale = [f(r)?, f(r + 4)?, f(r + 8)?];
    let pos = [f(r + 0x18)?, f(r + 0x1C)?, f(r + 0x20)?];
    let sane = scale.iter().all(|v| *v > 0.0 && *v < 1e3) && pos.iter().all(|v| v.abs() < 1e6);
    sane.then_some(Xform {
        rot: [0.0, 0.0, 0.0, 1.0],
        pos,
        scale,
    })
}

/// Every tagfile (`TAG0` section) in a file.
pub fn tagfiles(d: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut p = 4;
    while p + 12 <= d.len() {
        let Some(i) = d[p..].windows(4).position(|w| w == b"TAG0") else {
            break;
        };
        let s = p + i - 4;
        let size = (u32::from_be_bytes(d[s..s + 4].try_into().unwrap()) & 0x3FFF_FFFF) as usize;
        if d.get(s + 12..s + 16) == Some(b"SDKV") && s + size <= d.len() && size > 16 {
            out.push(&d[s..s + size]);
            p = s + size + 4;
        } else {
            p += i + 1;
        }
    }
    out
}

#[derive(Clone, Copy)]
struct Xform {
    rot: [f32; 4],
    pos: [f32; 3],
    scale: [f32; 3],
}

impl Xform {
    const ID: Xform = Xform {
        rot: [0.0, 0.0, 0.0, 1.0],
        pos: [0.0; 3],
        scale: [1.0; 3],
    };

    fn apply(&self, v: [f32; 3]) -> [f32; 3] {
        let v = [
            v[0] * self.scale[0],
            v[1] * self.scale[1],
            v[2] * self.scale[2],
        ];
        let [x, y, z, w] = self.rot;
        // v + 2w(q × v) + 2 q × (q × v)
        let c1 = [
            y * v[2] - z * v[1],
            z * v[0] - x * v[2],
            x * v[1] - y * v[0],
        ];
        let c2 = [
            y * c1[2] - z * c1[1],
            z * c1[0] - x * c1[2],
            x * c1[1] - y * c1[0],
        ];
        [0, 1, 2].map(|k| v[k] + 2.0 * (w * c1[k] + c2[k]) + self.pos[k])
    }

    /// `self` applied after `inner`.
    fn then(&self, inner: &Xform) -> Xform {
        let (a, b) = (self.rot, inner.rot);
        let rot = [
            a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
            a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
            a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
            a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
        ];
        // Non-uniform scale under rotation is approximated per axis.
        let scale = [0, 1, 2].map(|k| self.scale[k] * inner.scale[k]);
        Xform {
            rot,
            pos: self.apply(inner.pos),
            scale,
        }
    }
}

struct Ctx<'t, 'a> {
    tag: &'t Tag<'a>,
    /// Item offset -> type index.
    objects: HashMap<usize, usize>,
    parts: Vec<Part>,
}

fn need<T>(v: Option<T>, what: &'static str) -> Result<T> {
    v.ok_or(Error::Format(what))
}

impl Ctx<'_, '_> {
    fn f3(&self, o: usize) -> Result<[f32; 3]> {
        let t = self.tag;
        Ok([
            need(t.f32(o), "short vector")?,
            need(t.f32(o + 4), "short vector")?,
            need(t.f32(o + 8), "short vector")?,
        ])
    }

    fn field(&self, ty: &str, f: &str) -> Result<usize> {
        self.tag
            .field(ty, f)
            .ok_or(Error::Format("unknown Havok field"))
    }

    fn push(&mut self, kind: &str, x: &Xform, pos: Vec<[f32; 3]>, tris: Vec<[u32; 3]>) {
        let tags = vec![u16::MAX; tris.len()];
        self.push_tagged(kind, x, pos, tris, tags);
    }

    fn push_tagged(
        &mut self,
        kind: &str,
        x: &Xform,
        pos: Vec<[f32; 3]>,
        tris: Vec<[u32; 3]>,
        tags: Vec<u16>,
    ) {
        if tris.is_empty() {
            return;
        }
        let positions = pos.into_iter().map(|v| x.apply(v)).collect();
        self.parts.push(Part {
            kind: kind.to_string(),
            positions,
            triangles: tris,
            tags,
            surfaces: Vec::new(),
        });
    }

    /// `(primitive key, shape tag)` pairs of a mesh shape, sorted by key.
    fn tag_table(&self, o: usize) -> Vec<(u32, u16)> {
        let t = self.tag;
        let Ok(f) = self.field("hknpMeshShape", "shapeTagTable") else {
            return Vec::new();
        };
        let Some((b, n)) = t.rel_view(o + f) else {
            return Vec::new();
        };
        let mut v: Vec<(u32, u16)> = (0..n)
            .filter_map(|k| Some((t.u64(b + k * 8)? as u32, t.u16(b + k * 8 + 4)?)))
            .collect();
        v.sort_by_key(|e| e.0);
        v
    }

    fn shape(&mut self, o: usize, x: &Xform, depth: usize) -> Result<()> {
        if depth > 8 {
            return Err(Error::Format("Havok shapes nested too deep"));
        }
        let ty = *need(self.objects.get(&o), "pointer to an unknown object")?;
        let kind = self.tag.type_name(ty).to_string();
        match kind.as_str() {
            "hknpMeshShape" => self.mesh(o, x),
            "hknpCompoundShape" => self.compound(o, x, depth),
            k if k.starts_with("hknp") && self.tag.field(k, "hull").is_some() => {
                self.convex(o, &kind, x)
            }
            _ => Ok(()),
        }
    }

    fn mesh(&mut self, o: usize, x: &Xform) -> Result<()> {
        let t = self.tag;
        let m = "hknpMeshShape";
        let inv = self.f3(o + self.field(m, "vertexConversionUtil")? + 16)?;
        let (gs, gn) = need(
            t.rel_view(o + self.field(m, "geometrySections")?),
            "sections",
        )?;
        let g = "hknpMeshShape::GeometrySection";
        let (f_prim, f_vb, f_off) = (
            self.field(g, "primitives")?,
            self.field(g, "vertexBuffer")?,
            self.field(g, "sectionOffset")?,
        );
        let stride = t
            .types
            .iter()
            .find(|ty| ty.name == g)
            .map_or(64, |ty| ty.size.max(1));
        let table = self.tag_table(o);
        let tag_of = |key: u32| {
            let i = table.partition_point(|e| e.0 <= key);
            i.checked_sub(1).map_or(u16::MAX, |i| table[i].1)
        };
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        let mut tags = Vec::new();
        for k in 0..gn {
            let s = gs + k * stride;
            let (vb, vn) = need(t.rel_view(s + f_vb), "vertex buffer")?;
            let (pb, pn) = need(t.rel_view(s + f_prim), "primitives")?;
            let so = [0, 4, 8].map(|i| t.i32(s + f_off + i).unwrap_or(0));
            let base = pos.len() as u32;
            if so[0] == i32::MAX {
                for v in 0..vn / 12 {
                    pos.push(self.f3(vb + v * 12)?);
                }
            } else {
                for v in 0..vn / 6 {
                    let q = [0, 2, 4].map(|i| t.u16(vb + v * 6 + i).unwrap_or(0));
                    pos.push([0, 1, 2].map(|j| (so[j] as f32 + f32::from(q[j])) * inv[j]));
                }
            }
            let count = pos.len() as u32 - base;
            let ids = need(t.data.get(pb..pb + pn * 4), "primitives out of range")?;
            for (pi, p) in ids.chunks_exact(4).enumerate() {
                let tag = tag_of(((k as u32) << 9) | ((pi as u32) << 1));
                let [a, b, c, d] = [p[0], p[1], p[2], p[3]].map(u32::from);
                for tri in [[a, b, c], [a, c, d]] {
                    if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                        continue;
                    }
                    if tri.iter().all(|&i| i < count) {
                        tris.push(tri.map(|i| base + i));
                        tags.push(tag);
                    }
                }
            }
        }
        self.push_tagged("hknpMeshShape", x, pos, tris, tags);
        Ok(())
    }

    fn compound(&mut self, o: usize, x: &Xform, depth: usize) -> Result<()> {
        let t = self.tag;
        let c = "hknpCompoundShape";
        let arr = o + self.field(c, "instances")?;
        let start = (arr as i64 + need(t.u64(arr), "instances")? as i64) as usize;
        let n = need(t.i32(arr + 8), "instances")?.max(0) as usize;
        let i = "hknpShapeInstance";
        let (f_rot, f_pos, f_scale, f_shape) = (
            self.field(i, "rotation")?,
            self.field(i, "translation")?,
            self.field(i, "scale")?,
            self.field(i, "shape")?,
        );
        for k in 0..n {
            let e = start + k * 64;
            let rel = need(t.u64(e + f_shape), "instance")? as i64;
            if rel == 0 {
                continue; // free-list slot
            }
            let r = self.f3(e + f_rot)?;
            let inst = Xform {
                rot: [r[0], r[1], r[2], need(t.f32(e + f_rot + 12), "rotation")?],
                pos: self.f3(e + f_pos)?,
                scale: self.f3(e + f_scale)?,
            };
            let target = (e as i64 + f_shape as i64 + rel) as usize;
            self.shape(target, &x.then(&inst), depth + 1)?;
        }
        Ok(())
    }

    fn convex(&mut self, o: usize, kind: &str, x: &Xform) -> Result<()> {
        let t = self.tag;
        let h = o + self.field(kind, "hull")?;
        let hull = "hknpConvexHull";
        let (vb, vn) = need(t.rel_view(h + self.field(hull, "vertices")?), "hull")?;
        let (fb, fnum) = need(t.rel_view(h + self.field(hull, "faces")?), "hull")?;
        let (ib, inum) = need(t.rel_view(h + self.field(hull, "indices")?), "hull")?;
        let pos = (0..vn)
            .map(|v| self.f3(vb + v * 12))
            .collect::<Result<Vec<_>>>()?;
        let idx = need(t.data.get(ib..ib + inum), "hull indices")?;
        let mut tris = Vec::new();
        for f in 0..fnum {
            let first = need(t.u16(fb + f * 4), "hull face")? as usize;
            let n = *need(t.data.get(fb + f * 4 + 2), "hull face")? as usize;
            let poly = need(idx.get(first..first + n), "hull face")?;
            for k in 1..n.saturating_sub(1) {
                let tri = [poly[0], poly[k], poly[k + 1]].map(u32::from);
                if tri.iter().all(|&i| (i as usize) < vn) {
                    tris.push(tri);
                }
            }
        }
        self.push(kind, x, pos, tris);
        Ok(())
    }

    fn navmesh(&mut self, o: usize) -> Result<()> {
        let t = self.tag;
        let nm = "hkaiNavMesh";
        let arr = |f: &str| -> Result<(usize, usize)> {
            let it = need(t.array(o + self.field(nm, f)?), "navmesh array")?;
            Ok((it.offset, it.count))
        };
        let (fo, fc) = arr("faces")?;
        let (eo, ec) = arr("edges")?;
        let (vo, vc) = arr("vertices")?;
        let size = |n: &str, d: usize| {
            t.types
                .iter()
                .find(|ty| ty.name == n)
                .map_or(d, |ty| ty.size.max(1))
        };
        let (fs, es) = (size("hkaiNavMesh::Face", 12), size("hkaiNavMesh::Edge", 24));
        let pos = (0..vc)
            .map(|v| self.f3(vo + v * 16))
            .collect::<Result<Vec<_>>>()?;
        let mut tris = Vec::new();
        for f in 0..fc {
            let start = need(t.i32(fo + f * fs), "navmesh face")?.max(0) as usize;
            let n = need(t.u16(fo + f * fs + 8), "navmesh face")? as usize;
            let poly: Vec<u32> = (start..(start + n).min(ec))
                .filter_map(|e| t.i32(eo + e * es).map(|a| a as u32))
                .collect();
            for k in 1..poly.len().saturating_sub(1) {
                let tri = [poly[0], poly[k], poly[k + 1]];
                if tri.iter().all(|&i| (i as usize) < vc) {
                    tris.push(tri);
                }
            }
        }
        self.push("hkaiNavMesh", &Xform::ID, pos, tris);
        Ok(())
    }
}

/// Triangle meshes of every shape or navmesh in one tagfile. Unknown root
/// classes give no parts.
pub fn parts(tag: &Tag) -> Result<Vec<Part>> {
    let objects = tag
        .items
        .iter()
        .skip(1)
        .rev()
        .map(|it| (it.offset, it.type_index))
        .collect();
    let mut cx = Ctx {
        tag,
        objects,
        parts: Vec::new(),
    };
    let Some((root, _)) = tag.root() else {
        return Ok(Vec::new());
    };
    if let Some(nav) = tag
        .items
        .iter()
        .find(|it| tag.type_name(it.type_index) == "hkaiNavMesh")
    {
        cx.navmesh(nav.offset)?;
    } else {
        cx.shape(root.offset, &Xform::ID, 0)?;
    }
    Ok(cx.parts)
}

/// Parts of every tagfile in a Phive file.
pub fn file_parts(data: &[u8]) -> Result<Vec<Part>> {
    let tags = tagfiles(data);
    if tags.is_empty() {
        // Empty compound cells are a bare `Phive` header.
        if data.starts_with(b"Phive\0") {
            return Ok(Vec::new());
        }
        return Err(Error::Format("no Havok tagfile in this file"));
    }
    let mut out = Vec::new();
    for t in tags {
        let mut p = parts(&Tag::parse(t)?)?;
        let start = t.as_ptr() as usize - data.as_ptr() as usize;
        let table = header_of(data, start).map_or(Vec::new(), |h| surfaces(data, h));
        for part in &mut p {
            part.surfaces.clone_from(&table);
        }
        if let Some(x) = embedded_transform(data, start) {
            for part in &mut p {
                for v in &mut part.positions {
                    *v = x.apply(*v);
                }
            }
        }
        out.extend(p);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_transform() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        // 90 degrees about Y, then translate.
        let x = Xform {
            rot: [0.0, s, 0.0, s],
            pos: [10.0, 0.0, 0.0],
            scale: [2.0, 2.0, 2.0],
        };
        let v = x.apply([1.0, 0.0, 0.0]);
        assert!((v[0] - 10.0).abs() < 1e-5 && (v[2] + 2.0).abs() < 1e-5);
        let twice = x.then(&x).apply([1.0, 0.0, 0.0]);
        assert!((twice[0] - 6.0).abs() < 1e-4 && (twice[2] + 20.0).abs() < 1e-4);
    }

    #[test]
    fn material_table() {
        let mut d = vec![0u8; 0x30];
        d[..6].copy_from_slice(b"Phive\0");
        d[0xC..0x10].copy_from_slice(&0x60u32.to_le_bytes());
        d[0x10..0x14].copy_from_slice(&0x30u32.to_le_bytes());
        d[0x20..0x24].copy_from_slice(&0x30u32.to_le_bytes());
        for e in [[7, 0, 0x200, 0], [14, 16, 0, 0x200], [u32::MAX; 4]] {
            d.extend(e.iter().flat_map(|v: &u32| v.to_le_bytes()));
        }
        let s = surfaces(&d, 0);
        assert_eq!(s.len(), 2);
        assert_eq!(
            s[1],
            Surface {
                material: 14,
                variant: 16,
                flags: [0, 0x200]
            }
        );
        assert_eq!(header_of(&d, 0x60), Some(0));
        let part = Part {
            triangles: vec![[0, 1, 2]; 3],
            tags: vec![1, u16::MAX, 5],
            surfaces: s,
            ..Default::default()
        };
        assert_eq!(part.surface(0).map(|s| s.material), Some(14));
        assert!(part.surface(1).is_none() && part.surface(2).is_none());
    }

    #[test]
    fn finds_tagfiles() {
        let mut d = b"Phive\0\x01\0".to_vec();
        d.extend_from_slice(&[0, 0, 0, 0x18]);
        d.extend_from_slice(b"TAG0");
        d.extend_from_slice(&[0x40, 0, 0, 0x10]);
        d.extend_from_slice(b"SDKV20250200");
        assert_eq!(tagfiles(&d).len(), 1);
        assert!(tagfiles(b"no tagfile here").is_empty());
    }
}

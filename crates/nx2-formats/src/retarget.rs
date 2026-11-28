//! Skeleton retargeting: puts the meshes of one BFRES model on the
//! skeleton of another, so a model can replace one whose skeleton the game
//! code and animations expect (e.g. an NPC as the player).
//!
//! The model file is patched in place, so every pointer keeps its slot and
//! the relocation table (`_RLT`) stays valid:
//!
//! - the bones (FSKL +0x10, 0x58 bytes each) become the other skeleton's,
//!   which must not have more bones; the bone dictionary is rebuilt;
//! - each bone of the model maps to the bone with the same name, else to
//!   its nearest ancestor that has one; the skinning matrix table
//!   (FSKL +0x18) is rebuilt without duplicates, with its inverse bind
//!   matrices (FSKL +0x20, 3x4 row-major), and the vertex matrix indices
//!   (`_i0`, `_i1`), shape bones (FSHP +0x54) and skin bone lists
//!   (FSHP +0x20, count at +0x58) are remapped;
//! - vertices are scaled to the new skeleton's size and moved by the
//!   offset between the joints of their bones, so each part follows the
//!   joint it is skinned to; rigid ones (skin count 0 or 1, stored in bone
//!   space) are re-expressed in the space of their new bone;
//! - the string pool is rebuilt in place with the new bone names (names
//!   only the old bones used are dropped), and every pointer to it is
//!   remapped.
//!
//! The relocation table: `"_RLT"`, u32 own offset, u32 section count, then
//! sections of 0x18 bytes (u64 pointer, u32 position, u32 size, u32 first
//! entry, u32 entry count) and entries of 8 bytes (u32 position, u16
//! struct count, u8 pointers per struct, u8 non-pointer words between
//! structs).

use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};
use crate::fmdl::{self, Skeleton};
use crate::math::Mat4;

fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    d.get(o..o + 2)
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Truncated { offset: o, len: 2 })
}
fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or(Error::Truncated { offset: o, len: 4 })
}
fn u64_at(d: &[u8], o: usize) -> Result<usize> {
    d.get(o..o + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()) as usize)
        .ok_or(Error::Truncated { offset: o, len: 8 })
}
fn put16(d: &mut [u8], o: usize, v: u16) {
    d[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(d: &mut [u8], o: usize, v: usize) {
    d[o..o + 8].copy_from_slice(&(v as u64).to_le_bytes());
}

/// One relocation section.
#[derive(Debug, Clone, Copy)]
pub struct RltSection {
    /// Offset of the section record in the file.
    pub record: usize,
    pub position: usize,
    pub size: usize,
}

/// The relocation table: its sections and every pointer slot.
#[derive(Debug, Clone)]
pub struct Relocations {
    pub sections: Vec<RltSection>,
    pub slots: Vec<usize>,
}

pub fn relocations(d: &[u8]) -> Result<Relocations> {
    let r = u32_at(d, 0x18)? as usize;
    if d.get(r..r + 4) != Some(b"_RLT") {
        return Err(Error::Format("BFRES: no relocation table"));
    }
    let n = u32_at(d, r + 8)? as usize;
    let mut sections = Vec::with_capacity(n);
    let mut entries = 0;
    for i in 0..n.min(64) {
        let o = r + 0x10 + 0x18 * i;
        sections.push(RltSection {
            record: o,
            position: u32_at(d, o + 8)? as usize,
            size: u32_at(d, o + 12)? as usize,
        });
        entries += u32_at(d, o + 20)? as usize;
    }
    let first = r + 0x10 + 0x18 * n;
    let mut slots = Vec::new();
    for i in 0..entries {
        let o = first + 8 * i;
        let mut p = u32_at(d, o)? as usize;
        let structs = u16_at(d, o + 4)?;
        let (count, skip) = (d[o + 6] as usize, d[o + 7] as usize);
        for _ in 0..structs {
            for _ in 0..count {
                if p + 8 > d.len() {
                    return Err(Error::Format("BFRES: relocation out of range"));
                }
                slots.push(p);
                p += 8;
            }
            p += 8 * skip;
        }
    }
    Ok(Relocations { sections, slots })
}

/// Bit `b` of a name as the dictionary sees it (bit 0 = lowest bit of the
/// last byte).
fn name_bit(name: &[u8], b: u32) -> bool {
    let i = (b >> 3) as usize;
    i < name.len() && name[name.len() - 1 - i] >> (b & 7) & 1 != 0
}

/// Nodes of a resource dictionary (a Patricia trie) for names inserted in
/// order: (reference bit, left, right), the root first.
pub fn dictionary(names: &[&[u8]]) -> Vec<(u32, u16, u16)> {
    // (bit, left, right, name)
    let mut nodes: Vec<(u32, usize, usize, &[u8])> = vec![(u32::MAX, 0, 0, b"")];
    let signed = |x: u32| x as i32;
    for &name in names {
        let (mut prev, mut cur) = (0, nodes[0].1);
        while signed(nodes[prev].0) < signed(nodes[cur].0) {
            prev = cur;
            cur = if name_bit(name, nodes[cur].0) {
                nodes[cur].2
            } else {
                nodes[cur].1
            };
        }
        let other = nodes[cur].3;
        let mut bit = 0;
        while bit < 8 * 4096 && name_bit(name, bit) == name_bit(other, bit) {
            bit += 1;
        }
        let (mut prev, mut cur) = (0, nodes[0].1);
        while signed(nodes[prev].0) < signed(nodes[cur].0) && nodes[cur].0 < bit {
            prev = cur;
            cur = if name_bit(name, nodes[cur].0) {
                nodes[cur].2
            } else {
                nodes[cur].1
            };
        }
        let n = nodes.len();
        let right = name_bit(name, bit);
        nodes.push((
            bit,
            if right { cur } else { n },
            if right { n } else { cur },
            name,
        ));
        if prev == 0 {
            nodes[0].1 = n;
        } else if name_bit(name, nodes[prev].0) {
            nodes[prev].2 = n;
        } else {
            nodes[prev].1 = n;
        }
    }
    nodes
        .into_iter()
        .map(|(b, l, r, _)| (b, l as u16, r as u16))
        .collect()
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Size factor applied to the meshes; `None` measures it from the two
    /// skeletons (height of the highest shared bone).
    pub scale: Option<f64>,
    /// Move each vertex by the offset between its old and new joints.
    pub align: bool,
    /// Materials to rename: (old name, new name). Game code may look a
    /// material up by name (Link's hair is `Mt_Hairs`).
    pub rename_materials: Vec<(String, String)>,
    /// Bones whose subtree moves as one block, scaled and placed to fit
    /// its joints to the new skeleton's (the head: faces differ in
    /// proportion, and per-bone offsets would tear them).
    pub parts: Vec<String>,
    /// Keep the model's skinned bones that the new skeleton lacks, added
    /// after its bones (no animation moves them; see [`bone_physics`]).
    pub keep_extra: bool,
    /// Bones of the model to keep too even when nothing is skinned to them
    /// (with `keep_extra`): e.g. the tips of a cloth's bone chains.
    pub keep_bones: Vec<String>,
    /// New model name: the file becomes `NAME.NAME.bfres` and its model
    /// `NAME`, so it does not replace the original (still used by others).
    pub name: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            scale: None,
            align: true,
            rename_materials: Vec::new(),
            parts: vec!["Head".into()],
            keep_extra: true,
            keep_bones: Vec::new(),
            name: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    pub scale: f64,
    pub bones: usize,
    /// Smooth and rigid skinning matrices after (and before) the change.
    pub matrices: (usize, usize),
    pub old_matrices: (usize, usize),
    /// Skinned bones missing from the new skeleton: (bone, bone used).
    pub fallbacks: Vec<(String, String)>,
    pub string_pool: (usize, usize),
    /// Parts fitted as a block: (bone, scale, RMS joint error).
    pub parts: Vec<(String, f64, f64)>,
    /// Bones kept from the model, parent first: (name, parent name).
    pub extra: Vec<(String, String)>,
    /// Bones of the model present in the result: (name, how their vertices
    /// moved (scale, then offset), their new world matrix). What a cloth of
    /// the model needs to follow (see [`crate::cloth::rebind`]).
    pub binds: Vec<(String, Mat4, Mat4)>,
}

/// Old string pool entries: (offset of the length, bytes).
pub(crate) fn pool_entries(d: &[u8], start: usize, count: usize) -> Result<Vec<(usize, Vec<u8>)>> {
    let mut p = start + 4;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let len = u16_at(d, p)? as usize;
        let b = d
            .get(p + 2..p + 2 + len)
            .ok_or(Error::Truncated { offset: p, len })?;
        out.push((p, b.to_vec()));
        p = (p + 2 + len + 2) & !1;
    }
    Ok(out)
}

fn translation(m: &Mat4) -> [f64; 3] {
    [m.0[12], m.0[13], m.0[14]]
}

/// Inserts zeroed bytes at file positions (sorted, distinct), moving what
/// follows: every relocated pointer and slot, the relocation table, the
/// header offsets and the `_STR` block's distance to `_RLT`. `extend` gives
/// relocation entries (by position) whose struct count changes, for runs
/// that an insertion at their end lengthens.
pub(crate) fn insert_space(
    d: &[u8],
    inserts: &[(usize, usize)],
    extend: &[(usize, u16)],
) -> Result<Vec<u8>> {
    let rel = relocations(d)?;
    let shift = |v: usize| -> usize {
        v + inserts
            .iter()
            .filter(|&&(p, _)| p <= v)
            .map(|&(_, n)| n)
            .sum::<usize>()
    };
    let shift_end = |v: usize| -> usize {
        v + inserts
            .iter()
            .filter(|&&(p, _)| p < v)
            .map(|&(_, n)| n)
            .sum::<usize>()
    };
    let mut out = Vec::with_capacity(d.len() + inserts.iter().map(|i| i.1).sum::<usize>());
    let mut at = 0;
    for &(p, n) in inserts {
        out.extend_from_slice(&d[at..p]);
        out.resize(out.len() + n, 0);
        at = p;
    }
    out.extend_from_slice(&d[at..]);
    for &s in &rel.slots {
        let v = u64_at(d, s)?;
        if v != 0 {
            put64(&mut out, shift(s), shift(v));
        }
    }
    let r = u32_at(d, 0x18)? as usize;
    let r2 = shift(r);
    put32(&mut out, 0x18, r2 as u32);
    put32(&mut out, r2 + 4, r2 as u32);
    let len = out.len() as u32;
    put32(&mut out, 0x1C, len);
    let name = u32_at(d, 0x10)? as usize;
    put32(&mut out, 0x10, shift(name) as u32);
    for sec in &rel.sections {
        let rec = shift(sec.record);
        let (pos, end) = (shift(sec.position), shift_end(sec.position + sec.size));
        put32(&mut out, rec + 8, pos as u32);
        put32(&mut out, rec + 12, (end - pos) as u32);
    }
    let n = u32_at(d, r + 8)? as usize;
    let first = r + 0x10 + 0x18 * n;
    let entries: usize = (0..n)
        .map(|i| u32_at(d, r + 0x10 + 0x18 * i + 20).map(|c| c as usize))
        .sum::<Result<usize>>()?;
    for i in 0..entries {
        let o = first + 8 * i;
        let pos = u32_at(d, o)? as usize;
        let mut structs = u16_at(d, o + 4)?;
        let stride = 8 * (d[o + 6] as usize + d[o + 7] as usize);
        if let Some(&(_, c)) = extend.iter().find(|e| e.0 == pos) {
            structs = c;
        } else {
            let end = pos + stride * structs as usize;
            if inserts.iter().any(|&(p, _)| p > pos && p < end) {
                return Err(Error::Format("retarget: insertion inside a relocation run"));
            }
        }
        let o2 = shift(o);
        put32(&mut out, o2, shift(pos) as u32);
        put16(&mut out, o2 + 4, structs);
    }
    // The first block (`_STR`): its low 16 bits in the header, its
    // distance to the relocation table.
    if let Ok(pool) = u64_at(d, 0xD0) {
        let block = pool.wrapping_sub(0x14);
        if d.get(block..block + 4) == Some(b"_STR") {
            let b2 = shift(block);
            if u16_at(d, 0x16)? as usize == block & 0xFFFF {
                put16(&mut out, 0x16, b2 as u16);
            }
            if u32_at(d, block + 8)? as usize == r - block {
                put32(&mut out, b2 + 8, (r2 - b2) as u32);
            }
        }
    }
    Ok(out)
}

/// Makes room in the skeleton for `bones` bones (bone array and bone
/// dictionary), plus `pool_room` free bytes after the string pool, keeping
/// the data after it aligned to 0x1000. The bone count is unchanged.
fn grow_skeleton(d: &[u8], bones: usize, pool_room: usize) -> Result<Vec<u8>> {
    let fm = d
        .windows(4)
        .position(|w| w == b"FMDL")
        .ok_or(Error::Format("BFRES without a model (no FMDL)"))?;
    let sk = u64_at(d, fm + 0x18)?;
    let n = u16_at(d, sk + 0x38)? as usize;
    let bones_at = u64_at(d, sk + 0x10)?;
    let dict = u64_at(d, sk + 8)?;
    let dict_n = u32_at(d, dict + 4)? as usize;
    let pool = u64_at(d, 0xD0)?;
    let block = pool - 0x14;
    if d.get(block..block + 4) != Some(b"_STR") {
        return Err(Error::Format("retarget: string pool not found"));
    }
    let entries = pool_entries(d, pool, u32_at(d, block + 0x10)? as usize)?;
    let pool_end = entries
        .last()
        .map_or(pool + 4, |(p, b)| (p + 2 + b.len() + 2) & !1);
    if !(bones_at < dict && dict < pool) || dict_n != n {
        return Err(Error::Format("retarget: unexpected skeleton layout"));
    }
    let extra = bones - n;
    let a = (bones_at + 0x58 * n, 0x58 * extra);
    let b = (dict + 8 + 0x10 * (n + 1), 0x10 * extra);
    let total = (a.1 + b.1 + pool_room).div_ceil(0x1000) * 0x1000;
    let c = (pool_end, total - a.1 - b.1);
    insert_space(
        d,
        &[a, b, c],
        &[(bones_at, bones as u16), (dict + 0x10, (bones + 1) as u16)],
    )
}

/// Names of the spring presets that [`bone_physics`] adds: loose ones by
/// depth in a chain of loose bones (root, second, rest), and a stiff one.
pub const LOOSE_SPRINGS: [&str; 3] = [
    "Nx2_Spring_Loose_1",
    "Nx2_Spring_Loose_2",
    "Nx2_Spring_Loose_3",
];
pub const STIFF_SPRING: &str = "Nx2_Spring_Stiff";

/// Whether a bone name looks like hair, cloth or another hanging part.
pub fn is_loose(name: &str) -> bool {
    const LOOSE: [&str; 21] = [
        "hair", "braid", "tail", "cloth", "skirt", "cape", "cloak", "ribbon", "scarf", "belt",
        "sleeve", "string", "chain", "ear", "fur", "hood", "hem", "mant", "tassel", "feather",
        "robe",
    ];
    let n = name.to_ascii_lowercase();
    LOOSE.iter().any(|k| n.contains(k))
}

/// Adds inertial springs (`BoneRotateInertialLimitParams`, the engine's
/// jiggle bones) for the given bones to a Phive BoneModifierParam
/// document: hair and cloth swing, other bones only a little. `bones` are
/// (name, parent name). Each spring adds up along a chain, so bones deeper
/// in a chain of loose bones get tighter limits; twist (Y) stays small.
/// Bones already listed in `BoneModifierSet` are left as they are.
pub fn bone_physics(doc: &mut crate::byml::Document, bones: &[(String, String)]) -> Result<usize> {
    use crate::byml::Value;
    // Ranges like the game's own springs (Impa's thighs, hanging leaves):
    // stiffness 150-500, translational inertia 0.5-1, limits 5-30 degrees.
    let spring = |limit: f32, twist: f32, stiffness: f32, damping: f32, trans: f32, speed: f32| {
        let f = Value::Float;
        let mut m = Vec::new();
        for axis in ["X", "Y", "Z"] {
            let limit = if axis == "Y" { twist } else { limit };
            m.push((format!("AngleLimitMax{axis}"), f(limit)));
            m.push((format!("AngleLimitMin{axis}"), f(-limit)));
            m.push((format!("AngleLimit{axis}"), Value::Bool(true)));
        }
        m.push(("AngleDiffMax".into(), f(limit * 1.5)));
        m.push((
            "Damping".into(),
            Value::Map(
                ["X", "Y", "Z"]
                    .map(|a| (a.to_string(), f(damping)))
                    .to_vec(),
            ),
        ));
        m.push(("DefaultOn".into(), Value::Bool(true)));
        m.push(("OffTime".into(), f(1.0 / 30.0)));
        m.push(("Stiffness".into(), f(stiffness)));
        m.push(("UseTrans".into(), Value::Bool(true)));
        m.push(("TransRate".into(), f(trans)));
        m.push(("SpeedMax".into(), f(speed)));
        m.push(("InertiaWhenDeceleration".into(), Value::Bool(true)));
        m.sort_by(|a, b| a.0.cmp(&b.0));
        Value::Map(m)
    };
    let Value::Map(root) = &mut doc.root else {
        return Err(Error::Format("BoneModifierParam: root is not a map"));
    };
    let get = |root: &mut Vec<(String, Value)>, key: &str, empty: Value| -> usize {
        match root.iter().position(|(k, _)| k == key) {
            Some(i) => i,
            None => {
                root.push((key.to_string(), empty));
                root.len() - 1
            }
        }
    };
    let pi = get(
        root,
        "BoneRotateInertialLimitParams",
        Value::Map(Vec::new()),
    );
    if let Value::Map(params) = &mut root[pi].1 {
        // Drop presets from older nx2 versions too.
        params.retain(|(k, _)| !k.starts_with("Nx2_Spring_"));
        for (name, v) in [
            // Hair and cloth: soft, the tips nearly as free as the root
            // (tight tips made the whole chain look rigid), and damped like
            // the game's springs (0.25-2) so they settle instead of bouncing.
            (LOOSE_SPRINGS[0], spring(35.0, 7.0, 100.0, 0.5, 0.8, 450.0)),
            (LOOSE_SPRINGS[1], spring(28.0, 5.0, 120.0, 0.5, 0.8, 450.0)),
            (LOOSE_SPRINGS[2], spring(22.0, 4.0, 140.0, 0.5, 0.8, 450.0)),
            (STIFF_SPRING, spring(8.0, 2.0, 400.0, 0.1, 0.5, 360.0)),
        ] {
            params.push((name.to_string(), v));
        }
        params.sort_by(|a, b| a.0.cmp(&b.0));
    } else {
        return Err(Error::Format(
            "BoneModifierParam: BoneRotateInertialLimitParams is not a map",
        ));
    }
    let si = get(root, "BoneModifierSet", Value::Array(Vec::new()));
    let Value::Array(set) = &mut root[si].1 else {
        return Err(Error::Format(
            "BoneModifierParam: BoneModifierSet is not a list",
        ));
    };
    set.retain(|e| {
        !modifier_names(e)
            .iter()
            .any(|n| n.starts_with("Nx2_Spring_"))
    });
    let listed: HashSet<String> = set
        .iter()
        .filter_map(|e| match e {
            Value::Map(m) => m
                .iter()
                .find(|(k, _)| k == "BoneName")
                .and_then(|(_, v)| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }),
            _ => None,
        })
        .collect();
    // Facial bones would only twitch.
    const FACE: [&str; 9] = [
        "eye", "brow", "lid", "lip", "mouth", "cheek", "nose", "jaw", "tongue",
    ];
    let parent: HashMap<&str, &str> = bones
        .iter()
        .map(|(b, p)| (b.as_str(), p.as_str()))
        .collect();
    // Loose ancestors among `bones`, up to the first one that is not.
    let depth = |start: &str| {
        let mut b: &str = start;
        let mut d = 0;
        while let Some(&p) = parent.get(b) {
            if !is_loose(p) || !parent.contains_key(p) {
                break;
            }
            d += 1;
            b = p;
        }
        d
    };
    let mut added = 0;
    for (bone, _) in bones {
        let lower = bone.to_ascii_lowercase();
        if listed.contains(bone) || FACE.iter().any(|k| lower.contains(k)) {
            continue;
        }
        let preset = if is_loose(bone) {
            LOOSE_SPRINGS[depth(bone).min(2)]
        } else {
            STIFF_SPRING
        };
        set.push(Value::Map(vec![
            ("AllowRoot".into(), Value::Bool(false)),
            (
                "BoneModifierName".into(),
                Value::Array(vec![Value::String(preset.into())]),
            ),
            ("BoneName".into(), Value::String(bone.clone())),
            ("IsForProgrammer".into(), Value::Bool(false)),
        ]));
        added += 1;
    }
    Ok(added)
}

/// `BoneModifierName` entries of one `BoneModifierSet` item.
fn modifier_names(e: &crate::byml::Value) -> Vec<String> {
    use crate::byml::Value;
    let Value::Map(m) = e else { return Vec::new() };
    match m.iter().find(|(k, _)| k == "BoneModifierName") {
        Some((_, Value::Array(a))) => a
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Skinned bones of `model` with no bone of the same name in `skeleton`,
/// plus their ancestors up to a shared bone; parents before children.
fn extra_bones(model: &Skeleton, skeleton: &Skeleton, wanted: &[String]) -> Vec<usize> {
    let names: HashSet<&str> = skeleton.bones.iter().map(|b| b.name.as_str()).collect();
    let n = model.bones.len();
    let parent = |b: usize| model.bones[b].parent.map(usize::from).filter(|&p| p < n);
    let mut keep = HashSet::new();
    let named = (0..n).filter(|&b| wanted.iter().any(|w| *w == model.bones[b].name));
    let seeds: Vec<usize> = model
        .matrix_bones
        .iter()
        .map(|&b| b as usize)
        .chain(named)
        .collect();
    for b in seeds {
        let mut c = b;
        for _ in 0..1024 {
            if c >= n || names.contains(model.bones[c].name.as_str()) || !keep.insert(c) {
                break;
            }
            match parent(c) {
                Some(p) => c = p,
                None => break,
            }
        }
    }
    let depth = |mut b: usize| {
        let mut d = 0;
        while let Some(p) = parent(b) {
            b = p;
            d += 1;
            if d > 1024 {
                break;
            }
        }
        d
    };
    let mut v: Vec<usize> = keep.into_iter().collect();
    v.sort_by_key(|&b| (depth(b), b));
    v
}

/// Rotation of an affine matrix (columns normalized).
pub(crate) fn rotation_of(m: &Mat4) -> crate::math::Quat {
    let c = |k: usize| {
        let v = [m.0[4 * k], m.0[4 * k + 1], m.0[4 * k + 2]];
        let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
        v.map(|x| x / n)
    };
    // r[row][col]
    let (x, y, z) = (c(0), c(1), c(2));
    let r = [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]];
    let tr = r[0][0] + r[1][1] + r[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [
            (r[2][1] - r[1][2]) / s,
            (r[0][2] - r[2][0]) / s,
            (r[1][0] - r[0][1]) / s,
            0.25 * s,
        ]
    } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
        let s = (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt() * 2.0;
        [
            0.25 * s,
            (r[0][1] + r[1][0]) / s,
            (r[0][2] + r[2][0]) / s,
            (r[2][1] - r[1][2]) / s,
        ]
    } else if r[1][1] > r[2][2] {
        let s = (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt() * 2.0;
        [
            (r[0][1] + r[1][0]) / s,
            0.25 * s,
            (r[1][2] + r[2][1]) / s,
            (r[0][2] - r[2][0]) / s,
        ]
    } else {
        let s = (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt() * 2.0;
        [
            (r[0][2] + r[2][0]) / s,
            (r[1][2] + r[2][1]) / s,
            0.25 * s,
            (r[1][0] - r[0][1]) / s,
        ]
    };
    crate::math::Quat(q).normalized()
}

/// Euler XYZ angles (R = Rz * Ry * Rx) of an affine matrix's rotation.
fn euler_xyz(m: &Mat4) -> [f64; 3] {
    let r = Mat4::from_trs([0.0; 3], rotation_of(m), [1.0; 3]).0;
    // element (row, col) = r[col * 4 + row]
    let sy = (-r[2]).clamp(-1.0, 1.0);
    let y = sy.asin();
    if sy.abs() < 0.999_999 {
        [r[6].atan2(r[10]), y, r[1].atan2(r[0])]
    } else {
        [(-r[9]).atan2(r[5]), y, 0.0]
    }
}

/// Highest bone (model-space Y) among the given ones.
fn height(world: &[Mat4], bones: impl Iterator<Item = usize>) -> f64 {
    bones.map(|b| world[b].0[13]).fold(0.0, f64::max)
}

/// Puts the meshes of `model` (a BFRES with a model) on the skeleton of
/// `skeleton` (another one).
pub fn retarget(original: &[u8], skeleton: &[u8], opts: &Options) -> Result<(Vec<u8>, Report)> {
    let l = fmdl::parse(skeleton)?;
    let ls: &Skeleton = &l.skeleton;
    let nl = ls.bones.len();
    let (ng, extra_list) = {
        let g0 = fmdl::parse(original)?;
        let extra = if opts.keep_extra {
            extra_bones(&g0.skeleton, ls, &opts.keep_bones)
        } else {
            Vec::new()
        };
        (g0.skeleton.bones.len(), extra)
    };
    if ng == 0 || nl == 0 {
        return Err(Error::Format("retarget: both models need a skeleton"));
    }
    let ne = nl + extra_list.len();
    // Room for more bones (and their names) when the new skeleton is larger.
    let expanded;
    let model = if ne > ng {
        let pool_room: usize = ls.bones.iter().map(|b| b.name.len() + 4).sum::<usize>()
            + opts
                .rename_materials
                .iter()
                .map(|(_, n)| n.len() + 4)
                .sum::<usize>()
            + opts.name.as_ref().map_or(0, |n| 3 * n.len() + 8);
        expanded = grow_skeleton(original, ne, pool_room)?;
        &expanded[..]
    } else {
        original
    };
    let cap = ng.max(ne);
    let g = fmdl::parse(model)?;
    let gs: &Skeleton = &g.skeleton;
    let (fm, layout) = fmdl::shape_layout(model)?;
    let (fm_l, _) = fmdl::shape_layout(skeleton)?;
    let sk = u64_at(model, fm + 0x18)?;
    let skl = u64_at(skeleton, fm_l + 0x18)?;
    let rel = relocations(model)?;
    let mut renames: HashMap<&[u8], &[u8]> = opts
        .rename_materials
        .iter()
        .map(|(a, b)| (a.as_bytes(), b.as_bytes()))
        .collect();
    // Model rename: the file name (`project.model`) and the model's own.
    let old_model = {
        let p = u64_at(model, fm + 8)?;
        let len = u16_at(model, p)? as usize;
        model
            .get(p + 2..p + 2 + len)
            .ok_or(Error::Truncated { offset: p, len })?
            .to_vec()
    };
    let old_file = {
        let p = u64_at(model, 0x20)?;
        let len = u16_at(model, p)? as usize;
        model
            .get(p + 2..p + 2 + len)
            .ok_or(Error::Truncated { offset: p, len })?
            .to_vec()
    };
    let new_file = opts.name.as_ref().map(|n| format!("{n}.{n}"));
    if let (Some(n), Some(f)) = (&opts.name, &new_file) {
        if n.is_empty() || n.contains(['/', '.']) {
            return Err(Error::Invalid(format!("retarget: bad model name {n:?}")));
        }
        renames.insert(&old_model, n.as_bytes());
        renames.insert(&old_file, f.as_bytes());
    }
    for (from, _) in &opts.rename_materials {
        if !g.materials.iter().any(|m| &m.name == from) {
            return Err(Error::Invalid(format!(
                "retarget: no material named {from}"
            )));
        }
    }
    let mut out = model.to_vec();

    // Bone mapping: same name, else the nearest ancestor with one.
    let by_name: HashMap<&str, usize> = ls
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    let mut target = vec![0usize; ng];
    let mut anchor = vec![0usize; ng];
    for b in 0..ng {
        let mut c = b;
        for _ in 0..1024 {
            if let Some(&t) = by_name.get(gs.bones[c].name.as_str()) {
                target[b] = t;
                anchor[b] = c;
                break;
            }
            match gs.bones[c].parent {
                Some(p) if (p as usize) < ng => c = p as usize,
                _ => {
                    anchor[b] = c;
                    break;
                }
            }
        }
    }
    let gw = gs.world();
    let lw = ls.world();
    let shared: Vec<usize> = (0..ng)
        .filter(|&b| by_name.contains_key(gs.bones[b].name.as_str()))
        .collect();
    let scale = opts.scale.unwrap_or_else(|| {
        let hg = height(&gw, shared.iter().copied());
        let hl = height(&lw, shared.iter().map(|&b| target[b]));
        if hg > 1e-6 && hl > 1e-6 {
            hl / hg
        } else {
            1.0
        }
    });
    let mut offset: Vec<[f64; 3]> = (0..ng)
        .map(|b| {
            if !opts.align {
                return [0.0; 3];
            }
            let (t, a) = (translation(&lw[target[b]]), translation(&gw[anchor[b]]));
            std::array::from_fn(|k| t[k] - scale * a[k])
        })
        .collect();
    // Parts moved as one block (scale and offset fitted to their joints),
    // so their inside keeps its shape.
    let mut bone_scale = vec![scale; ng];
    let mut parts = Vec::new();
    for name in &opts.parts {
        let Some(root) = gs.bones.iter().position(|b| &b.name == name) else {
            continue;
        };
        let inside = |mut b: usize| -> bool {
            for _ in 0..1024 {
                if b == root {
                    return true;
                }
                match gs.bones[b].parent {
                    Some(p) if (p as usize) < ng => b = p as usize,
                    _ => return false,
                }
            }
            false
        };
        let members: Vec<usize> = (0..ng).filter(|&b| inside(b)).collect();
        let pairs: Vec<([f64; 3], [f64; 3])> = members
            .iter()
            .filter(|&&b| anchor[b] == b && by_name.contains_key(gs.bones[b].name.as_str()))
            .map(|&b| (translation(&gw[b]), translation(&lw[target[b]])))
            .collect();
        if pairs.len() < 2 || !opts.align {
            continue;
        }
        let n = pairs.len() as f64;
        type Pair = ([f64; 3], [f64; 3]);
        let mean = |f: fn(&Pair) -> [f64; 3]| -> [f64; 3] {
            let mut m = [0.0; 3];
            for p in &pairs {
                let v = f(p);
                for k in 0..3 {
                    m[k] += v[k] / n;
                }
            }
            m
        };
        let (pm, qm) = (mean(|p| p.0), mean(|p| p.1));
        let (mut num, mut den) = (0.0, 0.0);
        for (p, q) in &pairs {
            for k in 0..3 {
                num += (p[k] - pm[k]) * (q[k] - qm[k]);
                den += (p[k] - pm[k]).powi(2);
            }
        }
        let ps = if den > 1e-12 && num > 0.0 {
            num / den
        } else {
            scale
        };
        let pt: [f64; 3] = std::array::from_fn(|k| qm[k] - ps * pm[k]);
        let rms = (pairs
            .iter()
            .map(|(p, q)| {
                (0..3)
                    .map(|k| (ps * p[k] + pt[k] - q[k]).powi(2))
                    .sum::<f64>()
            })
            .sum::<f64>()
            / n)
            .sqrt();
        for &b in &members {
            bone_scale[b] = ps;
            offset[b] = pt;
        }
        parts.push((name.clone(), ps, rms));
    }

    // Kept bones: placed like the vertices they move, parented to their
    // parent's new bone; bones without a name of their own follow the
    // nearest kept or shared ancestor.
    let new_index: HashMap<usize, usize> = extra_list
        .iter()
        .enumerate()
        .map(|(k, &b)| (b, nl + k))
        .collect();
    let mut ew = lw.clone();
    let mut extra_parent = Vec::with_capacity(extra_list.len());
    let mut extra_local = Vec::with_capacity(extra_list.len());
    for &b in &extra_list {
        let pi = match gs.bones[b].parent.map(usize::from).filter(|&p| p < ng) {
            Some(p) => new_index.get(&p).copied().unwrap_or(target[p]),
            None => 0,
        };
        let t = translation(&gw[b]);
        let pos = std::array::from_fn(|k| bone_scale[b] * t[k] + offset[b][k]);
        let w = Mat4::from_trs(pos, rotation_of(&gw[b]), [1.0; 3]);
        extra_local.push(ew[pi].inverse().unwrap_or(Mat4::IDENTITY).mul(&w));
        extra_parent.push(pi);
        ew.push(w);
    }
    let binds: Vec<(String, Mat4, Mat4)> = (0..ng)
        .filter_map(|b| {
            let name = &gs.bones[b].name;
            let i = by_name
                .get(name.as_str())
                .or_else(|| new_index.get(&b))
                .copied()?;
            let k = bone_scale[b];
            let map = Mat4::from_trs(offset[b], crate::math::Quat::IDENTITY, [k; 3]);
            Some((name.clone(), map, ew[i]))
        })
        .collect();
    for b in 0..ng {
        if by_name.contains_key(gs.bones[b].name.as_str()) {
            continue;
        }
        let mut c = b;
        for _ in 0..1024 {
            if let Some(&i) = new_index.get(&c) {
                target[b] = i;
                break;
            }
            match gs.bones[c].parent.map(usize::from) {
                Some(p) if p < ng && !by_name.contains_key(gs.bones[p].name.as_str()) => c = p,
                _ => break,
            }
        }
    }
    let enames: Vec<&str> = ls
        .bones
        .iter()
        .map(|b| b.name.as_str())
        .chain(extra_list.iter().map(|&b| gs.bones[b].name.as_str()))
        .collect();

    // Skinning matrices without duplicates.
    let old_smooth = gs.smooth_count;
    let old_total = gs.matrix_bones.len();
    let mut smooth: Vec<usize> = Vec::new();
    let mut rigid: Vec<usize> = Vec::new();
    let mut remap = vec![(false, 0usize); old_total];
    for (k, &b) in gs.matrix_bones.iter().enumerate() {
        let a = target.get(b as usize).copied().unwrap_or(0);
        let is_rigid = k >= old_smooth;
        let list = if is_rigid { &mut rigid } else { &mut smooth };
        let i = list.iter().position(|&x| x == a).unwrap_or_else(|| {
            list.push(a);
            list.len() - 1
        });
        remap[k] = (is_rigid, i);
    }
    let matrix = |k: usize| -> Option<usize> {
        remap
            .get(k)
            .map(|&(r, i)| if r { smooth.len() + i } else { i })
    };
    let mut fallbacks: Vec<(String, String)> = Vec::new();
    let mut used = HashSet::new();
    for &b in &gs.matrix_bones {
        let b = b as usize;
        if b < ng && anchor[b] != b && !new_index.contains_key(&b) && used.insert(b) {
            fallbacks.push((gs.bones[b].name.clone(), enames[target[b]].to_string()));
        }
    }

    // Vertices.
    for (shape, (p, attrs)) in g.shapes.iter().zip(&layout) {
        if !shape.cluster_faces.is_empty() {
            return Err(Error::Unsupported(format!(
                "retarget: clustered shape {}",
                shape.name
            )));
        }
        let attr = |n: &str| attrs.iter().find(|a| a.name == n);
        let bone_rigid = shape.skin_count <= 1;
        let influences = |v: usize| -> Vec<(usize, f64)> {
            if shape.skin_count == 0 {
                return vec![((shape.bone as usize).min(ng - 1), 1.0)];
            }
            let (Some(ix), Some(w)) = (&shape.indices, &shape.weights) else {
                return Vec::new();
            };
            let used = (shape.skin_count as usize).clamp(1, fmdl::MAX_INFLUENCES);
            (0..used)
                .filter(|&k| w[v][k] > 0.0 || k == 0)
                .filter_map(|k| Some((gs.matrix_bone(ix[v][k])?, f64::from(w[v][k]))))
                .collect()
        };
        let inverses: Vec<Option<Mat4>> = ew.iter().map(Mat4::inverse).collect();
        if let (Some(pos), Some(loc)) = (&shape.positions, attr("_p0")) {
            for (v, x) in pos.iter().enumerate().take(loc.count) {
                let inf = influences(v);
                let wsum: f64 = inf.iter().map(|i| i.1).sum();
                let mut q = if wsum > 0.0 {
                    [0.0; 3]
                } else {
                    [scale * x[0], scale * x[1], scale * x[2]]
                };
                for &(b, w) in &inf {
                    let w = w / wsum;
                    for k in 0..3 {
                        q[k] += w * bone_scale[b] * x[k];
                    }
                    for k in 0..3 {
                        q[k] += w * offset[b][k];
                    }
                }
                if bone_rigid {
                    if let Some(Some(inv)) = inf.first().map(|&(b, _)| inverses[target[b]]) {
                        q = inv.transform_point(q);
                    }
                }
                fmdl::write_value(
                    &mut out,
                    loc.at + v * loc.stride,
                    loc.code,
                    [q[0], q[1], q[2], x[3]],
                )
                .ok_or(Error::Unsupported(format!(
                    "retarget: position format {:#x}",
                    loc.code
                )))?;
            }
        }
        if bone_rigid {
            for (data, name) in [(&shape.normals, "_n0"), (&shape.tangents, "_t0")] {
                let (Some(data), Some(loc)) = (data, attr(name)) else {
                    continue;
                };
                for (v, x) in data.iter().enumerate().take(loc.count) {
                    let Some(Some(inv)) = influences(v).first().map(|&(b, _)| inverses[target[b]])
                    else {
                        continue;
                    };
                    let n = inv.transform_vector([x[0], x[1], x[2]]);
                    fmdl::write_value(
                        &mut out,
                        loc.at + v * loc.stride,
                        loc.code,
                        [n[0], n[1], n[2], x[3]],
                    )
                    .ok_or(Error::Unsupported(format!(
                        "retarget: {name} format {:#x}",
                        loc.code
                    )))?;
                }
            }
        }
        for loc in attrs.iter().filter(|a| a.name == "_i0" || a.name == "_i1") {
            for v in 0..loc.count {
                let at = loc.at + v * loc.stride;
                let Some(ix) = fmdl::read_value(model, at, loc.code) else {
                    return Err(Error::Unsupported(format!(
                        "retarget: index format {:#x}",
                        loc.code
                    )));
                };
                let ix = ix.map(|i| matrix(i as usize).map_or(i, |m| m as f64));
                fmdl::write_value(&mut out, at, loc.code, ix);
            }
        }
        // Shape bone and skin bone list.
        let p = *p;
        let bone = u16_at(model, p + 0x54)? as usize;
        put16(
            &mut out,
            p + 0x54,
            target.get(bone).copied().unwrap_or(0) as u16,
        );
        let count = u16_at(model, p + 0x58)? as usize;
        let list = u64_at(model, p + 0x20)?;
        if list != 0 && count > 0 {
            let mut bones: Vec<u16> = (0..count)
                .map(|k| {
                    u16_at(model, list + 2 * k)
                        .map(|b| target.get(b as usize).copied().unwrap_or(0) as u16)
                })
                .collect::<Result<_>>()?;
            bones.sort_unstable();
            bones.dedup();
            for k in 0..count {
                put16(&mut out, list + 2 * k, bones.get(k).copied().unwrap_or(0));
            }
            put16(&mut out, p + 0x58, bones.len() as u16);
        }
    }

    // String pool: keep what other pointers use, add the new bone names.
    let bones_at = u64_at(model, sk + 0x10)?;
    let dict = u64_at(model, sk + 8)?;
    let dict_count = u32_at(model, dict + 4)? as usize;
    let pool = u64_at(model, 0xD0)?;
    let block = pool - 0x14;
    if model.get(block..block + 4) != Some(b"_STR") {
        return Err(Error::Format("retarget: string pool not found"));
    }
    let entries = pool_entries(model, pool, u32_at(model, block + 0x10)? as usize)?;
    let old_end = entries
        .last()
        .map_or(pool + 4, |(p, b)| (p + 2 + b.len() + 2) & !1);
    let rewritten: HashSet<usize> = (0..cap)
        .map(|i| bones_at + 0x58 * i)
        .chain((0..=dict_count.max(cap)).map(|j| dict + 8 + 0x10 * j + 8))
        .collect();
    let in_pool = |v: usize| v >= pool && v < old_end;
    let entry_of = |v: usize| -> Option<usize> {
        let i = entries.partition_point(|(p, _)| *p <= v);
        (i > 0).then(|| i - 1)
    };
    let mut keep = vec![false; entries.len()];
    let name_at = u32_at(model, 0x10)? as usize;
    let mut refs: Vec<usize> = rel
        .slots
        .iter()
        .filter(|s| !rewritten.contains(s))
        .filter_map(|&s| u64_at(model, s).ok())
        .filter(|&v| in_pool(v) && v >= pool + 4)
        .collect();
    refs.push(name_at);
    for &v in &refs {
        if let Some(e) = entry_of(v) {
            keep[e] = true;
        }
    }
    let wanted: HashSet<&[u8]> = enames.iter().map(|n| n.as_bytes()).collect();
    let mut new_strings: Vec<Vec<u8>> = Vec::new();
    let mut new_of_old = vec![usize::MAX; entries.len()];
    for (i, (_, s)) in entries.iter().enumerate() {
        if keep[i] || wanted.contains(s.as_slice()) {
            new_of_old[i] = new_strings.len();
            let s = renames.get(s.as_slice()).map_or(s.as_slice(), |n| n);
            new_strings.push(s.to_vec());
        }
    }
    let mut present: HashSet<Vec<u8>> = new_strings.iter().cloned().collect();
    for n in &enames {
        if present.insert(n.as_bytes().to_vec()) {
            new_strings.push(n.as_bytes().to_vec());
        }
    }
    let mut addr = Vec::with_capacity(new_strings.len());
    let mut bytes = vec![0u8; 4];
    for s in &new_strings {
        addr.push(pool + bytes.len());
        bytes.extend_from_slice(&(s.len() as u16).to_le_bytes());
        bytes.extend_from_slice(s);
        bytes.push(0);
        if bytes.len() % 2 == 1 {
            bytes.push(0);
        }
    }
    let new_end = pool + bytes.len();
    let limit = rel
        .sections
        .iter()
        .map(|s| s.position)
        .filter(|&p| p > pool)
        .min()
        .unwrap_or(old_end)
        .min(if g.has_data {
            u64_at(model, fm + 0x80)?
        } else {
            usize::MAX
        });
    if new_end > limit {
        return Err(Error::Unsupported(format!(
            "retarget: the new string pool needs {} bytes and has room for {}",
            bytes.len(),
            limit - pool
        )));
    }
    let addr_of: HashMap<&[u8], usize> = new_strings
        .iter()
        .zip(&addr)
        .map(|(s, &a)| (s.as_slice(), a))
        .collect();
    let remap_ptr = |v: usize| -> Option<usize> {
        let e = entry_of(v)?;
        let n = new_of_old[e];
        (n != usize::MAX).then(|| addr[n] + (v - entries[e].0))
    };
    for &s in rel.slots.iter().filter(|s| !rewritten.contains(s)) {
        let v = u64_at(model, s)?;
        if in_pool(v) {
            let nv = if v < pool + 4 {
                pool
            } else {
                remap_ptr(v).unwrap_or(pool)
            };
            put64(&mut out, s, nv);
        }
    }
    if let Some(v) = remap_ptr(name_at) {
        put32(&mut out, 0x10, v as u32);
    }
    out[pool..old_end.max(new_end)].fill(0);
    out[pool..new_end].copy_from_slice(&bytes);
    put32(&mut out, block + 0x10, new_strings.len() as u32);
    put32(&mut out, 0xD8, (new_end - block) as u32);
    for sec in &rel.sections {
        if sec.position <= pool && sec.position + sec.size == old_end {
            put32(&mut out, sec.record + 12, (new_end - sec.position) as u32);
        }
    }
    let name_ptr = |n: &str| addr_of.get(n.as_bytes()).copied().unwrap_or(pool);

    // Bones.
    let bones_l = u64_at(skeleton, skl + 0x10)?;
    for i in 0..cap {
        let o = bones_at + 0x58 * i;
        if let Some(bone) = ls.bones.get(i) {
            let src = bones_l + 0x58 * i;
            out[o..o + 0x58].copy_from_slice(skeleton.get(src..src + 0x58).ok_or(
                Error::Truncated {
                    offset: src,
                    len: 0x58,
                },
            )?);
            for k in [8, 0x10, 0x18] {
                put64(&mut out, o + k, 0);
            }
            put16(&mut out, o + 0x2A, 0);
            let s = smooth.iter().position(|&a| a == i);
            let r = rigid.iter().position(|&a| a == i).map(|r| smooth.len() + r);
            put16(&mut out, o + 0x24, s.map_or(0xFFFF, |s| s as u16));
            put16(&mut out, o + 0x26, r.map_or(0xFFFF, |r| r as u16));
            put64(&mut out, o, name_ptr(&bone.name));
        } else if let Some(&b) = extra_list.get(i - nl) {
            let k = i - nl;
            // Flags from the nearest shared ancestor, without the
            // zero-rotation and zero-translation hints.
            let mut base = extra_parent[k];
            while base >= nl {
                base = extra_parent[base - nl];
            }
            let src = bones_l + 0x58 * base;
            out[o..o + 0x58].copy_from_slice(skeleton.get(src..src + 0x58).ok_or(
                Error::Truncated {
                    offset: src,
                    len: 0x58,
                },
            )?);
            for k in [8, 0x10, 0x18] {
                put64(&mut out, o + k, 0);
            }
            put16(&mut out, o + 0x2A, 0);
            let flags = u32_at(skeleton, src + 0x2C)? & !0x0C00_0000;
            put32(&mut out, o + 0x2C, flags);
            put16(&mut out, o + 0x20, i as u16);
            put16(&mut out, o + 0x22, extra_parent[k] as u16);
            let s = smooth.iter().position(|&a| a == i);
            let r = rigid.iter().position(|&a| a == i).map(|r| smooth.len() + r);
            put16(&mut out, o + 0x24, s.map_or(0xFFFF, |s| s as u16));
            put16(&mut out, o + 0x26, r.map_or(0xFFFF, |r| r as u16));
            let local = &extra_local[k];
            let q = rotation_of(local);
            let rot = if ls.euler {
                let e = euler_xyz(local);
                [e[0], e[1], e[2], 1.0]
            } else {
                q.0
            };
            for (j, v) in [1.0, 1.0, 1.0].iter().chain(&rot).enumerate() {
                put32(&mut out, o + 0x30 + 4 * j, (*v as f32).to_bits());
            }
            for (j, v) in translation(local).iter().enumerate() {
                put32(&mut out, o + 0x4C + 4 * j, (*v as f32).to_bits());
            }
            put64(&mut out, o, name_ptr(gs.bones[b].name.as_str()));
        } else {
            put64(&mut out, o, pool);
        }
    }
    let flags = u32_at(model, sk + 4)? & !0x3000 | u32_at(skeleton, skl + 4)? & 0x3000;
    put32(&mut out, sk + 4, flags);
    put16(&mut out, sk + 0x38, ne as u16);
    put16(&mut out, sk + 0x3A, smooth.len() as u16);
    put16(&mut out, sk + 0x3C, rigid.len() as u16);

    // Matrix table and inverse binds.
    let table = u64_at(model, sk + 0x18)?;
    for k in 0..old_total {
        let b = smooth.iter().chain(&rigid).nth(k).copied().unwrap_or(0);
        put16(&mut out, table + 2 * k, b as u16);
    }
    let inv_at = u64_at(model, sk + 0x20)?;
    let inv_l = u64_at(skeleton, skl + 0x20)?;
    if inv_at != 0 {
        out[inv_at..inv_at + 48 * old_smooth].fill(0);
        for (k, &a) in smooth.iter().enumerate() {
            let dst = inv_at + 48 * k;
            if let (Some(m), true) = (ls.bones.get(a).and_then(|b| b.smooth_matrix), inv_l != 0) {
                let src = inv_l + 48 * m as usize;
                out[dst..dst + 48].copy_from_slice(skeleton.get(src..src + 48).ok_or(
                    Error::Truncated {
                        offset: src,
                        len: 48,
                    },
                )?);
            } else {
                let inv = ew[a].inverse().unwrap_or(Mat4::IDENTITY);
                for r in 0..3 {
                    for c in 0..4 {
                        let v = inv.0[c * 4 + r] as f32;
                        put32(&mut out, dst + 4 * (4 * r + c), v.to_bits());
                    }
                }
            }
        }
    }

    // Bone dictionary.
    let names: Vec<&[u8]> = enames.iter().map(|n| n.as_bytes()).collect();
    let nodes = dictionary(&names);
    for j in 0..=dict_count.max(cap) {
        let e = dict + 8 + 0x10 * j;
        let (bit, left, right) = nodes.get(j).copied().unwrap_or((u32::MAX, 0, 0));
        put32(&mut out, e, bit);
        put16(&mut out, e + 4, left);
        put16(&mut out, e + 6, right);
        let name = if j == 0 || j > ne {
            pool
        } else {
            name_ptr(enames[j - 1])
        };
        put64(&mut out, e + 8, name);
    }
    put32(&mut out, dict + 4, ne as u32);

    // Material dictionary, when names changed.
    if !opts.rename_materials.is_empty() {
        let mdict = u64_at(model, fm + 0x40)?;
        let n = u32_at(model, mdict + 4)? as usize;
        let names = (1..=n)
            .map(|j| {
                let p = u64_at(model, mdict + 8 + 0x10 * j + 8)?;
                let len = u16_at(model, p)? as usize;
                let name = model
                    .get(p + 2..p + 2 + len)
                    .ok_or(Error::Truncated { offset: p, len })?;
                Ok(renames.get(name).copied().unwrap_or(name))
            })
            .collect::<Result<Vec<&[u8]>>>()?;
        for (j, (bit, left, right)) in dictionary(&names).into_iter().enumerate() {
            let e = mdict + 8 + 0x10 * j;
            put32(&mut out, e, bit);
            put16(&mut out, e + 4, left);
            put16(&mut out, e + 6, right);
        }
    }

    // Model dictionary, when the model is renamed.
    if let Some(n) = &opts.name {
        let mdict = u64_at(model, 0x30)?;
        if mdict != 0 && u32_at(model, mdict + 4)? == 1 {
            for (j, (bit, left, right)) in dictionary(&[n.as_bytes()]).into_iter().enumerate() {
                let e = mdict + 8 + 0x10 * j;
                put32(&mut out, e, bit);
                put16(&mut out, e + 4, left);
                put16(&mut out, e + 6, right);
            }
        }
    }

    Ok((
        out,
        Report {
            scale,
            bones: ne,
            matrices: (smooth.len(), rigid.len()),
            old_matrices: (old_smooth, old_total - old_smooth),
            fallbacks,
            string_pool: (bytes.len(), limit - pool),
            parts,
            extra: extra_list
                .iter()
                .zip(&extra_parent)
                .map(|(&b, &p)| (gs.bones[b].name.clone(), enames[p].to_string()))
                .collect(),
            binds,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_round_trip() {
        use crate::math::Quat;
        for (x, y, z) in [
            (0.3, -0.7, 1.9),
            (0.0, 0.0, 0.0),
            (-2.5, 0.2, -0.4),
            (3.0, 1.2, 0.1),
        ] {
            let q = Quat::from_euler_xyz(x, y, z);
            let m = Mat4::from_trs([1.0, 2.0, 3.0], q, [1.0; 3]);
            let q2 = rotation_of(&m);
            assert!(q.dot(&q2).abs() > 0.999_999, "{x} {y} {z}");
            let e = euler_xyz(&m);
            let q3 = Quat::from_euler_xyz(e[0], e[1], e[2]);
            assert!(q.dot(&q3).abs() > 0.999_999, "{x} {y} {z}: {e:?}");
        }
    }

    #[test]
    fn bone_physics_adds_springs() {
        let mut doc = crate::byml::from_yaml(
            "BoneModifierSet:\n  - BoneName: Head\n    BoneModifierName: [Head_Keep]\nBoneRotateInertialLimitParams: {}\n",
        )
        .unwrap();
        let b = |n: &str, p: &str| (n.to_string(), p.to_string());
        let bones = [
            b("Ph_Hair_A", "Head"),
            b("Ph_Hair_B", "Ph_Hair_A"),
            b("Ph_Hair_C", "Ph_Hair_B"),
            b("Ph_Hair_D", "Ph_Hair_C"),
            b("Head", "Neck"),
            b("Ph_Mask", "Head"),
            b("Eyebrow", "Head"),
        ];
        assert_eq!(bone_physics(&mut doc, &bones).unwrap(), 5);
        // Running it again replaces the springs instead of adding more.
        assert_eq!(bone_physics(&mut doc, &bones).unwrap(), 5);
        let y = crate::byml::to_yaml(&doc);
        assert_eq!(y.matches("BoneName:").count(), 6);
        for (bone, preset) in [
            ("Ph_Hair_A", LOOSE_SPRINGS[0]),
            ("Ph_Hair_B", LOOSE_SPRINGS[1]),
            ("Ph_Hair_D", LOOSE_SPRINGS[2]),
            ("Ph_Mask", STIFF_SPRING),
        ] {
            let at = y.find(&format!("BoneName: {bone}\n")).unwrap();
            let item = &y[y[..at].rfind("- ").unwrap()..at];
            assert!(item.contains(preset), "{bone}: {item}");
        }
    }

    #[test]
    fn dictionary_finds_every_name() {
        let names: Vec<&[u8]> = vec![b"Root", b"Spine_1", b"Head", b"Arm_1_L", b"Arm_1_R", b"A"];
        let nodes = dictionary(&names);
        assert_eq!(nodes.len(), names.len() + 1);
        assert_eq!(nodes[0].0, u32::MAX);
        for (i, name) in names.iter().enumerate() {
            let (mut prev, mut cur) = (0usize, nodes[0].1 as usize);
            while (nodes[prev].0 as i32) < (nodes[cur].0 as i32) {
                prev = cur;
                cur = if name_bit(name, nodes[cur].0) {
                    nodes[cur].2
                } else {
                    nodes[cur].1
                } as usize;
            }
            assert_eq!(cur, i + 1, "{}", String::from_utf8_lossy(name));
        }
    }
}

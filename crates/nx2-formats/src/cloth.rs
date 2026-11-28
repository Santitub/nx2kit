//! Edits of Havok cloth files (`.bphcl`): giving a cloth the collidables
//! of another one, e.g. the player's shield and sword for an NPC's hair.
//!
//! Each simulated cloth (`hclSimClothData`) collides with the collidables
//! listed in `perInstanceCollidables`; each follows a bone of the cloth's
//! transform set (`collidableTransformMap`: bone index and an offset
//! matrix), and every particle has a bit per collidable in
//! `staticCollisionMasks` (bit 31 is set on all particles that collide).
//! A copied collidable is attached to the nearest of its bone's ancestors
//! that the target skeleton has, with the offset carried through the
//! source skeleton's reference pose.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::havok_write::{Tagfile, ITEM_ARRAY};
use crate::math::{Mat4, Quat};

/// What [`add_collidables`] did.
#[derive(Debug, Default)]
pub struct Added {
    /// Collidables copied.
    pub collidables: Vec<String>,
    /// (collidable, simulated meshes it was added to).
    pub per_collidable: Vec<(String, usize)>,
    /// Collidables already in the target, or that could not be placed.
    pub skipped: Vec<(String, String)>,
}

/// Offset and type of a dotted field path in type `t`.
fn find(tf: &Tagfile, t: usize, path: &str) -> Result<(usize, usize)> {
    let tag = tf.tag();
    let (mut off, mut ty) = (0, t);
    for part in path.split('.') {
        let f = tag
            .all_fields(ty)
            .into_iter()
            .find(|f| f.name == part)
            .ok_or_else(|| Error::Invalid(format!("no field {path} in {}", tf.types[t].name)))?;
        off += f.offset;
        ty = f.type_index;
    }
    Ok((off, ty))
}

fn field(tf: &Tagfile, item: usize, path: &str) -> Result<(usize, usize)> {
    let it = tf.items[item];
    let (o, t) = find(tf, it.type_index, path)?;
    Ok((it.offset + o, t))
}

fn string(tf: &Tagfile, o: usize) -> String {
    match tf.target(o) {
        Some(i) => {
            let b = tf.item_bytes(i);
            String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or(&[])).into_owned()
        }
        None => String::new(),
    }
}

fn of_type(tf: &Tagfile, name: &str) -> Vec<usize> {
    (1..tf.items.len())
        .filter(|&i| tf.types[tf.items[i].type_index].name == name)
        .collect()
}

/// Elements of the array at slot `o`: (data offset, element size, count).
fn elems(tf: &Tagfile, o: usize) -> (usize, usize, usize) {
    match tf.target(o) {
        Some(i) => {
            let it = tf.items[i];
            (it.offset, tf.tag().size_of(it.type_index), it.count)
        }
        None => (0, 0, 0),
    }
}

/// Items named by an array of pointers.
fn pointers(tf: &Tagfile, o: usize) -> Vec<usize> {
    let (at, size, n) = elems(tf, o);
    (0..n).map(|e| tf.u64_at(at + e * size) as usize).collect()
}

fn array_bytes(tf: &Tagfile, o: usize) -> Vec<u8> {
    tf.target(o)
        .map(|i| tf.item_bytes(i).to_vec())
        .unwrap_or_default()
}

/// Appends `extra` (whole elements) to the array at slot `o` of type `ft`.
fn append(tf: &mut Tagfile, o: usize, ft: usize, extra: &[u8]) {
    let elem = {
        let tag = tf.tag();
        match tf.target(o) {
            Some(i) => tag.size_of(tf.items[i].type_index),
            None => tag.size_of(tag.pointee_of(ft)),
        }
    }
    .max(1);
    let mut bytes = array_bytes(tf, o);
    bytes.extend_from_slice(extra);
    let pointee = tf.tag().pointee_of(ft);
    tf.set_array(o, pointee, bytes.len() / elem, &bytes);
    if tf.target(o).is_some_and(|i| tf.items[i].flags == 0) {
        let i = tf.target(o).unwrap();
        tf.items[i].flags = ITEM_ARRAY;
    }
}

fn f32s(b: &[u8]) -> Vec<f64> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()) as f64)
        .collect()
}

fn mat(b: &[u8]) -> Mat4 {
    let v = f32s(&b[..64]);
    Mat4(v.try_into().unwrap())
}

fn mat_bytes(m: &Mat4) -> Vec<u8> {
    m.0.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect()
}

/// A skeleton: bone names, parents and reference-pose world matrices.
struct Skeleton {
    names: Vec<String>,
    parents: Vec<i32>,
    world: Vec<Mat4>,
}

fn skeleton(tf: &Tagfile, item: usize) -> Result<Skeleton> {
    let (po, _) = field(tf, item, "parentIndices")?;
    let (bo, _) = field(tf, item, "bones")?;
    let (ro, _) = field(tf, item, "referencePose")?;
    let (pat, _, pn) = elems(tf, po);
    let parents: Vec<i32> = (0..pn)
        .map(|e| {
            i16::from_le_bytes(tf.data[pat + 2 * e..pat + 2 * e + 2].try_into().unwrap()) as i32
        })
        .collect();
    let (bat, bsize, bn) = elems(tf, bo);
    let names = (0..bn).map(|e| string(tf, bat + e * bsize)).collect();
    let (rat, rsize, rn) = elems(tf, ro);
    let mut world: Vec<Mat4> = Vec::with_capacity(rn);
    for e in 0..rn {
        let v = f32s(&tf.data[rat + e * rsize..rat + e * rsize + 48]);
        let local = Mat4::from_trs(
            [v[0], v[1], v[2]],
            Quat([v[4], v[5], v[6], v[7]]),
            [v[8], v[9], v[10]],
        );
        let p = parents.get(e).copied().unwrap_or(-1);
        world.push(if p >= 0 && (p as usize) < world.len() {
            world[p as usize].mul(&local)
        } else {
            local
        });
    }
    Ok(Skeleton {
        names,
        parents,
        world,
    })
}

/// A simulated mesh and what it needs: its cloth data, its index there,
/// and the skeleton of its transform set.
struct Sim {
    item: usize,
    cloth: usize,
    index: usize,
    skeleton: usize,
}

fn sims(tf: &Tagfile) -> Result<Vec<Sim>> {
    let skeletons: HashMap<String, usize> = of_type(tf, "hkaSkeleton")
        .into_iter()
        .chain(of_type(tf, "hkSkeleton"))
        .filter_map(|s| field(tf, s, "name").ok().map(|(o, _)| (string(tf, o), s)))
        .collect();
    let mut out = Vec::new();
    for c in of_type(tf, "hclClothData") {
        let (so, _) = field(tf, c, "simClothDatas")?;
        let (to, _) = field(tf, c, "transformSetDefinitions")?;
        let sets = pointers(tf, to);
        for (index, s) in pointers(tf, so).into_iter().enumerate() {
            let (mo, _) = field(tf, s, "collidableTransformMap.transformSetIndex")?;
            let k = i32::from_le_bytes(tf.data[mo..mo + 4].try_into().unwrap());
            let Some(&set) = sets.get(k.max(0) as usize) else {
                continue;
            };
            let name = string(tf, field(tf, set, "name")?.0);
            if let Some(&skeleton) = skeletons.get(&name) {
                out.push(Sim {
                    item: s,
                    cloth: c,
                    index,
                    skeleton,
                });
            }
        }
    }
    Ok(out)
}

fn collidable_name(tf: &Tagfile, c: usize) -> String {
    field(tf, c, "name")
        .map(|(o, _)| string(tf, o))
        .unwrap_or_default()
}

/// The container's collidables, by name.
fn container(tf: &Tagfile) -> Result<usize> {
    of_type(tf, "hclClothContainer")
        .into_iter()
        .next()
        .ok_or(Error::Format("no hclClothContainer"))
}

/// Sets bit `bit` in an hkBitField at `o`, when it has room.
fn set_bit(tf: &mut Tagfile, o: usize, bit: usize) {
    let Ok((wo, _)) = find(
        tf,
        tf.type_named("hkBitField").unwrap_or(0),
        "storage.words",
    ) else {
        return;
    };
    let (at, size, n) = elems(tf, o + wo);
    if size == 4 && bit / 32 < n {
        let p = at + 4 * (bit / 32);
        let v = u32::from_le_bytes(tf.data[p..p + 4].try_into().unwrap()) | 1 << (bit % 32);
        tf.data[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// Marks bone `bone` as read by the simulate operator of `sim`.
fn mark_read(tf: &mut Tagfile, sim: &Sim, set_index: i32, bone: usize) -> Result<()> {
    let (oo, _) = field(tf, sim.cloth, "operators")?;
    for op in pointers(tf, oo) {
        if tf.types[tf.items[op].type_index].name != "hclSimulateOperator" {
            continue;
        }
        let (io, _) = field(tf, op, "simClothIndex")?;
        if u32::from_le_bytes(tf.data[io..io + 4].try_into().unwrap()) as usize != sim.index {
            continue;
        }
        let (uo, _) = field(tf, op, "usedTransformSets")?;
        let (at, size, n) = elems(tf, uo);
        // No transform sets used: nothing to mark.
        let Some(access) = tf.target(uo).map(|i| tf.items[i].type_index) else {
            continue;
        };
        let (si, _) = find(tf, access, "transformSetIndex")?;
        let (tr, _) = find(
            tf,
            access,
            "transformSetUsage.perComponentTransformTrackers",
        )?;
        for e in 0..n {
            let a = at + e * size;
            if i32::from_le_bytes(tf.data[a + si..a + si + 4].try_into().unwrap()) != set_index {
                continue;
            }
            let (tat, tsize, tn) = elems(tf, a + tr);
            let tracker = tf
                .target(a + tr)
                .map(|i| tf.items[i].type_index)
                .unwrap_or(0);
            for k in 0..tn {
                for f in ["read", "readBeforeWrite"] {
                    if let Ok((fo, _)) = find(tf, tracker, f) {
                        set_bit(tf, tat + k * tsize + fo, bone);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Copies the collidables of `src` whose name passes `want` into every
/// simulated mesh of `dst` (up to 31 per mesh).
pub fn add_collidables(
    dst: &mut Tagfile,
    src: &Tagfile,
    want: impl Fn(&str) -> bool,
) -> Result<Added> {
    let mut added = Added::default();
    let src_box = container(src)?;
    let dst_box = container(dst)?;
    let (sco, _) = field(src, src_box, "collidables")?;
    let (dco, dct) = field(dst, dst_box, "collidables")?;
    let have: Vec<String> = pointers(dst, dco)
        .iter()
        .map(|&c| collidable_name(dst, c))
        .collect();
    let src_sims = sims(src)?;
    let dst_sims = sims(dst)?;
    let src_skel: HashMap<usize, Skeleton> = src_sims
        .iter()
        .map(|s| s.skeleton)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|k| skeleton(src, k).map(|s| (k, s)))
        .collect::<Result<_>>()?;
    let dst_skel: HashMap<usize, Skeleton> = dst_sims
        .iter()
        .map(|s| s.skeleton)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|k| skeleton(dst, k).map(|s| (k, s)))
        .collect::<Result<_>>()?;
    let mut done = HashMap::new();
    for c in pointers(src, sco) {
        let name = collidable_name(src, c);
        if !want(&name) {
            continue;
        }
        if have.contains(&name) {
            added.skipped.push((name, "already in the target".into()));
            continue;
        }
        // Where it sits in the source: bone (world, reference pose) * offset.
        let mut placed = None;
        for s in &src_sims {
            let (po, _) = field(src, s.item, "perInstanceCollidables")?;
            if let Some(k) = pointers(src, po).iter().position(|&x| x == c) {
                let (ti, _) = field(src, s.item, "collidableTransformMap.transformIndices")?;
                let (of, _) = field(src, s.item, "collidableTransformMap.offsets")?;
                let (pc, _) = field(src, s.item, "collidablePinchingDatas")?;
                let (tat, _, _) = elems(src, ti);
                let bone =
                    i32::from_le_bytes(src.data[tat + 4 * k..tat + 4 * k + 4].try_into().unwrap());
                let (oat, osize, _) = elems(src, of);
                let offset = mat(&src.data[oat + k * osize..]);
                let (pat, psize, pn) = elems(src, pc);
                let pinch =
                    (k < pn).then(|| src.data[pat + k * psize..pat + (k + 1) * psize].to_vec());
                placed = Some((s.skeleton, bone.max(0) as usize, offset, pinch));
                break;
            }
        }
        let Some((sk, bone, offset, pinch)) = placed else {
            added
                .skipped
                .push((name, "not used by any source mesh".into()));
            continue;
        };
        let sk = &src_skel[&sk];
        let mut n_sims = 0;
        let mut copy = None;
        for s in &dst_sims {
            let ds = &dst_skel[&s.skeleton];
            // Nearest ancestor (or the bone itself) the target skeleton has.
            let mut b = bone as i32;
            let mut anchor = None;
            while b >= 0 && (b as usize) < sk.names.len() {
                if let Some(d) = ds.names.iter().position(|n| *n == sk.names[b as usize]) {
                    anchor = Some((b as usize, d));
                    break;
                }
                b = sk.parents[b as usize];
            }
            let Some((sa, da)) = anchor else { continue };
            let (po, pt) = field(dst, s.item, "perInstanceCollidables")?;
            let n = elems(dst, po).2;
            if n >= 31 {
                continue;
            }
            let new = match copy {
                Some(x) => x,
                None => {
                    let x = dst.copy_item(src, c, &mut done)?;
                    // Particles of these meshes have no virtual collision
                    // points: collide with the particles themselves.
                    if let Ok((vo, _)) = field(dst, x, "virtualCollisionPointCollisionEnabled") {
                        dst.data[vo] = 0;
                    }
                    append(dst, dco, dct, &(x as u64).to_le_bytes());
                    copy = Some(x);
                    x
                }
            };
            let rel = sk.world[sa]
                .inverse()
                .ok_or(Error::Format("singular bone matrix"))?
                .mul(&sk.world[bone])
                .mul(&offset);
            append(dst, po, pt, &(new as u64).to_le_bytes());
            let (ti, tt) = field(dst, s.item, "collidableTransformMap.transformIndices")?;
            append(dst, ti, tt, &(da as i32).to_le_bytes());
            let (of, ot) = field(dst, s.item, "collidableTransformMap.offsets")?;
            append(dst, of, ot, &mat_bytes(&rel));
            let (pc, pct) = field(dst, s.item, "collidablePinchingDatas")?;
            let p = pinch.clone().unwrap_or_else(|| {
                let mut v = vec![0u8; 8];
                v[4..8].copy_from_slice(&0.01f32.to_le_bytes());
                v
            });
            append(dst, pc, pct, &p);
            let (sd, sdt) = field(dst, s.item, "setupCollidableSidedness")?;
            if elems(dst, sd).2 > 0 {
                append(dst, sd, sdt, &[0]);
            }
            // Every particle that collides gets the new bit.
            let (mo, _) = field(dst, s.item, "staticCollisionMasks")?;
            let (mat_, msize, mn) = elems(dst, mo);
            for e in 0..mn {
                let p = mat_ + e * msize;
                let v = u32::from_le_bytes(dst.data[p..p + 4].try_into().unwrap());
                if v != 0 {
                    dst.data[p..p + 4].copy_from_slice(&(v | 1 << n).to_le_bytes());
                }
            }
            let (si, _) = field(dst, s.item, "collidableTransformMap.transformSetIndex")?;
            let set = i32::from_le_bytes(dst.data[si..si + 4].try_into().unwrap());
            mark_read(dst, s, set, da)?;
            n_sims += 1;
        }
        if n_sims == 0 {
            added
                .skipped
                .push((name, "no target mesh has its bone or room for it".into()));
        } else {
            added.per_collidable.push((name.clone(), n_sims));
            added.collidables.push(name);
        }
    }
    Ok(added)
}

/// Names of the collidables of a cloth file.
pub fn collidable_names(tf: &Tagfile) -> Result<Vec<String>> {
    let (o, _) = field(tf, container(tf)?, "collidables")?;
    Ok(pointers(tf, o)
        .iter()
        .map(|&c| collidable_name(tf, c))
        .collect())
}

/// One simulated mesh: cloth name, bones of its transform set, and the
/// collidables it collides with.
#[derive(Debug, Clone)]
pub struct MeshInfo {
    pub name: String,
    pub bones: Vec<String>,
    pub collidables: Vec<String>,
}

/// The simulated meshes of a cloth file.
pub fn meshes(tf: &Tagfile) -> Result<Vec<MeshInfo>> {
    let mut out = Vec::new();
    for s in sims(tf)? {
        let name = string(tf, field(tf, s.cloth, "name")?.0);
        let bones = skeleton(tf, s.skeleton)?.names;
        let (po, _) = field(tf, s.item, "perInstanceCollidables")?;
        let collidables = pointers(tf, po)
            .iter()
            .map(|&c| collidable_name(tf, c))
            .collect();
        out.push(MeshInfo {
            name,
            bones,
            collidables,
        });
    }
    Ok(out)
}

/// Every bone the cloth reads or moves, without repeats.
pub fn bone_names(tf: &Tagfile) -> Result<Vec<String>> {
    let mut v: Vec<String> = Vec::new();
    for m in meshes(tf)? {
        for b in m.bones {
            if !v.contains(&b) {
                v.push(b);
            }
        }
    }
    Ok(v)
}

/// What [`scale`] changed.
#[derive(Debug, Default)]
pub struct Scaled {
    /// Values scaled, by field name.
    pub fields: Vec<(String, usize)>,
    /// Real-valued fields left as they were because they aren't lengths
    /// (masses, stiffnesses, ratios, times) or aren't known.
    pub kept: Vec<String>,
}

/// Scalar fields that are lengths.
const LENGTHS: &[&str] = &[
    "restLength",
    "compressionLength",
    "bendMinLength",
    "stretchMaxLength",
    "shapeRadius",
    "maxNormalDistance",
    "minNormalDistance",
    "maximumDistance",
    "toSimMaxDistance",
    "radius",
    "maxParticleRadius",
    "pinchDetectionRadius",
    "landscapeRadius",
    "restCurvature",
    "collisionTolerance",
    "capsuleLength",
];

/// Scales a cloth file by `s` about its origin, as if its character were
/// `s` times its size: rest poses, skeleton, collidables, constraint
/// lengths, skinning and the triangle frames that move bones. Masses,
/// stiffnesses, damping and gravity stay, so a smaller cloth swings
/// faster, as a real one would.
///
/// `hclSimpleMeshBoneDeformOperator` places each bone as
/// `F · local`, `F` having the triangle's centroid `c` as origin and
/// `v0 − c`, `v1 − c` and their (unnormalised) cross product as axes: they
/// scale by `s`, `s` and `s²`, so the local matrices' rows do the inverse.
pub fn scale(tf: &mut Tagfile, s: f64) -> Result<Scaled> {
    let mut out = Scaled::default();
    let mut count: Vec<(String, usize)> = Vec::new();
    let mut note = |name: &str, n: usize| match count.iter_mut().find(|x| x.0 == name) {
        Some(e) => e.1 += n,
        None => count.push((name.to_string(), n)),
    };
    let mut kept: Vec<String> = Vec::new();
    let all: Vec<usize> = (1..tf.items.len()).collect();
    scale_items(tf, &all, s, &mut note, &mut kept)?;
    kept.sort();
    kept.dedup();
    out.fields = count;
    out.kept = kept;
    Ok(out)
}

/// Scales the record items `items` (see [`scale`]).
fn scale_items(
    tf: &mut Tagfile,
    items: &[usize],
    s: f64,
    note: &mut impl FnMut(&str, usize),
    kept: &mut Vec<String>,
) -> Result<()> {
    for &item in items {
        let it = tf.items[item];
        let tag = tf.tag();
        if tag.format(it.type_index) & 0xF != 7 || tag.all_fields(it.type_index).is_empty() {
            continue;
        }
        let size = tag.size_of(it.type_index);
        drop(tag);
        for e in 0..it.count {
            visit(tf, it.type_index, it.offset + e * size, s, note, kept)?;
        }
    }
    Ok(())
}

/// What [`rebind`] did.
#[derive(Debug, Default)]
pub struct Rebound {
    /// Simulated meshes (cloth data names) and the scale each got.
    pub meshes: Vec<(String, f64)>,
    /// Skinning matrices, bone-space positions, bone frames and collidable
    /// offsets changed.
    pub matrices: usize,
    /// Cloth bones the new model lacks (left as they were).
    pub missing: Vec<String>,
    /// Operators of a kind this cannot adapt.
    pub unsupported: Vec<String>,
}

/// Items reachable from `root` through pointers and arrays.
fn reachable(tf: &Tagfile, root: usize) -> Vec<usize> {
    let tag = tf.tag();
    let mut seen = vec![false; tf.items.len()];
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(i) = stack.pop() {
        if i == 0 || i >= tf.items.len() || seen[i] {
            continue;
        }
        seen[i] = true;
        out.push(i);
        let it = tf.items[i];
        let size = tag.size_of(it.type_index);
        let mut slots = Vec::new();
        for e in 0..it.count {
            Tagfile::slots(&tag, it.type_index, it.offset + e * size, &mut slots);
        }
        stack.extend(slots.into_iter().filter_map(|(_, o)| tf.target(o)));
    }
    out
}

fn u16s(tf: &Tagfile, o: usize) -> Vec<usize> {
    let (at, size, n) = elems(tf, o);
    (0..n)
        .map(|e| u16::from_le_bytes([tf.data[at + e * size], tf.data[at + e * size + 1]]) as usize)
        .collect()
}

fn put_mat(tf: &mut Tagfile, o: usize, m: &Mat4) {
    tf.data[o..o + 64].copy_from_slice(&mat_bytes(m));
}

/// Uniform scale of an affine matrix (length of its first axis).
fn scale_of(m: &Mat4) -> f64 {
    (m.0[0] * m.0[0] + m.0[1] * m.0[1] + m.0[2] * m.0[2]).sqrt()
}

/// `m` with its axes normalised (rotation and translation only).
fn rigid(m: &Mat4) -> Mat4 {
    let mut r = *m;
    for c in 0..3 {
        let l = (0..3).map(|k| m.0[c * 4 + k].powi(2)).sum::<f64>().sqrt();
        if l > 1e-12 {
            (0..3).for_each(|k| r.0[c * 4 + k] /= l);
        }
    }
    r
}

/// Fits a cloth to a model rebuilt on another skeleton (`nx2 retarget`):
/// `binds` gives, per bone name, how the model's vertices on that bone
/// moved (uniform scale, then offset; no rotation) and the bone's new
/// world matrix.
///
/// The new skeleton's bones can point elsewhere than the old ones (e.g.
/// arms in a T instead of an A pose), and animations drive them from that
/// rest pose, so skinning built for the old rest would turn the cloth with
/// them. Each skinning matrix (object-space skinning), bone-space position
/// and collidable offset is rebuilt so that in the new rest pose the cloth
/// lies where the model's vertices on the same bones went. Each simulated
/// mesh is scaled ([`scale`]) by the scale of the bones it is skinned to
/// (the head can be scaled apart from the body), or `s` if they differ;
/// what the rest of the file holds is scaled by `s`.
pub fn rebind(tf: &mut Tagfile, binds: &HashMap<String, (Mat4, Mat4)>, s: f64) -> Result<Rebound> {
    let mut out = Rebound::default();
    // Skeletons in their original size, by name.
    let mut skel: HashMap<String, Skeleton> = HashMap::new();
    for i in of_type(tf, "hkaSkeleton")
        .into_iter()
        .chain(of_type(tf, "hkSkeleton"))
    {
        let name = string(tf, field(tf, i, "name")?.0);
        skel.insert(name, skeleton(tf, i)?);
    }
    let clothes = of_type(tf, "hclClothData");
    // Each cloth data's skeletons (by transform set) and its scale.
    struct Job {
        cloth: usize,
        sets: Vec<String>,
        k: f64,
    }
    let mut jobs = Vec::new();
    for &c in &clothes {
        let sets: Vec<String> = pointers(tf, field(tf, c, "transformSetDefinitions")?.0)
            .into_iter()
            .map(|d| field(tf, d, "name").map(|(o, _)| string(tf, o)))
            .collect::<Result<_>>()?;
        let mut ks: Vec<f64> = Vec::new();
        for op in pointers(tf, field(tf, c, "operators")?.0) {
            let (Ok((so, _)), Ok((ti, _))) = (
                field(tf, op, "transformSubset"),
                field(tf, op, "transformSetIndex"),
            ) else {
                continue;
            };
            let set = u32::from_le_bytes(tf.data[ti..ti + 4].try_into().unwrap()) as usize;
            let Some(sk) = sets.get(set).and_then(|n| skel.get(n)) else {
                continue;
            };
            for b in u16s(tf, so) {
                if let Some((m, _)) = sk.names.get(b).and_then(|n| binds.get(n)) {
                    ks.push(scale_of(m));
                }
            }
        }
        let k = match ks.first() {
            Some(&k0) if ks.iter().all(|k| (k - k0).abs() < 1e-4 * k0) => k0,
            _ => s,
        };
        let name = string(tf, field(tf, c, "name")?.0);
        out.meshes.push((name, k));
        jobs.push(Job { cloth: c, sets, k });
    }

    // Scale: each cloth data's own items by its scale, the rest by `s`.
    let mut owner: Vec<Option<usize>> = vec![None; tf.items.len()];
    let mut shared = vec![false; tf.items.len()];
    for (j, job) in jobs.iter().enumerate() {
        for i in reachable(tf, job.cloth) {
            match owner[i] {
                None => owner[i] = Some(j),
                Some(o) if o != j => shared[i] = true,
                _ => {}
            }
        }
    }
    let mut kept = Vec::new();
    let mut note = |_: &str, _: usize| {};
    for (j, job) in jobs.iter().enumerate() {
        let items: Vec<usize> = (1..tf.items.len())
            .filter(|&i| owner[i] == Some(j) && !shared[i])
            .collect();
        scale_items(tf, &items, job.k, &mut note, &mut kept)?;
    }
    let rest: Vec<usize> = (1..tf.items.len())
        .filter(|&i| owner[i].is_none() || shared[i])
        .collect();
    scale_items(tf, &rest, s, &mut note, &mut kept)?;

    // From the scaled cloth's space to a bone's new frame:
    // inverse(new world) · map · old world · (1 / k).
    let mut missing = std::collections::BTreeSet::new();
    let mut to_bone = |sk: &Skeleton, b: usize, k: f64| -> Option<(Mat4, f64)> {
        let name = sk.names.get(b)?;
        let Some((map, world)) = binds.get(name) else {
            missing.insert(name.clone());
            return None;
        };
        let x = world
            .inverse()?
            .mul(map)
            .mul(&sk.world[b])
            .mul(&Mat4::from_trs([0.0; 3], Quat::IDENTITY, [1.0 / k; 3]));
        Some((x, scale_of(map) / k))
    };
    for job in &jobs {
        let set_of = |tf: &Tagfile, o: usize| -> Option<&Skeleton> {
            let i = u32::from_le_bytes(tf.data[o..o + 4].try_into().unwrap()) as usize;
            job.sets.get(i).and_then(|n| skel.get(n))
        };
        for op in pointers(tf, field(tf, job.cloth, "operators")?.0) {
            let kind = tf.types[tf.items[op].type_index].name.clone();
            if let (Ok((so, _)), Ok((bo, _)), Ok((ti, _))) = (
                field(tf, op, "transformSubset"),
                field(tf, op, "boneFromSkinMeshTransforms"),
                field(tf, op, "transformSetIndex"),
            ) {
                // Object-space skinning: one matrix per bone of the subset.
                let Some(sk) = set_of(tf, ti) else { continue };
                let (at, _, n) = elems(tf, bo);
                for (e, b) in u16s(tf, so).into_iter().enumerate().take(n) {
                    if let Some((x, _)) = to_bone(sk, b, job.k) {
                        let m = x.mul(&mat(&tf.data[at + 64 * e..]));
                        put_mat(tf, at + 64 * e, &m);
                        out.matrices += 1;
                    }
                }
            } else if let (Ok((so, _)), Ok((lo, _)), Ok((ti, _))) = (
                field(tf, op, "transformSubset"),
                field(tf, op, "localPs"),
                field(tf, op, "transformSetIndex"),
            ) {
                // Bone-space skinning: positions in their bone's frame.
                let Some(sk) = set_of(tf, ti) else { continue };
                let subset = u16s(tf, so);
                let count = |f: &str| field(tf, op, f).map_or(0, |(o, _)| elems(tf, o).2);
                let multi = ["two", "three", "four"]
                    .iter()
                    .any(|n| count(&format!("boneSpaceDeformer.{n}BlendEntries")) > 0);
                let unpacked = count("localUnpackedPs") > 0;
                if multi || unpacked {
                    out.unsupported.push(kind);
                    continue;
                }
                let (bat, bsize, bn) =
                    elems(tf, field(tf, op, "boneSpaceDeformer.oneBlendEntries")?.0);
                let (lat, lsize, ln) = elems(tf, lo);
                for blk in 0..bn.min(ln) {
                    let base = bat + blk * bsize;
                    for v in 0..16 {
                        let bi = u16::from_le_bytes([
                            tf.data[base + 32 + 2 * v],
                            tf.data[base + 33 + 2 * v],
                        ]) as usize;
                        let Some(&b) = subset.get(bi) else { continue };
                        if let Some((x, _)) = to_bone(sk, b, job.k) {
                            let o = lat + blk * lsize + 16 * v;
                            let p = f32s(&tf.data[o..o + 12]);
                            let q = x.transform_point([p[0], p[1], p[2]]);
                            for (c, val) in q.iter().enumerate() {
                                tf.data[o + 4 * c..o + 4 * c + 4]
                                    .copy_from_slice(&(*val as f32).to_le_bytes());
                            }
                        }
                    }
                    out.matrices += 1;
                }
            } else if let (Ok((po, _)), Ok((lo, _)), Ok((ti, _))) = (
                field(tf, op, "triangleBonePairs"),
                field(tf, op, "localBoneTransforms"),
                field(tf, op, "outputTransformSetIdx"),
            ) {
                // Bones placed by triangles: the triangles were scaled by
                // `k`; a bone whose vertices were scaled otherwise needs
                // its frame scaled by the ratio (see [`scale`]).
                let Some(sk) = set_of(tf, ti) else { continue };
                let (pat, psize, pn) = elems(tf, po);
                let (lat, _, ln) = elems(tf, lo);
                for e in 0..pn.min(ln) {
                    let b = u16::from_le_bytes([
                        tf.data[pat + e * psize],
                        tf.data[pat + e * psize + 1],
                    ]) as usize
                        / 64;
                    let Some((_, r)) = to_bone(sk, b, job.k) else {
                        continue;
                    };
                    if (r - 1.0).abs() < 1e-6 {
                        continue;
                    }
                    let row = [1.0 / r, 1.0 / r, 1.0 / (r * r)];
                    let tr = [1.0, 1.0, 1.0 / r];
                    let at = lat + 64 * e;
                    for (rr, (&kr, &kt)) in row.iter().zip(&tr).enumerate() {
                        for c in 0..3 {
                            scale_f32(tf, at + 4 * (c * 4 + rr), kr);
                        }
                        scale_f32(tf, at + 4 * (12 + rr), kt);
                    }
                    out.matrices += 1;
                }
            }
        }
        // Collidables follow bones through offset matrices.
        for sim in pointers(tf, field(tf, job.cloth, "simClothDatas")?.0) {
            let (ti, _) = field(tf, sim, "collidableTransformMap.transformSetIndex")?;
            let Some(sk) = set_of(tf, ti) else { continue };
            let (io, _) = field(tf, sim, "collidableTransformMap.transformIndices")?;
            let (oo, _) = field(tf, sim, "collidableTransformMap.offsets")?;
            let (at, _, n) = elems(tf, oo);
            for (e, b) in u16s(tf, io).into_iter().enumerate().take(n) {
                if let Some((x, _)) = to_bone(sk, b, job.k) {
                    let m = rigid(&x.mul(&mat(&tf.data[at + 64 * e..])));
                    put_mat(tf, at + 64 * e, &m);
                    out.matrices += 1;
                }
            }
        }
    }
    // The skeletons' reference pose becomes the new rest pose, for what
    // reads it later (e.g. `add_collidables` placing new collidables).
    for i in of_type(tf, "hkaSkeleton")
        .into_iter()
        .chain(of_type(tf, "hkSkeleton"))
    {
        let name = string(tf, field(tf, i, "name")?.0);
        let Some(old) = skel.get(&name) else { continue };
        let (rat, rsize, rn) = elems(tf, field(tf, i, "referencePose")?.0);
        let mut world: Vec<Mat4> = Vec::with_capacity(rn);
        for b in 0..rn.min(old.world.len()) {
            let parent = old.parents.get(b).copied().unwrap_or(-1);
            let pw =
                (parent >= 0 && (parent as usize) < world.len()).then(|| world[parent as usize]);
            let w = match old.names.get(b).and_then(|n| binds.get(n)) {
                Some((_, nw)) => rigid(nw),
                None => {
                    // Not in the model: keep its old offset from its parent, scaled.
                    let opw = (parent >= 0).then(|| old.world[parent as usize]);
                    let mut local = match opw.and_then(|m| m.inverse()) {
                        Some(inv) => inv.mul(&old.world[b]),
                        None => old.world[b],
                    };
                    (12..15).for_each(|c| local.0[c] *= s);
                    pw.map_or(local, |p| p.mul(&local))
                }
            };
            let local = match pw.and_then(|p| p.inverse()) {
                Some(inv) => rigid(&inv.mul(&w)),
                None => w,
            };
            let q = crate::retarget::rotation_of(&local).normalized();
            let o = rat + b * rsize;
            // Translation xyz, rotation xyzw, scale xyz (the w's stay).
            let vals = [
                (0, local.0[12]),
                (1, local.0[13]),
                (2, local.0[14]),
                (4, q.0[0]),
                (5, q.0[1]),
                (6, q.0[2]),
                (7, q.0[3]),
                (8, 1.0),
                (9, 1.0),
                (10, 1.0),
            ];
            for (c, v) in vals {
                tf.data[o + 4 * c..o + 4 * c + 4].copy_from_slice(&(v as f32).to_le_bytes());
            }
            world.push(w);
        }
    }
    settle(tf)?;
    out.missing = missing.into_iter().collect();
    out.unsupported.sort();
    out.unsupported.dedup();
    Ok(out)
}

/// Field offsets inside the elements of the array at slot `o`:
/// (data offset, element size, count, offset of each field).
fn elem_fields(
    tf: &Tagfile,
    o: usize,
    names: &[&str],
) -> Result<(usize, usize, usize, Vec<usize>)> {
    let (at, size, n) = elems(tf, o);
    let Some(i) = tf.target(o) else {
        return Ok((0, 0, 0, vec![0; names.len()]));
    };
    let t = tf.items[i].type_index;
    let offs = names
        .iter()
        .map(|f| find(tf, t, f).map(|r| r.0))
        .collect::<Result<_>>()?;
    Ok((at, size, n, offs))
}

fn u16_at(tf: &Tagfile, o: usize) -> usize {
    u16::from_le_bytes([tf.data[o], tf.data[o + 1]]) as usize
}

fn u32_at(tf: &Tagfile, o: usize) -> usize {
    u32::from_le_bytes(tf.data[o..o + 4].try_into().unwrap()) as usize
}

fn put_f32(tf: &mut Tagfile, o: usize, v: f64) {
    tf.data[o..o + 4].copy_from_slice(&(v as f32).to_le_bytes());
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

fn op_kind(tf: &Tagfile, op: usize) -> &str {
    &tf.types[tf.items[op].type_index].name
}

/// Skeletons by name, at their reference pose.
fn skeletons(tf: &Tagfile) -> Result<HashMap<String, Skeleton>> {
    let mut skel = HashMap::new();
    for i in of_type(tf, "hkaSkeleton")
        .into_iter()
        .chain(of_type(tf, "hkSkeleton"))
    {
        skel.insert(string(tf, field(tf, i, "name")?.0), skeleton(tf, i)?);
    }
    Ok(skel)
}

/// Where a cloth data's particles lie at the skeletons' reference pose:
/// its object-space skinning evaluated there, mapped to particles by the
/// vertex gather (identity without one). Particles no skinning reaches are
/// left out.
fn rest_particles(
    tf: &Tagfile,
    cloth: usize,
    skel: &HashMap<String, Skeleton>,
) -> Result<HashMap<usize, [f64; 3]>> {
    const BLENDS: [&str; 4] = ["four", "three", "two", "one"];
    let sets: Vec<String> = pointers(tf, field(tf, cloth, "transformSetDefinitions")?.0)
        .into_iter()
        .map(|d| field(tf, d, "name").map(|(o, _)| string(tf, o)))
        .collect::<Result<_>>()?;
    let ops = pointers(tf, field(tf, cloth, "operators")?.0);
    let mut verts: HashMap<usize, [f64; 3]> = HashMap::new();
    let mut skin_out = None;
    for &op in &ops {
        if op_kind(tf, op) == "hclBoneSpaceSkinPOperator" {
            skin_out = Some(u32_at(tf, field(tf, op, "outputBufferIndex")?.0));
            bone_space(tf, op, &sets, skel, &mut verts)?;
            continue;
        }
        if op_kind(tf, op) != "hclObjectSpaceSkinPOperator" {
            continue;
        }
        skin_out = Some(u32_at(tf, field(tf, op, "outputBufferIndex")?.0));
        let set = u32_at(tf, field(tf, op, "transformSetIndex")?.0);
        let Some(sk) = sets.get(set).and_then(|n| skel.get(n)) else {
            continue;
        };
        let subset = u16s(tf, field(tf, op, "transformSubset")?.0);
        let (bat, _, bn) = elems(tf, field(tf, op, "boneFromSkinMeshTransforms")?.0);
        let skin: Vec<Option<Mat4>> = (0..bn)
            .map(|e| {
                let b = *subset.get(e)?;
                Some(sk.world.get(b)?.mul(&mat(&tf.data[bat + 64 * e..])))
            })
            .collect();
        let ctrl = array_bytes(tf, field(tf, op, "objectSpaceDeformer.controlBytes")?.0);
        let (lat, lsize, ln) = elems(tf, field(tf, op, "localPs")?.0);
        let mut next = [0usize; 4];
        for (blk, &cb) in ctrl.iter().enumerate().take(ln) {
            let cb = cb as usize;
            let Some(kind) = BLENDS.get(cb) else { continue };
            let nb = 4 - cb;
            let (eat, esize, en) = elems(
                tf,
                field(tf, op, &format!("objectSpaceDeformer.{kind}BlendEntries"))?.0,
            );
            if next[cb] >= en {
                continue;
            }
            let e = eat + next[cb] * esize;
            next[cb] += 1;
            for v in 0..16 {
                // Packed position: int16 xyz and the high half of an f32
                // scale, applied to the components shifted up 16 bits.
                let q = lat + blk * lsize + 8 * v;
                let c = |k: usize| i16::from_le_bytes([tf.data[q + 2 * k], tf.data[q + 2 * k + 1]]);
                let sc = f32::from_bits((u16_at(tf, q + 6) as u32) << 16) as f64 * 65536.0;
                let p = [c(0) as f64 * sc, c(1) as f64 * sc, c(2) as f64 * sc];
                let (mut acc, mut tw) = ([0.0; 3], 0.0);
                for j in 0..nb {
                    let bi = u16_at(tf, e + 32 + 2 * (v * nb + j));
                    let w = if nb == 1 {
                        1.0
                    } else {
                        tf.data[e + 32 + 32 * nb + v * nb + j] as f64 / 255.0
                    };
                    let Some(Some(m)) = skin.get(bi) else {
                        continue;
                    };
                    let r = m.transform_point(p);
                    (0..3).for_each(|k| acc[k] += w * r[k]);
                    tw += w;
                }
                if tw > 0.0 {
                    verts
                        .entry(u16_at(tf, e + 2 * v))
                        .or_insert(acc.map(|x| x / tw));
                }
            }
        }
    }
    let gather = ops.iter().copied().find(|&op| {
        op_kind(tf, op) == "hclGatherAllVerticesOperator"
            && field(tf, op, "inputBufferIdx").is_ok_and(|(o, _)| Some(u32_at(tf, o)) == skin_out)
    });
    if let Some(g) = gather {
        let vin = u16s(tf, field(tf, g, "vertexInputFromVertexOutput")?.0);
        verts = vin
            .iter()
            .enumerate()
            .filter_map(|(j, v)| verts.get(v).map(|p| (j, *p)))
            .collect();
    }
    Ok(verts)
}

/// Bone-space skinning at the reference pose: positions (f32 xyz) in their
/// bone's frame, single-influence blocks of 16 vertices only.
fn bone_space(
    tf: &Tagfile,
    op: usize,
    sets: &[String],
    skel: &HashMap<String, Skeleton>,
    verts: &mut HashMap<usize, [f64; 3]>,
) -> Result<()> {
    let set = u32_at(tf, field(tf, op, "transformSetIndex")?.0);
    let Some(sk) = sets.get(set).and_then(|n| skel.get(n)) else {
        return Ok(());
    };
    let subset = u16s(tf, field(tf, op, "transformSubset")?.0);
    let (bat, bsize, bn) = elems(tf, field(tf, op, "boneSpaceDeformer.oneBlendEntries")?.0);
    let (lat, lsize, ln) = elems(tf, field(tf, op, "localPs")?.0);
    for blk in 0..bn.min(ln) {
        let base = bat + blk * bsize;
        for v in 0..16 {
            let vi = u16_at(tf, base + 2 * v);
            let bi = u16_at(tf, base + 32 + 2 * v);
            let Some(w) = subset.get(bi).and_then(|&b| sk.world.get(b)) else {
                continue;
            };
            let o = lat + blk * lsize + 16 * v;
            let p = f32s(&tf.data[o..o + 12]);
            verts
                .entry(vi)
                .or_insert(w.transform_point([p[0], p[1], p[2]]));
        }
    }
    Ok(())
}

/// Frame of triangle `t` (particle indices) the way triangle-driven bones
/// read it: two edges from the centroid, their cross product, the centroid.
fn triangle_frame(pos: &HashMap<usize, [f64; 3]>, t: &[usize]) -> Option<Mat4> {
    let v: Vec<[f64; 3]> = t
        .iter()
        .map(|i| pos.get(i).copied())
        .collect::<Option<_>>()?;
    let c: [f64; 3] = std::array::from_fn(|k| (v[0][k] + v[1][k] + v[2][k]) / 3.0);
    let a: [f64; 3] = std::array::from_fn(|k| v[0][k] - c[k]);
    let b: [f64; 3] = std::array::from_fn(|k| v[1][k] - c[k]);
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    Some(Mat4([
        a[0], a[1], a[2], 0.0, b[0], b[1], b[2], 0.0, n[0], n[1], n[2], 0.0, c[0], c[1], c[2], 1.0,
    ]))
}

/// A triangle-driven bone: its operator and element there, its triangle
/// (particle indices), and its skeleton and bone.
struct TriBone {
    op: usize,
    elem: usize,
    tri: [usize; 3],
    skel: String,
    bone: usize,
}

/// Triangle-driven bones of a cloth data.
fn triangle_bones(tf: &Tagfile, cloth: usize) -> Result<Vec<TriBone>> {
    let sets: Vec<String> = pointers(tf, field(tf, cloth, "transformSetDefinitions")?.0)
        .into_iter()
        .map(|d| field(tf, d, "name").map(|(o, _)| string(tf, o)))
        .collect::<Result<_>>()?;
    let tris: Vec<usize> = match pointers(tf, field(tf, cloth, "simClothDatas")?.0).first() {
        Some(&sim) => u16s(tf, field(tf, sim, "triangleIndices")?.0),
        None => Vec::new(),
    };
    let mut out = Vec::new();
    for op in pointers(tf, field(tf, cloth, "operators")?.0) {
        if op_kind(tf, op) != "hclSimpleMeshBoneDeformOperator" {
            continue;
        }
        let set = u32_at(tf, field(tf, op, "outputTransformSetIdx")?.0);
        let Some(name) = sets.get(set) else { continue };
        let (pat, psize, pn) = elems(tf, field(tf, op, "triangleBonePairs")?.0);
        for e in 0..pn {
            // Byte offsets: into the bone matrices and the index buffer.
            let b = u16_at(tf, pat + e * psize) / 64;
            let t = u16_at(tf, pat + e * psize + 2) / 2;
            if let Some(tri) = tris.get(t..t + 3) {
                out.push(TriBone {
                    op,
                    elem: e,
                    tri: [tri[0], tri[1], tri[2]],
                    skel: name.clone(),
                    bone: b,
                });
            }
        }
    }
    Ok(out)
}

/// A volume constraint's frame vectors and what the rest pose `pos` says
/// they should be: each particle's offset from the weighted centroid of the
/// frame particles. (offset of the vector, expected xyz).
fn volume_vectors(
    tf: &Tagfile,
    cs: usize,
    pos: &dyn Fn(usize) -> Option<[f64; 3]>,
) -> Result<Vec<(usize, [f64; 3])>> {
    let fields = ["frameVector", "particleIndex", "weight"];
    let (fat, fsize, fnum, fo) = elem_fields(tf, field(tf, cs, "frameDatas")?.0, &fields)?;
    let (mut c, mut tw) = ([0.0; 3], 0.0);
    for e in 0..fnum {
        let o = fat + e * fsize;
        let w = f32s(&tf.data[o + fo[2]..o + fo[2] + 4])[0];
        let Some(p) = pos(u16_at(tf, o + fo[1])) else {
            return Ok(Vec::new());
        };
        (0..3).for_each(|k| c[k] += w * p[k]);
        tw += w;
    }
    if tw.abs() < 1e-12 {
        return Ok(Vec::new());
    }
    let c = c.map(|v| v / tw);
    let mut out = Vec::new();
    let (aat, asize, anum, ao) = elem_fields(tf, field(tf, cs, "applyDatas")?.0, &fields[..2])?;
    let all = (0..fnum)
        .map(|e| (fat + e * fsize, fo[0], fo[1]))
        .chain((0..anum).map(|e| (aat + e * asize, ao[0], ao[1])));
    for (o, v, i) in all {
        if let Some(p) = pos(u16_at(tf, o + i)) {
            out.push((o + v, std::array::from_fn(|k| p[k] - c[k])));
        }
    }
    Ok(out)
}

/// How far a cloth's rest data is from its skinning at the reference pose.
#[derive(Debug, Default, Clone)]
pub struct RestFit {
    pub mesh: String,
    /// Largest distance between a particle's stored rest pose and its
    /// skinned position (m).
    pub pose: f64,
    /// Largest distance and angle (degrees) between a triangle-driven
    /// bone at rest and its reference pose.
    pub bone: (f64, f64),
    /// Largest error of a volume constraint's frame vectors (m).
    pub volume: f64,
}

/// Checks each simulated mesh: particles' rest poses against the skinning,
/// and triangle-driven bones against the skeleton (both ~0 in game files).
pub fn rest_fit(tf: &Tagfile) -> Result<Vec<RestFit>> {
    let skel = skeletons(tf)?;
    let mut out = Vec::new();
    for c in of_type(tf, "hclClothData") {
        let pos = rest_particles(tf, c, &skel)?;
        let mut fit = RestFit {
            mesh: string(tf, field(tf, c, "name")?.0),
            ..Default::default()
        };
        for sim in pointers(tf, field(tf, c, "simClothDatas")?.0) {
            for pose in pointers(tf, field(tf, sim, "simClothPoses")?.0) {
                let (at, size, n) = elems(tf, field(tf, pose, "positions")?.0);
                for (p, q) in pos.iter().filter(|(p, _)| **p < n) {
                    let o = at + p * size;
                    let v = f32s(&tf.data[o..o + 12]);
                    fit.pose = fit.pose.max(dist(*q, [v[0], v[1], v[2]]));
                }
            }
            for cs in pointers(tf, field(tf, sim, "staticConstraintSets")?.0) {
                if op_kind(tf, cs) != "hclVolumeConstraint" {
                    continue;
                }
                for (o, want) in volume_vectors(tf, cs, &|p| pos.get(&p).copied())? {
                    let v = f32s(&tf.data[o..o + 12]);
                    fit.volume = fit.volume.max(dist(want, [v[0], v[1], v[2]]));
                }
            }
        }
        for TriBone {
            op,
            elem: e,
            tri,
            skel: sk,
            bone: b,
        } in triangle_bones(tf, c)?
        {
            let (Some(f), Some(r)) = (
                triangle_frame(&pos, &tri),
                skel.get(&sk).and_then(|s| s.world.get(b)),
            ) else {
                continue;
            };
            let (lat, _, _) = elems(tf, field(tf, op, "localBoneTransforms")?.0);
            let w = rigid(&f.mul(&mat(&tf.data[lat + 64 * e..])));
            let d = dist([w.0[12], w.0[13], w.0[14]], [r.0[12], r.0[13], r.0[14]]);
            let dot: f64 = (0..3)
                .flat_map(|c| (0..3).map(move |k| (c, k)))
                .map(|(c, k)| w.0[c * 4 + k] * r.0[c * 4 + k])
                .sum();
            let ang = ((dot - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
            fit.bone = (fit.bone.0.max(d), fit.bone.1.max(ang));
        }
        out.push(fit);
    }
    Ok(out)
}

/// Makes a cloth's rest data agree with its skinning at the reference pose
/// (after [`rebind`] moved bones and skinning): particles' rest poses are
/// set to their skinned positions, link lengths follow the change of
/// distance between their particles, volume constraints' frame vectors
/// are measured again, and triangle-driven bones get frames that put them
/// at their reference pose.
fn settle(tf: &mut Tagfile) -> Result<()> {
    let skel = skeletons(tf)?;
    for c in of_type(tf, "hclClothData") {
        let pos = rest_particles(tf, c, &skel)?;
        for sim in pointers(tf, field(tf, c, "simClothDatas")?.0) {
            let poses = pointers(tf, field(tf, sim, "simClothPoses")?.0);
            let Some(&first) = poses.first() else {
                continue;
            };
            let (pat, psize, pn) = elems(tf, field(tf, first, "positions")?.0);
            let old = |tf: &Tagfile, p: usize| -> Option<[f64; 3]> {
                (p < pn).then(|| {
                    let v = f32s(&tf.data[pat + p * psize..pat + p * psize + 12]);
                    [v[0], v[1], v[2]]
                })
            };
            // Links: lengths scaled by how much their ends moved apart.
            for cs in pointers(tf, field(tf, sim, "staticConstraintSets")?.0) {
                let lengths: &[&str] = match op_kind(tf, cs) {
                    "hclStandardLinkConstraintSet" | "hclStretchLinkConstraintSet" => {
                        &["restLength"]
                    }
                    "hclBendLinkConstraintSet" => &["bendMinLength", "stretchMaxLength"],
                    _ => continue,
                };
                let mut names = vec!["particleA", "particleB"];
                names.extend_from_slice(lengths);
                let (at, size, n, offs) = elem_fields(tf, field(tf, cs, "links")?.0, &names)?;
                for e in 0..n {
                    let o = at + e * size;
                    let (a, b) = (u16_at(tf, o + offs[0]), u16_at(tf, o + offs[1]));
                    let (Some(oa), Some(ob), Some(na), Some(nb)) =
                        (old(tf, a), old(tf, b), pos.get(&a), pos.get(&b))
                    else {
                        continue;
                    };
                    let d0 = dist(oa, ob);
                    if d0 < 1e-9 {
                        continue;
                    }
                    let r = dist(*na, *nb) / d0;
                    for &fo in &offs[2..] {
                        scale_f32(tf, o + fo, r);
                    }
                }
            }
            for cs in pointers(tf, field(tf, sim, "staticConstraintSets")?.0) {
                if op_kind(tf, cs) != "hclVolumeConstraint" {
                    continue;
                }
                for (o, v) in volume_vectors(tf, cs, &|p| pos.get(&p).copied())? {
                    (0..3).for_each(|k| put_f32(tf, o + 4 * k, v[k]));
                }
            }
            for pose in poses {
                let (at, size, n) = elems(tf, field(tf, pose, "positions")?.0);
                for (&p, q) in pos.iter().filter(|(p, _)| **p < n) {
                    (0..3).for_each(|k| put_f32(tf, at + p * size + 4 * k, q[k]));
                }
            }
        }
        for TriBone {
            op,
            elem: e,
            tri,
            skel: sk,
            bone: b,
        } in triangle_bones(tf, c)?
        {
            let (Some(f), Some(r)) = (
                triangle_frame(&pos, &tri),
                skel.get(&sk).and_then(|s| s.world.get(b)),
            ) else {
                continue;
            };
            let Some(inv) = f.inverse() else { continue };
            let (lat, _, _) = elems(tf, field(tf, op, "localBoneTransforms")?.0);
            put_mat(tf, lat + 64 * e, &inv.mul(&rigid(r)));
        }
    }
    Ok(())
}

fn scale_f32(tf: &mut Tagfile, o: usize, k: f64) {
    if let Some(b) = tf.data.get(o..o + 4) {
        let v = f32::from_le_bytes(b.try_into().unwrap()) as f64;
        if v.is_finite() {
            let n = (v * k) as f32;
            tf.data[o..o + 4].copy_from_slice(&n.to_le_bytes());
        }
    }
}

fn visit(
    tf: &mut Tagfile,
    t: usize,
    base: usize,
    s: f64,
    note: &mut impl FnMut(&str, usize),
    kept: &mut Vec<String>,
) -> Result<()> {
    let owner = tf.types[t].name.clone();
    let fields: Vec<(String, usize, usize)> = tf
        .tag()
        .all_fields(t)
        .into_iter()
        .map(|f| (f.name.clone(), f.offset, f.type_index))
        .collect();
    for (name, off, ft) in fields {
        let o = base + off;
        let (fmt, tname, fsize, has_fields) = {
            let tag = tf.tag();
            (
                tag.format(ft) & 0xF,
                tag.type_name(ft).to_string(),
                tag.size_of(ft),
                !tag.all_fields(ft).is_empty(),
            )
        };
        let is_vec = tname.starts_with("hkVector4");
        match (owner.as_str(), name.as_str()) {
            // Vectors whose xyz are positions.
            ("hclCapsuleShape", "start" | "end") | ("hkQsTransform", "translation") => {
                (0..3).for_each(|c| scale_f32(tf, o + 4 * c, s));
                note(&name, 1);
            }
            // Offsets between particles.
            (_, "frameVector") if is_vec => {
                (0..3).for_each(|c| scale_f32(tf, o + 4 * c, s));
                note(&name, 1);
            }
            // Planes (normal, distance): the distance scales.
            ("hclPlaneShape", "planeEquation")
            | ("hclBonePlanesConstraintSet::BonePlane", "planeEquationBone") => {
                scale_f32(tf, o + 12, s);
                note(&name, 1);
            }
            (
                "hclSimClothData::TransferMotionData",
                "minTranslationSpeed" | "maxTranslationSpeed",
            ) => {
                scale_f32(tf, o, s);
                note(&name, 1);
            }
            // A sphere: centre and radius.
            ("hkSphere", "pos") => {
                (0..4).for_each(|c| scale_f32(tf, o + 4 * c, s));
                note("sphere", 1);
            }
            ("hclCapsuleShape", "capLenSqrdInv") => {
                scale_f32(tf, o, 1.0 / (s * s));
                note(&name, 1);
            }
            ("hclBendStiffnessConstraintSet", "maxRestPoseHeightSq") => {
                scale_f32(tf, o, s * s);
                note(&name, 1);
            }
            // Rotation and translation; the translation is the 4th row.
            ("hclCollidable", "transform") => {
                (0..3).for_each(|c| scale_f32(tf, o + 48 + 4 * c, s));
                note(&name, 1);
            }
            // Arrays of positions (vec4) and of matrices (translation last).
            ("hclSimClothPose", "positions") => {
                let (at, _, n) = elems(tf, o);
                for e in 0..n {
                    (0..3).for_each(|c| scale_f32(tf, at + 16 * e + 4 * c, s));
                }
                note(&name, n);
            }
            (_, "boneFromSkinMeshTransforms" | "offsets") => {
                let (at, _, n) = elems(tf, o);
                for e in 0..n {
                    (0..3).for_each(|c| scale_f32(tf, at + 64 * e + 48 + 4 * c, s));
                }
                note(&name, n);
            }
            ("hclSimpleMeshBoneDeformOperator", "localBoneTransforms") => {
                let (at, _, n) = elems(tf, o);
                // Column-major: element (row r, column c) at c * 4 + r.
                let row = [1.0 / s, 1.0 / s, 1.0 / (s * s)];
                let tr = [1.0, 1.0, 1.0 / s];
                for e in 0..n {
                    for (r, (&kr, &kt)) in row.iter().zip(&tr).enumerate() {
                        for c in 0..3 {
                            scale_f32(tf, at + 64 * e + 4 * (c * 4 + r), kr);
                        }
                        scale_f32(tf, at + 64 * e + 4 * (12 + r), kt);
                    }
                }
                note(&name, n);
            }
            // Packed positions: int16 xyz, w the exponent; the exponent stays.
            ("hclObjectSpaceDeformer::LocalBlockP", "localPosition") => {
                let n = fsize / 8;
                for e in 0..n {
                    for c in 0..3 {
                        let p = o + 8 * e + 2 * c;
                        let v = i16::from_le_bytes([tf.data[p], tf.data[p + 1]]) as f64;
                        let nv = (v * s).round().clamp(-32768.0, 32767.0) as i16;
                        tf.data[p..p + 2].copy_from_slice(&nv.to_le_bytes());
                    }
                }
                note("packed localPosition", n);
            }
            ("hclBoneSpaceDeformer::LocalBlockP", "localPosition") => {
                let n = fsize / 16;
                for e in 0..n {
                    (0..3).for_each(|c| scale_f32(tf, o + 16 * e + 4 * c, s));
                }
                note("localPosition", n);
            }
            _ if fmt == 5 && fsize == 4 => {
                if LENGTHS.contains(&name.as_str()) {
                    scale_f32(tf, o, s);
                    note(&name, 1);
                } else {
                    kept.push(format!("{owner}.{name}"));
                }
            }
            _ if is_vec => kept.push(format!("{owner}.{name}")),
            _ if fmt == 7 && has_fields => visit(tf, ft, o, s, note, kept)?,
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_round_trip_through_bytes() {
        let m = Mat4::from_trs([1.0, 2.0, 3.0], Quat::IDENTITY, [1.0, 1.0, 1.0]);
        let b = mat_bytes(&m);
        assert_eq!(b.len(), 64);
        assert_eq!(mat(&b).0, m.0);
    }
}

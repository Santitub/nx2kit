//! Reading meshes from binary glTF (GLB), as Blender or `nx2 model --glb`
//! write them: triangle primitives with positions, normals, tangents, UVs
//! and skin weights. Primitives of a mesh are merged (Blender splits a mesh
//! by material). Positions end up in model space: skinned vertices through
//! their joints' bind matrices, the others through their node's transform.

use std::cell::Cell;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::math::{Mat4, Quat};

/// One mesh node.
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    /// The node's name (else the mesh's), without Blender's `.001` suffix.
    pub name: String,
    pub positions: Vec<[f64; 3]>,
    pub normals: Option<Vec<[f64; 3]>>,
    /// xyz and handedness (w = ±1).
    pub tangents: Option<Vec<[f64; 4]>>,
    /// UV sets (V = 0 at the top of the image, as in FMDL).
    pub uvs: Vec<Vec<[f64; 2]>>,
    /// Joint names and weights per vertex, strongest first.
    pub skin: Option<Vec<Vec<(usize, f32)>>>,
    /// Names of the skin's joints (indices of `skin`).
    pub joints: Vec<String>,
    pub triangles: Vec<[u32; 3]>,
}

fn bad(what: &str) -> Error {
    Error::Invalid(format!("glTF: {what}"))
}

/// Strips a Blender duplicate suffix (`Name.001`).
pub fn base_name(n: &str) -> &str {
    match n.rsplit_once('.') {
        Some((a, b)) if b.len() == 3 && b.bytes().all(|c| c.is_ascii_digit()) => a,
        _ => n,
    }
}

/// Elements an accessor without a buffer view may declare (it reads as
/// zeros, so nothing else bounds it).
const MAX_ELEMENTS: usize = 1 << 24;

struct Doc<'a> {
    json: Value,
    bin: &'a [u8],
    /// Numbers all accessors may still produce: each accessor is bounded,
    /// but a file can name many of them (or one many times).
    budget: Cell<usize>,
}

impl Doc<'_> {
    /// Accessor `i` as floats (normalized integers scaled), `n` per element.
    fn floats(&self, i: usize) -> Result<(usize, Vec<f64>)> {
        let a = &self.json["accessors"][i];
        let count = a["count"].as_u64().ok_or(bad("accessor without count"))? as usize;
        let n = match a["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            _ => return Err(bad("accessor type")),
        };
        let total = count.checked_mul(n).ok_or(bad("accessor too large"))?;
        let left = self.budget.get().checked_sub(total);
        self.budget
            .set(left.ok_or(bad("accessors hold more numbers than the file"))?);
        let ct = a["componentType"].as_u64().unwrap_or(0);
        let size = match ct {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(bad("component type")),
        };
        let norm = a["normalized"].as_bool().unwrap_or(false);
        let Some(view) = a["bufferView"].as_u64() else {
            // All zeros: no data behind it, so bound it by hand.
            if count > MAX_ELEMENTS {
                return Err(bad("accessor too large"));
            }
            return Ok((n, vec![0.0; count * n]));
        };
        if a.get("sparse").is_some() {
            return Err(bad("sparse accessors are not supported"));
        }
        let v = &self.json["bufferViews"][view as usize];
        if v["buffer"].as_u64().unwrap_or(0) != 0 {
            return Err(bad("only the GLB's own buffer is supported"));
        }
        let start = v["byteOffset"].as_u64().unwrap_or(0) as usize
            + a["byteOffset"].as_u64().unwrap_or(0) as usize;
        let stride = v["byteStride"].as_u64().map_or(size * n, |s| s as usize);
        // The last element must end inside the buffer before anything is
        // allocated for `count` elements.
        let end = count
            .checked_sub(1)
            .and_then(|last| last.checked_mul(stride))
            .and_then(|x| x.checked_add(start)?.checked_add(size * n));
        if count > 0 && end.is_none_or(|e| e > self.bin.len()) {
            return Err(bad("accessor outside the buffer"));
        }
        let mut out = Vec::with_capacity(count * n);
        for e in 0..count {
            for k in 0..n {
                let o = start + e * stride + k * size;
                let b = self
                    .bin
                    .get(o..o + size)
                    .ok_or(bad("accessor outside the buffer"))?;
                let x = match ct {
                    5126 => f32::from_le_bytes(b.try_into().unwrap()) as f64,
                    5121 => b[0] as f64 / if norm { 255.0 } else { 1.0 },
                    5120 => (b[0] as i8 as f64 / if norm { 127.0 } else { 1.0 }).max(-1.0),
                    5123 => {
                        u16::from_le_bytes(b.try_into().unwrap()) as f64
                            / if norm { 65535.0 } else { 1.0 }
                    }
                    5122 => (i16::from_le_bytes(b.try_into().unwrap()) as f64
                        / if norm { 32767.0 } else { 1.0 })
                    .max(-1.0),
                    _ => u32::from_le_bytes(b.try_into().unwrap()) as f64,
                };
                out.push(x);
            }
        }
        Ok((n, out))
    }

    fn local(&self, node: &Value) -> Result<Mat4> {
        let f = |k: &str, d: &[f64]| -> Result<Vec<f64>> {
            match node[k].as_array() {
                Some(a) if a.len() == d.len() => {
                    Ok(a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect())
                }
                Some(_) => Err(bad(&format!("node {k} needs {} numbers", d.len()))),
                None => Ok(d.to_vec()),
            }
        };
        if node["matrix"].is_array() {
            let m = f("matrix", &[0.0; 16])?;
            return Ok(Mat4(std::array::from_fn(|i| m[i])));
        }
        let t = f("translation", &[0.0; 3])?;
        let r = f("rotation", &[0.0, 0.0, 0.0, 1.0])?;
        let s = f("scale", &[1.0; 3])?;
        Ok(Mat4::from_trs(
            [t[0], t[1], t[2]],
            Quat([r[0], r[1], r[2], r[3]]),
            [s[0], s[1], s[2]],
        ))
    }
}

/// Reads the meshes of a GLB. `bind(joint name)` gives the model-space
/// bind matrix a joint should have (the game's skeleton); joints it does
/// not know use the file's own pose.
pub fn read(data: &[u8], bind: &dyn Fn(&str) -> Option<Mat4>) -> Result<Vec<Mesh>> {
    if data.len() < 20 || &data[..4] != b"glTF" {
        return Err(bad("not a GLB file"));
    }
    let len = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(data.get(20..20 + len).ok_or(bad("truncated"))?)
        .map_err(|e| bad(&e.to_string()))?;
    let at = 20 + len.div_ceil(4) * 4;
    let bin = data.get(at + 8..).unwrap_or(&[]);
    // Every number comes from at least one byte of the buffer (a few
    // accessors, such as joints, may be read twice); zero-filled accessors
    // get a fixed allowance.
    let budget = Cell::new(2 * bin.len() + MAX_ELEMENTS * 4);
    let doc = Doc { json, bin, budget };
    let nodes = doc.json["nodes"].as_array().cloned().unwrap_or_default();
    let mut parent = vec![None; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        for c in n["children"].as_array().into_iter().flatten() {
            if let Some(c) = c.as_u64().filter(|&c| (c as usize) < nodes.len()) {
                parent[c as usize] = Some(i);
            }
        }
    }
    let world = |mut i: usize| -> Result<Mat4> {
        let mut m = doc.local(nodes.get(i).ok_or(bad("joint outside the nodes"))?)?;
        let mut guard = 0;
        while let Some(p) = parent[i] {
            m = doc.local(&nodes[p])?.mul(&m);
            i = p;
            guard += 1;
            if guard > nodes.len() {
                break;
            }
        }
        Ok(m)
    };
    let mut out = Vec::new();
    for (ni, node) in nodes.iter().enumerate() {
        let Some(mi) = node["mesh"].as_u64() else {
            continue;
        };
        let mesh = &doc.json["meshes"][mi as usize];
        let name = node["name"]
            .as_str()
            .or(mesh["name"].as_str())
            .unwrap_or("mesh");
        let mut m = Mesh {
            name: base_name(name).to_string(),
            ..Default::default()
        };
        // Skin: joint names and the matrices that take a vertex to model
        // space at bind time (game bind × inverse bind).
        let mut joint_mats: Vec<Mat4> = Vec::new();
        if let Some(si) = node["skin"].as_u64() {
            let skin = &doc.json["skins"][si as usize];
            let joints: Vec<usize> = skin["joints"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|j| j.as_u64().map(|j| j as usize))
                .collect();
            let ibm = match skin["inverseBindMatrices"].as_u64() {
                Some(a) => doc.floats(a as usize)?.1,
                None => Vec::new(),
            };
            for (k, &j) in joints.iter().enumerate() {
                let jn = nodes
                    .get(j)
                    .and_then(|n| n["name"].as_str())
                    .unwrap_or("")
                    .to_string();
                let inv = if ibm.len() >= 16 * (k + 1) {
                    Mat4(std::array::from_fn(|i| ibm[16 * k + i]))
                } else {
                    Mat4::IDENTITY
                };
                let w = match bind(&jn) {
                    Some(w) => w,
                    None => world(j)?,
                };
                joint_mats.push(w.mul(&inv));
                m.joints.push(jn);
            }
        }
        let node_world = world(ni)?;
        for prim in mesh["primitives"].as_array().into_iter().flatten() {
            if prim["mode"].as_u64().unwrap_or(4) != 4 {
                continue;
            }
            let attrs = &prim["attributes"];
            let Some(pa) = attrs["POSITION"].as_u64() else {
                continue;
            };
            let base = m.positions.len();
            let (width, pos) = doc.floats(pa as usize)?;
            if width != 3 {
                return Err(bad("POSITION must be VEC3"));
            }
            let n = pos.len() / 3;
            // A per-vertex attribute: `width` numbers for each of the n vertices.
            let get = |k: &str, width: usize| -> Result<Option<Vec<f64>>> {
                let Some(a) = attrs[k].as_u64() else {
                    return Ok(None);
                };
                let (w, v) = doc.floats(a as usize)?;
                if w != width || v.len() != n * width {
                    return Err(bad(&format!("{k} must be {n} VEC{width}")));
                }
                Ok(Some(v))
            };
            let nrm = get("NORMAL", 3)?;
            let tan = get("TANGENT", 4)?;
            let mut skin: Vec<Vec<(usize, f32)>> = vec![Vec::new(); n];
            let mut skinned = false;
            for s in 0..4 {
                let (Some(j), Some(w)) = (
                    get(&format!("JOINTS_{s}"), 4)?,
                    get(&format!("WEIGHTS_{s}"), 4)?,
                ) else {
                    break;
                };
                skinned = !joint_mats.is_empty();
                for v in 0..n {
                    for k in 0..4 {
                        let (jj, ww) = (j[v * 4 + k] as usize, w[v * 4 + k] as f32);
                        if ww > 0.0 && jj < joint_mats.len() {
                            skin[v].push((jj, ww));
                        }
                    }
                }
            }
            for list in &mut skin {
                list.sort_by(|a, b| b.1.total_cmp(&a.1));
                let sum: f32 = list.iter().map(|x| x.1).sum();
                if sum > 0.0 {
                    list.iter_mut().for_each(|x| x.1 /= sum);
                }
            }
            for v in 0..n {
                // The vertex's bind transform: the weighted joint matrices.
                let mat = if skinned && !skin[v].is_empty() {
                    let mut acc = [0f64; 16];
                    for &(j, w) in &skin[v] {
                        for (a, b) in acc.iter_mut().zip(joint_mats[j].0) {
                            *a += w as f64 * b;
                        }
                    }
                    Mat4(acc)
                } else {
                    node_world
                };
                let p = [pos[3 * v], pos[3 * v + 1], pos[3 * v + 2]];
                m.positions.push(mat.transform_point(p));
                if let Some(nv) = &nrm {
                    let x = mat.transform_vector([nv[3 * v], nv[3 * v + 1], nv[3 * v + 2]]);
                    m.normals
                        .get_or_insert_with(|| vec![[0.0, 0.0, 1.0]; base])
                        .push(x);
                }
                if let Some(tv) = &tan {
                    let x = mat.transform_vector([tv[4 * v], tv[4 * v + 1], tv[4 * v + 2]]);
                    let w = if tv[4 * v + 3] < 0.0 { -1.0 } else { 1.0 };
                    m.tangents
                        .get_or_insert_with(|| vec![[1.0, 0.0, 0.0, 1.0]; base])
                        .push([x[0], x[1], x[2], w]);
                }
            }
            // Attributes some primitives lack keep the arrays aligned.
            if nrm.is_none() {
                if let Some(a) = &mut m.normals {
                    a.resize(base + n, [0.0, 0.0, 1.0]);
                }
            }
            if tan.is_none() {
                if let Some(a) = &mut m.tangents {
                    a.resize(base + n, [1.0, 0.0, 0.0, 1.0]);
                }
            }
            for s in 0.. {
                let Some(uv) = get(&format!("TEXCOORD_{s}"), 2)? else {
                    for set in m.uvs.iter_mut().skip(s) {
                        set.resize(base + n, [0.0, 0.0]);
                    }
                    break;
                };
                if m.uvs.len() <= s {
                    m.uvs.push(vec![[0.0, 0.0]; base]);
                }
                m.uvs[s].extend(uv.chunks(2).map(|c| [c[0], c[1]]));
            }
            if skinned || m.skin.is_some() {
                m.skin
                    .get_or_insert_with(|| vec![Vec::new(); base])
                    .extend(skin);
            }
            let idx: Vec<u32> = match prim["indices"].as_u64() {
                Some(a) => doc
                    .floats(a as usize)?
                    .1
                    .iter()
                    .map(|&x| x as u32)
                    .collect(),
                None => (0..n as u32).collect(),
            };
            for t in idx.chunks_exact(3) {
                if t.iter().all(|&i| (i as usize) < n) {
                    m.triangles
                        .push([t[0] + base as u32, t[1] + base as u32, t[2] + base as u32]);
                }
            }
        }
        if !m.positions.is_empty() {
            out.push(m);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blender_suffixes_are_dropped() {
        assert_eq!(base_name("Face_low__Mt_Face.001"), "Face_low__Mt_Face");
        assert_eq!(base_name("Hair.v2"), "Hair.v2");
    }
}

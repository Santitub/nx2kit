//! Replacing the geometry of FMDL shapes with meshes from a glTF file
//! ([`crate::glb_read`]), keeping everything else of the model: materials,
//! skeleton, vertex formats, shaders.
//!
//! A mesh replaces the shape of the same name, in that shape's vertex
//! format. Each new vertex starts as a copy of the nearest vertex of the
//! original shape (so attributes the glTF lacks, such as vertex color masks
//! or extra UV sets, keep plausible values), then gets the mesh's
//! position, normal, tangent, UVs and skin weights. Weights are mapped to
//! the game's bones by name, limited to the shape's influence count and to
//! the bones the shape already uses (others go to their nearest ancestor
//! in that set); vertices without weights keep the copied ones, so an
//! added unskinned part follows the surface it was put on. Shapes bound
//! to one bone get their vertices back in that bone's space.
//!
//! Every LOD of a replaced shape draws the new mesh (LODs are not
//! generated). The new vertex and index buffers are appended to the GPU
//! data block, which grows with the memory pool and its relocation
//! section; the old buffers stay in place, unused. Shapes whose mesh is
//! unchanged (same triangles, every vertex on an original one) are kept.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::fmdl::{self, attribute_format, ptr, read_value, write_value, Model, Shape};
use crate::glb_read::Mesh;
use crate::math::Mat4;
use crate::retarget::insert_space;

fn u16_at(d: &[u8], o: usize) -> usize {
    u16::from_le_bytes(d[o..o + 2].try_into().unwrap()) as usize
}
fn u32_at(d: &[u8], o: usize) -> usize {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as usize
}
fn put32(d: &mut [u8], o: usize, v: usize) {
    d[o..o + 4].copy_from_slice(&(v as u32).to_le_bytes());
}
fn name_at(d: &[u8], p: usize) -> String {
    if p.checked_add(2).is_none_or(|e| e > d.len()) {
        return String::new();
    }
    let n = u16_at(d, p);
    String::from_utf8_lossy(d.get(p + 2..p + 2 + n).unwrap_or(&[])).into_owned()
}

/// Nearest-point lookup on a uniform grid.
struct Grid {
    cell: f64,
    map: HashMap<(i64, i64, i64), Vec<usize>>,
    pts: Vec<[f64; 3]>,
}

impl Grid {
    fn new(pts: Vec<[f64; 3]>) -> Grid {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for p in &pts {
            for c in 0..3 {
                lo[c] = lo[c].min(p[c]);
                hi[c] = hi[c].max(p[c]);
            }
        }
        let vol: f64 = (0..3).map(|c| (hi[c] - lo[c]).max(1e-3)).product();
        let cell = (vol / pts.len().max(1) as f64).cbrt().max(1e-4) * 2.0;
        let mut map: HashMap<_, Vec<usize>> = HashMap::new();
        for (i, p) in pts.iter().enumerate() {
            map.entry(Self::key(cell, p)).or_default().push(i);
        }
        Grid { cell, map, pts }
    }

    fn key(cell: f64, p: &[f64; 3]) -> (i64, i64, i64) {
        let k = |x: f64| (x / cell).floor() as i64;
        (k(p[0]), k(p[1]), k(p[2]))
    }

    /// Index and squared distance of the nearest point; among points at
    /// the same place (UV seams), the one `prefer` scores lowest.
    fn nearest(&self, p: &[f64; 3], prefer: impl Fn(usize) -> f64) -> (usize, f64) {
        let (x, y, z) = Self::key(self.cell, p);
        let mut best = (0, f64::MAX);
        let mut ties: Vec<usize> = Vec::new();
        for r in 0i64.. {
            for dx in -r..=r {
                for dy in -r..=r {
                    for dz in -r..=r {
                        if dx.abs().max(dy.abs()).max(dz.abs()) != r {
                            continue;
                        }
                        for &i in self
                            .map
                            .get(&(x + dx, y + dy, z + dz))
                            .into_iter()
                            .flatten()
                        {
                            let q = &self.pts[i];
                            let d = (0..3).map(|c| (q[c] - p[c]).powi(2)).sum::<f64>();
                            if d < best.1 - 1e-12 {
                                best = (i, d);
                                ties.clear();
                                ties.push(i);
                            } else if d <= best.1 + 1e-12 {
                                ties.push(i);
                            }
                        }
                    }
                }
            }
            // Points within r cells are found; nothing beyond can be
            // closer than (r * cell).
            let reach = r as f64 * self.cell;
            if best.1 <= reach * reach || r > 4096 {
                break;
            }
        }
        if ties.len() > 1 {
            let i = ties
                .iter()
                .copied()
                .min_by(|&a, &b| prefer(a).total_cmp(&prefer(b)))
                .unwrap();
            best.0 = i;
        }
        best
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = dot(a, a).sqrt();
    if l < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [a[0] / l, a[1] / l, a[2] / l]
    }
}

/// Area-weighted vertex normals.
fn face_normals(m: &Mesh) -> Vec<[f64; 3]> {
    let mut n = vec![[0.0; 3]; m.positions.len()];
    for t in &m.triangles {
        let [a, b, c] = t.map(|i| m.positions[i as usize]);
        let f = cross(sub(b, a), sub(c, a));
        for &i in t {
            for k in 0..3 {
                n[i as usize][k] += f[k];
            }
        }
    }
    n.into_iter().map(unit).collect()
}

/// Tangents from the first UV set (per-triangle UV derivatives).
fn uv_tangents(m: &Mesh, normals: &[[f64; 3]]) -> Option<Vec<[f64; 4]>> {
    let uv = m.uvs.first()?;
    let n = m.positions.len();
    let (mut t, mut b) = (vec![[0.0; 3]; n], vec![[0.0; 3]; n]);
    for tri in &m.triangles {
        let [i, j, k] = tri.map(|x| x as usize);
        let (e1, e2) = (
            sub(m.positions[j], m.positions[i]),
            sub(m.positions[k], m.positions[i]),
        );
        let (du1, dv1) = (uv[j][0] - uv[i][0], uv[j][1] - uv[i][1]);
        let (du2, dv2) = (uv[k][0] - uv[i][0], uv[k][1] - uv[i][1]);
        let r = du1 * dv2 - du2 * dv1;
        if r.abs() < 1e-12 {
            continue;
        }
        let s: [f64; 3] = std::array::from_fn(|c| (e1[c] * dv2 - e2[c] * dv1) / r);
        let w: [f64; 3] = std::array::from_fn(|c| (e2[c] * du1 - e1[c] * du2) / r);
        for &v in &[i, j, k] {
            for c in 0..3 {
                t[v][c] += s[c];
                b[v][c] += w[c];
            }
        }
    }
    Some(
        (0..n)
            .map(|v| {
                let nn = normals[v];
                let d = dot(t[v], nn);
                let tt = unit([
                    t[v][0] - nn[0] * d,
                    t[v][1] - nn[1] * d,
                    t[v][2] - nn[2] * d,
                ]);
                let w = if dot(cross(nn, tt), b[v]) < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                [tt[0], tt[1], tt[2], w]
            })
            .collect(),
    )
}

/// Rounds weights to `max` steps that add up to exactly `max`.
fn quantize(w: &[f32], max: u32) -> Vec<u32> {
    let mut q: Vec<u32> = w
        .iter()
        .map(|&x| (x as f64 * max as f64).floor() as u32)
        .collect();
    let left = max.saturating_sub(q.iter().sum());
    let mut order: Vec<usize> = (0..w.len()).collect();
    order.sort_by(|&a, &b| {
        let fa = w[a] as f64 * max as f64 - q[a] as f64;
        let fb = w[b] as f64 * max as f64 - q[b] as f64;
        fb.total_cmp(&fa)
    });
    for &i in order.iter().cycle().take(left as usize) {
        q[i] += 1;
    }
    q
}

/// What happened to one shape.
#[derive(Debug, Clone)]
pub struct Replaced {
    pub shape: String,
    pub vertices: usize,
    pub triangles: usize,
    /// Vertices whose weights came from the nearest original vertex.
    pub copied_weights: usize,
    /// Joints of the glTF not in the game's skeleton.
    pub unknown_joints: Vec<String>,
    /// Bones the shape can't use, the ancestor that took their weights
    /// and how many vertices that moved: `(bone, ancestor, vertices)`.
    pub rebound: Vec<(String, Option<String>, usize)>,
}

/// The result of [`replace_shapes`].
#[derive(Debug, Default)]
pub struct Report {
    pub replaced: Vec<Replaced>,
    pub unchanged: Vec<String>,
    /// Meshes with no shape of their name.
    pub unmatched: Vec<String>,
}

struct Layout {
    fvtx: usize,
    strides: Vec<usize>,
    size_entries: usize,
    data_offset: usize,
    /// (name, format, buffer, offset).
    attrs: Vec<(String, u32, usize, usize)>,
}

fn layout(d: &[u8], shape_at: usize) -> Result<Layout> {
    let fv = ptr(d, shape_at + 0x10);
    if fv == 0 || d.get(fv..fv + 4) != Some(b"FVTX") {
        return Err(Error::Format("shape without a vertex format"));
    }
    let nb = d[fv + 0x4D] as usize;
    let strides_at = ptr(d, fv + 0x38);
    let strides = (0..nb).map(|b| u32_at(d, strides_at + 16 * b)).collect();
    let attr_at = ptr(d, fv + 8);
    let attrs = (0..d[fv + 0x4C] as usize)
        .map(|i| {
            let e = attr_at + 16 * i;
            let bo = u32_at(d, e + 12);
            (
                name_at(d, ptr(d, e)),
                u32_at(d, e + 8) as u32,
                bo >> 16,
                bo & 0xFFFF,
            )
        })
        .collect();
    Ok(Layout {
        fvtx: fv,
        strides,
        size_entries: ptr(d, fv + 0x30),
        data_offset: u32_at(d, fv + 0x48),
        attrs,
    })
}

/// Encoded buffers of one shape.
struct Built {
    shape_at: usize,
    buffers: Vec<Vec<u8>>,
    indices: Vec<u8>,
    index_format: u32,
    index_count: usize,
    vertices: usize,
    growth: f64,
}

/// Squared distance (2 mm) from the original surface beyond which a vertex
/// whose UV no original vertex has belongs to a new part.
const NEW_PART_SQ: f64 = 0.002 * 0.002;

fn build(
    d: &[u8],
    model: &Model,
    shape: &Shape,
    shape_at: usize,
    m: &Mesh,
    report: &mut Report,
) -> Result<Option<Built>> {
    let sk = &model.skeleton;
    let world = sk.world();
    let lay = layout(d, shape_at)?;
    let pos = shape
        .positions
        .as_ref()
        .ok_or(Error::Format("shape without positions"))?;
    // LOD 0 runs up to the next LOD's first vertex (LODs may share them).
    let lod0_end = shape
        .lods
        .iter()
        .map(|l| l.first_vertex)
        .filter(|&f| f > 0)
        .min()
        .unwrap_or(pos.len())
        .min(pos.len());
    let orig: Vec<[f64; 3]> = pos[..lod0_end].iter().map(|p| [p[0], p[1], p[2]]).collect();
    let tris0 = shape.lods.first().map_or(0, |l| l.index_count as usize / 3);
    let grid = Grid::new(orig.clone());
    let uv_gap = |v: usize, o: usize| match (m.uvs.first(), shape.uv_sets.first()) {
        (Some(a), Some(b)) => (a[v][0] - b[o][0]).abs() + (a[v][1] - b[o][1]).abs(),
        _ => 0.0,
    };
    // A vertex comes from the nearest original vertex with the same UV
    // (deformed parts: stretched hair keeps its strand data) or, when no
    // original vertex has its UV (new parts), the nearest one.
    let uv_key = |t: &[f64]| {
        (
            (t[0] * 8192.0).round() as i64,
            (t[1] * 8192.0).round() as i64,
        )
    };
    let mut by_uv: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    if let Some(set) = shape.uv_sets.first() {
        for (o, t) in set.iter().enumerate().take(orig.len()) {
            by_uv.entry(uv_key(t)).or_default().push(o);
        }
    }
    let dist2 = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|c| (a[c] - b[c]).powi(2)).sum::<f64>();
    let mut new_part = vec![false; m.positions.len()];
    let near: Vec<(usize, f64)> = m
        .positions
        .iter()
        .enumerate()
        .map(|(v, p)| {
            let same = m.uvs.first().and_then(|set| by_uv.get(&uv_key(&set[v])));
            match same {
                Some(list) => list
                    .iter()
                    .map(|&o| (o, dist2(&orig[o], p)))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap_or((0, f64::MAX)),
                None => {
                    let r = grid.nearest(p, |o| uv_gap(v, o));
                    new_part[v] = r.1 > NEW_PART_SQ;
                    r
                }
            }
        })
        .collect();

    // Unchanged: the same triangle count and every vertex on an original
    // one with the same UV.
    let same_uv = |v: usize, o: usize| uv_gap(v, o) < 2e-3;
    if m.triangles.len() == tris0
        && near
            .iter()
            .enumerate()
            .all(|(v, &(o, dist))| dist < 1e-10 && same_uv(v, o))
    {
        report.unchanged.push(shape.name.clone());
        return Ok(None);
    }

    let n = m.positions.len();
    let normals = m.normals.clone().unwrap_or_else(|| face_normals(m));
    let tangents = m.tangents.clone().or_else(|| uv_tangents(m, &normals));

    // Skin: glTF joints to skeleton bones, then to bones the shape uses.
    let by_name: HashMap<&str, usize> = sk
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    let mut unknown = Vec::new();
    let joint_bone: Vec<Option<usize>> = m
        .joints
        .iter()
        .map(|j| {
            let b = by_name.get(j.as_str()).copied();
            if b.is_none() {
                unknown.push(j.clone());
            }
            b
        })
        .collect();
    let allowed: Vec<usize> = shape.skin_bones.iter().map(|&b| b as usize).collect();
    let usable = |b: usize| -> bool {
        let ok_matrix = match shape.skin_count {
            0 => false,
            1 => sk
                .matrix_bones
                .iter()
                .skip(sk.smooth_count)
                .any(|&x| x as usize == b),
            _ => sk.bones[b].smooth_matrix.is_some(),
        };
        ok_matrix && (allowed.is_empty() || allowed.contains(&b))
    };
    let settle = |mut b: usize| -> Option<usize> {
        for _ in 0..sk.bones.len() {
            if usable(b) {
                return Some(b);
            }
            b = sk.bones[b].parent? as usize;
        }
        None
    };
    let max_infl = (shape.skin_count as usize).clamp(1, fmdl::MAX_INFLUENCES);
    let infl: Vec<Option<Vec<(usize, f32)>>> = (0..n)
        .map(|v| {
            let list = m.skin.as_ref()?.get(v)?;
            let mut out: Vec<(usize, f32)> = Vec::new();
            for &(j, w) in list {
                let Some(b) = joint_bone.get(j).copied().flatten().and_then(settle) else {
                    continue;
                };
                match out.iter_mut().find(|x| x.0 == b) {
                    Some(e) => e.1 += w,
                    None => out.push((b, w)),
                }
            }
            out.sort_by(|a, b| b.1.total_cmp(&a.1));
            out.truncate(max_infl);
            let sum: f32 = out.iter().map(|x| x.1).sum();
            if out.is_empty() || sum <= 0.0 {
                return None;
            }
            out.iter_mut().for_each(|x| x.1 /= sum);
            Some(out)
        })
        .collect();
    let copied_weights = infl.iter().filter(|x| x.is_none()).count();
    let mut rebound = Vec::new();
    for (j, b) in joint_bone.iter().enumerate() {
        let Some(b) = *b else { continue };
        let to = settle(b);
        if to == Some(b) {
            continue;
        }
        let count = (0..n)
            .filter(|&v| {
                m.skin
                    .as_ref()
                    .and_then(|s| s.get(v))
                    .is_some_and(|l| l.iter().any(|&(x, w)| x == j && w > 0.0))
            })
            .count();
        if count > 0 {
            rebound.push((
                sk.bones[b].name.clone(),
                to.map(|t| sk.bones[t].name.clone()),
                count,
            ));
        }
    }

    // Bone of a vertex for shapes stored in bone space.
    let rigid_index = |b: usize| -> Option<usize> {
        (sk.smooth_count..sk.matrix_bones.len()).find(|&i| sk.matrix_bones[i] as usize == b)
    };
    let orig_bone = |o: usize| -> Option<usize> {
        match shape.skin_count {
            0 => Some(shape.bone as usize),
            _ => sk.matrix_bone(shape.indices.as_ref()?.get(o)?[0]),
        }
    };

    let base = model_data_base(d)?;
    let mut buffers: Vec<Vec<u8>> = lay.strides.iter().map(|s| vec![0u8; s * n]).collect();
    let mut buf_starts = Vec::new();
    let mut at = base + lay.data_offset;
    let sizes: Vec<usize> = (0..lay.strides.len())
        .map(|b| u32_at(d, lay.size_entries + 16 * b))
        .collect();
    for s in &sizes {
        buf_starts.push(at);
        at += s;
    }
    // Vertex colours are masks for the shader (lips, eyelids...): a new
    // part (see `near`) takes the shape's most common
    // value rather than that of whatever vertex happens to be nearest.
    let colors: Vec<(usize, usize, usize)> = lay
        .attrs
        .iter()
        .filter(|a| a.0.starts_with("_c"))
        .map(|&(_, _, b, off)| {
            let end = lay
                .attrs
                .iter()
                .filter(|a| a.2 == b && a.3 > off)
                .map(|a| a.3)
                .min()
                .unwrap_or(lay.strides[b]);
            (b, off, end - off)
        })
        .collect();
    let color_key = |o: usize| -> Vec<u8> {
        colors
            .iter()
            .flat_map(|&(b, off, len)| {
                let at = buf_starts[b] + o * lay.strides[b] + off;
                d[at..at + len].to_vec()
            })
            .collect()
    };
    let mut counts: HashMap<Vec<u8>, (usize, usize)> = HashMap::new();
    for o in 0..orig.len() {
        counts.entry(color_key(o)).or_insert((0, o)).0 += 1;
    }
    let typical = counts
        .values()
        .max_by_key(|c| (c.0, usize::MAX - c.1))
        .map(|c| c.1);
    for v in 0..n {
        let o = near[v].0;
        for (b, buf) in buffers.iter_mut().enumerate() {
            let s = lay.strides[b];
            let src = buf_starts[b] + o * s;
            buf[v * s..(v + 1) * s].copy_from_slice(&d[src..src + s]);
        }
        if let Some(t) = typical.filter(|_| new_part[v]) {
            for &(b, off, len) in &colors {
                let s = lay.strides[b];
                let src = buf_starts[b] + t * s + off;
                buffers[b][v * s + off..v * s + off + len].copy_from_slice(&d[src..src + len]);
            }
        }
        // Space of the vertex (model space, or its bone's).
        let bone = match shape.skin_count {
            0 => Some(shape.bone as usize),
            1 => infl[v].as_ref().map(|l| l[0].0).or_else(|| orig_bone(o)),
            _ => None,
        };
        let to_local = match bone.and_then(|b| world.get(b)) {
            Some(w) => w.inverse().unwrap_or(Mat4::IDENTITY),
            None => Mat4::IDENTITY,
        };
        let p = to_local.transform_point(m.positions[v]);
        let nn = unit(to_local.transform_vector(normals[v]));
        let tt = tangents.as_ref().map(|t| {
            let x = unit(to_local.transform_vector([t[v][0], t[v][1], t[v][2]]));
            [x[0], x[1], x[2], t[v][3]]
        });
        let mut slots: Vec<(usize, u32)> = Vec::new();
        if let Some(list) = &infl[v] {
            if shape.skin_count == 1 {
                if let Some(r) = rigid_index(list[0].0) {
                    slots.push((r, 255));
                }
            } else {
                let w: Vec<f32> = list.iter().map(|x| x.1).collect();
                for (k, q) in quantize(&w, 255).into_iter().enumerate() {
                    let b = list[k].0;
                    slots.push((sk.bones[b].smooth_matrix.unwrap_or(0) as usize, q));
                }
            }
        }
        let mut i_width = 0usize;
        for (name, code, b, off) in &lay.attrs {
            let s = lay.strides[*b];
            let buf = &mut buffers[*b];
            let at = v * s + off;
            let cur = read_value(buf, at, *code).unwrap_or([0.0; 4]);
            let comps = attribute_format(*code).map_or(4, |f| f.2);
            let val = match name.as_str() {
                "_p0" => Some([p[0], p[1], p[2], cur[3]]),
                "_n0" => Some([nn[0], nn[1], nn[2], cur[3]]),
                "_t0" => tt.map(|t| [t[0], t[1], t[2], t[3]]),
                "_b0" => tt.map(|t| {
                    let c = cross(nn, [t[0], t[1], t[2]]);
                    [c[0] * t[3], c[1] * t[3], c[2] * t[3], cur[3]]
                }),
                "_i0" | "_i1" | "_w0" | "_w1" if !slots.is_empty() => {
                    let first = if name.ends_with('0') {
                        if name.starts_with("_i") {
                            i_width = comps;
                        }
                        0
                    } else {
                        // `_i0` comes before `_i1` in every format seen;
                        // otherwise assume a full first set.
                        if i_width == 0 {
                            lay.attrs
                                .iter()
                                .find(|a| a.0 == "_i0")
                                .and_then(|a| attribute_format(a.1))
                                .map_or(4, |f| f.2)
                        } else {
                            i_width
                        }
                    };
                    let weights = name.starts_with("_w");
                    let mut out = [0.0; 4];
                    for (k, x) in out.iter_mut().enumerate().take(comps) {
                        *x = match slots.get(first + k) {
                            Some(&(_, q)) if weights => q as f64 / 255.0,
                            Some(&(idx, _)) => idx as f64,
                            None => 0.0,
                        };
                    }
                    Some(out)
                }
                _ => {
                    let set = name
                        .strip_prefix("_u")
                        .and_then(|k| k.parse::<usize>().ok());
                    set.and_then(|k| m.uvs.get(k))
                        .map(|uv| [uv[v][0], uv[v][1], cur[2], cur[3]])
                }
            };
            if let Some(val) = val {
                write_value(buf, at, *code, val);
            }
        }
    }
    // Index buffer.
    let wide = n >= 0xFFFF;
    let mut indices = Vec::with_capacity(m.triangles.len() * 3 * if wide { 4 } else { 2 });
    for t in &m.triangles {
        for &i in t {
            if wide {
                indices.extend_from_slice(&i.to_le_bytes());
            } else {
                indices.extend_from_slice(&(i as u16).to_le_bytes());
            }
        }
    }
    // How much bigger the mesh is than the original (for the bounds).
    let extent = |pts: &mut dyn Iterator<Item = [f64; 3]>| {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for p in pts {
            for c in 0..3 {
                lo[c] = lo[c].min(p[c]);
                hi[c] = hi[c].max(p[c]);
            }
        }
        std::array::from_fn::<f64, 3, _>(|c| (hi[c] - lo[c]).max(1e-4))
    };
    let (a, b) = (
        extent(&mut orig.iter().copied()),
        extent(&mut m.positions.iter().copied()),
    );
    let growth = (0..3).map(|c| b[c] / a[c]).fold(1.0, f64::max);
    report.replaced.push(Replaced {
        shape: shape.name.clone(),
        vertices: n,
        triangles: m.triangles.len(),
        copied_weights,
        unknown_joints: unknown,
        rebound,
    });
    Ok(Some(Built {
        shape_at,
        buffers,
        indices,
        index_format: if wide { 2 } else { 1 },
        index_count: m.triangles.len() * 3,
        vertices: n,
        growth,
    }))
}

fn model_data_base(d: &[u8]) -> Result<usize> {
    let h = fmdl::header(d)?;
    if h.data_base == 0 {
        return Err(Error::Format("model has no geometry data"));
    }
    Ok(h.data_base)
}

/// Replaces the shapes named like `meshes` (see the module docs).
pub fn replace_shapes(d: &[u8], meshes: &[Mesh]) -> Result<(Vec<u8>, Report)> {
    let model = fmdl::parse(d)?;
    let h = fmdl::header(d)?;
    let offsets = fmdl::shape_offsets(d, &h);
    let mut report = Report::default();
    let mut built = Vec::new();
    for m in meshes {
        let Some(i) = model.shapes.iter().position(|s| s.name == m.name) else {
            if !m.name.contains("_LOD") {
                report.unmatched.push(m.name.clone());
            }
            continue;
        };
        if m.triangles.is_empty() {
            continue;
        }
        let shape = &model.shapes[i];
        if !shape.cluster_faces.is_empty() {
            return Err(Error::Unsupported(format!(
                "{}: clustered shapes cannot be replaced",
                shape.name
            )));
        }
        if let Some(b) = build(d, &model, shape, offsets[i], m, &mut report)? {
            built.push(b);
        }
    }
    if built.is_empty() {
        return Ok((d.to_vec(), report));
    }

    // The GPU block: memory pool {u32 flags, u32 size, u32 offset} at the
    // header's +0xB0, covering [G, G + size).
    let g = h.data_base;
    let pool = ptr(d, 0xB0);
    if pool == 0 || pool + 12 > d.len() || u32_at(d, pool + 8) != g {
        return Err(Error::Format("BFRES: memory pool not found"));
    }
    let end = g + u32_at(d, pool + 4);
    let mut blob = Vec::new();
    let mut places = Vec::new();
    for b in &built {
        let align = |blob: &mut Vec<u8>| blob.resize(blob.len().div_ceil(0x100) * 0x100, 0);
        align(&mut blob);
        let vstart = blob.len();
        for buf in &b.buffers {
            blob.extend_from_slice(buf);
        }
        align(&mut blob);
        let istart = blob.len();
        blob.extend_from_slice(&b.indices);
        places.push((end - g + vstart, end - g + istart));
    }
    blob.resize(blob.len().div_ceil(0x1000) * 0x1000, 0);
    let grow = blob.len();
    let mut out = insert_space(d, &[(end, grow)], &[])?;
    out[end..end + grow].copy_from_slice(&blob);
    put32(&mut out, pool + 4, end + grow - g);
    // The relocation section that ends at the old end of the block.
    let rlt = u32_at(&out, 0x18);
    for s in 0..u32_at(&out, rlt + 8) {
        let e = rlt + 0x10 + 0x18 * s;
        let (pos, size) = (u32_at(&out, e + 8), u32_at(&out, e + 12));
        if size > 0 && pos >= g && pos + size == end {
            put32(&mut out, e + 12, size + grow);
        }
    }
    for (b, &(voff, ioff)) in built.iter().zip(&places) {
        let p = b.shape_at;
        let lay = layout(&out, p)?;
        put32(&mut out, lay.fvtx + 0x48, voff);
        put32(&mut out, lay.fvtx + 0x50, b.vertices);
        for (k, buf) in b.buffers.iter().enumerate() {
            put32(&mut out, lay.size_entries + 16 * k, buf.len());
        }
        let lods_at = ptr(&out, p + 0x18);
        for j in 0..out[p + 0x5B] as usize {
            let e = lods_at + 0x38 * j;
            put32(&mut out, e + 0x20, ioff);
            put32(&mut out, e + 0x28, b.index_format as usize);
            put32(&mut out, e + 0x2C, b.index_count);
            put32(&mut out, e + 0x30, 0);
            let sub = ptr(&out, e);
            if sub != 0 {
                put32(&mut out, sub, 0);
                put32(&mut out, sub + 4, b.index_count);
                put32(&mut out, e + 0x34, 1);
            }
            let info = ptr(&out, e + 0x18);
            if info != 0 {
                put32(&mut out, info, b.indices.len());
            }
        }
        // Bounds {center, extent} per LOD and submesh: grow the extents.
        let bounds = ptr(&out, p + 0x38);
        let radius = ptr(&out, p + 0x40);
        if b.growth > 1.001 && bounds != 0 && radius > bounds {
            for k in 0..((radius - bounds) / 24).min(64) {
                for c in 0..3 {
                    let o = bounds + 24 * k + 12 + 4 * c;
                    let x = f32::from_le_bytes(out[o..o + 4].try_into().unwrap());
                    out[o..o + 4].copy_from_slice(&((x as f64 * b.growth) as f32).to_le_bytes());
                }
            }
        }
    }
    Ok((out, report))
}

/// Sets a shader parameter of a material in place (it must already be
/// stored in the material: `color2`, `scalar0`... or a hex name hash).
/// Returns the old value.
pub fn set_param(d: &mut [u8], material: &str, param: &str, value: &[f32]) -> Result<Vec<f32>> {
    let hash =
        param_hash(param).ok_or_else(|| Error::Invalid(format!("unknown parameter {param}")))?;
    let h = fmdl::header(d)?;
    for i in 0..h.material_count {
        let p = h.materials + 0xB0 * i;
        if d.get(p..p + 4) != Some(b"FMAT") || name_at(d, ptr(d, p + 8)) != material {
            continue;
        }
        let info = ptr(d, p + 0x10);
        let assign = if info != 0 { ptr(d, info) } else { 0 };
        let data = ptr(d, p + 0x58);
        if assign == 0 || data == 0 {
            break;
        }
        let table = ptr(d, assign + 0x20);
        for k in 0..u16_at(d, assign + 0x4A) {
            let e = table + 0x18 * k;
            if u64::from_le_bytes(d[e + 8..e + 16].try_into().unwrap()) != hash {
                continue;
            }
            let off = u16_at(d, e + 0x10);
            let n = match u16_at(d, e + 0x12) {
                13 => 2,
                14 => 3,
                15 => 4,
                _ => 1,
            };
            if value.len() > n {
                return Err(Error::Invalid(format!("{param} has {n} components")));
            }
            let at = data + off;
            let old = (0..n)
                .map(|c| f32::from_le_bytes(d[at + 4 * c..at + 4 * c + 4].try_into().unwrap()))
                .collect();
            for (c, v) in value.iter().enumerate() {
                d[at + 4 * c..at + 4 * c + 4].copy_from_slice(&v.to_le_bytes());
            }
            return Ok(old);
        }
        return Err(Error::Invalid(format!("{material} does not store {param}")));
    }
    Err(Error::Invalid(format!("no material {material}")))
}

/// `colorN`, `scalarN`, `vectorN` or a 16-digit hex hash.
fn param_hash(name: &str) -> Option<u64> {
    let num = |p: &str| name.strip_prefix(p).and_then(|n| n.parse::<usize>().ok());
    if let Some(i) = num("color") {
        return fmdl::param::COLOR.get(i).copied();
    }
    if let Some(i) = num("scalar") {
        return fmdl::param::SCALAR.get(i).copied();
    }
    if let Some(i) = num("vector") {
        return fmdl::param::VECTOR.get(i).copied();
    }
    u64::from_str_radix(name.trim_start_matches("0x"), 16).ok()
}

/// Makes `material` use the texture `new` where it used `old` (any slot
/// with that name), adding the name to the string pool when it is not
/// there. The texture is looked up by name in the game's `Tex` folder.
pub fn set_texture(d: &[u8], material: &str, old: &str, new: &str) -> Result<Vec<u8>> {
    let h = fmdl::header(d)?;
    let mut slots = Vec::new();
    for i in 0..h.material_count {
        let p = h.materials + 0xB0 * i;
        if d.get(p..p + 4) != Some(b"FMAT") || name_at(d, ptr(d, p + 8)) != material {
            continue;
        }
        let arr = ptr(d, p + 0x20);
        for k in 0..64 {
            let s = arr + 8 * k;
            if arr == 0 || s + 8 > d.len() || ptr(d, s) == 0 || ptr(d, s) >= d.len() {
                break;
            }
            if name_at(d, ptr(d, s)) == old {
                slots.push(s);
            }
        }
    }
    if slots.is_empty() {
        return Err(Error::Invalid(format!("{material} has no texture {old}")));
    }
    let pool = ptr(d, 0xD0);
    let block = pool.wrapping_sub(0x14);
    if d.get(block..block + 4) != Some(b"_STR") {
        return Err(Error::Format("BFRES: string pool not found"));
    }
    let count = u32_at(d, block + 0x10);
    let entries = crate::retarget::pool_entries(d, pool, count)?;
    if let Some((at, _)) = entries.iter().find(|(_, s)| s == new.as_bytes()) {
        let mut out = d.to_vec();
        for s in slots {
            out[s..s + 8].copy_from_slice(&(*at as u64).to_le_bytes());
        }
        return Ok(out);
    }
    let end = entries
        .last()
        .map_or(pool + 4, |(p, b)| (p + 2 + b.len() + 2) & !1);
    // Room for the string, keeping what follows aligned to 4 KiB.
    let grow = (new.len() + 4).div_ceil(0x1000) * 0x1000;
    let g = h.data_base;
    let mem = ptr(d, 0xB0);
    let mut out = insert_space(d, &[(end, grow)], &[])?;
    out[end..end + 2].copy_from_slice(&(new.len() as u16).to_le_bytes());
    out[end + 2..end + 2 + new.len()].copy_from_slice(new.as_bytes());
    put32(&mut out, block + 0x10, count + 1);
    // The relocation section that ended with the pool covers the string.
    let rlt = u32_at(&out, 0x18);
    for k in 0..u32_at(&out, rlt + 8) {
        let e = rlt + 0x10 + 0x18 * k;
        let (pos, size) = (u32_at(&out, e + 8), u32_at(&out, e + 12));
        if size > 0 && pos + size == end {
            put32(&mut out, e + 12, size + ((2 + new.len() + 2) & !1));
        }
    }
    for s in slots {
        let s = if s >= end { s + grow } else { s };
        out[s..s + 8].copy_from_slice(&(end as u64).to_le_bytes());
    }
    // The memory pool's offset of the GPU block, when it moved.
    if g >= end && mem != 0 && mem < end && u32_at(&out, mem + 8) == g {
        put32(&mut out, mem + 8, g + grow);
    }
    Ok(out)
}

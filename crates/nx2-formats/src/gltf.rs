//! Binary glTF 2.0 (`.glb`) writer for FMDL models: meshes in the bind
//! pose, the skeleton as a node tree, skinning, materials with embedded
//! PNG textures, and skeletal animations.

use serde_json::{json, Map, Value};

use crate::fmdl::{Mesh, Model};
use crate::math::Mat4;

/// A material as exported: texture indices point into the image list
/// given to [`Glb::new`].
#[derive(Debug, Clone, Default)]
pub struct MaterialDesc {
    pub name: String,
    pub base_color: Option<usize>,
    pub normal: Option<usize>,
    pub alpha: Alpha,
    /// Multiplies the base colour (and its alpha).
    pub factor: Option<[f32; 4]>,
    pub double_sided: bool,
    /// Linear colours at vertex colour `_c0.x` = 0 and 1: meshes with
    /// this material get a `COLOR_0` interpolated between them (glTF
    /// multiplies it with the base colour).
    pub vertex_gradient: Option<[[f32; 3]; 2]>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Alpha {
    #[default]
    Opaque,
    Mask,
    Blend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Translation,
    Rotation,
    Scale,
}

/// One animated property of one bone: `values` holds 3 (or 4 for
/// rotations) floats per time.
#[derive(Debug, Clone)]
pub struct Channel {
    pub bone: usize,
    pub path: Path,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct Animation {
    pub name: String,
    pub channels: Vec<Channel>,
}

/// An animated texture transform (`KHR_texture_transform`) of one
/// material, already in glTF UV space: per time, 2 offset floats,
/// 1 rotation and 2 scale floats.
#[derive(Debug, Clone)]
pub struct UvChannel {
    pub material: usize,
    pub times: Vec<f32>,
    pub offset: Vec<f32>,
    pub rotation: Vec<f32>,
    pub scale: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct UvAnimation {
    pub name: String,
    pub channels: Vec<UvChannel>,
}

/// GLB builder.
pub struct Glb {
    json: Map<String, Value>,
    bin: Vec<u8>,
    gradients: Vec<Option<[[f32; 3]; 2]>>,
}

const FLOAT: u32 = 5126;
const USHORT: u32 = 5123;
const UINT: u32 = 5125;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;

impl Glb {
    /// `images` are (name, PNG bytes), embedded in the binary chunk.
    pub fn new(generator: &str, images: &[(String, Vec<u8>)], materials: &[MaterialDesc]) -> Glb {
        let mut g = Glb::empty(generator);
        let tex = g.add_images(images);
        g.add_materials(materials, tex);
        g
    }

    /// A GLB with nothing in it yet; models are added with
    /// [`Glb::add_images`], [`Glb::add_materials`] and [`Glb::mesh_list`].
    pub fn empty(generator: &str) -> Glb {
        let mut g = Glb {
            json: Map::new(),
            bin: Vec::new(),
            gradients: Vec::new(),
        };
        g.json.insert(
            "asset".into(),
            json!({"version": "2.0", "generator": generator}),
        );
        g
    }

    fn count(&self, key: &str) -> usize {
        self.json
            .get(key)
            .and_then(|v| v.as_array())
            .map_or(0, |a| a.len())
    }

    /// Embeds PNG images (one texture each) and returns the index of the
    /// first texture.
    pub fn add_images(&mut self, images: &[(String, Vec<u8>)]) -> usize {
        let base = self.count("textures");
        if images.is_empty() {
            return base;
        }
        if self.count("samplers") == 0 {
            self.push(
                "samplers",
                json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}),
            );
        }
        for (name, png) in images {
            let view = self.view(png, None);
            let img = self.push(
                "images",
                json!({"name": name, "bufferView": view, "mimeType": "image/png"}),
            );
            self.push("textures", json!({"sampler": 0, "source": img}));
        }
        base
    }

    /// Adds materials whose texture indices are relative to `tex_base`
    /// and returns the index of the first one.
    pub fn add_materials(&mut self, materials: &[MaterialDesc], tex_base: usize) -> usize {
        let base = self.count("materials");
        for m in materials {
            self.gradients.push(m.vertex_gradient);
            let mut pbr = Map::new();
            if let Some(t) = m.base_color {
                pbr.insert("baseColorTexture".into(), json!({"index": t + tex_base}));
            }
            if let Some(f) = m.factor {
                pbr.insert("baseColorFactor".into(), json!(f));
            }
            pbr.insert("metallicFactor".into(), json!(0.0));
            pbr.insert("roughnessFactor".into(), json!(0.8));
            let mut mat = Map::new();
            mat.insert("name".into(), json!(m.name));
            mat.insert("pbrMetallicRoughness".into(), Value::Object(pbr));
            if let Some(t) = m.normal {
                mat.insert("normalTexture".into(), json!({"index": t + tex_base}));
            }
            match m.alpha {
                Alpha::Opaque => {}
                Alpha::Mask => {
                    mat.insert("alphaMode".into(), json!("MASK"));
                    mat.insert("alphaCutoff".into(), json!(0.5));
                }
                Alpha::Blend => {
                    mat.insert("alphaMode".into(), json!("BLEND"));
                }
            }
            if m.double_sided {
                mat.insert("doubleSided".into(), json!(true));
            }
            self.push("materials", Value::Object(mat));
        }
        base
    }

    /// Adds a node and returns its index.
    /// Adds a camera (a glTF camera object) and returns its index.
    pub fn camera(&mut self, camera: Value) -> usize {
        self.push("cameras", camera)
    }

    pub fn node(&mut self, node: Value) -> usize {
        self.push("nodes", node)
    }

    fn push(&mut self, key: &str, v: Value) -> usize {
        let arr = self
            .json
            .entry(key)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap();
        arr.push(v);
        arr.len() - 1
    }

    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        self.bin.extend_from_slice(bytes);
        let mut v = json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.push("bufferViews", v)
    }

    fn floats(&mut self, data: &[f32], ty: &str, target: Option<u32>, bounds: bool) -> usize {
        let n = match ty {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => 16,
        };
        let bytes: Vec<u8> = data.iter().flat_map(|f| f.to_le_bytes()).collect();
        let view = self.view(&bytes, target);
        let mut acc = json!({"bufferView": view, "componentType": FLOAT, "count": data.len() / n, "type": ty});
        if bounds {
            let mut min = vec![f32::INFINITY; n];
            let mut max = vec![f32::NEG_INFINITY; n];
            for chunk in data.chunks_exact(n) {
                for k in 0..n {
                    min[k] = min[k].min(chunk[k]);
                    max[k] = max[k].max(chunk[k]);
                }
            }
            acc["min"] = json!(min);
            acc["max"] = json!(max);
        }
        self.push("accessors", acc)
    }

    fn ints(&mut self, data: &[u32], ty: &str, small: bool, target: u32) -> usize {
        let n = if ty == "VEC4" { 4 } else { 1 };
        let bytes: Vec<u8> = if small {
            data.iter()
                .flat_map(|&v| (v as u16).to_le_bytes())
                .collect()
        } else {
            data.iter().flat_map(|v| v.to_le_bytes()).collect()
        };
        let view = self.view(&bytes, Some(target));
        let ct = if small { USHORT } else { UINT };
        self.push(
            "accessors",
            json!({"bufferView": view, "componentType": ct, "count": data.len() / n, "type": ty}),
        )
    }

    /// Adds the skeleton as nodes (node `i` is bone `i`) and returns the
    /// skin index, or `None` without bones.
    pub fn skeleton(&mut self, model: &Model) -> Option<usize> {
        let sk = &model.skeleton;
        if sk.bones.is_empty() {
            return None;
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); sk.bones.len()];
        let mut roots = Vec::new();
        for (i, b) in sk.bones.iter().enumerate() {
            match b
                .parent
                .map(usize::from)
                .filter(|&p| p < sk.bones.len() && p != i)
            {
                Some(p) => children[p].push(i),
                None => roots.push(i),
            }
        }
        for (i, b) in sk.bones.iter().enumerate() {
            let q = b.quaternion(sk.euler).0.map(|v| v as f32);
            let mut node = json!({
                "name": b.name,
                "translation": b.translation,
                "rotation": q,
                "scale": b.scale,
            });
            if !children[i].is_empty() {
                node["children"] = json!(children[i]);
            }
            self.push("nodes", node);
        }
        let world = sk.world();
        let ibm: Vec<f32> = world
            .iter()
            .flat_map(|m| m.inverse().unwrap_or(Mat4::IDENTITY).0.map(|v| v as f32))
            .collect();
        let acc = self.floats(&ibm, "MAT4", None, false);
        let skin = self.push(
            "skins",
            json!({
                "inverseBindMatrices": acc,
                "joints": (0..sk.bones.len()).collect::<Vec<_>>(),
                "skeleton": roots[0],
            }),
        );
        self.json.insert("x-roots".into(), json!(roots));
        Some(skin)
    }

    /// Adds one mesh node per [`Mesh`] (materials keep the model's
    /// indices) and returns the node indices.
    pub fn meshes(
        &mut self,
        model: &Model,
        meshes: &[Mesh<'_>],
        skin: Option<usize>,
    ) -> Vec<usize> {
        let mut nodes = Vec::new();
        for m in meshes {
            let (mesh, name, skinned) = self.mesh(model, m, skin, 0);
            let mut node = json!({"name": name, "mesh": mesh});
            if let (true, Some(s)) = (skinned, skin) {
                node["skin"] = json!(s);
            }
            nodes.push(self.push("nodes", node));
        }
        nodes
    }

    /// Adds the meshes without nodes or skinning (for instancing) and
    /// returns (mesh index, name) for each. Material indices are relative
    /// to `mat_base`.
    pub fn mesh_list(
        &mut self,
        model: &Model,
        meshes: &[Mesh<'_>],
        mat_base: usize,
    ) -> Vec<(usize, String)> {
        meshes
            .iter()
            .map(|m| {
                let (mesh, name, _) = self.mesh(model, m, None, mat_base);
                (mesh, name)
            })
            .collect()
    }

    fn mesh(
        &mut self,
        model: &Model,
        m: &Mesh<'_>,
        skin: Option<usize>,
        mat_base: usize,
    ) -> (usize, String, bool) {
        {
            let n = m.positions.len();
            let start = first_vertex(m);
            let mut attrs = Map::new();
            let pos: Vec<f32> = m
                .positions
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]].map(|v| v as f32))
                .collect();
            attrs.insert(
                "POSITION".into(),
                json!(self.floats(&pos, "VEC3", Some(ARRAY_BUFFER), true)),
            );
            if let Some(normals) = m.normals {
                let nrm: Vec<f32> = normals
                    .iter()
                    .flat_map(|v| unit([v[0], v[1], v[2]]))
                    .collect();
                attrs.insert(
                    "NORMAL".into(),
                    json!(self.floats(&nrm, "VEC3", Some(ARRAY_BUFFER), false)),
                );
            }
            if let (Some(t), true) = (&m.shape.tangents, m.normals.is_some()) {
                if t.len() >= start + n {
                    let tan: Vec<f32> = t[start..start + n]
                        .iter()
                        .flat_map(|v| {
                            let [x, y, z] = unit([v[0], v[1], v[2]]);
                            [x, y, z, if v[3] < 0.0 { -1.0 } else { 1.0 }]
                        })
                        .collect();
                    attrs.insert(
                        "TANGENT".into(),
                        json!(self.floats(&tan, "VEC4", Some(ARRAY_BUFFER), false)),
                    );
                }
            }
            for (k, set) in m.shape.uv_sets.iter().enumerate() {
                if set.len() < start + n {
                    continue;
                }
                // FMDL UVs, like glTF's, have V = 0 at the first row of the
                // texture (the top of the PNGs `nx2 tex` writes).
                let uv: Vec<f32> = set[start..start + n]
                    .iter()
                    .flat_map(|t| [t[0] as f32, t[1] as f32])
                    .collect();
                attrs.insert(
                    format!("TEXCOORD_{k}"),
                    json!(self.floats(&uv, "VEC2", Some(ARRAY_BUFFER), false)),
                );
            }
            let gradient = self
                .gradients
                .get(mat_base + m.shape.material as usize)
                .copied()
                .flatten();
            if let (Some([a, b]), Some(c)) = (gradient, &m.shape.colors) {
                if c.len() >= start + n {
                    let col: Vec<f32> = c[start..start + n]
                        .iter()
                        .flat_map(|v| {
                            let t = v[0].clamp(0.0, 1.0) as f32;
                            [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
                        })
                        .collect();
                    attrs.insert(
                        "COLOR_0".into(),
                        json!(self.floats(&col, "VEC3", Some(ARRAY_BUFFER), false)),
                    );
                }
            }
            let infl = model.influences(m.shape);
            let skinned = skin.is_some() && infl.len() >= start + n;
            if skinned {
                let sets = if infl[start..start + n].iter().any(|v| v.len() > 4) {
                    2
                } else {
                    1
                };
                let mut joints = vec![0u32; n * 4 * sets];
                let mut weights = vec![0f32; n * 4 * sets];
                for (v, list) in infl[start..start + n].iter().enumerate() {
                    let mut list = list.clone();
                    list.sort_by(|a, b| b.1.total_cmp(&a.1));
                    list.truncate(4 * sets);
                    let sum: f32 = list.iter().map(|x| x.1).sum();
                    if list.is_empty() || sum <= 0.0 {
                        weights[v * 4] = 1.0;
                        continue;
                    }
                    for (k, (b, w)) in list.iter().enumerate() {
                        let at = (k / 4) * n * 4 + v * 4 + k % 4;
                        joints[at] = *b as u32;
                        weights[at] = w / sum;
                    }
                }
                for s in 0..sets {
                    let r = s * n * 4..(s + 1) * n * 4;
                    let j = self.ints(&joints[r.clone()], "VEC4", true, ARRAY_BUFFER);
                    let w = self.floats(&weights[r], "VEC4", Some(ARRAY_BUFFER), false);
                    attrs.insert(format!("JOINTS_{s}"), json!(j));
                    attrs.insert(format!("WEIGHTS_{s}"), json!(w));
                }
            }
            let idx: Vec<u32> = m.faces.iter().flatten().copied().collect();
            let indices = self.ints(&idx, "SCALAR", n <= 0xFFFF, ELEMENT_ARRAY_BUFFER);
            let mut prim = json!({"attributes": attrs, "indices": indices});
            if (m.shape.material as usize) < model.materials.len() {
                prim["material"] = json!(mat_base + m.shape.material as usize);
            }
            let name = if m.lod == 0 {
                m.shape.name.clone()
            } else {
                format!("{}_LOD{}", m.shape.name, m.lod)
            };
            let mesh = self.push("meshes", json!({"name": name, "primitives": [prim]}));
            (mesh, name, skinned)
        }
    }

    /// Adds a plain triangle mesh (3 floats per position/normal/colour,
    /// 2 per UV) and returns its index. `normals`, `colors` and `uvs` may
    /// be empty.
    #[allow(clippy::too_many_arguments)]
    pub fn raw_mesh(
        &mut self,
        name: &str,
        positions: &[f32],
        normals: &[f32],
        colors: &[f32],
        uvs: &[f32],
        indices: &[u32],
        material: Option<usize>,
    ) -> usize {
        let n = positions.len() / 3;
        let mut attrs = Map::new();
        attrs.insert(
            "POSITION".into(),
            json!(self.floats(positions, "VEC3", Some(ARRAY_BUFFER), true)),
        );
        if normals.len() == positions.len() {
            attrs.insert(
                "NORMAL".into(),
                json!(self.floats(normals, "VEC3", Some(ARRAY_BUFFER), false)),
            );
        }
        if colors.len() == positions.len() {
            attrs.insert(
                "COLOR_0".into(),
                json!(self.floats(colors, "VEC3", Some(ARRAY_BUFFER), false)),
            );
        }
        if uvs.len() == 2 * n {
            attrs.insert(
                "TEXCOORD_0".into(),
                json!(self.floats(uvs, "VEC2", Some(ARRAY_BUFFER), false)),
            );
        }
        let idx = self.ints(indices, "SCALAR", n <= 0xFFFF, ELEMENT_ARRAY_BUFFER);
        let mut prim = json!({"attributes": attrs, "indices": idx});
        if let Some(m) = material {
            prim["material"] = json!(m);
        }
        self.push("meshes", json!({"name": name, "primitives": [prim]}))
    }

    pub fn animations(&mut self, anims: &[Animation]) {
        for a in anims {
            let mut samplers = Vec::new();
            let mut channels = Vec::new();
            for c in &a.channels {
                if c.times.is_empty() {
                    continue;
                }
                let (ty, path) = match c.path {
                    Path::Translation => ("VEC3", "translation"),
                    Path::Rotation => ("VEC4", "rotation"),
                    Path::Scale => ("VEC3", "scale"),
                };
                let input = self.floats(&c.times, "SCALAR", None, true);
                let output = self.floats(&c.values, ty, None, false);
                samplers.push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
                channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": c.bone, "path": path}}));
            }
            if !channels.is_empty() {
                self.push(
                    "animations",
                    json!({"name": a.name, "samplers": samplers, "channels": channels}),
                );
            }
        }
    }

    /// Adds texture transform animations through `KHR_animation_pointer`;
    /// they move the base colour and normal textures of the material.
    /// Materials without textures are skipped; the others get a
    /// `KHR_texture_transform` holding the first key. Returns the number
    /// of animations written.
    pub fn uv_animations(&mut self, anims: &[UvAnimation]) -> usize {
        let mut written = 0;
        for a in anims {
            let mut samplers = Vec::new();
            let mut channels = Vec::new();
            for c in &a.channels {
                if c.times.is_empty() {
                    continue;
                }
                let slots = self.texture_transform(c);
                if slots.is_empty() {
                    continue;
                }
                let input = self.floats(&c.times, "SCALAR", None, true);
                for (prop, ty, values) in [
                    ("offset", "VEC2", &c.offset),
                    ("rotation", "SCALAR", &c.rotation),
                    ("scale", "VEC2", &c.scale),
                ] {
                    let output = self.floats(values, ty, None, false);
                    samplers
                        .push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
                    for slot in &slots {
                        let pointer = format!(
                            "/materials/{}{slot}/extensions/KHR_texture_transform/{prop}",
                            c.material
                        );
                        channels.push(json!({
                            "sampler": samplers.len() - 1,
                            "target": {
                                "path": "pointer",
                                "extensions": {"KHR_animation_pointer": {"pointer": pointer}}
                            }
                        }));
                    }
                }
            }
            if !channels.is_empty() {
                self.push(
                    "animations",
                    json!({"name": a.name, "samplers": samplers, "channels": channels}),
                );
                written += 1;
            }
        }
        if written > 0 {
            self.use_extension("KHR_animation_pointer");
        }
        written
    }

    /// Puts the first key of `c` as the transform of the material's base
    /// colour and normal textures; returns the JSON pointers (inside the
    /// material) of the textures it set.
    fn texture_transform(&mut self, c: &UvChannel) -> Vec<&'static str> {
        let transform = json!({"KHR_texture_transform": {
            "offset": [c.offset[0], c.offset[1]],
            "rotation": c.rotation[0],
            "scale": [c.scale[0], c.scale[1]],
        }});
        let mut set = Vec::new();
        if let Some(m) = self
            .json
            .get_mut("materials")
            .and_then(|m| m.get_mut(c.material))
        {
            for slot in ["/pbrMetallicRoughness/baseColorTexture", "/normalTexture"] {
                if let Some(tex) = m.pointer_mut(slot).and_then(Value::as_object_mut) {
                    tex.insert("extensions".into(), transform.clone());
                    set.push(slot);
                }
            }
        }
        if !set.is_empty() {
            self.use_extension("KHR_texture_transform");
        }
        set
    }

    fn use_extension(&mut self, name: &str) {
        let used = self
            .json
            .entry("extensionsUsed")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap();
        if !used.iter().any(|v| v == name) {
            used.push(json!(name));
        }
    }

    /// Finishes the scene (skeleton roots and mesh nodes at the top) and
    /// returns the GLB bytes.
    pub fn finish(mut self, top: &[usize]) -> Vec<u8> {
        let mut scene: Vec<usize> = self
            .json
            .remove("x-roots")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        scene.extend_from_slice(top);
        self.json.insert("scenes".into(), json!([{"nodes": scene}]));
        self.json.insert("scene".into(), json!(0));
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        if !self.bin.is_empty() {
            self.json
                .insert("buffers".into(), json!([{"byteLength": self.bin.len()}]));
        }
        let mut text = serde_json::to_vec(&Value::Object(self.json)).unwrap();
        while !text.len().is_multiple_of(4) {
            text.push(b' ');
        }
        let total = 12
            + 8
            + text.len()
            + if self.bin.is_empty() {
                0
            } else {
                8 + self.bin.len()
            };
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&text);
        if !self.bin.is_empty() {
            out.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
            out.extend_from_slice(b"BIN\0");
            out.extend_from_slice(&self.bin);
        }
        out
    }
}

/// Index of the mesh's first vertex in its shape's vertex arrays.
fn first_vertex(m: &Mesh<'_>) -> usize {
    m.shape.lods.get(m.lod).map_or(0, |l| l.first_vertex)
}

fn unit(v: [f64; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        v.map(|x| (x / len) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_of(glb: &[u8]) -> Value {
        let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        serde_json::from_slice(&glb[20..20 + len]).unwrap()
    }

    #[test]
    fn uv_animations_use_animation_pointer() {
        let materials = [
            MaterialDesc {
                name: "plain".into(),
                ..MaterialDesc::default()
            },
            MaterialDesc {
                name: "water".into(),
                base_color: Some(0),
                normal: Some(0),
                ..MaterialDesc::default()
            },
        ];
        let mut g = Glb::new("test", &[("t".into(), vec![0; 8])], &materials);
        let channel = |material| UvChannel {
            material,
            times: vec![0.0, 1.0],
            offset: vec![0.0, 0.0, 0.0, -1.0],
            rotation: vec![0.0, 0.0],
            scale: vec![2.0, 2.0, 2.0, 2.0],
        };
        let n = g.uv_animations(&[
            UvAnimation {
                name: "scroll".into(),
                channels: vec![channel(1)],
            },
            UvAnimation {
                name: "untextured".into(),
                channels: vec![channel(0)],
            },
        ]);
        assert_eq!(n, 1);
        let j = json_of(&g.finish(&[]));
        assert_eq!(
            j["extensionsUsed"],
            json!(["KHR_texture_transform", "KHR_animation_pointer"])
        );
        let t = &j["materials"][1]["normalTexture"]["extensions"]["KHR_texture_transform"];
        assert_eq!(t["scale"], json!([2.0, 2.0]));
        let a = &j["animations"][0];
        assert_eq!(a["name"], "scroll");
        // offset, rotation and scale of two textures
        assert_eq!(a["channels"].as_array().unwrap().len(), 6);
        assert_eq!(
            a["channels"][1]["target"]["extensions"]["KHR_animation_pointer"]["pointer"],
            "/materials/1/normalTexture/extensions/KHR_texture_transform/offset"
        );
    }
}

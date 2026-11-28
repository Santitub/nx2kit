//! Textures, composed materials and animations for `nx2 model`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use regex::Regex;

use nx2_formats::bake::{self, Bake, Rgba};
use nx2_formats::fmaa::{self, MaterialAnim};
use nx2_formats::fmdl::{Material, Model, MtlOverride};
use nx2_formats::fska::{self, SkeletalAnim};
use nx2_formats::gltf::{
    Alpha, Animation, Channel, MaterialDesc, Path as Target, UvAnimation, UvChannel,
};
use nx2_formats::math::Quat;
use nx2_formats::{image, tex, zs};

use crate::unpack::collect;

/// Frames per second of the game's animations.
pub const FPS: f32 = 30.0;

fn read(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    })
}

/// Texture name of a `.bntx` / `.bntx.zs` path, lowercased.
fn texture_key(p: &Path) -> Option<String> {
    let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
    let stem = name.strip_suffix(".zs").unwrap_or(&name);
    stem.strip_suffix(".bntx").map(str::to_owned)
}

/// Decoded textures by name, read on demand from texture directories and
/// from the model file itself.
pub struct TexLib<'a> {
    files: HashMap<String, Loader<'a>>,
    cache: Mutex<HashMap<String, Option<Arc<Rgba>>>>,
}

/// Reads the bytes of one texture file (`.bntx`, possibly `.zs`).
pub type Loader<'a> = Box<dyn Fn() -> Option<Vec<u8>> + Send + Sync + 'a>;

impl<'a> TexLib<'a> {
    pub fn new(dirs: &[PathBuf]) -> Result<TexLib<'static>> {
        let mut found = Vec::new();
        for d in dirs {
            collect(d, &mut found)?;
        }
        Ok(TexLib::from_loaders(found.into_iter().filter_map(|p| {
            let key = texture_key(&p)?;
            Some((key, Box::new(move || read(&p).ok()) as Loader<'static>))
        })))
    }

    /// Textures by name from any source; later names replace earlier ones.
    pub fn from_loaders(files: impl IntoIterator<Item = (String, Loader<'a>)>) -> TexLib<'a> {
        TexLib {
            files: files.into_iter().collect(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Texture name of a `.bntx` / `.bntx.zs` file name, lowercased.
    pub fn key(name: &str) -> Option<String> {
        texture_key(Path::new(name))
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    fn decode(t: &tex::Texture, normal: bool) -> Option<Rgba> {
        let (w, h) = t.mip_size(0);
        let mut px = t.rgba(0, 0).ok()?;
        // Two-channel normal maps (BC5, RG8, or ASTC with B forced to 0
        // by the channel mapping) store X and Y only.
        let two_channel = px.chunks_exact(4).all(|p| p[2] == 0);
        if normal && two_channel {
            for p in px.chunks_exact_mut(4) {
                let x = p[0] as f32 / 127.5 - 1.0;
                let y = p[1] as f32 / 127.5 - 1.0;
                let z = (1.0 - x * x - y * y).max(0.0).sqrt();
                p[2] = ((z + 1.0) * 127.5).round() as u8;
                p[3] = 255;
            }
        }
        Some(Rgba::new(w, h, px))
    }

    /// A texture by name; `embedded` are the textures of the model file.
    pub fn get(&self, name: &str, embedded: &[tex::Texture], normal: bool) -> Option<Arc<Rgba>> {
        let key = format!(
            "{}{}",
            name.to_ascii_lowercase(),
            if normal { "#n" } else { "" }
        );
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let decoded = embedded
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
            .and_then(|t| Self::decode(t, normal))
            .or_else(|| {
                let load = self.files.get(&name.to_ascii_lowercase())?;
                let raw = load()?;
                let raw = if zs::is_frame(&raw) {
                    zs::decompress(&raw).ok()?
                } else {
                    raw
                };
                let all = tex::load(&raw).ok()?;
                let t = all
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(name))
                    .or(all.first())?;
                Self::decode(t, normal)
            })
            .map(Arc::new);
        self.cache.lock().unwrap().insert(key, decoded.clone());
        decoded
    }
}

/// The albedo and normal textures of a material (first set of each).
fn slot_texture(m: &Material, kind: &str) -> Option<String> {
    let mut slots: Vec<&String> = m
        .samplers
        .iter()
        .filter(|s| {
            s.strip_prefix('_')
                .and_then(|r| r.strip_prefix(kind))
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    slots.sort();
    slots.first().and_then(|s| m.texture(s))
}

/// The images and materials of a model, ready for OBJ or glTF.
pub struct Textures {
    /// (file name without extension, image)
    pub images: Vec<(String, Arc<Rgba>)>,
    pub materials: Vec<MaterialDesc>,
    pub mtl: Vec<Option<MtlOverride>>,
    pub baked: usize,
}

fn has_alpha(img: &Rgba) -> bool {
    let n = img.pixels.len() / 4;
    let cut = img.pixels.chunks_exact(4).filter(|p| p[3] < 128).count();
    cut * 200 > n
}

pub fn textures(model: &Model, model_data: &[u8], lib: &TexLib) -> Textures {
    let embedded = tex::parse_bfres(model_data).unwrap_or_default();
    let mut out = Textures {
        images: Vec::new(),
        materials: Vec::new(),
        mtl: Vec::new(),
        baked: 0,
    };
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut add = |out: &mut Textures, name: String, img: Arc<Rgba>| -> usize {
        *index.entry(name.clone()).or_insert_with(|| {
            out.images.push((name, img));
            out.images.len() - 1
        })
    };
    for m in &model.materials {
        let mut desc = MaterialDesc {
            name: m.name.clone(),
            ..MaterialDesc::default()
        };
        let mut over = None;
        if let Some(n) = slot_texture(m, "n").and_then(|n| Some((lib.get(&n, &embedded, true)?, n)))
        {
            desc.normal = Some(add(&mut out, n.1, n.0));
        }
        match bake::plan(m) {
            Some(Bake::Transparent) => {
                desc.alpha = Alpha::Blend;
                desc.factor = Some([1.0, 1.0, 1.0, 0.0]);
                desc.normal = None;
                over = Some(MtlOverride::default());
            }
            Some(plan) => {
                let get = |n: &str| lib.get(n, &embedded, false).map(|t| (*t).clone());
                if let Some(img) = plan.run(get) {
                    let opaque = matches!(plan, Bake::Eye { .. });
                    let name = format!("{}_Baked", m.name);
                    desc.base_color = Some(add(&mut out, name.clone(), Arc::new(img)));
                    desc.alpha = if opaque { Alpha::Opaque } else { Alpha::Blend };
                    desc.double_sided = !opaque;
                    desc.vertex_gradient = plan.gradient();
                    over = Some(MtlOverride {
                        diffuse: Some(name),
                        alpha: !opaque,
                        // OBJ has no vertex colours: the middle of the gradient.
                        tint: plan
                            .gradient()
                            .map(|[a, b]| [0, 1, 2].map(|k| (a[k] + b[k]) / 2.0)),
                    });
                    out.baked += 1;
                }
            }
            None => {
                let albedo =
                    slot_texture(m, "a").and_then(|a| Some((lib.get(&a, &embedded, false)?, a)));
                if let Some((img, a)) = albedo {
                    if has_alpha(&img) {
                        desc.alpha = Alpha::Mask;
                        desc.double_sided = true;
                    }
                    desc.base_color = Some(add(&mut out, a, img));
                } else if let Some([r, g, b]) = bake::fallback_color(m) {
                    desc.factor = Some([r, g, b, 1.0]);
                    desc.double_sided = true;
                }
            }
        }
        out.materials.push(desc);
        out.mtl.push(over);
    }
    out
}

impl Textures {
    pub fn png(&self, i: usize) -> Result<Vec<u8>> {
        let img = &self.images[i].1;
        Ok(image::png_rgba(img.width, img.height, &img.pixels, false)?)
    }

    /// Writes every image as `<dir>/<name>.png`.
    pub fn write(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        for (i, (name, _)) in self.images.iter().enumerate() {
            fs::write(dir.join(format!("{name}.png")), self.png(i)?)
                .context("cannot write texture")?;
        }
        Ok(())
    }

    /// Also writes the plain textures of every material slot (used by
    /// the MTL for normal and roughness maps).
    pub fn write_slots(
        &self,
        model: &Model,
        model_data: &[u8],
        lib: &TexLib,
        dir: &Path,
    ) -> Result<()> {
        let embedded = tex::parse_bfres(model_data).unwrap_or_default();
        for m in &model.materials {
            for (slot, t) in nx2_formats::fmdl::pair_slots(m) {
                let path = dir.join(format!("{t}.png"));
                if path.exists() {
                    continue;
                }
                let normal = slot.starts_with("_n") && !slot.starts_with("_ns");
                if let Some(img) = lib.get(&t, &embedded, normal) {
                    fs::write(
                        &path,
                        image::png_rgba(img.width, img.height, &img.pixels, false)?,
                    )
                    .context("cannot write texture")?;
                }
            }
        }
        Ok(())
    }
}

/// Skeletal animations of the given files whose names match `filter`.
/// Skeletal and material animations of the given `.anim.bfres` files
/// whose names match `filter`.
pub fn load_animations(
    files: &[PathBuf],
    filter: Option<&Regex>,
) -> Result<(Vec<SkeletalAnim>, Vec<MaterialAnim>)> {
    let keep = |n: &str| filter.is_none_or(|r| r.is_match(n));
    let mut skeletal = Vec::new();
    let mut material = Vec::new();
    for f in files {
        let data = read(f)?;
        if fska::has_animations(&data) {
            let anims = fska::parse(&data).with_context(|| format!("{}", f.display()))?;
            skeletal.extend(anims.into_iter().filter(|a| keep(&a.name)));
        }
        if fmaa::has_material_anims(&data) {
            let anims = fmaa::parse(&data).with_context(|| format!("{}", f.display()))?;
            material.extend(anims.into_iter().filter(|a| keep(&a.name)));
        }
    }
    Ok((skeletal, material))
}

/// `ns_tex_mtx0` (texture SRT of the first UV set: mode, scale x/y,
/// rotation, translation x/y).
const TEX_MTX0: u64 = 0x5e0f_8e35_9deb_7624;

/// Samples the UV scroll (`ns_tex_mtx0`) of the material animations on
/// the model's `materials` (matched by name) at [`FPS`]. When some
/// animations are named like the model (`name`), only those are used:
/// models of one pack often share material names. The game's
/// `uv * scale + translation` becomes a glTF texture transform with V
/// flipped; the rotation is passed through unchanged.
pub fn sample_uv(materials: &[Material], name: &str, anims: &[MaterialAnim]) -> Vec<UvAnimation> {
    let own = anims.iter().any(|a| a.name == name);
    let mut out = Vec::new();
    for a in anims.iter().filter(|a| !own || a.name == name) {
        // Scroll curves often cover one texture repeat of a much longer
        // looping animation (the game repeats them): end at the last key
        // so that looping the glTF animation keeps scrolling.
        let last = a
            .materials
            .iter()
            .flat_map(|t| &t.params)
            .filter(|p| p.hash == TEX_MTX0)
            .flat_map(|p| &p.curves)
            .filter_map(|c| c.frames.last().copied())
            .fold(0.0f32, f32::max);
        let end = if a.looping && last >= 1.0 {
            (last.ceil() as u32).min(a.frames)
        } else {
            a.frames
        };
        let frames: Vec<f32> = (0..=end.max(1)).map(|f| f as f32).collect();
        let times: Vec<f32> = frames.iter().map(|f| f / FPS).collect();
        let mut channels = Vec::new();
        for t in &a.materials {
            let Some(material) = materials.iter().position(|m| m.name == t.material) else {
                continue;
            };
            let Some(p) = t.params.iter().find(|p| p.hash == TEX_MTX0) else {
                continue;
            };
            if p.curves.is_empty() {
                continue;
            }
            // offset x/y, rotation, scale x/y per frame
            let mut values = Vec::with_capacity(frames.len() * 5);
            for &f in &frames {
                let mut srt = [0.0, 1.0, 1.0, 0.0, 0.0, 0.0];
                for &(k, v) in &p.constants {
                    if let Some(x) = srt.get_mut(k as usize) {
                        *x = v;
                    }
                }
                for curve in &p.curves {
                    if let (Some(x), Some(v)) =
                        (srt.get_mut(curve.target as usize / 4), curve.scalar(f))
                    {
                        *x = v;
                    }
                }
                let [_, sx, sy, rot, tx, ty] = srt;
                values.extend([tx, ty, rot, sx, sy]);
            }
            let mut t = times.clone();
            simplify(&mut t, &mut values, 5);
            let mut c = UvChannel {
                material,
                times: t,
                offset: Vec::new(),
                rotation: Vec::new(),
                scale: Vec::new(),
            };
            for v in values.chunks_exact(5) {
                c.offset.extend_from_slice(&v[..2]);
                c.rotation.push(v[2]);
                c.scale.extend_from_slice(&v[3..]);
            }
            channels.push(c);
        }
        if !channels.is_empty() {
            out.push(UvAnimation {
                name: a.name.clone(),
                channels,
            });
        }
    }
    out
}

/// Removes keys that lie on the line between their neighbours.
fn simplify(times: &mut Vec<f32>, values: &mut Vec<f32>, n: usize) {
    if times.len() < 3 {
        return;
    }
    let mut keep_t = vec![times[0]];
    let mut keep_v = values[..n].to_vec();
    for k in 1..times.len() - 1 {
        let (t0, t1, t2) = (*keep_t.last().unwrap(), times[k], times[k + 1]);
        let a = &keep_v[keep_v.len() - n..];
        let b = &values[k * n..(k + 1) * n];
        let c = &values[(k + 1) * n..(k + 2) * n];
        let u = (t1 - t0) / (t2 - t0);
        let linear = (0..n).all(|i| (a[i] + (c[i] - a[i]) * u - b[i]).abs() < 1e-5);
        if !linear {
            keep_t.push(t1);
            keep_v.extend_from_slice(b);
        }
    }
    keep_t.push(times[times.len() - 1]);
    keep_v.extend_from_slice(&values[values.len() - n..]);
    *times = keep_t;
    *values = keep_v;
}

/// Samples the animations on the model's skeleton at [`FPS`]. Returns the
/// glTF animations and the number of animated bones missing in the model.
pub fn sample(model: &Model, anims: &[SkeletalAnim]) -> (Vec<Animation>, usize) {
    let bones: HashMap<&str, usize> = model
        .skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    let mut missing = 0;
    let mut out = Vec::new();
    for a in anims {
        let frames: Vec<f32> = (0..=a.frame_count.max(1)).map(|f| f as f32).collect();
        let times: Vec<f32> = frames.iter().map(|f| f / FPS).collect();
        let mut channels = Vec::new();
        for b in &a.bones {
            let Some(&bone) = bones.get(b.name.as_str()) else {
                missing += 1;
                continue;
            };
            let poses: Vec<_> = frames.iter().map(|&f| b.pose(f)).collect();
            let mut push = |path: Target, n: usize, values: Vec<f32>, animated: bool| {
                let (mut t, mut v) = if animated {
                    (times.clone(), values)
                } else {
                    (vec![0.0], values[..n].to_vec())
                };
                simplify(&mut t, &mut v, n);
                channels.push(Channel {
                    bone,
                    path,
                    times: t,
                    values: v,
                });
            };
            if poses[0].translation.is_some() {
                let v = poses
                    .iter()
                    .flat_map(|p| p.translation.unwrap().map(|x| x as f32))
                    .collect();
                push(Target::Translation, 3, v, b.animates(0x10));
            }
            if poses[0].rotation.is_some() {
                let mut prev: Option<Quat> = None;
                let mut v = Vec::with_capacity(poses.len() * 4);
                for p in &poses {
                    let mut q = p.rotation.unwrap();
                    if prev.is_some_and(|r| r.dot(&q) < 0.0) {
                        q = Quat(q.0.map(|x| -x));
                    }
                    v.extend(q.0.map(|x| x as f32));
                    prev = Some(q);
                }
                push(
                    Target::Rotation,
                    4,
                    v,
                    b.animates(0x20) || b.curves.iter().any(|c| c.quaternion),
                );
            }
            if poses[0].scale.is_some() {
                let v = poses
                    .iter()
                    .flat_map(|p| p.scale.unwrap().map(|x| x as f32))
                    .collect();
                push(Target::Scale, 3, v, b.animates(0x04));
            }
        }
        out.push(Animation {
            name: a.name.clone(),
            channels,
        });
    }
    (out, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uv_scroll_ends_at_the_last_key_of_looping_anims() {
        let material = |name: &str| Material {
            name: name.into(),
            samplers: Vec::new(),
            textures: Vec::new(),
            params: Vec::new(),
            shader: None,
            options: Vec::new(),
        };
        let scroll = |anim: &str, end: f32| MaterialAnim {
            name: anim.into(),
            frames: 1000,
            looping: true,
            textures: Vec::new(),
            materials: vec![fmaa::MaterialTrack {
                material: "Mt_Water".into(),
                params: vec![fmaa::ParamAnim {
                    hash: TEX_MTX0,
                    name: None,
                    curves: vec![fska::Curve {
                        target: 5 * 4,
                        frames: vec![0.0, end],
                        values: vec![0.0, -2.0],
                        slopes: None,
                        quaternion: false,
                        step: false,
                    }],
                    constants: vec![(1, 2.0), (2, 2.0)],
                }],
                patterns: Vec::new(),
            }],
        };
        let mats = [material("Other"), material("Mt_Water")];
        let anims = [scroll("Model_01", 60.0), scroll("Model_02", 90.0)];
        let uv = sample_uv(&mats, "Model_01", &anims);
        assert_eq!(uv.len(), 1, "only the animation named like the model");
        let c = &uv[0].channels[0];
        assert_eq!(c.material, 1);
        // linear: two keys, at frames 0 and 60
        assert_eq!(c.times, vec![0.0, 60.0 / FPS]);
        // same V direction as the game: the translation as is
        assert_eq!(c.offset, vec![0.0, 0.0, 0.0, -2.0]);
        assert_eq!(c.scale, vec![2.0; 4]);
        assert_eq!(sample_uv(&mats, "Unrelated", &anims).len(), 2);
    }

    #[test]
    fn simplify_drops_collinear_keys() {
        let mut t = vec![0.0, 1.0, 2.0, 3.0, 4.0];
        let mut v = vec![0.0, 1.0, 2.0, 2.0, 2.0];
        simplify(&mut t, &mut v, 1);
        assert_eq!(t, vec![0.0, 2.0, 4.0]);
        assert_eq!(v, vec![0.0, 2.0, 2.0]);
    }

    #[test]
    fn texture_key_strips_extensions() {
        assert_eq!(
            texture_key(Path::new("a/Foo_Alb.bntx.zs")).as_deref(),
            Some("foo_alb")
        );
        assert_eq!(texture_key(Path::new("Foo.png")), None);
    }
}

//! `nx2 scene`: a stage of the game (`Banc/**/<Stage>_{Static,Dynamic}.bcett.byml`)
//! as one glTF scene with every placed actor that has a model, plus a JSON
//! with all placements (model or not) and their parameters.
//!
//! Actor -> model: `Pack/Actor/<Gyaml>.pack` holds the actor's
//! `ActorParam` (and its `$parent` chain); its `ModelInfoRef` names a
//! `ModelInfo` with `ModelProjectName` and `FmdbName`, which is the file
//! `Model/<project>.<fmdb>.bfres` (or `Model/<project>.bfres`).
//! Rotations are Euler angles in radians applied as Rz·Ry·Rx (sead).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use regex::Regex;
use serde_json::{json, Value};

use nx2_formats::bake::Rgba;
use nx2_formats::byml::{self, Value as B};
use nx2_formats::gltf::{Glb, MaterialDesc};
use nx2_formats::image;
use nx2_formats::{fmdl, sarc, zs};

use crate::fmt::count;
use crate::romfs::Romfs;
use crate::scene::{self, Loader, TexLib};

pub struct Options {
    pub stages: Option<String>,
    pub list: bool,
    pub output: PathBuf,
    pub textures: bool,
    pub texture_size: Option<u32>,
    pub markers: bool,
}

// ------------------------------------------------------------- BYML ----

fn get<'v>(v: &'v B, key: &str) -> Option<&'v B> {
    match v {
        B::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn as_str(v: &B) -> Option<&str> {
    match v {
        B::String(s) => Some(s),
        _ => None,
    }
}

fn as_f64(v: &B) -> Option<f64> {
    Some(match v {
        B::Float(f) => *f as f64,
        B::Double(f) => *f,
        B::Int(i) | B::Int64(i) => *i as f64,
        B::UInt(u) | B::UInt64(u) => *u as f64,
        _ => return None,
    })
}

fn vec3(v: Option<&B>, default: f64) -> [f64; 3] {
    match v {
        Some(B::Array(a)) if a.len() >= 3 => [0, 1, 2].map(|i| as_f64(&a[i]).unwrap_or(default)),
        Some(x) => as_f64(x).map_or([default; 3], |s| [s; 3]),
        None => [default; 3],
    }
}

/// BYML as JSON (for the placement report).
fn to_json(v: &B) -> Value {
    match v {
        B::Null => Value::Null,
        B::Bool(b) => json!(b),
        B::Int(i) | B::Int64(i) => json!(i),
        B::UInt(u) | B::UInt64(u) => json!(u),
        B::Float(f) => json!(f),
        B::Double(f) => json!(f),
        B::String(s) => json!(s),
        B::Binary(b) | B::File(b, _) => json!(hex::encode(b)),
        B::Array(a) => Value::Array(a.iter().map(to_json).collect()),
        B::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
        B::Hash32(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (format!("{k:08X}"), to_json(v)))
                .collect(),
        ),
        B::Hash64(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (format!("{k:016X}"), to_json(v)))
                .collect(),
        ),
    }
}

fn parse_byml(data: &[u8]) -> Option<B> {
    byml::parse(data).ok().map(|d| d.root)
}

// -------------------------------------------------------- placements ----

struct Placement {
    gyaml: String,
    name: Option<String>,
    hash: Option<u64>,
    t: [f64; 3],
    r: [f64; 3],
    s: [f64; 3],
    source: &'static str,
    raw: Value,
}

fn placements(root: &B, source: &'static str, out: &mut Vec<Placement>) {
    let Some(B::Array(actors)) = get(root, "Actors") else {
        return;
    };
    for a in actors {
        let Some(gyaml) = get(a, "Gyaml").and_then(as_str) else {
            continue;
        };
        out.push(Placement {
            gyaml: gyaml.to_string(),
            name: get(a, "Name").and_then(as_str).map(str::to_string),
            hash: get(a, "Hash").and_then(|h| match h {
                B::UInt(u) | B::UInt64(u) => Some(*u),
                B::Int(i) | B::Int64(i) => Some(*i as u64),
                _ => None,
            }),
            t: vec3(get(a, "Translate"), 0.0),
            r: vec3(get(a, "Rotate"), 0.0),
            s: vec3(get(a, "Scale"), 1.0),
            source,
            raw: to_json(a),
        });
    }
}

/// Quaternion (x, y, z, w) of Rz·Ry·Rx.
fn quat(r: [f64; 3]) -> [f32; 4] {
    let (sx, cx) = (r[0] / 2.0).sin_cos();
    let (sy, cy) = (r[1] / 2.0).sin_cos();
    let (sz, cz) = (r[2] / 2.0).sin_cos();
    [
        sx * cy * cz - cx * sy * sz,
        cx * sy * cz + sx * cy * sz,
        cx * cy * sz - sx * sy * cz,
        cx * cy * cz + sx * sy * sz,
    ]
    .map(|v| v as f32)
}

// ------------------------------------------------------ actor -> model ----

/// `Work/Actor/X.engine__actor__ActorParam.gyml` or `?Actor/X...bgyml`
/// -> the member path inside the pack.
fn member_path(reference: &str) -> String {
    let r = reference.trim_start_matches('?');
    let r = r.strip_prefix("Work/").unwrap_or(r);
    match r.strip_suffix(".gyml") {
        Some(s) => format!("{s}.bgyml"),
        None => r.to_string(),
    }
}

fn pack_members(data: &[u8]) -> HashMap<String, Vec<u8>> {
    let mut out = HashMap::new();
    if let Ok(entries) = sarc::entries(data) {
        for e in entries {
            let bytes = if zs::is_frame(e.data) {
                match zs::decompress(e.data) {
                    Ok(b) => b,
                    Err(_) => continue,
                }
            } else {
                e.data.to_vec()
            };
            let name = e.name.strip_suffix(".zs").unwrap_or(&e.name).to_string();
            out.insert(name, bytes);
        }
    }
    out
}

/// Follows a document's `$parent` chain until `pick` finds something.
fn lookup<T>(
    members: &HashMap<String, Vec<u8>>,
    start: &str,
    pick: impl Fn(&B) -> Option<T>,
) -> Option<T> {
    let mut path = start.to_string();
    for _ in 0..12 {
        let doc = parse_byml(members.get(&path)?)?;
        if let Some(v) = pick(&doc) {
            return Some(v);
        }
        path = member_path(get(&doc, "$parent").and_then(as_str)?);
    }
    None
}

/// The model file of an actor, as a plain romfs path.
/// Model files by name: `Model/<project>.<fmdb>.bfres` under its FMDB name
/// and `Model/<project>.bfres` under the project name.
pub(crate) fn model_index(romfs: &Romfs) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for p in romfs.paths() {
        let Some(stem) = p
            .strip_prefix("Model/")
            .and_then(|s| s.strip_suffix(".bfres"))
        else {
            continue;
        };
        if stem.contains('/') {
            continue;
        }
        match stem.split('.').collect::<Vec<_>>()[..] {
            [project] => {
                out.entry(project.to_string())
                    .or_insert_with(|| p.to_string());
            }
            [_, fmdb] if fmdb != "anim" && fmdb != "camera" => {
                out.insert(fmdb.to_string(), p.to_string());
            }
            _ => {}
        }
    }
    out
}

/// Games without actor packs (Mario Kart World) name models after the
/// actor: `CmnObj_Coin000_A_00` -> `Model/CmnObj_Coin000.CmnObj_Coin000_A.bfres`.
/// Tries the actor name, then drops `_suffix`es from the end.
pub(crate) fn model_by_name(index: &HashMap<String, String>, gyaml: &str) -> Option<String> {
    let file = gyaml.rsplit('/').next()?;
    let mut name = file.split('.').next()?;
    loop {
        if let Some(p) = index.get(name) {
            return Some(p.clone());
        }
        name = &name[..name.rfind('_')?];
    }
}

/// Course geometry that the placement files do not list (Mario Kart World
/// models each course in world space): `Race_Central_A_00` and
/// `BalloonBattle_Central_00` -> `Stage_Central_A`.
fn course_models(index: &HashMap<String, String>, stage: &str) -> Vec<String> {
    let leaf = stage.rsplit('/').next().unwrap_or(stage);
    let leaf = leaf.split('[').next().unwrap_or(leaf);
    let tokens: Vec<&str> = leaf.split('_').collect();
    let mut out = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let letter = tokens
            .get(i + 1)
            .filter(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_uppercase()))
            .copied()
            .unwrap_or("A");
        if let Some(p) = index.get(&format!("Stage_{t}_{letter}")) {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
    }
    out
}

pub(crate) fn actor_model(
    romfs: &Romfs,
    index: &HashMap<String, String>,
    gyaml: &str,
) -> Option<String> {
    let Some(pack) = romfs.get(&format!("Pack/Actor/{gyaml}.pack")) else {
        return model_by_name(index, gyaml);
    };
    let members = pack_members(&pack);
    let param = format!("Actor/{gyaml}.engine__actor__ActorParam.bgyml");
    let info_ref = lookup(&members, &param, |d| {
        get(get(d, "Components")?, "ModelInfoRef")
            .and_then(as_str)
            .map(member_path)
    })?;
    let field = |key: &'static str| {
        lookup(&members, &info_ref, move |d| {
            get(d, key)
                .and_then(as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
    };
    let project = field("ModelProjectName")?;
    let fmdb = field("FmdbName");
    if let Some(f) = &fmdb {
        let p = format!("Model/{project}.{f}.bfres");
        if romfs.contains(&p) {
            return Some(p);
        }
    }
    let p = format!("Model/{project}.bfres");
    romfs.contains(&p).then_some(p)
}

// ------------------------------------------------------------ models ----

struct Loaded {
    /// (name, PNG) of each image the model's materials use.
    images: Vec<(String, Vec<u8>)>,
    materials: Vec<MaterialDesc>,
    model: fmdl::Model,
}

fn shrink(img: &Rgba, max: u32) -> Rgba {
    let max = max as usize;
    let mut cur = img.clone();
    while cur.width.max(cur.height) > max && cur.width >= 2 && cur.height >= 2 {
        let (w, h) = (cur.width / 2, cur.height / 2);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                for c in 0..4 {
                    let at =
                        |xx: usize, yy: usize| cur.pixels[(yy * cur.width + xx) * 4 + c] as u32;
                    let v = at(2 * x, 2 * y)
                        + at(2 * x + 1, 2 * y)
                        + at(2 * x, 2 * y + 1)
                        + at(2 * x + 1, 2 * y + 1);
                    px[(y * w + x) * 4 + c] = (v / 4) as u8;
                }
            }
        }
        cur = Rgba {
            width: w,
            height: h,
            pixels: px,
        };
    }
    cur
}

fn load_model(romfs: &Romfs, path: &str, lib: &TexLib, opts: &Options) -> Result<Loaded> {
    let data = romfs.get(path).context("cannot read the model")?;
    let model = fmdl::parse(&data)?;
    if !model.has_data {
        bail!("model without geometry");
    }
    let (images, materials) = if opts.textures {
        let tx = scene::textures(&model, &data, lib);
        let images = tx
            .images
            .iter()
            .map(|(name, img)| {
                let img: Arc<Rgba> = match opts.texture_size {
                    Some(m) if img.width.max(img.height) > m as usize => Arc::new(shrink(img, m)),
                    _ => img.clone(),
                };
                let png = image::png_rgba(img.width, img.height, &img.pixels, false)?;
                // Baked images are specific to this model's materials.
                let key = if name.ends_with("_Baked") {
                    format!("{path}:{name}")
                } else {
                    name.clone()
                };
                Ok((key, png))
            })
            .collect::<Result<Vec<_>>>()?;
        (images, tx.materials)
    } else {
        let mats = model
            .materials
            .iter()
            .map(|m| MaterialDesc {
                name: m.name.clone(),
                ..Default::default()
            })
            .collect();
        (Vec::new(), mats)
    };
    Ok(Loaded {
        images,
        materials,
        model,
    })
}

// ------------------------------------------------------------- stages ----

/// Stage name -> its Banc files (`Static` first).
fn stages(romfs: &Romfs) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in romfs.paths() {
        let Some(rest) = p.strip_prefix("Banc/") else {
            continue;
        };
        let Some(stem) = rest.strip_suffix(".bcett.byml") else {
            continue;
        };
        let stage = stem
            .strip_suffix("_Static")
            .or_else(|| stem.strip_suffix("_Dynamic"))
            .unwrap_or(stem);
        out.entry(stage.to_string())
            .or_default()
            .push(p.to_string());
    }
    for files in out.values_mut() {
        files.sort_by_key(|f| (!f.ends_with("_Static.bcett.byml"), f.clone()));
    }
    out
}

/// Textures by name, from the whole romfs.
pub(crate) fn tex_lib<'r>(romfs: &'r Romfs) -> TexLib<'r> {
    let tex: Vec<(String, Loader<'r>)> = romfs
        .paths()
        .into_iter()
        .filter_map(|p| {
            let name = p.rsplit('/').next().unwrap_or(p);
            let key = TexLib::key(name).or_else(|| TexLib::key(&format!("{name}.zs")))?;
            let path = p.to_string();
            let load: Loader<'r> = Box::new(move || romfs.get(&path));
            Some((key, load))
        })
        .collect();
    TexLib::from_loaders(tex)
}

pub fn run(romfs: &Romfs, opts: &Options) -> Result<ExitCode> {
    let all = stages(romfs);
    if all.is_empty() {
        bail!("no Banc/**/*.bcett.byml files in {}", romfs.describe());
    }
    let filter = opts
        .stages
        .as_deref()
        .map(Regex::new)
        .transpose()
        .context("invalid --stage pattern")?;
    let chosen: Vec<(&String, &Vec<String>)> = all
        .iter()
        .filter(|(s, _)| filter.as_ref().is_none_or(|r| r.is_match(s)))
        .collect();
    if opts.list || filter.is_none() {
        for (s, files) in &chosen {
            println!("{s}  ({} files)", files.len());
        }
        if !opts.list {
            eprintln!(
                "{} stages; choose with --stage REGEX (e.g. --stage '^{}$')",
                count(chosen.len()),
                chosen.first().map_or("", |c| c.0.as_str())
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    if chosen.is_empty() {
        bail!("no stage matches the pattern (use --list)");
    }

    let lib = tex_lib(romfs);
    fs::create_dir_all(&opts.output)
        .with_context(|| format!("cannot create {}", opts.output.display()))?;

    let index = model_index(romfs);
    let mut model_of: HashMap<String, Option<String>> = HashMap::new();
    let mut failed = 0;
    for (stage, files) in chosen {
        let started = std::time::Instant::now();
        let mut list = Vec::new();
        for f in files {
            let source = if f.ends_with("_Dynamic.bcett.byml") {
                "Dynamic"
            } else {
                "Static"
            };
            match romfs.get(f).as_deref().and_then(parse_byml) {
                Some(root) => placements(&root, source, &mut list),
                None => eprintln!("warning: {f}: cannot read"),
            }
        }
        // Resolve the new actor names in parallel.
        let mut names: Vec<&str> = list.iter().map(|p| p.gyaml.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let new: Vec<(String, Option<String>)> = names
            .par_iter()
            .filter(|n| !model_of.contains_key(**n))
            .map(|n| (n.to_string(), actor_model(romfs, &index, n)))
            .collect();
        model_of.extend(new);

        let courses = course_models(&index, stage);
        let mut paths: Vec<&str> = list
            .iter()
            .filter_map(|p| model_of.get(&p.gyaml).and_then(|m| m.as_deref()))
            .chain(courses.iter().map(String::as_str))
            .collect();
        paths.sort_unstable();
        paths.dedup();
        let loaded: Vec<(&str, Result<Loaded>)> = paths
            .par_iter()
            .map(|p| (*p, load_model(romfs, p, &lib, opts)))
            .collect();

        let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
        let mut glb = Glb::empty(&generator);
        let mut image_index: HashMap<String, usize> = HashMap::new();
        let mut meshes_of: HashMap<&str, Vec<(usize, String)>> = HashMap::new();
        let mut problems = Vec::new();
        for (path, res) in loaded {
            let l = match res {
                Ok(l) => l,
                Err(e) => {
                    problems.push(json!({"model": path, "error": format!("{e:#}")}));
                    continue;
                }
            };
            let remap: Vec<usize> = l
                .images
                .iter()
                .map(|(name, png)| {
                    *image_index.entry(name.clone()).or_insert_with(|| {
                        glb.add_images(&[(
                            name.rsplit(':').next().unwrap_or(name).to_string(),
                            png.clone(),
                        )])
                    })
                })
                .collect();
            let mats: Vec<MaterialDesc> = l
                .materials
                .iter()
                .map(|m| MaterialDesc {
                    base_color: m.base_color.and_then(|i| remap.get(i).copied()),
                    normal: m.normal.and_then(|i| remap.get(i).copied()),
                    ..m.clone()
                })
                .collect();
            let mat_base = glb.add_materials(&mats, 0);
            match l.model.meshes(fmdl::LodSelection::One(0)) {
                Ok(meshes) => {
                    meshes_of.insert(path, glb.mesh_list(&l.model, &meshes, mat_base));
                }
                Err(e) => problems.push(json!({"model": path, "error": e.to_string()})),
            }
        }

        let mut top = Vec::new();
        for c in &courses {
            if let Some(meshes) = meshes_of.get(c.as_str()) {
                let children: Vec<usize> = meshes
                    .iter()
                    .map(|(m, name)| glb.node(json!({"name": name, "mesh": m})))
                    .collect();
                top.push(glb.node(json!({
                    "name": c.rsplit('/').next().unwrap_or(c),
                    "children": children,
                    "extras": {"course": c},
                })));
            }
        }
        let mut placed = 0usize;
        let mut report = Vec::new();
        let mut missing: BTreeMap<&str, usize> = BTreeMap::new();
        for p in &list {
            let model = model_of.get(&p.gyaml).and_then(|m| m.as_deref());
            let meshes = model.and_then(|m| meshes_of.get(m));
            report.push(json!({
                "gyaml": p.gyaml,
                "name": p.name,
                "hash": p.hash,
                "source": p.source,
                "model": model,
                "translate": p.t,
                "rotate": p.r,
                "scale": p.s,
                "data": p.raw,
            }));
            if meshes.is_none() {
                *missing.entry(p.gyaml.as_str()).or_default() += 1;
                if !opts.markers {
                    continue;
                }
            }
            let children: Vec<usize> = meshes
                .into_iter()
                .flatten()
                .map(|(m, name)| glb.node(json!({"name": name, "mesh": m})))
                .collect();
            let mut node = json!({
                "name": p.name.clone().unwrap_or_else(|| p.gyaml.clone()),
                "translation": p.t.map(|v| v as f32),
                "rotation": quat(p.r),
                "scale": p.s.map(|v| v as f32),
                "extras": {"gyaml": p.gyaml, "hash": p.hash.map(|h| h.to_string()), "source": p.source},
            });
            if !children.is_empty() {
                node["children"] = json!(children);
                placed += 1;
            }
            top.push(glb.node(node));
        }
        let root = glb.node(json!({"name": stage, "children": top}));
        let base = opts.output.join(stage.replace('/', "_"));
        let glb_path = base.with_extension("glb");
        fs::write(&glb_path, glb.finish(&[root]))
            .with_context(|| format!("cannot write {}", glb_path.display()))?;
        let doc = json!({
            "stage": stage,
            "files": files,
            "course_models": courses,
            "placements": report,
            "without_model": missing,
            "model_errors": problems,
        });
        let json_path = base.with_extension("json");
        fs::write(&json_path, serde_json::to_string_pretty(&doc)? + "\n")
            .with_context(|| format!("cannot write {}", json_path.display()))?;
        failed += problems.len();
        eprintln!(
            "{stage}: {} of {} actors placed with {} models ({} without a model, {} model errors) in {:.1}s -> {}",
            count(placed),
            count(list.len()),
            count(meshes_of.len()),
            count(missing.values().sum::<usize>()),
            problems.len(),
            started.elapsed().as_secs_f64(),
            glb_path.display()
        );
    }
    Ok(if failed > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_map_to_pack_members() {
        assert_eq!(
            member_path("Work/Actor/TerrainScene.engine__actor__ActorParam.gyml"),
            "Actor/TerrainScene.engine__actor__ActorParam.bgyml"
        );
        assert_eq!(
            member_path("?Component/ModelInfo/A.engine__component__ModelInfo.bgyml"),
            "Component/ModelInfo/A.engine__component__ModelInfo.bgyml"
        );
    }

    #[test]
    fn models_by_actor_name() {
        let index: HashMap<String, String> = [
            (
                "CmnObj_Coin000_A",
                "Model/CmnObj_Coin000.CmnObj_Coin000_A.bfres",
            ),
            ("Tree", "Model/Tree.bfres"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let m = |g| model_by_name(&index, g);
        assert_eq!(
            m("Work/Gyml/ActorGParam/CmnObj_Coin000_A_00.gear__ActorGParam.gyml").as_deref(),
            Some("Model/CmnObj_Coin000.CmnObj_Coin000_A.bfres")
        );
        assert_eq!(m("Tree_Big_01").as_deref(), Some("Model/Tree.bfres"));
        assert_eq!(m("Area_Box"), None);
    }

    #[test]
    fn course_model_from_stage_name() {
        let index: HashMap<String, String> = [(
            "Stage_Central_A",
            "Model/Stage_Central.Stage_Central_A.bfres",
        )]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let want = vec!["Model/Stage_Central.Stage_Central_A.bfres".to_string()];
        assert_eq!(course_models(&index, "BalloonBattle_Central_00"), want);
        assert_eq!(course_models(&index, "Race_Central_A_00[Game03]"), want);
        assert!(course_models(&index, "DodongoCavern/DodongoCavern").is_empty());
    }

    #[test]
    fn euler_to_quaternion() {
        let q = quat([0.0, std::f64::consts::FRAC_PI_2, 0.0]);
        assert!((q[1] - 0.70710677).abs() < 1e-6 && (q[3] - 0.70710677).abs() < 1e-6);
        // Rz·Ry·Rx for x = z = pi, y = 0 is a rotation of pi about y.
        let q = quat([std::f64::consts::PI, 0.0, std::f64::consts::PI]);
        assert!(q[1].abs() > 0.999, "{q:?}");
    }
}

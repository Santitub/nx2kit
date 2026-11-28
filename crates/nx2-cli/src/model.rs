//! `nx2 model`: FMDL models in BFRES files to Wavefront OBJ (and MTL) or
//! binary glTF with skeleton, textures and animations.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;

use nx2_formats::fmaa::MaterialAnim;
use nx2_formats::fmdl::{self, LodSelection};
use nx2_formats::fska::{self, SkeletalAnim};
use nx2_formats::gltf::Glb;
use nx2_formats::zs;
use regex::Regex;

use crate::fmt::count;
use crate::scene::{self, TexLib};
use crate::unpack::collect;

pub struct Options {
    pub lods: LodSelection,
    pub materials: bool,
    pub info: bool,
    pub overwrite: bool,
    pub glb: bool,
    pub textures: Vec<PathBuf>,
    pub anims: Vec<PathBuf>,
    pub anim_filter: Option<Regex>,
}

struct Shared {
    lib: TexLib<'static>,
    anims: Vec<SkeletalAnim>,
    mat_anims: Vec<MaterialAnim>,
}

impl Options {
    fn ext(&self) -> &'static str {
        if self.glb {
            "glb"
        } else {
            "obj"
        }
    }
}

fn is_bfres(p: &Path) -> bool {
    let n = p.to_string_lossy().to_ascii_lowercase();
    n.ends_with(".bfres") || n.ends_with(".bfres.zs")
}

/// `A.B.bfres` and `A.B.bfres.zs` both become `A.B.<ext>`.
fn output(p: &Path, ext: &str) -> PathBuf {
    let s = p.to_string_lossy();
    let lower = s.to_ascii_lowercase();
    let cut = if lower.ends_with(".bfres.zs") {
        9
    } else if lower.ends_with(".bfres") {
        6
    } else {
        0
    };
    PathBuf::from(format!("{}.{ext}", &s[..s.len() - cut]))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    })
}

fn load(path: &Path) -> Result<fmdl::Model> {
    Ok(fmdl::parse(&read(path)?)?)
}

/// Writes the OBJ (and MTL) or GLB; `Ok(false)` when there is no
/// geometry to export (animation and skeleton-only files).
fn convert(path: &Path, opts: &Options, ctx: &Shared) -> Result<bool> {
    let data = read(path)?;
    if !fmdl::has_model(&data) {
        return Ok(false);
    }
    let model = fmdl::parse(&data)?;
    if !model.has_data || model.shapes.iter().all(|s| s.positions.is_none()) {
        return Ok(false);
    }
    let meshes = model.meshes(opts.lods)?;
    if opts.glb {
        let tx = scene::textures(&model, &data, &ctx.lib);
        let images = (0..tx.images.len())
            .map(|i| Ok((tx.images[i].0.clone(), tx.png(i)?)))
            .collect::<Result<Vec<_>>>()?;
        let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
        let mut glb = Glb::new(&generator, &images, &tx.materials);
        let skin = glb.skeleton(&model);
        let mut nodes = glb.meshes(&model, &meshes, skin);
        if opts.lods == LodSelection::All {
            nodes = lod_groups(&mut glb, &meshes, &nodes);
        }
        if !ctx.mat_anims.is_empty() {
            let stem = output(path, "");
            let stem = stem.file_name().unwrap_or_default().to_string_lossy();
            let stem = stem.trim_end_matches('.');
            let name = stem.rsplit('.').next().unwrap_or(stem);
            glb.uv_animations(&scene::sample_uv(&model.materials, name, &ctx.mat_anims));
        }
        if !ctx.anims.is_empty() {
            let (anims, missing) = scene::sample(&model, &ctx.anims);
            if missing > 0 {
                eprintln!(
                    "warning: {}: {missing} animated bones are not in the skeleton",
                    path.display()
                );
            }
            glb.animations(&anims);
        }
        fs::write(output(path, "glb"), glb.finish(&nodes)).context("cannot write output")?;
        return Ok(true);
    }
    let mtl_path = output(path, "mtl");
    let mtl = opts.materials && !model.materials.is_empty();
    let mtl_name = mtl_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let title = format!(
        "{} (nx2 {})",
        path.file_name().unwrap_or_default().to_string_lossy(),
        env!("CARGO_PKG_VERSION")
    );
    let obj = fmdl::to_obj(&model, &meshes, &title, mtl.then_some(mtl_name.as_str()));
    fs::write(output(path, "obj"), obj).context("cannot write output")?;
    if mtl && ctx.lib.len() > 0 {
        let tx = scene::textures(&model, &data, &ctx.lib);
        let dir = output(path, "textures");
        tx.write(&dir)?;
        tx.write_slots(&model, &data, &ctx.lib, &dir)?;
        let prefix = format!("{}/", dir.file_name().unwrap_or_default().to_string_lossy());
        fs::write(mtl_path, fmdl::to_mtl_with(&model, &prefix, &tx.mtl))
            .context("cannot write output")?;
    } else if mtl {
        fs::write(mtl_path, fmdl::to_mtl(&model)).context("cannot write output")?;
    }
    Ok(true)
}

/// Puts the mesh nodes under one `LOD<n>` node per level (so viewers can
/// hide the coarse levels) and returns the group nodes.
fn lod_groups(glb: &mut Glb, meshes: &[fmdl::Mesh<'_>], nodes: &[usize]) -> Vec<usize> {
    let mut levels: Vec<usize> = meshes.iter().map(|m| m.lod).collect();
    levels.sort_unstable();
    levels.dedup();
    levels
        .into_iter()
        .map(|lod| {
            let children: Vec<usize> = meshes
                .iter()
                .zip(nodes)
                .filter(|(m, _)| m.lod == lod)
                .map(|(_, &n)| n)
                .collect();
            glb.node(serde_json::json!({"name": format!("LOD{lod}"), "children": children}))
        })
        .collect()
}

fn info(files: &[PathBuf]) -> Result<ExitCode> {
    let mut failed = false;
    for path in files {
        if let Ok(data) = read(path) {
            if fska::has_animations(&data) {
                list_animations(path, &data, &mut failed);
                continue;
            }
        }
        let model = match load(path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("warning: {}: {e:#}", path.display());
                failed = true;
                continue;
            }
        };
        println!("{}", path.display());
        let verts: usize = model.shapes.iter().map(|s| s.vertex_count).sum();
        println!(
            "  {} shapes, {} vertices, {} materials, {} bones",
            model.shapes.len(),
            count(verts),
            model.materials.len(),
            model.skeleton.bones.len()
        );
        for s in &model.shapes {
            let tris: u32 = s.lods.first().map_or(0, |l| l.index_count / 3);
            let mat = model
                .materials
                .get(s.material as usize)
                .map_or("-", |m| m.name.as_str());
            println!(
                "  {:<32} {:>8} verts {:>8} tris  {} LODs  {}",
                s.name,
                count(s.vertex_count),
                count(tris as usize),
                s.lods.len(),
                mat
            );
        }
        for m in &model.materials {
            let pairs = fmdl::pair_slots(m);
            let list: Vec<String> = pairs.iter().map(|(s, t)| format!("{s}={t}")).collect();
            println!(
                "  material {}: {}",
                m.name,
                if list.is_empty() {
                    "-".into()
                } else {
                    list.join(" ")
                }
            );
        }
    }
    Ok(if failed {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn list_animations(path: &Path, data: &[u8], failed: &mut bool) {
    match fska::parse(data) {
        Ok(anims) => {
            println!("{}", path.display());
            println!("  {} skeletal animations", count(anims.len()));
            for a in &anims {
                let curves: usize = a.bones.iter().map(|b| b.curves.len()).sum();
                println!(
                    "  {:<48} {:>5} frames {:>4} bones {:>6} curves{}",
                    a.name,
                    a.frame_count,
                    a.bones.len(),
                    count(curves),
                    if a.looping { "  loop" } else { "" }
                );
            }
        }
        Err(e) => {
            eprintln!("warning: {}: {e:#}", path.display());
            *failed = true;
        }
    }
}

pub fn run(paths: &[PathBuf], opts: Options) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(found.into_iter().filter(|f| is_bfres(f)));
        }
    }
    if files.is_empty() {
        bail!("no .bfres files found");
    }
    if opts.info {
        return info(&files);
    }
    if !opts.anims.is_empty() && !opts.glb {
        bail!("--anim needs --glb");
    }
    let (anims, mat_anims) = scene::load_animations(&opts.anims, opts.anim_filter.as_ref())?;
    if !opts.anims.is_empty() {
        if anims.is_empty() && mat_anims.is_empty() {
            bail!("no animations match the filter");
        }
        eprintln!(
            "Loaded {} skeletal and {} material animations",
            count(anims.len()),
            count(mat_anims.len())
        );
    }
    let ctx = Shared {
        lib: TexLib::new(&opts.textures)?,
        anims,
        mat_anims,
    };
    if !opts.textures.is_empty() && ctx.lib.len() == 0 {
        eprintln!("warning: no .bntx textures found in the texture directories");
    }
    // Animation files hold no geometry.
    files.retain(|f| !f.to_string_lossy().to_ascii_lowercase().contains(".anim."));
    let total = files.len();
    files.retain(|f| opts.overwrite || !output(f, opts.ext()).exists());
    let skipped = total - files.len();
    let done = AtomicUsize::new(0);
    let empty = AtomicUsize::new(0);
    let mut failed: Vec<(PathBuf, String)> = files
        .par_iter()
        .filter_map(|p| match convert(p, &opts, &ctx) {
            Ok(written) => {
                (if written { &done } else { &empty }).fetch_add(1, Ordering::Relaxed);
                None
            }
            Err(e) => Some((p.clone(), format!("{e:#}"))),
        })
        .collect();
    failed.sort();
    let mut summary = format!(
        "Converted {} of {} models",
        count(done.into_inner()),
        count(files.len())
    );
    let empty = empty.into_inner();
    if empty > 0 {
        summary += &format!(", {} without geometry", count(empty));
    }
    if skipped > 0 {
        summary += &format!(", {} already converted", count(skipped));
    }
    eprintln!("{summary}");
    for (p, e) in failed.iter().take(20) {
        eprintln!("warning: {}: {e}", p.display());
    }
    if failed.len() > 20 {
        eprintln!("warning: … and {} more", failed.len() - 20);
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

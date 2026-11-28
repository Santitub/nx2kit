//! `nx2 retarget`: put a model's meshes on another model's skeleton.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};

use nx2_formats::{byml, retarget, zs};

fn read(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    })
}

pub struct Options {
    pub model: PathBuf,
    pub skeleton: PathBuf,
    pub output: PathBuf,
    pub scale: Option<f64>,
    pub align: bool,
    pub rename_materials: Vec<(String, String)>,
    pub parts: Vec<String>,
    pub keep_extra: bool,
    pub name: Option<String>,
    pub bone_physics: Option<PathBuf>,
    pub keep_cloth_bones: Vec<PathBuf>,
    pub cloth_output: Option<PathBuf>,
    pub overwrite: bool,
}

pub fn run(o: &Options) -> Result<ExitCode> {
    if o.output.exists() && !o.overwrite {
        bail!("{} exists (use --overwrite)", o.output.display());
    }
    if o.cloth_output.is_some() && o.keep_cloth_bones.len() != 1 {
        bail!("--cloth-output needs exactly one --keep-cloth-bones");
    }
    let mut keep_bones = Vec::new();
    for c in &o.keep_cloth_bones {
        let f = crate::cloth::read(c)?;
        keep_bones.extend(nx2_formats::cloth::bone_names(&f.tagfile)?);
    }
    let (data, r) = retarget::retarget(
        &read(&o.model)?,
        &read(&o.skeleton)?,
        &retarget::Options {
            scale: o.scale,
            align: o.align,
            rename_materials: o.rename_materials.clone(),
            parts: o.parts.clone(),
            keep_extra: o.keep_extra,
            keep_bones,
            name: o.name.clone(),
        },
    )
    .with_context(|| format!("cannot retarget {}", o.model.display()))?;
    if let Some(dir) = o.output.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    fs::write(&o.output, &data).with_context(|| format!("cannot write {}", o.output.display()))?;
    println!(
        "{} bones, scale {:.4}, skinning matrices {}+{} (were {}+{}), string pool {}/{} bytes",
        r.bones,
        r.scale,
        r.matrices.0,
        r.matrices.1,
        r.old_matrices.0,
        r.old_matrices.1,
        r.string_pool.0,
        r.string_pool.1
    );
    for (bone, scale, rms) in &r.parts {
        println!(
            "Part {bone}: scale {scale:.4}, joints within {:.1} mm (RMS)",
            rms * 1000.0
        );
    }
    if !r.fallbacks.is_empty() {
        println!(
            "{} skinned bones are not in the new skeleton and follow an ancestor:",
            r.fallbacks.len()
        );
        for (from, to) in &r.fallbacks {
            println!("  {from} -> {to}");
        }
    }
    if !r.extra.is_empty() {
        println!("{} bones kept from the model:", r.extra.len());
        for (bone, parent) in &r.extra {
            let kind = if retarget::is_loose(bone) {
                "loose"
            } else {
                "stiff"
            };
            println!("  {bone} (under {parent}, {kind})");
        }
    }
    println!("Wrote {}", o.output.display());
    if let Some(out) = &o.cloth_output {
        let mut f = crate::cloth::read(&o.keep_cloth_bones[0])?;
        let binds = r
            .binds
            .iter()
            .map(|(n, m, w)| (n.clone(), (*m, *w)))
            .collect();
        let c = nx2_formats::cloth::rebind(&mut f.tagfile, &binds, r.scale)?;
        let fits = nx2_formats::cloth::rest_fit(&f.tagfile)?;
        for (mesh, k) in &c.meshes {
            match fits.iter().find(|x| &x.mesh == mesh) {
                Some(x) => println!(
                    "Cloth {mesh}: scale {k:.4}, rest off by {:.1} mm, bones {:.1} mm {:.1}°",
                    x.pose * 1000.0,
                    x.bone.0 * 1000.0,
                    x.bone.1
                ),
                None => println!("Cloth {mesh}: scale {k:.4}"),
            }
        }
        println!("Cloth: {} matrices and positions rebuilt", c.matrices);
        if !c.missing.is_empty() {
            println!("Cloth bones not in the model: {}", c.missing.join(" "));
        }
        if !c.unsupported.is_empty() {
            println!(
                "Cloth operators left as they were: {}",
                c.unsupported.join(" ")
            );
        }
        if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        fs::write(out, f.to_bytes()).with_context(|| format!("cannot write {}", out.display()))?;
        println!("Wrote {}", out.display());
    }
    if let Some(path) = &o.bone_physics {
        let n = patch_bone_physics(path, &r.extra)?;
        println!("Added {n} springs to {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}

/// Adds springs for `bones` to a BoneModifierParam file, in place: YAML
/// (`.yml`, as written by `nx2 byml`) or BYML.
fn patch_bone_physics(path: &Path, bones: &[(String, String)]) -> Result<usize> {
    let yaml = path.extension().is_some_and(|e| e == "yml" || e == "yaml");
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut doc = if yaml {
        byml::from_yaml(std::str::from_utf8(&raw).context("YAML is not UTF-8")?)?
    } else {
        byml::parse(&raw)?
    };
    let n = retarget::bone_physics(&mut doc, bones)?;
    let out = if yaml {
        byml::to_yaml(&doc).into_bytes()
    } else {
        byml::write(&doc)?
    };
    fs::write(path, out).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(n)
}

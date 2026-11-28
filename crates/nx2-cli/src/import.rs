//! `nx2 import`: meshes from a glTF into a game model, and material
//! parameter changes (see `nx2_formats::fmdl_write`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use nx2_formats::{fmdl, fmdl_write, glb_read, zs};

fn read(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    })
}

/// Replaces the shapes of `model` (decompressed BFRES) with the meshes of
/// `glb`; returns the new file and a line per change.
pub fn meshes(model: &[u8], glb: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
    let m = fmdl::parse(model)?;
    let world = m.skeleton.world();
    let bones: HashMap<&str, usize> = m
        .skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    let list = glb_read::read(glb, &|n| bones.get(n).map(|&i| world[i]))?;
    let (out, r) = fmdl_write::replace_shapes(model, &list)?;
    let mut notes = Vec::new();
    for s in &r.replaced {
        let mut line = format!(
            "{}: {} vertices, {} triangles",
            s.shape, s.vertices, s.triangles
        );
        if s.copied_weights > 0 {
            line += &format!(
                ", weights of {} vertices from the nearest original one",
                s.copied_weights
            );
        }
        if !s.unknown_joints.is_empty() {
            line += &format!(
                ", joints not in the skeleton: {}",
                s.unknown_joints.join(" ")
            );
        }
        for (bone, to, count) in &s.rebound {
            line += &format!(
                ", {count} vertices weighted to {bone}, which this mesh can't use: moved to {}",
                to.as_deref().unwrap_or("nothing (weights dropped)")
            );
        }
        notes.push(line);
    }
    if !r.unchanged.is_empty() {
        notes.push(format!("{} meshes unchanged", r.unchanged.len()));
    }
    for n in &r.unmatched {
        notes.push(format!("{n}: no shape of that name, ignored"));
    }
    Ok((out, notes))
}

fn parse_param(spec: &str) -> Result<(&str, &str, Vec<f32>)> {
    let (target, values) = spec
        .split_once('=')
        .context("--param needs MATERIAL:PARAM=VALUES")?;
    let (mat, param) = target
        .rsplit_once(':')
        .context("--param needs MATERIAL:PARAM=VALUES")?;
    let v = values
        .split(',')
        .map(|x| x.trim().parse::<f32>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("bad values in {spec}"))?;
    Ok((mat, param, v))
}

pub fn run(
    model: &Path,
    glb: Option<&Path>,
    params: &[String],
    textures: &[String],
    output: &Path,
) -> Result<ExitCode> {
    if glb.is_none() && params.is_empty() && textures.is_empty() {
        bail!("nothing to do: pass --glb, --param or --texture");
    }
    let mut d = read(model)?;
    if let Some(g) = glb {
        let data = fs::read(g).with_context(|| format!("cannot read {}", g.display()))?;
        let (out, notes) = meshes(&d, &data).with_context(|| format!("{}", g.display()))?;
        for n in notes {
            println!("{n}");
        }
        d = out;
    }
    for spec in params {
        let (mat, param, v) = parse_param(spec)?;
        let old = fmdl_write::set_param(&mut d, mat, param, &v)?;
        println!("{mat} {param}: {old:?} -> {v:?}");
    }
    for spec in textures {
        let bad = || anyhow::anyhow!("--texture needs MATERIAL:OLD=NEW, got {spec}");
        let (target, new) = spec.split_once('=').ok_or_else(bad)?;
        let (mat, old) = target.rsplit_once(':').ok_or_else(bad)?;
        d = fmdl_write::set_texture(&d, mat, old, new)?;
        println!("{mat}: {old} -> {new}");
    }
    if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    fs::write(output, &d).with_context(|| format!("cannot write {}", output.display()))?;
    println!("Wrote {}", output.display());
    Ok(ExitCode::SUCCESS)
}

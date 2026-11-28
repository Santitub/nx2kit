//! `nx2 terrain`: the height-map terrain of `TerrainArc/<Scene>/` as one
//! glTF mesh per scene (the finest tiles available, material colours and
//! ambient occlusion as vertex colours, optionally baked material
//! textures) plus the heights of each tile as 16-bit PNGs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use regex::Regex;

use nx2_formats::gltf::{Glb, MaterialDesc};
use nx2_formats::image;
use nx2_formats::terrain::{self, MaterialMap, Patch, TerrainMaterial, Tile, SIZE};
use nx2_formats::tex::{self, Texture};

use crate::romfs::Romfs;

pub struct Options {
    pub scenes: Option<String>,
    pub list: bool,
    pub output: PathBuf,
    pub step: usize,
    pub max_level: u8,
    /// AO variant (`child`, `adult`) or `None` for no vertex colours.
    pub ao: Option<String>,
    pub heightmaps: bool,
    /// Write each tile's GI bake (`bake_gi.extm`) as an OpenEXR file.
    pub gi: bool,
    /// Side of the albedo texture baked for each patch (0: none).
    pub bake: usize,
}

/// Decoded RGBA8 pixels of one texture layer and mip, shared between threads.
type Pixels = Arc<Vec<u8>>;

/// The terrain albedo array (`Tex/MaterialAlb.bntx`: layer `i` is
/// material `i`), decoded per (layer, mip) on demand.
struct Albedo {
    tex: Texture,
    cache: Mutex<HashMap<(u32, u32), Pixels>>,
}

fn srgb_to_linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

impl Albedo {
    fn load(romfs: &Romfs) -> Option<Albedo> {
        let data = romfs.get("Tex/MaterialAlb.bntx")?;
        let tex = tex::parse_bntx(&data).ok()?.into_iter().next()?;
        Some(Albedo {
            tex,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Mip whose texel density (texels per metre, given the material's
    /// UV scale) is the lowest at or above `per_metre`.
    fn mip_for(&self, uv_scale: f32, per_metre: f32) -> u32 {
        let mut mip: u32 = 0;
        while mip + 1 < u32::from(self.tex.mips) {
            let w = (self.tex.width >> (mip + 1)).max(1) as f32;
            if w * uv_scale < per_metre {
                break;
            }
            mip += 1;
        }
        mip
    }

    fn layer(&self, layer: u32, mip: u32) -> Option<Arc<Vec<u8>>> {
        if layer >= self.tex.array_len {
            return None;
        }
        if let Some(px) = self.cache.lock().unwrap().get(&(layer, mip)) {
            return Some(px.clone());
        }
        let px = Arc::new(self.tex.rgba(mip, layer).ok()?);
        self.cache.lock().unwrap().insert((layer, mip), px.clone());
        Some(px)
    }

    /// Bilinear, wrapping sample (linear RGB) at texture coordinates
    /// `(u, v)`.
    fn sample(&self, px: &[u8], mip: u32, u: f32, v: f32) -> [f32; 3] {
        let w = (self.tex.width >> mip).max(1) as usize;
        let h = (self.tex.height >> mip).max(1) as usize;
        let (x, y) = (
            u.rem_euclid(1.0) * w as f32 - 0.5,
            v.rem_euclid(1.0) * h as f32 - 0.5,
        );
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let wrap = |a: f32, n: usize| (a as i64).rem_euclid(n as i64) as usize;
        let mut out = [0f32; 3];
        for (dy, wy) in [(0.0, 1.0 - fy), (1.0, fy)] {
            for (dx, wx) in [(0.0, 1.0 - fx), (1.0, fx)] {
                let o = 4 * (wrap(y0 + dy, h) * w + wrap(x0 + dx, w));
                for k in 0..3 {
                    out[k] += wx * wy * srgb_to_linear(px[o + k]);
                }
            }
        }
        out
    }
}

/// Bakes the material albedo of a patch into a `size` x `size` sRGB RGBA
/// image (rows follow the patch rows): the four material weights of the
/// surrounding samples are blended bilinearly, each material sampled at
/// its own UV scale in world space.
fn bake_patch(
    p: &Patch,
    map: &MaterialMap,
    materials: &[TerrainMaterial],
    albedo: &Albedo,
    size: usize,
    extent: f32,
) -> Vec<u8> {
    let (_, cell, ox, oz) = terrain::tile_geometry(p.tile, extent);
    let span_c = (p.c1 - p.c0) as f32;
    let span_r = (p.r1 - p.r0) as f32;
    let per_metre = size as f32 / (span_c.max(span_r) * cell);
    let mut layers: HashMap<usize, Option<(u32, Pixels)>> = HashMap::new();
    let mut out = vec![255u8; size * size * 4];
    for py in 0..size {
        let r = p.r0 as f32 + (py as f32 + 0.5) / size as f32 * span_r;
        let (r0, fr) = (r.floor() as usize, r.fract());
        for px in 0..size {
            let c = p.c0 as f32 + (px as f32 + 0.5) / size as f32 * span_c;
            let (c0, fc) = (c.floor() as usize, c.fract());
            let mut mix: Vec<(usize, f32)> = Vec::with_capacity(8);
            for (dr, wr) in [(0, 1.0 - fr), (1, fr)] {
                for (dc, wc) in [(0, 1.0 - fc), (1, fc)] {
                    for (m, w) in map.at(r0 + dr, c0 + dc) {
                        match mix.iter_mut().find(|e| e.0 == m) {
                            Some(e) => e.1 += w * wr * wc,
                            None => mix.push((m, w * wr * wc)),
                        }
                    }
                }
            }
            let (x, z) = (ox + c * cell, oz + r * cell);
            let mut rgb = [0f32; 3];
            let mut total = 0.0;
            for (m, w) in mix {
                let Some(mat) = materials.get(m) else {
                    continue;
                };
                let layer = layers.entry(m).or_insert_with(|| {
                    let mip = albedo.mip_for(mat.uv_scale[0], per_metre);
                    albedo.layer(m as u32, mip).map(|px| (mip, px))
                });
                let s = match layer {
                    Some((mip, texels)) => {
                        albedo.sample(texels, *mip, x * mat.uv_scale[0], z * mat.uv_scale[1])
                    }
                    None => mat.color,
                };
                for k in 0..3 {
                    rgb[k] += w * s[k];
                }
                total += w;
            }
            let o = 4 * (py * size + px);
            for k in 0..3 {
                out[o + k] = linear_to_srgb(if total > 0.0 { rgb[k] / total } else { 0.5 });
            }
        }
    }
    out
}

/// Scene -> tile stems with a `.hght`.
fn scenes(romfs: &Romfs) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for p in romfs.paths() {
        let Some(rest) = p.strip_prefix("TerrainArc/") else {
            continue;
        };
        let Some((scene, file)) = rest.split_once('/') else {
            continue;
        };
        if let Some(stem) = file.strip_suffix(".hght") {
            if Tile::parse(stem).is_some() {
                out.entry(scene.to_string())
                    .or_default()
                    .insert(stem.to_string());
            }
        }
    }
    out
}

fn build(romfs: &Romfs, scene: &str, tiles: &BTreeSet<String>, opts: &Options) -> Result<usize> {
    let dir = format!("TerrainArc/{scene}");
    let (extent, scale) = romfs
        .get(&format!("TerrainArc/{scene}.tscb"))
        .and_then(|d| terrain::scene_scale(&d))
        .unwrap_or((500.0, 800.0));
    let materials = romfs
        .get(&format!("TerrainArc/{scene}.tscb"))
        .map(|d| terrain::scene_materials(&d))
        .unwrap_or_default();
    let albedo = if opts.bake > 0 && !materials.is_empty() {
        let a = Albedo::load(romfs);
        if a.is_none() {
            eprintln!("warning: Tex/MaterialAlb.bntx not found: no baked textures");
        }
        a
    } else {
        None
    };
    let patches = terrain::cover(&|t: Tile| tiles.contains(&t.name()), opts.max_level);
    let used: BTreeSet<Tile> = patches.iter().map(|p| p.tile).collect();

    struct Loaded {
        tile: Tile,
        heights: Vec<f32>,
        ao: Option<Vec<u8>>,
        mate: Option<MaterialMap>,
    }
    let loaded: Vec<Loaded> = used
        .par_iter()
        .map(|&tile| -> Result<Loaded> {
            let name = tile.name();
            let raw = romfs
                .get(&format!("{dir}/{name}.hght"))
                .with_context(|| format!("{name}.hght missing"))?;
            let heights = terrain::heights(&terrain::tarb(&raw)?)?;
            let ao = opts.ao.as_deref().and_then(|v| {
                let raw = romfs
                    .get(&format!("{dir}/{name}.{v}.bake_ao.extm"))
                    .or_else(|| romfs.get(&format!("{dir}/{name}.bake_ao.extm")))?;
                terrain::ambient_occlusion(&terrain::tarb(&raw).ok()?).ok()
            });
            let mate = (!materials.is_empty())
                .then(|| {
                    let variant = opts
                        .ao
                        .as_deref()
                        .and_then(|v| romfs.get(&format!("{dir}/{name}.{v}.mate")));
                    let raw = variant.or_else(|| romfs.get(&format!("{dir}/{name}.mate")))?;
                    MaterialMap::parse(&terrain::tarb(&raw).ok()?).ok()
                })
                .flatten();
            Ok(Loaded {
                tile,
                heights,
                ao,
                mate,
            })
        })
        .collect::<Result<_>>()?;

    let out_dir = opts.output.join(scene);
    fs::create_dir_all(&out_dir)?;
    let find = |t: Tile| loaded.iter().find(|l| l.tile == t).unwrap();
    // Baked albedo per patch (sRGB PNG), in parallel.
    let baked: Vec<Option<Vec<u8>>> = patches
        .par_iter()
        .map(|p| -> Result<Option<Vec<u8>>> {
            let (Some(albedo), Some(map)) = (&albedo, &find(p.tile).mate) else {
                return Ok(None);
            };
            let rgba = bake_patch(p, map, &materials, albedo, opts.bake, extent);
            Ok(Some(image::png_rgba(opts.bake, opts.bake, &rgba, false)?))
        })
        .collect::<Result<_>>()?;
    let mut glb = Glb::empty(concat!("nx2 ", env!("CARGO_PKG_VERSION")));
    let mut images = Vec::new();
    let mut descs = Vec::new();
    let mut patch_material = vec![None; patches.len()];
    for (k, png) in baked.into_iter().enumerate() {
        if let Some(png) = png {
            let name = format!("{}_{k}", patches[k].tile.name());
            patch_material[k] = Some(descs.len());
            descs.push(MaterialDesc {
                name: name.clone(),
                base_color: Some(images.len()),
                ..MaterialDesc::default()
            });
            images.push((name, png));
        }
    }
    if !images.is_empty() {
        let tex = glb.add_images(&images);
        let base = glb.add_materials(&descs, tex);
        for m in patch_material.iter_mut().flatten() {
            *m += base;
        }
    }
    let mut grids = Vec::with_capacity(patches.len());
    for (k, p) in patches.iter().enumerate() {
        let l = find(p.tile);
        let baked = patch_material[k].is_some();
        // Vertex colours: the blended material colours (unless the albedo
        // is baked) times the ambient occlusion.
        let color = |r: usize, c: usize| -> [f32; 3] {
            let ao =
                l.ao.as_ref()
                    .map_or(1.0, |ao| f32::from(ao[r * SIZE + c]) / 255.0);
            let mut rgb = [1f32; 3];
            if let (false, Some(map)) = (baked, &l.mate) {
                let mut acc = [0f32; 3];
                let mut total = 0.0;
                for (m, w) in map.at(r, c) {
                    if let Some(mat) = materials.get(m) {
                        for (a, x) in acc.iter_mut().zip(mat.color) {
                            *a += w * x;
                        }
                        total += w;
                    }
                }
                if total > 0.0 {
                    rgb = acc.map(|a| a / total);
                }
            }
            rgb.map(|x| x * ao)
        };
        let has_color = l.ao.is_some() || (!baked && l.mate.is_some());
        let g = terrain::patch_mesh(
            p,
            &l.heights,
            has_color.then_some(&color as &dyn Fn(usize, usize) -> [f32; 3]),
            opts.step,
            extent,
            scale,
        );
        grids.push(g);
    }
    terrain::stitch(&patches, &mut grids, opts.step, extent);
    let mut nodes = Vec::new();
    for (k, (p, g)) in patches.iter().zip(&grids).enumerate() {
        let baked = patch_material[k].is_some();
        let name = format!("{}_{k}", p.tile.name());
        let uvs: &[f32] = if baked { &g.uvs } else { &[] };
        let mesh = glb.raw_mesh(
            &name,
            &g.positions,
            &g.normals,
            &g.colors,
            uvs,
            &g.indices,
            patch_material[k],
        );
        nodes.push(glb.node(serde_json::json!({"name": name, "mesh": mesh})));
    }
    let root = glb.node(serde_json::json!({"name": scene, "children": nodes}));
    fs::write(out_dir.join(format!("{scene}.glb")), glb.finish(&[root]))?;

    if opts.heightmaps {
        for l in &loaded {
            let px: Vec<u16> = l
                .heights
                .iter()
                .map(|h| (h.clamp(0.0, 1.0) * 65535.0).round() as u16)
                .collect();
            let png = image::png_gray16(SIZE, SIZE, &px)?;
            fs::write(out_dir.join(format!("{}.height.png", l.tile.name())), png)?;
        }
    }
    if opts.gi {
        let variant = opts.ao.as_deref().unwrap_or("child");
        let written: Vec<Result<bool>> = loaded
            .par_iter()
            .map(|l| -> Result<bool> {
                let name = l.tile.name();
                let Some(raw) = romfs
                    .get(&format!("{dir}/{name}.{variant}.bake_gi.extm"))
                    .or_else(|| romfs.get(&format!("{dir}/{name}.bake_gi.extm")))
                else {
                    return Ok(false);
                };
                let layers = terrain::gi_layers(&terrain::tarb(&raw)?, true)?;
                let mut channels = Vec::new();
                for (k, px) in layers.iter().enumerate() {
                    for (c, n) in ["R", "G", "B"].iter().enumerate() {
                        channels.push((format!("gi{k}.{n}"), px.iter().map(|p| p[c]).collect()));
                    }
                }
                let exr = image::exr_half(SIZE, SIZE, &channels)?;
                fs::write(out_dir.join(format!("{name}.gi.exr")), exr)?;
                Ok(true)
            })
            .collect();
        for w in written {
            w?;
        }
    }
    Ok(patches.len())
}

pub fn run(romfs: &Romfs, opts: &Options) -> Result<ExitCode> {
    let all = scenes(romfs);
    if all.is_empty() {
        bail!("no TerrainArc/*/*.hght files in {}", romfs.describe());
    }
    let filter = opts
        .scenes
        .as_deref()
        .map(Regex::new)
        .transpose()
        .context("invalid --scene pattern")?;
    let chosen: Vec<_> = all
        .iter()
        .filter(|(s, _)| filter.as_ref().is_none_or(|r| r.is_match(s)))
        .collect();
    if opts.list || filter.is_none() {
        for (s, t) in &chosen {
            let deepest = t
                .iter()
                .filter_map(|n| Tile::parse(n))
                .map(|t| t.level)
                .max();
            println!(
                "{s}  ({} tiles, levels 0-{})",
                t.len(),
                deepest.unwrap_or(0)
            );
        }
        if !opts.list {
            eprintln!("Pick scenes with --scene REGEX.");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut failed = 0;
    for (s, t) in chosen {
        match build(romfs, s, t, opts) {
            Ok(n) => println!("{s}: {n} patches -> {}", opts.output.join(s).display()),
            Err(e) => {
                failed += 1;
                eprintln!("{s}: {e:#}");
            }
        }
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

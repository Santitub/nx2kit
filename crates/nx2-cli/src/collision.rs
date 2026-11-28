//! `nx2 collision`: the physics of a scene (`Phive/StaticCompoundBody`
//! cells and its `NavMesh` / `StitchedNavMesh`) as one glTF, a node per
//! file and shape class, plus single shapes (`Phive/Shape/*.bphsh`).
//! Triangles with a known surface material get a node and a glTF
//! material per material (named after the game's enum), with the full
//! table entry in the node's `extras`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use regex::Regex;
use serde_json::json;

use nx2_formats::gltf::{Alpha, Glb, MaterialDesc};
use nx2_formats::phive::{self, Part, Surface};

use crate::romfs::Romfs;

pub struct Options {
    pub scenes: Option<String>,
    pub shapes: Option<String>,
    pub list: bool,
    pub output: PathBuf,
    pub navmesh: bool,
}

/// Material per shape class: (class, name, linear RGBA).
const MATERIALS: &[(&str, &str, [f32; 4])] = &[
    ("hknpMeshShape", "mesh", [0.55, 0.55, 0.55, 1.0]),
    ("hknpBoxShape", "box", [0.9, 0.45, 0.1, 1.0]),
    ("hknpConvexShape", "convex", [0.2, 0.7, 0.25, 1.0]),
    ("hknpConvexPolytopeShape", "convex", [0.2, 0.7, 0.25, 1.0]),
    ("hknpCylinderShape", "cylinder", [0.2, 0.4, 0.9, 1.0]),
    ("hknpCapsuleShape", "capsule", [0.6, 0.2, 0.8, 1.0]),
    ("hkaiNavMesh", "navmesh", [0.0, 0.8, 0.9, 0.45]),
];

fn material_index(kind: &str) -> usize {
    MATERIALS
        .iter()
        .position(|m| m.0 == kind)
        .unwrap_or(MATERIALS.len())
}

/// glTF materials of one file: the fixed per-class ones and one per
/// surface material index, added on first use.
struct Mats {
    base: usize,
    surfaces: HashMap<u32, usize>,
}

impl Mats {
    fn surface(&mut self, glb: &mut Glb, id: u32) -> usize {
        *self.surfaces.entry(id).or_insert_with(|| {
            glb.add_materials(
                &[MaterialDesc {
                    name: phive::material_name(id),
                    factor: Some(surface_color(id)),
                    double_sided: true,
                    ..Default::default()
                }],
                0,
            )
        })
    }
}

/// A stable colour per material index (12 distinct hues, cycled).
fn surface_color(id: u32) -> [f32; 4] {
    const PALETTE: [[f32; 3]; 12] = [
        [0.90, 0.30, 0.25],
        [0.95, 0.60, 0.20],
        [0.45, 0.80, 0.30],
        [0.25, 0.55, 0.95],
        [0.80, 0.80, 0.25],
        [0.65, 0.35, 0.85],
        [0.25, 0.80, 0.75],
        [0.60, 0.60, 0.62],
        [0.95, 0.50, 0.70],
        [0.55, 0.40, 0.25],
        [0.20, 0.35, 0.55],
        [0.75, 0.95, 0.65],
    ];
    let [r, g, b] = PALETTE[id as usize % PALETTE.len()];
    [r, g, b, 1.0]
}

fn new_glb() -> (Glb, Mats) {
    let mut glb = Glb::empty(concat!("nx2 ", env!("CARGO_PKG_VERSION")));
    let mut mats: Vec<MaterialDesc> = MATERIALS
        .iter()
        .map(|(_, name, c)| MaterialDesc {
            name: name.to_string(),
            factor: Some(*c),
            alpha: if c[3] < 1.0 {
                Alpha::Blend
            } else {
                Alpha::Opaque
            },
            double_sided: true,
            ..Default::default()
        })
        .collect();
    mats.push(MaterialDesc {
        name: "other".into(),
        factor: Some([0.9, 0.9, 0.2, 1.0]),
        double_sided: true,
        ..Default::default()
    });
    let base = glb.add_materials(&mats, 0);
    (
        glb,
        Mats {
            base,
            surfaces: HashMap::new(),
        },
    )
}

type Group = (Vec<f32>, Vec<u32>);

/// Triangles of `parts` grouped by shape class and surface material.
fn group(parts: &[Part]) -> BTreeMap<(&str, Option<[u32; 4]>), Group> {
    let key = |s: &Surface| [s.material, s.variant, s.flags[0], s.flags[1]];
    let mut out: BTreeMap<_, Group> = BTreeMap::new();
    for p in parts {
        // Each group keeps its own copy of the part's vertices it uses.
        let mut remap: HashMap<(Option<[u32; 4]>, u32), u32> = HashMap::new();
        for (i, tri) in p.triangles.iter().enumerate() {
            let k = (p.kind.as_str(), p.surface(i).map(key));
            let (pos, idx) = out.entry(k).or_default();
            for &v in tri {
                let n = *remap.entry((k.1, v)).or_insert_with(|| {
                    pos.extend(p.positions[v as usize]);
                    (pos.len() / 3 - 1) as u32
                });
                idx.push(n);
            }
        }
    }
    out
}

/// One node per shape class (and surface material) of `parts`, under a
/// node called `name`.
fn add_file(glb: &mut Glb, mats: &mut Mats, name: &str, parts: &[Part]) -> Option<usize> {
    let mut children = Vec::new();
    for ((kind, surface), (pos, idx)) in group(parts) {
        if idx.is_empty() {
            continue;
        }
        let mut label = format!(
            "{name}_{}",
            kind.trim_start_matches("hknp").trim_start_matches("hkai")
        );
        let mat = match surface {
            Some([m, v, f0, f1]) => {
                label += &format!("_{}_{v}_{f0:x}_{f1:x}", phive::material_name(m));
                mats.surface(glb, m)
            }
            None => mats.base + material_index(kind),
        };
        let mesh = glb.raw_mesh(&label, &pos, &[], &[], &[], &idx, Some(mat));
        let mut node = json!({"name": label, "mesh": mesh});
        if let Some([m, v, f0, f1]) = surface {
            node["extras"] = json!({
                "material": m,
                "material_name": phive::material_name(m),
                "variant": v,
                "flags": [f0, f1],
            });
        }
        children.push(glb.node(node));
    }
    (!children.is_empty()).then(|| glb.node(json!({"name": name, "children": children})))
}

/// Scene name of a static compound or stitched navmesh path.
fn scene_of(path: &str) -> Option<(String, &str)> {
    let file_stem = |p: &str| -> String {
        let f = p.rsplit('/').next().unwrap_or(p);
        f.split('.').next().unwrap_or(f).to_string()
    };
    static CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_?X\d+_Z\d+$").unwrap());
    let cell = &*CELL;
    if let Some(rest) = path.strip_prefix("Phive/StaticCompoundBody/") {
        if rest.ends_with(".bphsc") {
            return Some((cell.replace(&file_stem(rest), "").into_owned(), "compound"));
        }
    }
    if let Some(rest) = path.strip_prefix("Phive/StitchedNavMesh/") {
        let (dir, _) = rest.split_once('/')?;
        return Some((dir.to_string(), "navmesh"));
    }
    if let Some(rest) = path.strip_prefix("Phive/NavMesh/") {
        return Some((file_stem(rest), "navmesh"));
    }
    None
}

fn label(path: &str) -> String {
    let f = path.rsplit('/').next().unwrap_or(path);
    f.split('.').next().unwrap_or(f).to_string()
}

fn build_scene(
    romfs: &Romfs,
    scene: &str,
    files: &[&str],
    opts: &Options,
) -> Result<(usize, usize)> {
    let decoded: Vec<(String, Result<Vec<Part>>)> = files
        .par_iter()
        .map(|p| {
            let parts = romfs
                .get(p)
                .with_context(|| format!("cannot read {p}"))
                .and_then(|d| Ok(phive::file_parts(&d)?));
            let name = if p.contains("StitchedNavMesh/") {
                format!("NavMesh_{}", label(p))
            } else {
                label(p)
            };
            (name, parts)
        })
        .collect();
    let (mut glb, mut mats) = new_glb();
    let mut top = Vec::new();
    let (mut tris, mut failed) = (0, 0);
    for (name, parts) in decoded {
        match parts {
            Ok(parts) => {
                tris += parts.iter().map(|p| p.triangles.len()).sum::<usize>();
                top.extend(add_file(&mut glb, &mut mats, &name, &parts));
            }
            Err(e) => {
                failed += 1;
                eprintln!("  {name}: {e:#}");
            }
        }
    }
    let root = glb.node(json!({"name": scene, "children": top}));
    fs::create_dir_all(&opts.output)?;
    fs::write(
        opts.output.join(format!("{scene}.glb")),
        glb.finish(&[root]),
    )?;
    Ok((tris, failed))
}

fn convert_shapes(romfs: &Romfs, re: &Regex, opts: &Options) -> Result<usize> {
    let paths: Vec<&str> = romfs
        .paths()
        .into_iter()
        .filter(|p| p.starts_with("Phive/") && p.ends_with(".bphsh") && re.is_match(p))
        .collect();
    if paths.is_empty() {
        bail!("no Phive/**/*.bphsh matches the pattern");
    }
    let dir = opts.output.join("shapes");
    fs::create_dir_all(&dir)?;
    let failed: usize = paths
        .par_iter()
        .map(|p| {
            let res = romfs
                .get(p)
                .context("cannot read")
                .and_then(|d| Ok(phive::file_parts(&d)?))
                .and_then(|parts| {
                    let (mut glb, mut mats) = new_glb();
                    let name = label(p);
                    let top: Vec<usize> = add_file(&mut glb, &mut mats, &name, &parts)
                        .into_iter()
                        .collect();
                    fs::write(dir.join(format!("{name}.glb")), glb.finish(&top))?;
                    Ok(())
                });
            match res {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{p}: {e:#}");
                    1
                }
            }
        })
        .sum();
    println!(
        "{} shapes -> {} ({failed} failed)",
        paths.len(),
        dir.display()
    );
    Ok(failed)
}

pub fn run(romfs: &Romfs, opts: &Options) -> Result<ExitCode> {
    let mut failed = 0;
    if let Some(s) = &opts.shapes {
        let re = Regex::new(s).context("invalid --shapes pattern")?;
        failed += convert_shapes(romfs, &re, opts)?;
        if opts.scenes.is_none() {
            return Ok(if failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
    }
    let mut scenes: BTreeMap<String, Vec<(&str, &str)>> = BTreeMap::new();
    for p in romfs.paths() {
        if let Some((scene, kind)) = scene_of(p) {
            scenes.entry(scene).or_default().push((p, kind));
        }
    }
    if scenes.is_empty() {
        bail!(
            "no Phive static compounds or navmeshes in {}",
            romfs.describe()
        );
    }
    let filter = opts
        .scenes
        .as_deref()
        .map(Regex::new)
        .transpose()
        .context("invalid --scene pattern")?;
    let chosen: Vec<_> = scenes
        .iter()
        .filter(|(s, _)| filter.as_ref().is_none_or(|r| r.is_match(s)))
        .collect();
    if opts.list || filter.is_none() {
        for (s, f) in &chosen {
            let cells = f.iter().filter(|x| x.1 == "compound").count();
            let nav = f.len() - cells;
            println!("{s}  ({cells} compound files, {nav} navmesh files)");
        }
        if !opts.list {
            eprintln!("Pick scenes with --scene REGEX.");
        }
        return Ok(ExitCode::SUCCESS);
    }
    for (s, files) in chosen {
        let files: Vec<&str> = files
            .iter()
            .filter(|(_, k)| opts.navmesh || *k != "navmesh")
            .map(|(p, _)| *p)
            .collect();
        match build_scene(romfs, s, &files, opts) {
            Ok((tris, f)) => {
                failed += f;
                println!("{s}: {} files, {tris} triangles", files.len());
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_names() {
        assert_eq!(
            scene_of("Phive/StaticCompoundBody/KokiriForest/KokiriForest_Child_X3_Z1.Nin_Ounce_NVN2.bphsc"),
            Some(("KokiriForest_Child".into(), "compound"))
        );
        assert_eq!(
            scene_of(
                "Phive/StaticCompoundBody/BottomOfTheWell/BottomOfTheWell.Nin_Ounce_NVN2.bphsc"
            ),
            Some(("BottomOfTheWell".into(), "compound"))
        );
        assert_eq!(
            scene_of("Phive/StitchedNavMesh/HyruleField_Adult/X0_Z10.Nin_Ounce_NVN2.bphnm"),
            Some(("HyruleField_Adult".into(), "navmesh"))
        );
        assert_eq!(
            scene_of("Phive/NavMesh/BottomOfTheWell.Nin_Ounce_NVN2.bphnm"),
            Some(("BottomOfTheWell".into(), "navmesh"))
        );
        assert_eq!(scene_of("Phive/Shape/Foo.bphsh"), None);
    }
}

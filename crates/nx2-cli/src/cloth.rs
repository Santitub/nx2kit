//! `nx2 cloth`: Havok cloth files (`.bphcl`). Lists their simulated
//! meshes, bones and collidables, and copies collidables from another
//! cloth (e.g. the player's shield and sword into an NPC's hair, so it
//! stops going through them when that NPC replaces the player), after
//! resizing it if the character was resized.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use nx2_formats::havok_write::Phive;
use nx2_formats::{cloth, zs};

pub struct Options {
    pub input: PathBuf,
    pub add_from: Option<PathBuf>,
    pub matching: String,
    pub output: Option<PathBuf>,
    pub bones: bool,
    pub scale: Option<f64>,
}

pub fn read(path: &Path) -> Result<Phive> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let d = if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    };
    Phive::parse(&d).with_context(|| format!("{} is not a Havok cloth file", path.display()))
}

pub fn run(o: &Options) -> Result<ExitCode> {
    let mut file = read(&o.input)?;
    if o.bones {
        for b in cloth::bone_names(&file.tagfile)? {
            println!("{b}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if o.add_from.is_none() && o.scale.is_none() {
        for m in cloth::meshes(&file.tagfile)? {
            println!("{} ({} bones)", m.name, m.bones.len());
            println!("  collidables: {}", m.collidables.join(" "));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let Some(out) = &o.output else {
        bail!("--add-collidables and --scale need --output");
    };
    if let Some(s) = o.scale {
        if !(s.is_finite() && s > 0.0) {
            bail!("--scale must be a positive number");
        }
        let r = cloth::scale(&mut file.tagfile, s)?;
        let total: usize = r.fields.iter().map(|x| x.1).sum();
        println!("Scaled by {s}: {total} values");
        for (name, n) in &r.fields {
            println!("  {name}: {n}");
        }
        if !r.kept.is_empty() {
            println!("  unchanged (not lengths): {}", r.kept.join(" "));
        }
    }
    if let Some(from) = &o.add_from {
        let re = regex::Regex::new(&o.matching).context("bad --match")?;
        let src = read(from)?;
        let r = cloth::add_collidables(&mut file.tagfile, &src.tagfile, |n| re.is_match(n))?;
        for (name, n) in &r.per_collidable {
            println!("Added {name} to {n} meshes");
        }
        for (name, why) in &r.skipped {
            println!("Skipped {name}: {why}");
        }
    }
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, file.to_bytes()).with_context(|| format!("cannot write {}", out.display()))?;
    println!("Wrote {}", out.display());
    Ok(ExitCode::SUCCESS)
}

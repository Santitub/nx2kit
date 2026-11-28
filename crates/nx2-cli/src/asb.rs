//! `nx2 asb`: animation sequences (`AS/*.asb`) and animation events
//! (`AnimationEvent/**/*.baev`) as JSON, naming the animations of each
//! `.anim.baev` from its `Model/<name>.anim.bfres`.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use regex::Regex;

use nx2_formats::{asb, baev, fska};

use crate::romfs::Romfs;

pub struct Options {
    pub names: Option<String>,
    pub list: bool,
    pub output: PathBuf,
}

fn stem_of(path: &str) -> Option<(&'static str, String)> {
    let file = path.rsplit('/').next()?;
    if path.starts_with("AS/") {
        return Some(("asb", file.strip_suffix(".asb")?.to_string()));
    }
    if path.starts_with("AnimationEvent/AsNode/") {
        return Some(("node_events", file.strip_suffix(".baev")?.to_string()));
    }
    if path.starts_with("AnimationEvent/Animation/") {
        return Some(("anim_events", file.strip_suffix(".anim.baev")?.to_string()));
    }
    None
}

fn convert(romfs: &Romfs, path: &str, kind: &str, stem: &str, opts: &Options) -> Result<String> {
    let data = romfs.get(path).context("cannot read")?;
    let (doc, note, rel) = match kind {
        "asb" => {
            let doc = asb::to_json(&data)?;
            let n = doc["elements"].as_array().map_or(0, Vec::len);
            (doc, format!("{n} elements"), format!("AS/{stem}.asb.json"))
        }
        _ => {
            let mut a = baev::parse(&data)?;
            let mut note = format!("{} nodes", a.nodes.len());
            if kind == "anim_events" {
                let anims = romfs
                    .get(&format!("Model/{stem}.anim.bfres"))
                    .and_then(|d| fska::parse(&d).ok())
                    .unwrap_or_default();
                let list: Vec<(String, u32)> =
                    anims.into_iter().map(|a| (a.name, a.frame_count)).collect();
                let named = a.name_animations(&list);
                note += &format!(", {named} named");
            }
            let dir = if kind == "anim_events" {
                "Animation"
            } else {
                "AsNode"
            };
            let ext = if kind == "anim_events" { ".anim" } else { "" };
            (
                baev::to_json(&a),
                note,
                format!("AnimationEvent/{dir}/{stem}{ext}.baev.json"),
            )
        }
    };
    let out = opts.output.join(&rel);
    fs::create_dir_all(out.parent().unwrap())?;
    fs::write(&out, serde_json::to_string_pretty(&doc)? + "\n")?;
    Ok(note)
}

pub fn run(romfs: &Romfs, opts: &Options) -> Result<ExitCode> {
    let filter = opts
        .names
        .as_deref()
        .map(Regex::new)
        .transpose()
        .context("invalid --name pattern")?;
    let files: Vec<(&str, &'static str, String)> = romfs
        .paths()
        .into_iter()
        .filter_map(|p| stem_of(p).map(|(k, s)| (p, k, s)))
        .filter(|(_, _, s)| filter.as_ref().is_none_or(|r| r.is_match(s)))
        .collect();
    if files.is_empty() {
        bail!(
            "no AS/*.asb or AnimationEvent/**/*.baev files match in {}",
            romfs.describe()
        );
    }
    if opts.list || filter.is_none() {
        for (p, k, _) in &files {
            println!("{k:<12} {p}");
        }
        if !opts.list {
            eprintln!("Pick files with --name REGEX ('.' for all).");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let failed: usize = files
        .par_iter()
        .map(|(p, k, s)| match convert(romfs, p, k, s, opts) {
            Ok(note) => {
                if files.len() <= 20 {
                    println!("{p}: {note}");
                }
                0
            }
            Err(e) => {
                eprintln!("{p}: {e:#}");
                1
            }
        })
        .sum();
    println!(
        "{} files -> {} ({failed} failed)",
        files.len(),
        opts.output.display()
    );
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

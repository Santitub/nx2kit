//! `nx2 merge`: several built mods as one (see [`nx2_pack::merge`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use serde_json::json;

use nx2_pack::merge::{self, How};

use crate::fmt::{count, size};
use crate::romfs::Romfs;

pub struct Options {
    pub mods: Vec<PathBuf>,
    pub output: PathBuf,
    pub level: i32,
}

fn write_out(out: &Path, rel: &str, data: &[u8]) -> Result<()> {
    nx2_pack::safe_path(rel)?;
    let dest = out.join("romfs").join(rel);
    if let Some(d) = dest.parent() {
        fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    fs::write(&dest, data).with_context(|| format!("cannot write {}", dest.display()))
}

pub fn run(game: &Romfs, opts: &Options) -> Result<ExitCode> {
    let out_real = fs::canonicalize(&opts.output).ok();
    for m in &opts.mods {
        if out_real.is_some() && fs::canonicalize(m).ok() == out_real {
            bail!("the output must differ from every mod folder");
        }
    }
    if opts.output.join("romfs").exists() {
        bail!(
            "{}: already has a romfs (choose an empty folder)",
            opts.output.display()
        );
    }
    let mods = opts
        .mods
        .iter()
        .map(|d| merge::read_mod(d))
        .collect::<Result<Vec<_>>>()?;
    for (i, m) in mods.iter().enumerate() {
        eprintln!("{}. {} ({} files)", i + 1, m.name, count(m.files.len()));
    }
    let merged = merge::merge(&mods, game, opts.level)?;
    let mut bytes = 0u64;
    for (name, data) in &merged.files {
        write_out(&opts.output, name, data)?;
        bytes += data.len() as u64;
    }
    let name = |i: usize| mods[i].name.as_str();
    let mut clashes = 0;
    let mut rows = Vec::new();
    for r in &merged.report {
        let (how, from) = match &r.how {
            How::Single(i) => ("only", vec![name(*i)]),
            How::Same(i) => ("same", vec![name(*i)]),
            How::Merged => ("merged", r.mods.iter().map(|&i| name(i)).collect()),
            How::Last(i) => ("last wins", vec![name(*i)]),
            How::Table => ("size table", r.mods.iter().map(|&i| name(i)).collect()),
        };
        if r.mods.len() > 1 || matches!(r.how, How::Table) {
            eprintln!("  {} ({how}: {})", r.path, from.join(", "));
            for c in &r.conflicts {
                eprintln!("    clash, later mod kept: {c}");
            }
        }
        clashes += r.conflicts.len();
        rows.push(json!({
            "path": r.path,
            "mods": r.mods.iter().map(|&i| name(i)).collect::<Vec<_>>(),
            "how": how,
            "from": from,
            "conflicts": r.conflicts,
        }));
    }
    for n in &merged.notes {
        eprintln!("note: {n}");
    }
    let doc = json!({
        "mods": mods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        "files": rows,
    });
    fs::write(
        opts.output.join("merge.json"),
        serde_json::to_string_pretty(&doc)?,
    )?;
    eprintln!(
        "Merged {} mods into {} files ({}) in {}, {} clashes",
        mods.len(),
        count(merged.files.len()),
        size(bytes),
        opts.output.join("romfs").display(),
        clashes
    );
    Ok(ExitCode::SUCCESS)
}

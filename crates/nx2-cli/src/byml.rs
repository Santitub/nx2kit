//! `nx2 byml`: BYML (also `.zs`) to YAML, and YAML back to BYML for
//! files given by name (`X.bgyml.yml` -> `X.bgyml`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use rayon::prelude::*;

use nx2_formats::{byml, zs};

use crate::fmt::count;
use crate::unpack::collect;

const EXTENSIONS: [&str; 3] = [".byml", ".bgyml", ".byaml"];

fn is_yaml(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"))
}

fn convert(path: &Path) -> Result<String> {
    let mut data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if zs::is_frame(&data) {
        data = zs::decompress(&data)?;
    }
    let doc = byml::parse(&data)?;
    Ok(byml::to_yaml(&doc))
}

/// `X.yml` -> BYML at `X` (version and byte order from the YAML header).
fn from_yaml(path: &Path) -> Result<()> {
    let text =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let bin = byml::write(&byml::from_yaml(&text)?)?;
    fs::write(path.with_extension(""), bin).context("cannot write output")
}

/// `X.byml[.zs]` -> `X.byml.yml`.
fn to_yaml(path: &Path) -> Result<()> {
    let yaml = convert(path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.strip_suffix(".zs").unwrap_or(&name);
    fs::write(path.with_file_name(format!("{name}.yml")), yaml).context("cannot write output")
}

pub fn run(paths: &[PathBuf], stdout: bool) -> Result<ExitCode> {
    if stdout {
        let mut out = std::io::stdout().lock();
        for p in paths {
            let yaml = convert(p).with_context(|| p.display().to_string())?;
            if out.write_all(yaml.as_bytes()).is_err() {
                break; // closed pipe
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            collect(p, &mut files)?;
            files.retain(|f| {
                let name = f.to_string_lossy().to_ascii_lowercase();
                let name = name.strip_suffix(".zs").unwrap_or(&name);
                EXTENSIONS.iter().any(|e| name.ends_with(e))
            });
        }
    }
    let done = AtomicUsize::new(0);
    let failed: Vec<(PathBuf, String)> = files
        .par_iter()
        .filter_map(|p| {
            // YAML goes back to BYML only when named: a directory holds
            // the YAML written by a previous run.
            let result = if is_yaml(p) { from_yaml(p) } else { to_yaml(p) };
            match result {
                Ok(()) => {
                    done.fetch_add(1, Ordering::Relaxed);
                    None
                }
                Err(e) => Some((p.clone(), format!("{e:#}"))),
            }
        })
        .collect();
    eprintln!(
        "Converted {} of {} files",
        count(done.into_inner()),
        count(files.len())
    );
    for (p, e) in failed.iter().take(20) {
        eprintln!("warning: {}: {e}", p.display());
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

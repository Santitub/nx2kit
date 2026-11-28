//! `nx2 unpack`: expand containers in an extracted tree.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rayon::prelude::*;

use nx2_formats::unpack::{self, Step};

use crate::fmt::count;

fn is_candidate(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    [".zs", ".pack", ".sarc", ".bfarc", ".bfttf", ".bfotf"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

pub fn collect(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if root.is_file() {
        out.push(root.to_path_buf());
        return Ok(());
    }
    for entry in fs::read_dir(root).with_context(|| format!("cannot read {}", root.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

pub fn run(paths: &[PathBuf], keep: bool) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        collect(p, &mut files)?;
    }
    files.retain(|p| is_candidate(p));
    if files.is_empty() {
        eprintln!("no containers found (.zs, .pack, .sarc, .bfarc, .bfttf)");
        return Ok(ExitCode::SUCCESS);
    }

    let steps = Mutex::new(BTreeMap::<Step, usize>::new());
    let written = Mutex::new(0usize);
    let errors = Mutex::new(Vec::<(String, String)>::new());

    files.par_iter().for_each(|path| {
        let result = (|| -> Result<()> {
            let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
            let parent = path.parent().unwrap_or(Path::new("."));
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let report = unpack::unpack(&name, data);
            if report.steps.is_empty() {
                // Not actually a container (e.g. a `.pack` that is something else).
                errors.lock().unwrap().extend(
                    report
                        .errors
                        .into_iter()
                        .map(|(p, e)| (parent.join(p).display().to_string(), e)),
                );
                return Ok(());
            }
            for file in &report.files {
                let dest = parent.join(&file.path);
                if let Some(dir) = dest.parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::write(&dest, &file.data)
                    .with_context(|| format!("cannot write {}", dest.display()))?;
            }
            *written.lock().unwrap() += report.files.len();
            let mut s = steps.lock().unwrap();
            for step in report.steps {
                *s.entry(step).or_default() += 1;
            }
            errors.lock().unwrap().extend(
                report
                    .errors
                    .into_iter()
                    .map(|(p, e)| (parent.join(p).display().to_string(), e)),
            );
            if !keep {
                fs::remove_file(path)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            errors
                .lock()
                .unwrap()
                .push((path.display().to_string(), format!("{e:#}")));
        }
    });

    let steps = steps.into_inner().unwrap();
    let errors = errors.into_inner().unwrap();
    let n = |s| steps.get(&s).copied().unwrap_or(0);
    eprintln!(
        "Unpacked {} inputs into {} files: {} zstd frames, {} archives, {} fonts",
        count(files.len()),
        count(written.into_inner().unwrap()),
        count(n(Step::Decompressed)),
        count(n(Step::Archive)),
        count(n(Step::Font)),
    );
    for (p, e) in errors.iter().take(20) {
        eprintln!("warning: {p}: {e}");
    }
    if errors.len() > 20 {
        eprintln!("warning: … and {} more", errors.len() - 20);
    }
    Ok(if errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

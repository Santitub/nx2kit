//! `nx2 shader`: BFSHA / SHARCB shader archives to JSON, NVN2 census,
//! binary extraction, and the programs (per-stage code, optionally
//! disassembled) that draw given materials.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

use nx2_formats::shader_archive::{self, Archive, ShaderModel, Stage};
use nx2_formats::{bfsha, ebs, fmdl, nvn2, sass, zs};

use crate::fmt::count;
use crate::unpack::collect;

pub struct Options {
    pub census: bool,
    pub strings: bool,
    pub extract: Option<PathBuf>,
    pub materials: Option<PathBuf>,
    pub material: Option<String>,
    pub programs: Vec<usize>,
    pub model: Option<String>,
    pub names: Option<PathBuf>,
    pub sass: bool,
}

fn is_shader(p: &Path) -> bool {
    let n = p.to_string_lossy().to_ascii_lowercase();
    [".bfsha", ".bfsha.zs", ".sharcb", ".sharcb.zs"]
        .iter()
        .any(|e| n.ends_with(e))
}

/// `A.bfsha.zs` -> `A.bfsha`.
fn plain_name(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    PathBuf::from(s.strip_suffix(".zs").unwrap_or(&s))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    })
}

fn print(path: &Path, doc: &Value, opts: &Options) -> String {
    let mut s = format!(
        "{}: {}",
        path.display(),
        doc["format"].as_str().unwrap_or("?")
    );
    if let Some(n) = doc["name"].as_str() {
        s += &format!(" '{n}'");
    }
    s += &format!(", {} strings", doc["string_count"]);
    if let Some(b) = doc["bnsh"].as_array() {
        s += &format!(", {} BNSH", b.len());
    }
    if doc["size_matches"] == false {
        s += " (size field does not match the file)";
    }
    s.push('\n');
    if opts.census {
        for (i, b) in doc["bnsh"].as_array().into_iter().flatten().enumerate() {
            s += &format!(
                "  BNSH {} at 0x{:X}, {} bytes\n",
                i + 1,
                b["offset"].as_u64().unwrap_or(0),
                b["size"]
            );
            if !b["nvn2"].is_null() {
                for line in nvn2::census_text(&b["nvn2"], "    ") {
                    s += &line;
                    s.push('\n');
                }
            }
        }
    }
    if opts.strings {
        for t in doc["strings"].as_array().into_iter().flatten() {
            s += &format!("  {}\n", t.as_str().unwrap_or(""));
        }
    }
    s
}

fn extract(path: &Path, data: &[u8], dir: &Path) -> Result<usize> {
    let blobs = bfsha::binaries(data)?;
    let base = plain_name(path);
    let stem = base
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = match bfsha::kind(data) {
        Some(bfsha::Kind::Bfsha) => "bnsh",
        _ => "shaderbin",
    };
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for (i, blob) in blobs.iter().enumerate() {
        let name = if blobs.len() > 1 {
            format!("{stem}.{:02}.{ext}", i + 1)
        } else {
            format!("{stem}.{ext}")
        };
        let out = dir.join(&name);
        fs::write(&out, blob).with_context(|| format!("cannot write {}", out.display()))?;
        let digest = hex::encode(Sha256::digest(blob));
        fs::write(
            dir.join(format!("{name}.sha256")),
            format!("{digest}  {name}\n"),
        )
        .context("cannot write output")?;
    }
    Ok(blobs.len())
}

pub fn run(paths: &[PathBuf], opts: Options) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(found.into_iter().filter(|f| is_shader(f)));
        }
    }
    if files.is_empty() {
        bail!("no .bfsha or .sharcb files found");
    }
    files.sort();

    if opts.materials.is_some() || !opts.programs.is_empty() {
        let mut failed = false;
        for p in files
            .iter()
            .filter(|p| !p.to_string_lossy().contains("sharcb"))
        {
            if let Err(e) = read(p).and_then(|d| programs(p, &d, &opts)) {
                eprintln!("warning: {}: {e:#}", p.display());
                failed = true;
            }
        }
        return Ok(if failed {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        });
    }

    if let Some(dir) = &opts.extract {
        let mut written = 0;
        let mut failed = false;
        for p in &files {
            match read(p).and_then(|d| extract(p, &d, dir)) {
                Ok(n) => written += n,
                Err(e) => {
                    eprintln!("warning: {}: {e:#}", p.display());
                    failed = true;
                }
            }
        }
        eprintln!("Extracted {} binaries to {}", count(written), dir.display());
        return Ok(if failed {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        });
    }

    if opts.census || opts.strings {
        let mut out = std::io::stdout().lock();
        for p in &files {
            match read(p).and_then(|d| Ok(bfsha::parse(&d, opts.census)?)) {
                Ok(doc) => {
                    if out.write_all(print(p, &doc, &opts).as_bytes()).is_err() {
                        break;
                    }
                }
                Err(e) => eprintln!("warning: {}: {e:#}", p.display()),
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let done = AtomicUsize::new(0);
    let failed: Vec<(PathBuf, String)> = files
        .par_iter()
        .filter_map(|p| {
            let result = read(p).and_then(|d| {
                let doc = bfsha::parse(&d, true)?;
                let mut dest = plain_name(p).into_os_string();
                dest.push(".json");
                fs::write(dest, serde_json::to_string_pretty(&doc).unwrap() + "\n")
                    .context("cannot write output")
            });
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

/// `ExternalBinaryString.bfres[.zs]`: the given file, else next to the
/// archive.
fn option_names(archive: &Path, opts: &Options) -> Result<std::collections::HashMap<u64, String>> {
    let path = match &opts.names {
        Some(p) => p.clone(),
        None => {
            let dir = archive.parent().unwrap_or(Path::new("."));
            [
                "ExternalBinaryString.bfres",
                "ExternalBinaryString.bfres.zs",
            ]
            .iter()
            .map(|n| dir.join(n))
            .find(|p| p.is_file())
            .with_context(|| {
                format!(
                    "no ExternalBinaryString.bfres next to {}; pass --names",
                    archive.display()
                )
            })?
        }
    };
    let names = ebs::parse(&read(&path)?);
    if names.is_empty() {
        bail!("{} has no option names", path.display());
    }
    Ok(names)
}

/// The options of a program that are not at their default.
fn changed(model: &ShaderModel, d: &[u8], program: usize) -> String {
    let key = model.key(d, program);
    model
        .static_options
        .iter()
        .chain(&model.dynamic_options)
        .filter(|o| o.index(&key) != o.default)
        .map(|o| format!("{}={}", o.name, o.value(&key).unwrap_or("?")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Programs of the main pass (`gsys_assign_type` = material) when the
/// model has that option.
fn material_pass(model: &ShaderModel, d: &[u8], programs: Vec<usize>) -> Vec<usize> {
    match model.option("gsys_assign_type") {
        Some(o) => programs
            .into_iter()
            .filter(|&p| o.value(&model.key(d, p)) == Some("gsys_assign_material"))
            .collect(),
        None => programs,
    }
}

fn programs(path: &Path, d: &[u8], opts: &Options) -> Result<()> {
    let archive = shader_archive::parse(d)?;
    let mut out = std::io::stdout().lock();
    let mut selected: Vec<(String, &ShaderModel, usize)> = Vec::new();

    if let Some(bfres) = &opts.materials {
        let names = option_names(path, opts)?;
        let model_data = read(bfres)?;
        let model = fmdl::parse(&model_data)
            .with_context(|| format!("cannot parse {}", bfres.display()))?;
        for m in &model.materials {
            if let Some(filter) = &opts.material {
                if !m.name.contains(filter.as_str()) {
                    continue;
                }
            }
            let Some((arch, sm)) = &m.shader else {
                continue;
            };
            if *arch != archive.name {
                continue;
            }
            let Some(sm) = archive.model(sm) else {
                writeln!(
                    out,
                    "{}: shader model '{sm}' is not in this archive",
                    m.name
                )?;
                continue;
            };
            let wanted: Vec<(String, String)> = m
                .options
                .iter()
                .filter_map(|(h, v)| Some((names.get(h)?.clone(), v.clone())))
                .collect();
            let all = sm.find(d, &wanted);
            let pass = material_pass(sm, d, all.clone());
            match pass.first() {
                Some(&best) => {
                    writeln!(
                        out,
                        "{}: '{}' program {best} ({} match, {} for the material pass; {} options set)",
                        m.name,
                        sm.name,
                        all.len(),
                        pass.len(),
                        wanted.len()
                    )?;
                    selected.push((m.name.clone(), sm, best));
                }
                None => writeln!(out, "{}: no program of '{}' matches", m.name, sm.name)?,
            }
        }
    }
    if !opts.programs.is_empty() {
        let sm: &ShaderModel = match &opts.model {
            Some(n) => archive
                .model(n)
                .with_context(|| format!("no shader model '{n}' in {}", archive.name))?,
            None => archive.models.first().context("archive without models")?,
        };
        for &p in &opts.programs {
            if p >= sm.program_count {
                bail!("'{}' has {} programs", sm.name, sm.program_count);
            }
            selected.push((sm.name.clone(), sm, p));
        }
    }

    for (label, sm, p) in &selected {
        let stages = sm.stages(d, *p);
        writeln!(
            out,
            "  {label} p{p}: stages {}\n    {}",
            stages
                .iter()
                .map(|s| s.name())
                .collect::<Vec<_>>()
                .join(", "),
            changed(sm, d, *p)
        )?;
        if let Some(dir) = &opts.extract {
            fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
            for stage in stages {
                let code = sm.stage_code(d, *p, stage).expect("listed stage");
                let base = dir.join(format!("{label}.p{p}.{}", stage.name()));
                fs::write(
                    base.with_extension(format!("{}.bin", stage.name())),
                    code.code,
                )
                .context("cannot write output")?;
                if opts.sass {
                    let text = disassemble(&archive, sm, *p, stage, code.machine_code(), dir)?;
                    let glsl = decompile(&archive, sm, *p, stage, code.code, &text);
                    fs::write(base.with_extension(format!("{}.sass", stage.name())), text)
                        .context("cannot write output")?;
                    fs::write(base.with_extension(format!("{}.glsl", stage.name())), glsl)
                        .context("cannot write output")?;
                }
            }
        }
    }
    if let Some(dir) = &opts.extract {
        eprintln!(
            "Wrote {} programs to {}",
            count(selected.len()),
            dir.display()
        );
    }
    Ok(())
}

/// Pseudo-GLSL of a stage from its SASS listing, with the program's
/// resource names and (fragment) the outputs of its header.
fn decompile(
    archive: &Archive,
    sm: &ShaderModel,
    program: usize,
    stage: Stage,
    code: &[u8],
    listing: &str,
) -> String {
    let names = sm.resource_names(archive.data, program, stage);
    let (kind, outputs) = match stage {
        Stage::Vertex => (sass::Stage::Vertex, Vec::new()),
        Stage::Fragment => (
            sass::Stage::Fragment,
            sass::fragment_outputs(code.get(..0x80).unwrap_or(&[])),
        ),
        _ => (sass::Stage::Other, Vec::new()),
    };
    sass::decompile(listing, kind, &names, &outputs)
}

fn nvdisasm() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("NVDISASM") {
        return Ok(PathBuf::from(p));
    }
    let candidates = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain([PathBuf::from("/usr/local/cuda/bin")])
        .map(|d| d.join("nvdisasm"));
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    bail!("nvdisasm not found (install the CUDA toolkit or set NVDISASM)")
}

/// Ampere SASS of a stage's machine code, with uniform and sampler names
/// as comments. The code ends with constant data that nvdisasm rejects:
/// the listing stops at the first instruction it cannot decode.
fn disassemble(
    archive: &Archive<'_>,
    sm: &ShaderModel,
    program: usize,
    stage: Stage,
    code: &[u8],
    dir: &Path,
) -> Result<String> {
    let tool = nvdisasm()?;
    let tmp = dir.join(format!(".nx2-sass-{}.bin", std::process::id()));
    let run = |code: &[u8]| -> Result<std::process::Output> {
        fs::write(&tmp, code).context("cannot write temporary file")?;
        std::process::Command::new(&tool)
            .args(["-b", "SM86"])
            .arg(&tmp)
            .output()
            .with_context(|| format!("cannot run {}", tool.display()))
    };
    let mut result = run(code);
    if let Ok(o) = &result {
        let err = String::from_utf8_lossy(&o.stderr);
        let bad = regex::Regex::new(r"address 0x([0-9a-f]+)").unwrap();
        if let Some(first) = bad
            .captures_iter(&err)
            .filter_map(|c| usize::from_str_radix(&c[1], 16).ok())
            .min()
        {
            result = run(&code[..first.min(code.len())]);
        }
    }
    let _ = fs::remove_file(&tmp);
    let out = result?;
    let names = sm.resource_names(archive.data, program, stage);
    let hex_comment = regex::Regex::new(r"\s*/\* 0x[0-9a-f]+ \*/").unwrap();
    let constant = regex::Regex::new(r"c\[0x([0-9a-f]+)\]\[0x([0-9a-f]+)\]").unwrap();
    let mut text = String::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = hex_comment.replace_all(line, "");
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let mut notes: Vec<String> = constant
            .captures_iter(line)
            .filter_map(|c| {
                let bank = usize::from_str_radix(&c[1], 16).ok()?;
                let off = usize::from_str_radix(&c[2], 16).ok()?;
                names.constant(bank, off)
            })
            .collect();
        if let Some(t) = texture_handle(line).and_then(|h| names.texture(h)) {
            notes.push(t.to_string());
        }
        notes.dedup();
        text += line;
        if !notes.is_empty() {
            text += "  // ";
            text += &notes.join(", ");
        }
        text.push('\n');
    }
    Ok(text)
}

/// The texture handle of a TEX/TLD instruction: the operand before the
/// dimension (`2D`, `3D`, `CUBE`, ...).
fn texture_handle(line: &str) -> Option<usize> {
    let op = line
        .split_whitespace()
        .find(|w| !w.starts_with("/*") && !w.starts_with('@'))?;
    if !(op.starts_with("TEX") || op.starts_with("TLD") || op.starts_with("TMML")) {
        return None;
    }
    let args: Vec<&str> = line
        .split(',')
        .map(|a| a.trim().trim_end_matches(';').trim())
        .collect();
    let dim = args.iter().position(|a| {
        matches!(
            *a,
            "1D" | "2D" | "3D" | "CUBE" | "ARRAY_1D" | "ARRAY_2D" | "ARRAY_CUBE"
        )
    })?;
    let h = args.get(dim.checked_sub(1)?)?;
    usize::from_str_radix(h.strip_prefix("0x")?, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_texture_handles() {
        assert_eq!(
            texture_handle("/*0da0*/ TEX.SCR.NODEP R74, R14, R15, R14, 0x2, 0x8, 2D, 0x7 ;"),
            Some(8)
        );
        assert_eq!(
            texture_handle("/*5300*/ TEX.SCR.LL.NODEP R22, R20, R22, R20, 0x2, 0x2e, CUBE ;"),
            Some(0x2e)
        );
        assert_eq!(
            texture_handle("/*0190*/ FMUL.FTZ R20, R75, c[0x5][0x12c] ;"),
            None
        );
    }
}

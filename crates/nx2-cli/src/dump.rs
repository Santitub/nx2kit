//! `nx2 dump`: everything in a package, extracted and converted to common
//! formats in one pass, keeping the romfs tree.
//!
//! ```text
//! <out>/romfs/...            base + update (the update wins)
//! <out>/exefs/...            program files, as is
//! <out>/addon_<id>/romfs/... add-on content
//! <out>/report.json          what was converted, kept as is, or failed
//! <out>/.nx2-dump.jsonl      done files (source path + SHA-256), for resuming
//! ```
//!
//! Conversions (`.zs` is always removed): BNTX -> PNG, BFRES -> GLB with
//! its textures, BYML -> YAML, MSBT and text archives -> JSON, BWAV and
//! BARS -> WAV, AINB and BFEVFL -> JSON, BFTTF/BFOTF -> TTF/OTF, WebM -> MP4 (with
//! ffmpeg), SARC/PACK/BLARC/BFARC -> a `<name>.d/` directory with each
//! member converted. Anything else is written decompressed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde_json::json;

use nx2_core::extract::{self, Job};
use nx2_core::nup::{PackageKind, Section};
use nx2_core::open::Opened;
use nx2_formats::gltf::Glb;
use nx2_formats::{
    ainb, asb, baev, bfevfl, bfttf, buil, byml, fcam, fmaa, fmdl, image, layout, sarc, tex, unpack,
    zs,
};

use crate::cmd::{open_inputs, plan_options};
use crate::fmt::{count, size};
use crate::scene::{self, Loader, TexLib};
use crate::Select;

pub struct Options {
    pub output: PathBuf,
    pub jobs: Option<usize>,
    /// Do not write files that cannot be converted.
    pub converted_only: bool,
    /// Convert even what was already done.
    pub overwrite: bool,
    pub dry_run: bool,
}

/// A file name usable on every platform.
pub fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    match s.trim_matches(|c| c == '.' || c == ' ') {
        "" => "_".to_string(),
        t => t.to_string(),
    }
}

/// What a conversion produced, for the report.
#[derive(Default)]
struct Output {
    /// Files to write: path relative to the source's directory.
    files: Vec<(String, Vec<u8>)>,
    /// Conversion kind (`texture`, `model`, ...) or `None` when the file
    /// was written as is.
    kind: Option<&'static str>,
    /// Problems that did not stop the conversion.
    warnings: Vec<String>,
}

struct Ctx<'a> {
    lib: TexLib<'a>,
    /// Shader parameter names (`ExternalBinaryString.bfres`).
    params: std::collections::HashMap<u64, String>,
    ffmpeg: bool,
    tmp: PathBuf,
    converted_only: bool,
}

fn strip_zs(name: &str) -> &str {
    for e in [".zs", ".szs", ".zstd"] {
        if let Some(s) = name.strip_suffix(e) {
            if !s.is_empty() {
                return s;
            }
        }
    }
    name
}

/// The extension that decides the conversion: the last one, or the last
/// two for compound names (`.anim.bfres`).
fn kind_ext(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('.').collect();
    match parts.as_slice() {
        [.., a, b] if matches!(*a, "anim" | "camera") && *b == "bfres" => format!(".{a}.{b}"),
        [_, .., b] => format!(".{b}"),
        _ => "(none)".to_string(),
    }
}

fn with_ext(name: &str, ext: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |s| s.0);
    format!("{stem}.{ext}")
}

fn textures_png(name: &str, data: &[u8]) -> Result<Output> {
    let all = tex::load(data)?;
    let stem = name.rsplit_once('.').map_or(name, |s| s.0);
    let mut out = Output {
        kind: Some("texture"),
        ..Default::default()
    };
    let single = all.len() == 1;
    for t in &all {
        if t.dimension != 2 {
            out.warnings.push(format!(
                "{}: not a 2D texture (dimension {})",
                t.name, t.dimension
            ));
            continue;
        }
        for layer in 0..t.layers() {
            let mut n = stem.to_string();
            if !single {
                n += &format!(".{}", safe_name(&t.name));
            }
            if t.array_len > 1 {
                n += &format!(".L{layer}");
            }
            let (w, h) = t.mip_size(0);
            let png = match t.gray16(0, layer) {
                Some(px) => px.and_then(|px| image::png_gray16(w, h, &px)),
                None => t
                    .rgba(0, layer)
                    .and_then(|px| image::png_rgba(w, h, &px, false)),
            };
            match png {
                Ok(png) => out.files.push((format!("{n}.png"), png)),
                Err(e) => out.warnings.push(format!("{}: {e}", t.name)),
            }
        }
    }
    if out.files.is_empty() && !out.warnings.is_empty() {
        bail!("{}", out.warnings.join("; "));
    }
    Ok(out)
}

/// GLB with embedded textures; `None` for files without geometry.
fn model_glb(name: &str, data: &[u8], lib: &TexLib) -> Result<Option<Output>> {
    if !fmdl::has_model(data) {
        return Ok(None);
    }
    let model = fmdl::parse(data)?;
    if !model.has_data || model.shapes.iter().all(|s| s.positions.is_none()) {
        return Ok(None);
    }
    let meshes = model.meshes(fmdl::LodSelection::One(0))?;
    let tx = scene::textures(&model, data, lib);
    let images = (0..tx.images.len())
        .map(|i| Ok((tx.images[i].0.clone(), tx.png(i)?)))
        .collect::<Result<Vec<_>>>()?;
    let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
    let mut glb = Glb::new(&generator, &images, &tx.materials);
    let skin = glb.skeleton(&model);
    let nodes = glb.meshes(&model, &meshes, skin);
    Ok(Some(Output {
        files: vec![(with_ext(name, "glb"), glb.finish(&nodes))],
        kind: Some("model"),
        warnings: Vec::new(),
    }))
}

fn converted(kind: &'static str, files: Vec<(String, Vec<u8>)>) -> Output {
    Output {
        files,
        kind: Some(kind),
        warnings: Vec::new(),
    }
}

fn as_is(name: &str, data: Vec<u8>, ctx: &Ctx) -> Output {
    Output {
        files: if ctx.converted_only {
            Vec::new()
        } else {
            vec![(name.to_string(), data)]
        },
        kind: None,
        warnings: Vec::new(),
    }
}

/// Converts one file (`name` without `.zs`, `data` decompressed).
fn convert(name: &str, data: Vec<u8>, ctx: &Ctx, depth: usize) -> Result<Output> {
    let ext = kind_ext(name);
    match ext.as_str() {
        ".bntx" => return textures_png(name, &data),
        ".camera.bfres" => {
            let anims = fcam::parse(&data)?;
            let marks = fcam::bookmarks(&data);
            if !anims.is_empty() || !marks.is_empty() {
                let generator = format!("nx2 {}", env!("CARGO_PKG_VERSION"));
                let text = serde_json::to_string_pretty(&fcam::to_json(&anims, &marks))? + "\n";
                return Ok(converted(
                    "camera",
                    vec![
                        (
                            with_ext(name, "glb"),
                            fcam::to_glb(&anims, &marks, &generator),
                        ),
                        (with_ext(name, "json"), text.into_bytes()),
                    ],
                ));
            }
        }
        ".anim.bfres" if fmaa::has_material_anims(&data) => {
            // Material animations to JSON; the file itself is kept for the
            // skeletal animations `nx2 model` reads.
            let doc = fmaa::to_json(&fmaa::parse(&data)?, &ctx.params);
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            let stem = name.strip_suffix(".anim.bfres").unwrap_or(name);
            let mut files = vec![(format!("{stem}.matanim.json"), text.into_bytes())];
            if !ctx.converted_only {
                files.push((name.to_string(), data));
            }
            return Ok(converted("material_anim", files));
        }
        ".bfres" => {
            if let Some(o) = model_glb(name, &data, &ctx.lib)? {
                return Ok(o);
            }
        }
        ".byml" | ".bgyml" | ".byaml" if byml::is_byml(&data) => {
            let yaml = byml::to_yaml(&byml::parse(&data)?);
            return Ok(converted(
                "byml",
                vec![(format!("{name}.yml"), yaml.into_bytes())],
            ));
        }
        ".ainb" => {
            let doc = ainb::parse(&data)?;
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            return Ok(converted(
                "ainb",
                vec![(format!("{name}.json"), text.into_bytes())],
            ));
        }
        ".asb" if asb::is_asb(&data) => {
            let doc = asb::to_json(&data)?;
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            return Ok(converted(
                "anim_sequence",
                vec![(format!("{name}.json"), text.into_bytes())],
            ));
        }
        ".baev" if baev::is_baev(&data) => {
            let doc = baev::to_json(&baev::parse(&data)?);
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            return Ok(converted(
                "anim_event",
                vec![(format!("{name}.json"), text.into_bytes())],
            ));
        }
        ".buil" if buil::is_buil(&data) => {
            let text = serde_json::to_string_pretty(&buil::to_json(&data)?)? + "\n";
            return Ok(converted(
                "layout",
                vec![(format!("{name}.json"), text.into_bytes())],
            ));
        }
        ".bfevfl" => {
            let doc = bfevfl::to_json(&data)?;
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            return Ok(converted(
                "event",
                vec![(with_ext(name, "json"), text.into_bytes())],
            ));
        }
        ".bflyt" | ".bflan" => {
            let doc = if ext == ".bflyt" {
                layout::bflyt_to_json(&data)?
            } else {
                layout::bflan_to_json(&data)?
            };
            let text = serde_json::to_string_pretty(&doc)? + "\n";
            return Ok(converted(
                "layout",
                vec![(format!("{name}.json"), text.into_bytes())],
            ));
        }
        ".msbt" => {
            let texts = crate::text::read(name, &data)?;
            let json = crate::text::to_json(&texts);
            return Ok(converted(
                "text",
                vec![(with_ext(name, "json"), json.into_bytes())],
            ));
        }
        ".bwav" | ".bars" => {
            let mut wavs = crate::audio::convert(name, &data)?;
            if ext == ".bars" {
                // `X.bars.d/T.wav`, which `nx2 pack` builds the bank from.
                let base = crate::audio::stem(name).to_string();
                for (p, _) in &mut wavs {
                    if let Some(rest) = p.strip_prefix(&format!("{base}/")) {
                        *p = format!("{base}.bars.d/{rest}");
                    }
                }
            }
            if !wavs.is_empty() || ext == ".bwav" {
                return Ok(converted("audio", wavs));
            }
        }
        ".bfttf" | ".bfotf" => {
            if let Some(font) = bfttf::decode(&data) {
                let e = bfttf::extension(&font).trim_start_matches('.');
                return Ok(converted("font", vec![(with_ext(name, e), font)]));
            }
        }
        ".webm" if ctx.ffmpeg => {
            let id = format!("{:016x}", rand_id(name));
            let src = ctx.tmp.join(format!("{id}.webm"));
            let dst = ctx.tmp.join(format!("{id}.mp4"));
            fs::write(&src, &data).context("cannot write temporary file")?;
            let r = crate::video::remux(&src, &dst);
            let _ = fs::remove_file(&src);
            r?;
            let mp4 = fs::read(&dst).context("cannot read the remuxed video");
            let _ = fs::remove_file(&dst);
            return Ok(converted("video", vec![(with_ext(name, "mp4"), mp4?)]));
        }
        _ => {}
    }
    if sarc::is_sarc(&data) {
        if crate::text::is_text_archive(&data) {
            let texts = crate::text::read(name, &data)?;
            let json = crate::text::to_json(&texts);
            return Ok(converted(
                "text",
                vec![(with_ext(name, "json"), json.into_bytes())],
            ));
        }
        if depth < 4 {
            return archive(name, &data, ctx, depth);
        }
    }
    Ok(as_is(name, data, ctx))
}

/// The members of a SARC, each converted, under `<name>.d/`.
fn archive(name: &str, data: &[u8], ctx: &Ctx, depth: usize) -> Result<Output> {
    let mut out = Output {
        kind: Some("archive"),
        ..Default::default()
    };
    let dir = format!("{name}.d");
    for e in sarc::entries(data)? {
        let member = e.name.trim_start_matches('/');
        if !unpack::safe_rel_path(member) {
            out.warnings.push(format!("{member}: unsafe path, skipped"));
            continue;
        }
        let raw = e.data.to_vec();
        let (inner, bytes) = if zs::is_frame(&raw) {
            match zs::decompress(&raw) {
                Ok(b) => (strip_zs(member), b),
                Err(err) => {
                    out.warnings.push(format!("{member}: {err}"));
                    (member, raw)
                }
            }
        } else {
            (member, raw)
        };
        let (sub, file) = inner.rsplit_once('/').map_or(("", inner), |(a, b)| (a, b));
        let prefix = if sub.is_empty() {
            dir.clone()
        } else {
            format!("{dir}/{sub}")
        };
        match convert(file, bytes.clone(), ctx, depth + 1) {
            Ok(o) => {
                out.warnings
                    .extend(o.warnings.into_iter().map(|w| format!("{inner}: {w}")));
                out.files.extend(
                    o.files
                        .into_iter()
                        .map(|(p, b)| (format!("{prefix}/{p}"), b)),
                );
            }
            Err(err) => {
                out.warnings.push(format!("{inner}: {err:#}"));
                if !ctx.converted_only {
                    out.files.push((format!("{prefix}/{file}"), bytes));
                }
            }
        }
    }
    Ok(out)
}

/// `nx2 convert`: the conversions of `dump`, applied to loose files.
/// Results go next to each input, or under `output` keeping the layout
/// relative to each given directory.
pub fn convert_paths(
    paths: &[PathBuf],
    tex_dirs: &[PathBuf],
    output: Option<&std::path::Path>,
    overwrite: bool,
) -> Result<ExitCode> {
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    for p in paths {
        if p.is_file() {
            let rel = PathBuf::from(p.file_name().unwrap_or_default());
            files.push((p.clone(), rel));
        } else {
            let mut found = Vec::new();
            crate::unpack::collect(p, &mut found)?;
            for f in found {
                let rel = f.strip_prefix(p).unwrap_or(&f).to_path_buf();
                files.push((f, rel));
            }
        }
    }
    if files.is_empty() {
        bail!("no input files");
    }
    let tmp = std::env::temp_dir().join(format!("nx2-convert-{}", std::process::id()));
    fs::create_dir_all(&tmp).context("cannot create the temporary directory")?;
    // Shader parameter names from an ExternalBinaryString among the inputs.
    let params = files
        .iter()
        .find(|(f, _)| {
            f.file_name()
                .is_some_and(|n| strip_zs(&n.to_string_lossy()) == "ExternalBinaryString.bfres")
        })
        .and_then(|(f, _)| fs::read(f).ok())
        .map(|raw| {
            let data = if zs::is_frame(&raw) {
                zs::decompress(&raw).unwrap_or_default()
            } else {
                raw
            };
            nx2_formats::ebs::parse(&data)
        })
        .unwrap_or_default();
    let ctx = Ctx {
        lib: TexLib::new(tex_dirs)?,
        params,
        ffmpeg: ffmpeg_available(),
        tmp: tmp.clone(),
        converted_only: true,
    };
    let done = Mutex::new((0usize, 0usize, 0usize));
    files.par_iter().for_each(|(src, rel)| {
        let name = src
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let result = fs::read(src).map_err(anyhow::Error::from).and_then(|raw| {
            let (name, data) = if zs::is_frame(&raw) {
                (strip_zs(&name).to_string(), zs::decompress(&raw)?)
            } else {
                (name.clone(), raw)
            };
            convert(&name, data, &ctx, 0)
        });
        let dest_dir = match output {
            Some(o) => o.join(rel.parent().unwrap_or(std::path::Path::new(""))),
            None => src.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
        };
        let mut d = done.lock().unwrap();
        match result {
            Ok(o) if o.kind.is_some() => {
                for w in &o.warnings {
                    eprintln!("warning: {}: {w}", src.display());
                }
                for (p, bytes) in o.files {
                    let dest = dest_dir.join(&p);
                    if dest.exists() && !overwrite {
                        continue;
                    }
                    let ok = dest
                        .parent()
                        .map_or(Ok(()), fs::create_dir_all)
                        .and_then(|_| fs::write(&dest, bytes));
                    if let Err(e) = ok {
                        eprintln!("warning: cannot write {}: {e}", dest.display());
                    }
                }
                d.0 += 1;
            }
            Ok(_) => d.1 += 1,
            Err(e) => {
                eprintln!("warning: {}: {e:#}", src.display());
                d.2 += 1;
            }
        }
    });
    let _ = fs::remove_dir_all(&tmp);
    let (ok, skipped, failed) = *done.lock().unwrap();
    eprintln!(
        "Converted {} of {} files ({} not convertible, {} failed)",
        count(ok),
        count(files.len()),
        count(skipped),
        count(failed)
    );
    Ok(if failed > 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn rand_id(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    std::thread::current().id().hash(&mut h);
    std::time::SystemTime::now().hash(&mut h);
    h.finish()
}

fn read_job(opened: &Opened, job: &Job) -> Result<Vec<u8>> {
    let nup = &opened.nup;
    let f = &nup.files[job.file];
    if !nup.is_available(f) {
        bail!("outside the available volumes");
    }
    let mut data = Vec::with_capacity(extract::capacity(f.size));
    let (len, digest) = extract::stream_file(nup, f, &mut data)?;
    if len != f.size || digest != f.sha256 {
        bail!("SHA-256 mismatch");
    }
    Ok(data)
}

/// Destination directory of a package section, relative to the output.
fn section_dir(opened: &Opened, job: &Job) -> String {
    let pkg = &opened.nup.packages[job.package];
    let section = job.section.as_str();
    match pkg.kind {
        PackageKind::Addon => format!("addon_{}/{section}", pkg.title_id_hex()),
        _ => section.to_string(),
    }
}

fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[derive(Default)]
struct Report {
    converted: BTreeMap<&'static str, usize>,
    as_is: BTreeMap<String, usize>,
    failed: Vec<(String, String)>,
    warnings: Vec<(String, String)>,
    resumed: usize,
    written: u64,
}

pub fn run(inputs: &[String], select: &Select, opts: Options) -> Result<ExitCode> {
    let opened = open_inputs(inputs)?;
    let nup = &opened.nup;
    let plan = extract::plan(nup, &plan_options(select)?);

    // One job per destination: the last package wins (update over base).
    let mut last: HashMap<(String, &str), usize> = HashMap::new();
    for (i, job) in plan.jobs.iter().enumerate() {
        last.insert((section_dir(&opened, job), job.path.as_str()), i);
    }
    let mut jobs: Vec<&Job> = plan
        .jobs
        .iter()
        .enumerate()
        .filter(|(i, j)| last[&(section_dir(&opened, j), j.path.as_str())] == *i)
        .map(|(_, j)| j)
        .collect();
    let replaced = plan.jobs.len() - jobs.len();

    let log_path = opts.output.join(".nx2-dump.jsonl");
    let done: HashSet<(String, String)> = if opts.overwrite {
        HashSet::new()
    } else {
        fs::File::open(&log_path)
            .map(|f| {
                std::io::BufReader::new(f)
                    .lines()
                    .map_while(|l| l.ok())
                    .filter_map(|l| {
                        let v: serde_json::Value = serde_json::from_str(&l).ok()?;
                        Some((
                            v["src"].as_str()?.to_string(),
                            v["sha256"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let key = |j: &Job| {
        (
            format!("{}/{}", section_dir(&opened, j), j.path),
            hex::encode(nup.files[j.file].sha256),
        )
    };
    let before = jobs.len();
    jobs.retain(|j| !done.contains(&key(j)));
    let resumed = before - jobs.len();

    let total: u64 = jobs.iter().map(|j| nup.files[j.file].size).sum();
    eprintln!(
        "Dumping {} files ({}) to {}{}{}",
        count(jobs.len()),
        size(total),
        opts.output.display(),
        if replaced > 0 {
            format!("; {} replaced by a later package", count(replaced))
        } else {
            String::new()
        },
        if resumed > 0 {
            format!("; {} already done", count(resumed))
        } else {
            String::new()
        }
    );
    if opts.dry_run {
        for j in &jobs {
            println!("{}/{}", section_dir(&opened, j), j.path);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if jobs.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }

    // Textures for the models, by name, from the whole dump (not only the
    // selection); later packages replace earlier ones.
    let mut tex_files: Vec<(String, Loader<'_>)> = Vec::new();
    let mut params = std::collections::HashMap::new();
    for pkg in &nup.packages {
        for w in nup.walk(pkg) {
            if w.section != Section::Romfs {
                continue;
            }
            let name = w.path.rsplit('/').next().unwrap_or(&w.path);
            if strip_zs(name) == "ExternalBinaryString.bfres" {
                if let Ok(raw) = extract::read_file(nup, &nup.files[w.file]) {
                    let data = if zs::is_frame(&raw) {
                        zs::decompress(&raw).unwrap_or_default()
                    } else {
                        raw
                    };
                    params = nx2_formats::ebs::parse(&data);
                }
            }
            if let Some(k) = TexLib::key(name) {
                let f = &nup.files[w.file];
                tex_files.push((k, Box::new(move || extract::read_file(nup, f).ok())));
            }
        }
    }
    fs::create_dir_all(&opts.output)
        .with_context(|| format!("cannot create {}", opts.output.display()))?;
    let tmp = opts.output.join(".nx2-tmp");
    fs::create_dir_all(&tmp).context("cannot create the temporary directory")?;
    let ctx = Ctx {
        lib: TexLib::from_loaders(tex_files),
        params,
        ffmpeg: ffmpeg_available(),
        tmp: tmp.clone(),
        converted_only: opts.converted_only,
    };
    if !ctx.ffmpeg {
        eprintln!("note: ffmpeg not found: cutscenes stay WebM and Opus audio fails");
    }

    let log = Mutex::new(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .with_context(|| format!("cannot write {}", log_path.display()))?,
    );
    let report = Mutex::new(Report {
        resumed,
        ..Default::default()
    });
    let workers = opts
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .build()?;
    let progress = ProgressBar::new(jobs.len() as u64);
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        progress.set_style(
            ProgressStyle::with_template("{bar:40} {pos}/{len} {elapsed_precise} eta {eta}")
                .unwrap(),
        );
    } else {
        progress.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }
    let started = Instant::now();
    pool.install(|| {
        jobs.par_iter().for_each(|j| {
            let (src, sha) = key(j);
            let result = (|| -> Result<(Output, u64)> {
                let raw = read_job(&opened, j)?;
                let file = j.path.rsplit('/').next().unwrap_or(&j.path);
                let (name, data) = if zs::is_frame(&raw) && strip_zs(file) != file {
                    (strip_zs(file), zs::decompress(&raw)?)
                } else {
                    (file, raw)
                };
                let out = match convert(name, data.clone(), &ctx, 0) {
                    Ok(o) => o,
                    Err(e) if !ctx.converted_only => {
                        let mut o = as_is(name, data, &ctx);
                        o.warnings.push(format!("not converted: {e:#}"));
                        o
                    }
                    Err(e) => return Err(e),
                };
                let dir = match j.path.rsplit_once('/') {
                    Some((d, _)) => opts.output.join(section_dir(&opened, j)).join(d),
                    None => opts.output.join(section_dir(&opened, j)),
                };
                let mut written = 0;
                for (rel, bytes) in &out.files {
                    let dest = dir.join(rel);
                    if let Some(p) = dest.parent() {
                        fs::create_dir_all(p)
                            .with_context(|| format!("cannot create {}", p.display()))?;
                    }
                    fs::write(&dest, bytes)
                        .with_context(|| format!("cannot write {}", dest.display()))?;
                    written += bytes.len() as u64;
                }
                Ok((out, written))
            })();
            let mut r = report.lock().unwrap();
            match result {
                Ok((out, written)) => {
                    r.written += written;
                    match out.kind {
                        Some(k) if !out.warnings.iter().any(|w| w.starts_with("not converted")) => {
                            *r.converted.entry(k).or_default() += 1
                        }
                        _ => *r.as_is.entry(kind_ext(strip_zs(&j.path))).or_default() += 1,
                    }
                    for w in out.warnings {
                        r.warnings.push((src.clone(), w));
                    }
                    drop(r);
                    let line = json!({"src": src, "sha256": sha}).to_string();
                    let _ = writeln!(log.lock().unwrap(), "{line}");
                }
                Err(e) => {
                    progress.suspend(|| eprintln!("warning: {src}: {e:#}"));
                    r.failed.push((src, format!("{e:#}")));
                }
            }
            progress.inc(1);
        })
    });
    progress.finish_and_clear();
    let _ = fs::remove_dir_all(&tmp);

    let r = report.into_inner().unwrap();
    let mut as_is: Vec<(&String, &usize)> = r.as_is.iter().collect();
    as_is.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let doc = json!({
        "source": opened.origin.to_string(),
        "converted": r.converted,
        "kept_as_is": as_is.iter().map(|(e, n)| json!({"extension": e, "files": n})).collect::<Vec<_>>(),
        "already_done": r.resumed,
        "failed": r.failed.iter().map(|(p, e)| json!({"path": p, "error": e})).collect::<Vec<_>>(),
        "warnings": r.warnings.iter().map(|(p, e)| json!({"path": p, "warning": e})).collect::<Vec<_>>(),
    });
    let report_path = opts.output.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&doc)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;
    let conv: usize = r.converted.values().sum();
    let kept: usize = r.as_is.values().sum();
    eprintln!(
        "Done in {:.1}s: {} converted, {} kept as is, {} failed, {} written (see {})",
        started.elapsed().as_secs_f64(),
        count(conv),
        count(kept),
        count(r.failed.len()),
        size(r.written),
        report_path.display()
    );
    Ok(if r.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(kind_ext("A.anim.bfres"), ".anim.bfres");
        assert_eq!(kind_ext("A.Product.110.byml"), ".byml");
        assert_eq!(kind_ext("README"), "(none)");
        assert_eq!(strip_zs("A.bntx.zs"), "A.bntx");
        assert_eq!(with_ext("A.B.bntx", "png"), "A.B.png");
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("SE/A:b"), "SE_A_b");
        assert_eq!(safe_name(".."), "_");
    }

    #[test]
    fn unknown_files_are_kept() {
        let ctx = Ctx {
            lib: TexLib::from_loaders(Vec::new()),
            params: Default::default(),
            ffmpeg: false,
            tmp: PathBuf::new(),
            converted_only: false,
        };
        let o = convert("x.extm", b"data".to_vec(), &ctx, 0).unwrap();
        assert!(o.kind.is_none());
        assert_eq!(o.files, vec![("x.extm".to_string(), b"data".to_vec())]);
    }
}

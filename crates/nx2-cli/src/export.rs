//! `nx2 export`: the selected files in one flat directory, decompressed
//! and optionally converted.
//!
//! Where `extract` mirrors the romfs tree byte for byte, `export` gives
//! the end result only: `.zs` files are replaced by their contents, names
//! are made unique (`Theme.wav`, `Theme_2.wav`, ...) and `sources.txt`
//! records where each file came from. With `--convert`, only files that
//! can be converted are written (BWAV to WAV, WebM to MP4).

use std::collections::HashMap;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;

use nx2_core::extract::{self, Job};
use nx2_core::open::Opened;
use nx2_formats::{bwav, zs};

use crate::cmd::{open_inputs, plan_options};
use crate::fmt::{count, size};
use crate::ndve::{self as cutscenes, Paired};
use crate::{video, Select};

pub struct Options {
    pub output: PathBuf,
    pub all: bool,
    pub convert: bool,
    pub with_audio: bool,
    pub jobs: Option<usize>,
    pub dry_run: bool,
}

const ZS_EXTS: [&str; 3] = [".zs", ".szs", ".zstd"];

/// File name of the export: the inner name of a `.zs` file and, when
/// converting, the extension of the converted format. `None` when the
/// file cannot be converted.
fn export_name(path: &str, convert: bool) -> Option<String> {
    let base = path.rsplit('/').next().unwrap_or(path);
    let lower = base.to_ascii_lowercase();
    let inner = ZS_EXTS
        .iter()
        .find(|e| lower.ends_with(*e) && base.len() > e.len())
        .map_or(base, |e| &base[..base.len() - e.len()]);
    if !convert {
        return Some(inner.to_string());
    }
    let (stem, ext) = inner.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "bwav" => Some(format!("{stem}.wav")),
        "webm" => Some(format!("{stem}.mp4")),
        _ => None,
    }
}

/// `Theme.wav`, then `Theme_2.wav`, `Theme_3.wav`, ...
fn unique(name: String, used: &mut HashMap<String, usize>) -> String {
    let n = used.entry(name.to_ascii_lowercase()).or_insert(0);
    *n += 1;
    if *n == 1 {
        return name;
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}_{n}.{ext}"),
        _ => format!("{name}_{n}"),
    }
}

struct Item<'a> {
    job: &'a Job,
    name: String,
    audio: Option<Paired>,
}

fn has_ext(path: &str, ext: &str) -> bool {
    path.to_ascii_lowercase().ends_with(ext)
}

fn read(opened: &Opened, job: &Job) -> Result<Vec<u8>> {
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
    if ZS_EXTS.iter().any(|e| has_ext(&job.path, e)) && zs::is_frame(&data) {
        data = zs::decompress(&data)?;
    }
    Ok(data)
}

fn export_one(opened: &Opened, item: &Item, out: &Path, tmp: &Path, convert: bool) -> Result<()> {
    let data = read(opened, item.job)?;
    let dest = out.join(&item.name);
    if !convert {
        return fs::write(&dest, data).context("cannot write output");
    }
    if item.name.to_ascii_lowercase().ends_with(".wav") {
        let pcm = bwav::decode(&bwav::parse(&data)?, crate::audio::ffmpeg_opus)?;
        return fs::write(&dest, bwav::to_wav(&pcm)).context("cannot write output");
    }
    // ffmpeg needs the WebM (and the paired track) as files.
    let id = format!("{:08}", item.job.file);
    let webm = tmp.join(format!("{id}.webm"));
    fs::write(&webm, data).context("cannot write temporary file")?;
    let result = match &item.audio {
        None => video::remux(&webm, &dest).map(|_| ()),
        Some(a) => {
            let wav = tmp.join(format!("{id}.wav"));
            let r = cutscenes::decode_stream(opened, a)
                .and_then(|pcm| {
                    fs::write(&wav, bwav::to_wav(&pcm)).context("cannot write temporary file")
                })
                .and_then(|()| video::mux(&webm, &wav, &dest, 0.0).map(|_| ()));
            let _ = fs::remove_file(&wav);
            r
        }
    };
    let _ = fs::remove_file(&webm);
    result
}

fn bar(total: u64) -> ProgressBar {
    let bar = ProgressBar::new(total);
    if std::io::stderr().is_terminal() {
        bar.set_style(
            ProgressStyle::with_template("{bar:40} {pos:>7}/{len:<7} files  eta {eta}")
                .unwrap()
                .progress_chars("━━─"),
        );
    } else {
        bar.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }
    bar
}

fn selects_something(s: &Select) -> bool {
    s.package.is_some()
        || s.kind.is_some()
        || !s.include.is_empty()
        || !s.exclude.is_empty()
        || !s.dirs.is_empty()
        || s.limit.is_some()
        || s.sample.is_some()
}

pub fn run(inputs: &[String], select: &Select, opts: Options) -> Result<ExitCode> {
    if !opts.all && !selects_something(select) {
        bail!("select what to export (--include, --dir, ...), or pass --all to export every file");
    }
    let convert = opts.convert || opts.with_audio;
    let opened = open_inputs(inputs)?;
    let nup = &opened.nup;
    let plan = extract::plan(nup, &plan_options(select)?);

    // A path present in several packages (an update replacing a base file)
    // is exported once, from the last package.
    let mut last: HashMap<(nx2_core::nup::Section, &str), usize> = HashMap::new();
    for (i, job) in plan.jobs.iter().enumerate() {
        last.insert((job.section, job.path.as_str()), i);
    }
    let replaced = plan.jobs.len() - last.len();

    let mut used = HashMap::new();
    let mut items: Vec<Item> = Vec::new();
    let mut not_convertible = 0;
    for (i, job) in plan.jobs.iter().enumerate() {
        if last[&(job.section, job.path.as_str())] != i {
            continue;
        }
        match export_name(&job.path, convert) {
            Some(name) => items.push(Item {
                job,
                name: unique(name, &mut used),
                audio: None,
            }),
            None => not_convertible += 1,
        }
    }
    if opts.with_audio {
        let romfs = cutscenes::romfs_files(&opened);
        let videos: Vec<(usize, String, f64)> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.name.to_ascii_lowercase().ends_with(".mp4"))
            .filter_map(|(i, it)| {
                let f = &nup.files[it.job.file];
                let head = extract::read_head(nup, f, cutscenes::WEBM_HEAD).ok()?;
                Some((i, it.job.path.clone(), nx2_formats::webm::duration(&head)?))
            })
            .collect();
        if videos.is_empty() {
            bail!("--with-audio needs cutscenes in the selection (try --include video)");
        }
        let refs: Vec<(&str, f64)> = videos.iter().map(|v| (v.1.as_str(), v.2)).collect();
        for ((i, _, _), hit) in videos
            .iter()
            .zip(cutscenes::pair_videos(&opened, &romfs, &refs))
        {
            items[*i].audio = hit;
        }
    }
    if items.is_empty() {
        eprintln!("nothing to export");
        return Ok(ExitCode::SUCCESS);
    }
    let total: u64 = items.iter().map(|it| nup.files[it.job.file].size).sum();
    let mut notes = Vec::new();
    if replaced > 0 {
        notes.push(format!("{} replaced by a later package", count(replaced)));
    }
    if not_convertible > 0 {
        notes.push(format!("{} not convertible", count(not_convertible)));
    }
    let skipped = if notes.is_empty() {
        String::new()
    } else {
        format!("; skipped {}", notes.join(", "))
    };
    eprintln!(
        "Exporting {} files ({}) to {}{skipped}",
        count(items.len()),
        size(total),
        opts.output.display()
    );
    if opts.dry_run {
        for it in &items {
            let audio = it
                .audio
                .as_ref()
                .map_or(String::new(), |a| format!("  + {}", a.path));
            println!(
                "{}  <-  {}/{}{audio}",
                it.name,
                it.job.section.as_str(),
                it.job.path
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    fs::create_dir_all(&opts.output)
        .with_context(|| format!("cannot create {}", opts.output.display()))?;
    let tmp = opts.output.join(".nx2-tmp");
    if convert {
        fs::create_dir_all(&tmp).context("cannot create the temporary directory")?;
    }
    let jobs = opts
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build()?;
    let progress = bar(items.len() as u64);
    let failures = Mutex::new(Vec::new());
    let started = Instant::now();
    pool.install(|| {
        items.par_iter().for_each(|it| {
            if let Err(e) = export_one(&opened, it, &opts.output, &tmp, convert) {
                let _ = fs::remove_file(opts.output.join(&it.name));
                progress.suspend(|| eprintln!("warning: {}: {e:#}", it.job.path));
                failures.lock().unwrap().push((it, format!("{e:#}")));
            }
            progress.inc(1);
        })
    });
    progress.finish_and_clear();
    let _ = fs::remove_dir(&tmp);

    let mut sources =
        fs::File::create(opts.output.join("sources.txt")).context("cannot write sources.txt")?;
    for it in &items {
        let audio = it
            .audio
            .as_ref()
            .map_or(String::new(), |a| format!("\t{}", a.path));
        writeln!(
            sources,
            "{}\t{}\t{}/{}{audio}",
            it.name,
            it.job.package,
            it.job.section.as_str(),
            it.job.path
        )?;
    }
    let failures = failures.into_inner().unwrap();
    let failed_txt = opts.output.join("failed.txt");
    if failures.is_empty() {
        let _ = fs::remove_file(&failed_txt);
    } else {
        let mut f = fs::File::create(&failed_txt).context("cannot write failed.txt")?;
        for (it, e) in &failures {
            writeln!(
                f,
                "{}\t{}/{}\t{e}",
                it.name,
                it.job.section.as_str(),
                it.job.path
            )?;
        }
    }
    eprintln!(
        "Done in {:.1}s: {} exported, {} failed{}",
        started.elapsed().as_secs_f64(),
        count(items.len() - failures.len()),
        count(failures.len()),
        if failures.is_empty() {
            String::new()
        } else {
            format!(" (see {})", failed_txt.display())
        }
    );
    Ok(if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            export_name("Sound/A.bwav.zs", false).as_deref(),
            Some("A.bwav")
        );
        assert_eq!(
            export_name("Sound/A.bwav.zs", true).as_deref(),
            Some("A.wav")
        );
        assert_eq!(
            export_name("Event/Movie/B.webm", true).as_deref(),
            Some("B.mp4")
        );
        assert_eq!(export_name("Model/C.bfres.zs", true), None);
        assert_eq!(export_name("x/.zs", false).as_deref(), Some(".zs"));
        let mut used = HashMap::new();
        assert_eq!(unique("T.wav".into(), &mut used), "T.wav");
        assert_eq!(unique("t.WAV".into(), &mut used), "t_2.WAV");
        assert_eq!(unique("README".into(), &mut used), "README");
        assert_eq!(unique("README".into(), &mut used), "README_2");
    }
}

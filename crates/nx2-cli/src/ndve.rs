//! `nx2 ndve`: upscales cutscenes to 2560x1440 with the game's own NDVE
//! network, either straight from a NUP or from video files. From a NUP,
//! each cutscene gets the audio stream that belongs to it (see
//! `nx2_core::pairing`); so do extracted video files that sit in a romfs
//! tree with its `Sound/` directory (see [`crate::local_audio`]).

use std::collections::{BTreeMap, HashSet};
use std::io::{BufWriter, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use regex::RegexBuilder;
use serde_json::json;

use nx2_core::extract;
use nx2_core::nup::Section;
use nx2_core::open::Opened;
use nx2_core::pairing::{self, Rule};
use nx2_formats::{bwav, webm, zs};
use nx2_ndve::video::{self, Options as VideoOptions};
use nx2_ndve::{Model, Upscaler};

pub struct Options {
    pub model: Option<PathBuf>,
    pub output: PathBuf,
    pub only: Option<String>,
    pub start: f64,
    pub duration: Option<f64>,
    pub crf: u32,
    pub preset: String,
    pub audio: Option<PathBuf>,
    pub no_audio: bool,
    pub overwrite: bool,
    pub dry_run: bool,
}

const VIDEO_EXTENSIONS: [&str; 4] = ["webm", "mp4", "mkv", "mov"];

fn is_video(input: &str) -> bool {
    let p = Path::new(input);
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

fn is_model_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("movie/ndve/") && (lower.ends_with(".dat") || lower.ends_with(".dat.zs"))
}

fn parse_model(data: Vec<u8>, from: &str) -> Result<Model> {
    let data = if zs::is_frame(&data) {
        zs::decompress(&data)?
    } else {
        data
    };
    Model::parse(&data).with_context(|| format!("reading {from}"))
}

/// One video to upscale: where it comes from and where it goes.
struct Job {
    label: String,
    source: Source,
    output: PathBuf,
    /// Full duration of the source, when known.
    duration: Option<f64>,
    audio: Option<Paired>,
    /// For a video file: the stream found in its extracted romfs tree.
    local: Option<crate::local_audio::Found>,
}

enum Source {
    File(PathBuf),
    /// File index in the NUP.
    Nup(usize),
}

/// The audio stream chosen for a cutscene.
pub(crate) struct Paired {
    pub path: String,
    pub file: usize,
    pub rule: Rule,
    pub delta: f64,
}

/// Bytes read from the start of a WebM to find its duration.
pub(crate) const WEBM_HEAD: u64 = 256 << 10;

pub fn run(inputs: &[String], opts: Options) -> Result<ExitCode> {
    let mut opened = None;
    let mut nup_model = None;
    let jobs = if inputs.iter().all(|i| is_video(i)) {
        if opts.only.is_some() {
            bail!("--only selects cutscenes inside a NUP; it does not apply to video files");
        }
        if opts.audio.is_some() && inputs.len() > 1 {
            bail!("--audio needs a single input video");
        }
        inputs
            .iter()
            .map(|i| {
                let p = PathBuf::from(i);
                let name = p
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                Job {
                    label: i.clone(),
                    output: opts.output.join(format!("{name}.mp4")),
                    source: Source::File(p),
                    duration: None,
                    audio: None,
                    local: None,
                }
            })
            .collect()
    } else {
        if opts.audio.is_some() {
            bail!("--audio applies to a single video file, not to a NUP");
        }
        let o = crate::cmd::open_inputs(inputs)?;
        let (jobs, model) = nup_jobs(&o, &opts)?;
        nup_model = model;
        opened = Some(o);
        jobs
    };

    let mut jobs = jobs;
    if jobs.is_empty() {
        eprintln!("no cutscenes to upscale");
        return Ok(ExitCode::SUCCESS);
    }
    // Extracted cutscenes: their streams are files of the same romfs tree.
    let local = opened.is_none() && opts.audio.is_none() && !opts.no_audio;
    if local {
        let timed: Vec<(PathBuf, f64)> = jobs
            .iter()
            .map(|j| match &j.source {
                Source::File(p) => (
                    p.clone(),
                    crate::video::probe(p).map_or(0.0, |s| s.duration),
                ),
                Source::Nup(_) => unreachable!("NUP job without a NUP"),
            })
            .collect();
        for (job, found) in jobs.iter_mut().zip(crate::local_audio::pair(&timed)) {
            job.local = found;
        }
    }
    let todo: Vec<&Job> = jobs
        .iter()
        .filter(|j| opts.overwrite || !j.output.exists())
        .collect();
    if (opened.is_some() && !opts.no_audio) || local {
        print_pairing(&jobs);
    }
    if opts.dry_run {
        for j in &jobs {
            let note = if opts.overwrite || !j.output.exists() {
                ""
            } else {
                "  (exists)"
            };
            println!("{} -> {}{note}", j.label, j.output.display());
        }
        return Ok(ExitCode::SUCCESS);
    }
    if opened.is_some() && !opts.no_audio {
        write_report(&jobs, &opts.output)?;
    }
    if todo.is_empty() {
        eprintln!(
            "all {} outputs already exist (use --overwrite to redo them)",
            jobs.len()
        );
        return Ok(ExitCode::SUCCESS);
    }

    let model = match (&opts.model, nup_model) {
        (Some(path), _) => parse_model(
            std::fs::read(path).with_context(|| format!("reading {}", path.display()))?,
            &path.display().to_string(),
        )?,
        (None, Some(m)) => m,
        (None, None) => bail!("video inputs need the NDVE model: pass --model <Movie/Ndve/*.dat>"),
    };
    let upscaler = Upscaler::new(&model)?;
    eprintln!("GPU: {}", upscaler.adapter());

    let base = VideoOptions {
        start: opts.start,
        duration: opts.duration,
        crf: opts.crf,
        preset: opts.preset.clone(),
        audio: opts.audio.clone(),
        ..Default::default()
    };
    let started = Instant::now();
    let mut failed = 0;
    let mut frames = 0;
    for (n, job) in todo.iter().enumerate() {
        eprintln!("[{}/{}] {}", n + 1, todo.len(), job.label);
        match upscale_one(&upscaler, opened.as_ref(), job, &base) {
            Ok(f) => frames += f,
            Err(e) => {
                failed += 1;
                eprintln!("  error: {e:#}");
            }
        }
    }
    let secs = started.elapsed().as_secs_f64();
    eprintln!(
        "{} of {} videos upscaled ({} frames, {:.1} fps) in {}{}",
        todo.len() - failed,
        todo.len(),
        frames,
        frames as f64 / secs,
        crate::fmt::duration(secs),
        if jobs.len() > todo.len() {
            format!("; {} already present", jobs.len() - todo.len())
        } else {
            String::new()
        }
    );
    Ok(if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Finds the model and the cutscenes in a NUP. When several packages hold
/// the same romfs path (an update replacing a base file), the last wins.
fn nup_jobs(opened: &Opened, opts: &Options) -> Result<(Vec<Job>, Option<Model>)> {
    let nup = &opened.nup;
    let romfs = romfs_files(opened);

    let model = match &opts.model {
        Some(_) => None,
        None => {
            let (path, &file) = romfs
                .iter()
                .rfind(|(p, _)| is_model_path(p))
                .context("this NUP has no NDVE model (Movie/Ndve/*.dat); pass one with --model")?;
            let data = extract::read_file(nup, &nup.files[file])
                .with_context(|| format!("reading {path}"))?;
            eprintln!("model: {path}");
            Some(parse_model(data, path)?)
        }
    };

    let only = match &opts.only {
        Some(r) => Some(
            RegexBuilder::new(r)
                .case_insensitive(true)
                .build()
                .context("--only")?,
        ),
        None => None,
    };
    let jobs = romfs
        .iter()
        .filter(|(p, _)| p.to_ascii_lowercase().ends_with(".webm"))
        .filter(|(p, _)| only.as_ref().is_none_or(|r| r.is_match(p)))
        .filter(|(_, f)| nup.is_available(&nup.files[**f]))
        .map(|(path, file)| {
            let head = extract::read_head(nup, &nup.files[*file], WEBM_HEAD).unwrap_or_default();
            Job {
                output: opts.output.join(Path::new(path).with_extension("mp4")),
                label: path.clone(),
                source: Source::Nup(*file),
                duration: webm::duration(&head),
                audio: None,
                local: None,
            }
        })
        .collect::<Vec<_>>();
    let mut jobs = jobs;
    if !opts.no_audio {
        pair_audio(opened, &romfs, &mut jobs);
    }
    Ok((jobs, model))
}

/// Stem of a romfs path without its extensions (`.bwav`, `.bwav.zs`).
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let cut = [".bwav.zs", ".bwav", ".webm"]
        .iter()
        .find(|e| lower.ends_with(*e))
        .map_or(0, |e| e.len());
    &name[..name.len() - cut]
}

fn pair_audio(opened: &Opened, romfs: &BTreeMap<String, usize>, jobs: &mut [Job]) {
    let videos: Vec<(&str, f64)> = jobs
        .iter()
        .filter_map(|j| j.duration.map(|d| (j.label.as_str(), d)))
        .collect();
    let mut hits = pair_videos(opened, romfs, &videos).into_iter();
    for job in jobs.iter_mut().filter(|j| j.duration.is_some()) {
        job.audio = hits.next().flatten();
    }
}

/// Every romfs path of the NUP and its file; when several packages hold
/// the same path (an update replacing a base file), the last wins.
pub(crate) fn romfs_files(opened: &Opened) -> BTreeMap<String, usize> {
    let nup = &opened.nup;
    let mut romfs = BTreeMap::new();
    for p in &nup.packages {
        for e in nup.walk(p) {
            if e.section == Section::Romfs {
                romfs.insert(e.path, e.file);
            }
        }
    }
    romfs
}

/// Pairs cutscenes `(romfs path, duration)` with the BWAV streams of the
/// NUP (see [`pairing::pair`]).
pub(crate) fn pair_videos(
    opened: &Opened,
    romfs: &BTreeMap<String, usize>,
    videos: &[(&str, f64)],
) -> Vec<Option<Paired>> {
    let nup = &opened.nup;
    let mut seen = HashSet::new();
    let streams: Vec<(&str, usize)> = romfs
        .iter()
        .filter(|(p, _)| {
            let l = p.to_ascii_lowercase();
            l.ends_with(".bwav") || l.ends_with(".bwav.zs")
        })
        .filter(|(_, &f)| seen.insert(nup.files[f].sha256))
        .map(|(p, &f)| (p.as_str(), f))
        .collect();
    let stems: Vec<&str> = streams.iter().map(|(p, _)| stem(p)).collect();
    let videos: Vec<(&str, f64)> = videos.iter().map(|&(p, d)| (stem(p), d)).collect();
    let header = |i: usize| -> Option<f64> {
        let (path, file) = streams[i];
        let f = &nup.files[file];
        if !nup.is_available(f) {
            return None;
        }
        let head = if path.to_ascii_lowercase().ends_with(".zs") {
            zs::decompress(&extract::read_file(nup, f).ok()?).ok()?
        } else {
            extract::read_head(nup, f, bwav::HEADER_LEN as u64).ok()?
        };
        bwav::duration(&head)
    };
    pairing::pair(&videos, &stems, header)
        .into_iter()
        .map(|m| {
            m.map(|hit| {
                let (path, file) = streams[hit.audio];
                Paired {
                    path: path.to_string(),
                    file,
                    rule: hit.rule,
                    delta: hit.delta,
                }
            })
        })
        .collect()
}

/// Reads a paired stream (checking its SHA-256) and decodes it.
pub(crate) fn decode_stream(opened: &Opened, a: &Paired) -> Result<bwav::Pcm> {
    let nup = &opened.nup;
    let f = &nup.files[a.file];
    let mut data = Vec::with_capacity(extract::capacity(f.size));
    let (len, digest) = extract::stream_file(nup, f, &mut data)?;
    if len != f.size || digest != f.sha256 {
        bail!("{} failed its SHA-256 check", a.path);
    }
    if zs::is_frame(&data) {
        data = zs::decompress(&data)?;
    }
    Ok(bwav::decode(
        &bwav::parse(&data)?,
        crate::audio::ffmpeg_opus,
    )?)
}

fn print_pairing(jobs: &[Job]) {
    let width = jobs.iter().map(|j| j.label.len()).max().unwrap_or(0);
    eprintln!("audio:");
    for j in jobs {
        match (&j.audio, &j.local) {
            (Some(a), _) => eprintln!(
                "  {:<width$}  {} ({}, {:+.2} s)",
                j.label,
                a.path,
                a.rule.as_str(),
                a.delta
            ),
            (None, Some(f)) => {
                eprintln!("  {:<width$}  {}", j.label, crate::local_audio::describe(f))
            }
            (None, None) => eprintln!("  {:<width$}  none found", j.label),
        }
    }
}

fn write_report(jobs: &[Job], out: &Path) -> Result<()> {
    let videos: Vec<_> = jobs
        .iter()
        .map(|j| {
            json!({
                "video": j.label,
                "output": j.output,
                "duration": j.duration,
                "audio": j.audio.as_ref().map(|a| json!({
                    "path": a.path,
                    "rule": a.rule.as_str(),
                    "delta": (a.delta * 1000.0).round() / 1000.0,
                })),
            })
        })
        .collect();
    let doc = json!({
        "rules": {
            "exact": format!("same name, |delta| <= {} s", pairing::EXACT),
            "loose": format!("same name, |delta| <= {} s", pairing::LOOSE),
            "adjacent": format!("same scene, nearest number, |delta| <= {} s", pairing::ADJACENT),
        },
        "videos": videos,
    });
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let path = out.join("pairing.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc)? + "\n")
        .with_context(|| format!("writing {}", path.display()))
}

/// Writes the decoded stream as a WAV covering the same window as the video.
fn audio_track(mut pcm: bwav::Pcm, opts: &VideoOptions, dest: &Path) -> Result<()> {
    pcm.trim(opts.start, opts.duration);
    std::fs::write(dest, bwav::to_wav(&pcm)).with_context(|| format!("writing {}", dest.display()))
}

fn frame_bar(total: u64) -> ProgressBar {
    let bar = ProgressBar::new(total);
    if std::io::stderr().is_terminal() {
        bar.set_style(
            ProgressStyle::with_template(
                "  {bar:40} {pos:>5}/{len:<5} frames  {per_sec:>9}  eta {eta}",
            )
            .unwrap()
            .progress_chars("━━─"),
        );
    } else {
        bar.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }
    bar
}

fn upscale_one(
    up: &Upscaler,
    opened: Option<&Opened>,
    job: &Job,
    opts: &VideoOptions,
) -> Result<u64> {
    if let Some(dir) = job.output.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Cutscenes inside a NUP are first copied out next to the output, so
    // ffmpeg can seek in them; the copy is removed afterwards.
    let (input, temporary) = match job.source {
        Source::File(ref p) => (p.clone(), None),
        Source::Nup(index) => {
            let nup = &opened.expect("NUP job without a NUP").nup;
            let f = &nup.files[index];
            let tmp = job.output.with_extension("src.webm");
            let mut w = BufWriter::new(
                std::fs::File::create(&tmp)
                    .with_context(|| format!("creating {}", tmp.display()))?,
            );
            let (len, digest) = extract::stream_file(nup, f, &mut w)?;
            w.into_inner().map_err(|e| e.into_error())?;
            if len != f.size || digest != f.sha256 {
                let _ = std::fs::remove_file(&tmp);
                bail!("{} failed its SHA-256 check", job.label);
            }
            (tmp.clone(), Some(tmp))
        }
    };

    let mut opts = opts.clone();
    let mut wav = None;
    let track = match (&job.audio, opened, &job.local) {
        (Some(a), Some(o), _) => Some(decode_stream(o, a)),
        (_, _, Some(f)) => Some(crate::local_audio::decode(&f.path)),
        _ => None,
    };
    if let Some(pcm) = track {
        let path = job.output.with_extension("audio.wav");
        match pcm.and_then(|p| audio_track(p, &opts, &path)) {
            Ok(()) => {
                opts.audio = Some(path.clone());
                wav = Some(path);
            }
            Err(e) => eprintln!("  warning: no audio ({e:#})"),
        }
    }

    let result = (|| {
        let info = video::probe(&opts.ffmpeg, &input)?;
        let length = info
            .duration
            .map(|d| (d - opts.start).max(0.0))
            .unwrap_or(0.0);
        let length = opts.duration.map_or(length, |d| d.min(length));
        let bar = frame_bar((length * info.rate).round() as u64);
        let r = video::upscale(up, &input, &job.output, &opts, |n| bar.set_position(n));
        bar.finish_and_clear();
        r
    })();
    for t in temporary.into_iter().chain(wav) {
        let _ = std::fs::remove_file(t);
    }
    let frames = result?;
    eprintln!("  {frames} frames -> {}", job.output.display());
    Ok(frames)
}

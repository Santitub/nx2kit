//! `nx2 video` (WebM cutscenes to MP4, lossless, with the cutscene's audio
//! stream when it is found next to them) and `nx2 mux` (replace the audio
//! track of a video). Both need ffmpeg and ffprobe.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{bail, Context, Result};
use nx2_formats::bwav;
use serde_json::Value;

use crate::fmt::count;
use crate::unpack::collect;

/// What ffprobe reports for the first stream of a kind.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub codec: String,
    pub width: u64,
    pub height: u64,
    pub duration: f64,
}

fn ffprobe(path: &Path, select: &str) -> Option<Value> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", select])
        .args(["-show_entries", "stream=codec_name,width,height,duration"])
        .args(["-show_entries", "format=duration", "-of", "json"])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// Video stream, with the container duration.
pub fn probe(path: &Path) -> Option<Stream> {
    let v = ffprobe(path, "v:0")?;
    let s = v["streams"].get(0)?;
    Some(Stream {
        codec: s["codec_name"].as_str()?.to_string(),
        width: s["width"].as_u64()?,
        height: s["height"].as_u64()?,
        duration: v["format"]["duration"].as_str()?.parse().ok()?,
    })
}

fn audio_duration(path: &Path) -> Option<f64> {
    let v = ffprobe(path, "a:0")?;
    let s = v["streams"].get(0)?;
    s["duration"]
        .as_str()
        .or(v["format"]["duration"].as_str())?
        .parse()
        .ok()
}

fn ffmpeg(args: &[&std::ffi::OsStr]) -> Result<()> {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error"])
        .args(args)
        .output()
        .context("cannot run ffmpeg (is it installed?)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg: {}", err.trim().lines().last().unwrap_or("failed"));
    }
    Ok(())
}

/// The output must keep the codec and size of the input and lose at most
/// `slack` seconds.
fn verify(src: &Stream, out: &Path, slack: f64) -> Result<Stream> {
    match probe(out) {
        Some(o)
            if o.codec == src.codec
                && (o.width, o.height) == (src.width, src.height)
                && o.duration >= src.duration - slack =>
        {
            Ok(o)
        }
        _ => bail!("the output does not match the input (ffprobe)"),
    }
}

/// Lossless remux of a WebM (AV1/VP9) into MP4 with `+faststart`.
pub fn remux(src: &Path, dst: &Path) -> Result<Stream> {
    let input = probe(src).context("ffprobe cannot read the input")?;
    let tmp = dst.with_extension("part.mp4");
    ffmpeg(&[
        "-i".as_ref(),
        src.as_os_str(),
        "-c".as_ref(),
        "copy".as_ref(),
        "-movflags".as_ref(),
        "+faststart".as_ref(),
        "-write_tmcd".as_ref(),
        "0".as_ref(),
        tmp.as_os_str(),
    ])
    .and_then(|()| verify(&input, &tmp, 0.25))
    .and_then(|s| {
        fs::rename(&tmp, dst).context("cannot write output")?;
        Ok(s)
    })
    .inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// A temporary file path that no other call of this process uses.
fn temp_path(tag: &str, ext: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("nx2-{}-{n}-{tag}.{ext}", std::process::id()))
}

/// Frame rate of the first video stream, as ffprobe's `r_frame_rate`.
fn frame_rate(path: &Path) -> Option<String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=r_frame_rate", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .ok()?;
    let r = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && r.contains('/')).then_some(r)
}

/// A setting from the environment, or `default`.
fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Encodes `src` as a cutscene like the game's `original` WebM: AV1 with
/// libsvtav1 (what the game's own files were made with), the same size
/// (scaled to fit, black bars) and frame rate, 4:2:0, BT.709 with the sRGB
/// transfer, a key frame every 321 frames, no audio (the game plays the
/// sound from a separate stream). `NX2_AV1_CRF` (default 27) and
/// `NX2_AV1_PRESET` (default 6) tune the encoder.
pub fn encode_like(src: &Path, original: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
    let orig_path = temp_path("orig", "webm");
    let out_path = temp_path("new", "webm");
    let result = (|| -> Result<(Vec<u8>, Vec<String>)> {
        fs::write(&orig_path, original).context("cannot write a temporary file")?;
        let o = probe(&orig_path).context("ffprobe cannot read the game's video")?;
        let fps = frame_rate(&orig_path).unwrap_or_else(|| "60/1".into());
        let input = probe(src).context("ffprobe cannot read the new video")?;
        let (w, h) = (o.width, o.height);
        let filter = format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,\
             setsar=1,fps={fps},format=yuv420p"
        );
        let crf = env_or("NX2_AV1_CRF", "27");
        let preset = env_or("NX2_AV1_PRESET", "6");
        let args: Vec<std::ffi::OsString> = [
            "-i".into(),
            src.as_os_str().to_owned(),
            "-map".into(),
            "0:v:0".into(),
            "-an".into(),
            "-sn".into(),
            "-dn".into(),
            "-vf".into(),
            filter.into(),
            "-c:v".into(),
            "libsvtav1".into(),
            "-preset".into(),
            preset.into(),
            "-crf".into(),
            crf.into(),
            "-g".into(),
            "321".into(),
            "-color_primaries".into(),
            "bt709".into(),
            "-color_trc".into(),
            "iec61966-2-1".into(),
            "-colorspace".into(),
            "bt709".into(),
            "-color_range".into(),
            "tv".into(),
            "-chroma_sample_location".into(),
            "unspecified".into(),
            "-f".into(),
            "webm".into(),
            out_path.as_os_str().to_owned(),
        ]
        .into_iter()
        .collect();
        ffmpeg(&args.iter().map(|a| a.as_os_str()).collect::<Vec<_>>())?;
        let n = probe(&out_path).context("ffprobe cannot read the encoded video")?;
        if n.codec != "av1" || (n.width, n.height) != (w, h) {
            bail!("the encoded video is {} {}x{}", n.codec, n.width, n.height);
        }
        let data = fs::read(&out_path).context("cannot read the encoded video")?;
        let mut notes = vec![format!(
            "AV1 {w}x{h} at {fps} fps, {:.1} s (game: {:.1} s), {:.1} Mbit/s",
            n.duration,
            o.duration,
            data.len() as f64 * 8.0 / n.duration.max(0.001) / 1e6
        )];
        if (input.width, input.height) != (w, h) {
            notes.push(format!(
                "scaled from {}x{} to fit",
                input.width, input.height
            ));
        }
        if (n.duration - o.duration).abs() > 0.5 {
            notes.push(
                "not as long as the game's: the event may cut it or wait on a black screen".into(),
            );
        }
        Ok((data, notes))
    })();
    let _ = fs::remove_file(&orig_path);
    let _ = fs::remove_file(&out_path);
    result
}

fn is_webm(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
}

/// Adds the paired stream to the freshly remuxed `dst`.
fn add_audio(dst: &Path, found: &crate::local_audio::Found) -> Result<()> {
    let wav = dst.with_extension("audio.wav");
    let muxed = dst.with_extension("mux.part.mp4");
    let result = (|| {
        let pcm = crate::local_audio::decode(&found.path)?;
        fs::write(&wav, bwav::to_wav(&pcm)).context("cannot write temporary WAV")?;
        mux(dst, &wav, &muxed, 0.0)?;
        fs::rename(&muxed, dst).context("cannot write output")
    })();
    let _ = fs::remove_file(&wav);
    let _ = fs::remove_file(&muxed);
    result
}

pub fn run_video(
    paths: &[PathBuf],
    overwrite: bool,
    delete_source: bool,
    no_audio: bool,
) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(found.into_iter().filter(|f| is_webm(f)));
        }
    }
    if files.is_empty() {
        bail!("no .webm files found");
    }
    files.sort();
    let total = files.len();
    files.retain(|src| overwrite || probe(&src.with_extension("mp4")).is_none());
    let skipped = total - files.len();
    // The game's WebM files carry no sound: find each one's stream.
    let audio = if no_audio {
        vec![None; files.len()]
    } else {
        let timed: Vec<(PathBuf, f64)> = files
            .iter()
            .map(|f| (f.clone(), probe(f).map_or(0.0, |s| s.duration)))
            .collect();
        crate::local_audio::pair(&timed)
    };
    let (mut done, mut failed, mut silent) = (0, 0, 0);
    for (src, found) in files.iter().zip(&audio) {
        let dst = src.with_extension("mp4");
        let result = remux(src, &dst).and_then(|s| match found {
            Some(f) => add_audio(&dst, f).map(|()| (s, Some(f))),
            None => Ok((s, None)),
        });
        match result {
            Ok((s, found)) => {
                done += 1;
                let sound = match found {
                    Some(f) => format!(", audio {}", crate::local_audio::describe(f)),
                    None => {
                        silent += 1;
                        ", no audio".to_string()
                    }
                };
                println!(
                    "{} -> .mp4 ({} {}x{}, {:.2}s{sound})",
                    src.display(),
                    s.codec,
                    s.width,
                    s.height,
                    s.duration
                );
                if delete_source {
                    fs::remove_file(src)
                        .with_context(|| format!("cannot remove {}", src.display()))?;
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("warning: {}: {e:#}", src.display());
            }
        }
    }
    let mut summary = format!("Converted {} of {} files", count(done), count(total));
    if skipped > 0 {
        summary += &format!(" ({} already converted)", count(skipped));
    }
    if silent > 0 && !no_audio {
        summary += &format!(
            "; {} without audio (no matching BWAV under the romfs Sound/ directory)",
            count(silent)
        );
    }
    eprintln!("{summary}");
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

pub struct MuxOptions {
    pub output: Option<PathBuf>,
    pub delay_ms: f64,
}

/// `video.mp4` -> `video.mux.mp4`.
fn default_output(video: &Path) -> PathBuf {
    let ext = video
        .extension()
        .map_or("mp4".into(), |e| e.to_string_lossy().into_owned());
    video.with_extension(format!("mux.{ext}"))
}

/// Muxes `video` with a WAV track into `out`, copying the video stream.
/// The video keeps its full length: a shorter track is padded with silence
/// and a longer one is cut. Returns the video stream and the length of the
/// audio track before fitting.
pub fn mux(video: &Path, wav: &Path, out: &Path, delay_ms: f64) -> Result<(Stream, Option<f64>)> {
    let input = probe(video).with_context(|| format!("ffprobe cannot read {}", video.display()))?;
    let mut filters = Vec::new();
    if delay_ms > 0.0 {
        filters.push(format!("adelay={}:all=1", delay_ms.round() as u64));
    }
    filters.push("apad".to_string());
    let webm = out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"));
    let mut args: Vec<std::ffi::OsString> =
        vec!["-i".into(), video.into(), "-i".into(), wav.into()];
    for a in ["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-af"] {
        args.push(a.into());
    }
    args.push(filters.join(",").into());
    let codec: &[&str] = if webm {
        &["-c:a", "libopus"]
    } else {
        &[
            "-c:a",
            "aac",
            "-b:a",
            "384k",
            "-movflags",
            "+faststart",
            "-write_tmcd",
            "0",
        ]
    };
    for a in codec.iter().chain(&["-shortest"]) {
        args.push(a.into());
    }
    args.push(out.into());
    ffmpeg(&args.iter().map(|a| a.as_os_str()).collect::<Vec<_>>())?;
    let stream = verify(&input, out, 0.5)?;
    if audio_duration(out).is_none() {
        bail!("{} has no audio track", out.display());
    }
    Ok((stream, audio_duration(wav)))
}

pub fn run_mux(video: &Path, audio: &Path, opts: MuxOptions) -> Result<ExitCode> {
    if !audio.is_file() {
        bail!("cannot read {}", audio.display());
    }
    let out = opts.output.clone().unwrap_or_else(|| default_output(video));

    // BWAV is decoded to a temporary WAV next to the output, never next to
    // the source (which may live in a read-only tree).
    let tmp_wav = out.with_extension("audio.wav");
    let is_bwav = audio
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bwav"));
    let wav = if is_bwav {
        let data = fs::read(audio).with_context(|| format!("cannot read {}", audio.display()))?;
        let pcm = bwav::decode(&bwav::parse(&data)?, crate::audio::ffmpeg_opus)?;
        fs::write(&tmp_wav, bwav::to_wav(&pcm)).context("cannot write temporary WAV")?;
        tmp_wav.clone()
    } else {
        audio.to_path_buf()
    };
    let result = mux(video, &wav, &out, opts.delay_ms);
    if is_bwav {
        let _ = fs::remove_file(&tmp_wav);
    }
    let (stream, audio_len) = result?;
    println!("{}", out.display());
    if let Some(a) = audio_len.filter(|a| (a - stream.duration).abs() > 2.0) {
        let what = if a < stream.duration {
            "padded with silence"
        } else {
            "cut"
        };
        eprintln!(
            "warning: the video lasts {:.1}s and the audio {a:.1}s; the audio was {what}",
            stream.duration
        );
    }
    Ok(ExitCode::SUCCESS)
}

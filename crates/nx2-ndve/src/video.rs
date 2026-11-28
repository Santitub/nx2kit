//! Upscaling a video file with ffmpeg: one thread decodes, the GPU keeps
//! two frames in flight, and another thread feeds the encoder.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;

use crate::error::{Error, Result};
use crate::gpu::{Upscaler, INPUT_BYTES, OUTPUT_BYTES};
use crate::model::{IN_H, IN_W, OUT_H, OUT_W};

#[derive(Debug, Clone)]
pub struct Options {
    /// Start offset in seconds.
    pub start: f64,
    /// Maximum duration in seconds.
    pub duration: Option<f64>,
    pub codec: String,
    pub crf: u32,
    pub preset: String,
    /// Audio to mux into the result; `None` for a silent video.
    pub audio: Option<PathBuf>,
    pub ffmpeg: PathBuf,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            start: 0.0,
            duration: None,
            codec: "libx264".into(),
            crf: 17,
            preset: "slow".into(),
            audio: None,
            ffmpeg: "ffmpeg".into(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    /// Frames per second.
    pub rate: f64,
    /// Seconds, when the container knows it.
    pub duration: Option<f64>,
}

fn ffprobe_path(ffmpeg: &Path) -> PathBuf {
    match ffmpeg.file_name().and_then(|n| n.to_str()) {
        Some(n) if n.starts_with("ffmpeg") => {
            ffmpeg.with_file_name(n.replacen("ffmpeg", "ffprobe", 1))
        }
        _ => "ffprobe".into(),
    }
}

pub fn probe(ffmpeg: &Path, video: &Path) -> Result<Probe> {
    let out = Command::new(ffprobe_path(ffmpeg))
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .arg("stream=width,height,avg_frame_rate:format=duration")
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(video)
        .output()
        .map_err(|e| Error::Video(format!("cannot run ffprobe: {e}")))?;
    if !out.status.success() {
        return Err(Error::Video(format!(
            "ffprobe failed on {}: {}",
            video.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|v| v.strip_prefix('=')))
    };
    let num = |k: &str| field(k).and_then(|v| v.parse::<f64>().ok());
    let rate = field("avg_frame_rate")
        .and_then(|r| {
            let (a, b) = r.split_once('/')?;
            let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
            (b > 0.0).then(|| a / b)
        })
        .ok_or_else(|| Error::Video("video has no frame rate".into()))?;
    Ok(Probe {
        width: num("width").unwrap_or(0.0) as u32,
        height: num("height").unwrap_or(0.0) as u32,
        rate,
        duration: num("duration"),
    })
}

fn format_rate(rate: f64) -> String {
    let s = format!("{rate:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn spawn(mut cmd: Command, what: &str) -> Result<Child> {
    cmd.stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Video(format!("cannot start ffmpeg ({what}): {e}")))
}

fn wait(mut child: Child, what: &str) -> Result<()> {
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(Error::Video(format!(
            "ffmpeg ({what}) failed: {}",
            err.trim()
        )));
    }
    Ok(())
}

/// Upscales `input` (1920x1080) to `output` (2560x1440). `progress` gets
/// the number of frames done. The output is written to a temporary name
/// and renamed at the end, so an interrupted run leaves no partial file.
pub fn upscale(
    up: &Upscaler,
    input: &Path,
    output: &Path,
    opts: &Options,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    let info = probe(&opts.ffmpeg, input)?;
    if (info.width as usize, info.height as usize) != (IN_W, IN_H) {
        return Err(Error::Video(format!(
            "{} is {}x{}; the model only takes {IN_W}x{IN_H}",
            input.display(),
            info.width,
            info.height
        )));
    }

    let mut dec = Command::new(&opts.ffmpeg);
    dec.args(["-nostdin", "-v", "error", "-ss"])
        .arg(opts.start.to_string());
    if let Some(d) = opts.duration {
        dec.arg("-t").arg(d.to_string());
    }
    dec.arg("-i")
        .arg(input)
        .args(["-an", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]);
    dec.stdout(Stdio::piped()).stdin(Stdio::null());

    let tmp = output.with_extension("part.mp4");
    let mut enc = Command::new(&opts.ffmpeg);
    enc.args([
        "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s",
    ])
    .arg(format!("{OUT_W}x{OUT_H}"))
    .arg("-r")
    .arg(format_rate(info.rate))
    .args(["-i", "-"]);
    match &opts.audio {
        Some(a) => {
            // apad + -shortest: the audio track ends exactly with the video.
            enc.arg("-i").arg(a).args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-af",
                "apad",
                "-c:a",
                "aac",
                "-b:a",
                "384k",
                "-shortest",
            ]);
        }
        None => {
            enc.arg("-an");
        }
    }
    enc.arg("-c:v")
        .arg(&opts.codec)
        .arg("-crf")
        .arg(opts.crf.to_string())
        .arg("-preset")
        .arg(&opts.preset)
        .args([
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(&tmp);
    enc.stdin(Stdio::piped()).stdout(Stdio::null());

    let mut dec = spawn(dec, "decode")?;
    let mut enc = match spawn(enc, "encode") {
        Ok(e) => e,
        Err(e) => {
            let _ = dec.kill();
            return Err(e);
        }
    };

    // Decoder thread -> frames; encoder thread <- upscaled frames. Buffers
    // travel back through the `free_*` channels so nothing is reallocated.
    let (frame_tx, frame_rx) = mpsc::sync_channel::<Vec<u8>>(2);
    let (free_in_tx, free_in_rx) = mpsc::channel::<Vec<u8>>();
    let (out_tx, out_rx) = mpsc::sync_channel::<Vec<u8>>(2);
    let (free_out_tx, free_out_rx) = mpsc::channel::<Vec<u8>>();
    for _ in 0..4 {
        free_in_tx.send(vec![0; INPUT_BYTES]).unwrap();
        free_out_tx.send(vec![0; OUTPUT_BYTES]).unwrap();
    }

    let mut src = dec.stdout.take().unwrap();
    let reader = thread::spawn(move || -> std::io::Result<()> {
        while let Ok(mut buf) = free_in_rx.recv() {
            let mut filled = 0;
            while filled < INPUT_BYTES {
                match src.read(&mut buf[filled..])? {
                    0 => return Ok(()),
                    n => filled += n,
                }
            }
            if frame_tx.send(buf).is_err() {
                break;
            }
        }
        Ok(())
    });
    let mut sink = enc.stdin.take().unwrap();
    let writer = thread::spawn(move || -> std::io::Result<()> {
        for buf in out_rx {
            sink.write_all(&buf)?;
            let _ = free_out_tx.send(buf);
        }
        Ok(())
    });

    let mut run = || -> Result<u64> {
        let mut pending = VecDeque::new();
        let mut frames = 0u64;
        let mut next_slot = 0;
        let collect = |p, out_tx: &mpsc::SyncSender<Vec<u8>>| -> Result<()> {
            let mut buf = free_out_rx.recv().unwrap();
            up.finish(p, &mut buf)?;
            out_tx
                .send(buf)
                .map_err(|_| Error::Video("encoder stopped early".into()))
        };
        for frame in &frame_rx {
            if pending.len() == Upscaler::SLOTS {
                let (p, inp) = pending.pop_front().unwrap();
                collect(p, &out_tx)?;
                let _ = free_in_tx.send(inp);
                frames += 1;
                progress(frames);
            }
            let p = up.submit(next_slot, &frame)?;
            next_slot = (next_slot + 1) % Upscaler::SLOTS;
            pending.push_back((p, frame));
        }
        while let Some((p, _)) = pending.pop_front() {
            collect(p, &out_tx)?;
            frames += 1;
            progress(frames);
        }
        Ok(frames)
    };
    let result = run();
    drop(out_tx);
    drop(frame_rx);

    let finish = || -> Result<u64> {
        let frames = result?;
        reader
            .join()
            .map_err(|_| Error::Video("decoder thread panicked".into()))??;
        writer
            .join()
            .map_err(|_| Error::Video("encoder thread panicked".into()))??;
        wait(dec, "decode")?;
        wait(enc, "encode")?;
        if frames == 0 {
            return Err(Error::Video(format!(
                "{} produced no frames",
                input.display()
            )));
        }
        std::fs::rename(&tmp, output)?;
        Ok(frames)
    };
    let r = finish();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

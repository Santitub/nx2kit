//! `nx2 audio`: BWAV and BARS banks (also `.zs`) to WAV, written next to
//! each file (`A.bwav` -> `A.wav`, `B.bars` -> `B/<track>.wav`).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{bail, Context, Result};
use rayon::prelude::*;

use nx2_formats::{bars, bwav, zs};

use crate::fmt::count;
use crate::unpack::collect;

/// Decodes one Ogg Opus stream to mono PCM16 at `rate` with ffmpeg.
pub fn ffmpeg_opus(ogg: &[u8], rate: u32) -> nx2_formats::error::Result<Vec<i16>> {
    let fail = |m: String| nx2_formats::error::Error::Invalid(format!("Opus decoding: {m}"));
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin", "-v", "error", "-f", "ogg", "-i", "pipe:0", "-ac", "1", "-ar",
        ])
        .arg(rate.to_string())
        .args(["-f", "s16le", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot start ffmpeg: {e}")))?;
    let mut stdin = child.stdin.take().unwrap();
    let input = ogg.to_vec();
    let feeder = std::thread::spawn(move || stdin.write_all(&input));
    let mut pcm = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut pcm)
        .map_err(|e| fail(e.to_string()))?;
    let mut err = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut err);
    let _ = feeder.join();
    let status = child.wait().map_err(|e| fail(e.to_string()))?;
    if !status.success() {
        return Err(fail(err.trim().to_string()));
    }
    Ok(pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect())
}

fn wav(data: &[u8]) -> Result<Vec<u8>> {
    Ok(bwav::to_wav(&bwav::decode(
        &bwav::parse(data)?,
        ffmpeg_opus,
    )?))
}

/// The audio name without `.zs`, lowercase, if it is BWAV or BARS.
fn audio_kind(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let n = n.strip_suffix(".zs").unwrap_or(&n);
    if n.ends_with(".bwav") {
        Some("bwav")
    } else if n.ends_with(".bars") {
        Some("bars")
    } else {
        None
    }
}

/// A file name without `.zs` and its audio extension.
pub(crate) fn stem(name: &str) -> &str {
    let n = name.strip_suffix(".zs").unwrap_or(name);
    n.rsplit_once('.').map_or(n, |(s, _)| s)
}

/// WAV outputs of one BWAV or BARS file (decompressed or `.zs`): paths
/// relative to the file's directory (`A.wav`, or `A/<track>.wav` for a
/// bank) and their bytes. Tracks without audio of their own are skipped.
pub fn convert(name: &str, data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let plain;
    let data = if zs::is_frame(data) {
        plain = zs::decompress(data)?;
        &plain[..]
    } else {
        data
    };
    let base = stem(name).to_string();
    if bars::is_bars(data) {
        let mut out = Vec::new();
        let mut used = std::collections::HashSet::new();
        for t in bars::parse(data)? {
            let Some(audio) = t.audio else { continue };
            // Streamed tracks keep only a header here; their audio is a
            // separate .bwav.
            if !audio.starts_with(b"BWAV") || bwav::is_header_only(audio) {
                continue;
            }
            let mut n = crate::dump::safe_name(&t.name);
            if !used.insert(n.clone()) {
                n = format!("{n}_{:08x}", t.crc);
            }
            out.push((format!("{base}/{n}.wav"), wav(audio)?));
        }
        return Ok(out);
    }
    Ok(vec![(format!("{base}.wav"), wav(data)?)])
}

pub fn run(paths: &[PathBuf], overwrite: bool) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            files.extend(
                found
                    .into_iter()
                    .filter(|f| audio_kind(&f.to_string_lossy()).is_some()),
            );
        }
    }
    if files.is_empty() {
        bail!("no .bwav or .bars files found");
    }
    let target = |p: &Path| -> PathBuf {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let dir = p.parent().unwrap_or(Path::new("."));
        match audio_kind(&name) {
            Some("bars") => dir.join(stem(&name)),
            _ => dir.join(format!("{}.wav", stem(&name))),
        }
    };
    let total = files.len();
    files.retain(|f| overwrite || !target(f).exists());
    let skipped = total - files.len();

    let done = AtomicUsize::new(0);
    let tracks = AtomicUsize::new(0);
    let failed: Vec<(PathBuf, String)> = files
        .par_iter()
        .filter_map(|p| {
            let result = fs::read(p)
                .with_context(|| format!("cannot read {}", p.display()))
                .and_then(|d| convert(&p.file_name().unwrap_or_default().to_string_lossy(), &d))
                .and_then(|outs| {
                    let dir = p.parent().unwrap_or(Path::new("."));
                    for (rel, bytes) in &outs {
                        let dest = dir.join(rel);
                        if let Some(parent) = dest.parent() {
                            fs::create_dir_all(parent).context("cannot create directory")?;
                        }
                        fs::write(&dest, bytes).context("cannot write output")?;
                    }
                    tracks.fetch_add(outs.len(), Ordering::Relaxed);
                    Ok(())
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
    let mut summary = format!(
        "Converted {} of {} files ({} WAV)",
        count(done.into_inner()),
        count(files.len()),
        count(tracks.into_inner())
    );
    if skipped > 0 {
        summary += &format!(" ({} already converted)", count(skipped));
    }
    eprintln!("{summary}");
    for (p, e) in failed.iter().take(20) {
        eprintln!("warning: {}: {e}", p.display());
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_outputs() {
        assert_eq!(audio_kind("A.bars.zs"), Some("bars"));
        assert_eq!(audio_kind("A.BWAV"), Some("bwav"));
        assert_eq!(audio_kind("A.wav"), None);
        assert_eq!(stem("Animal_Cow.bars.zs"), "Animal_Cow");
        assert_eq!(stem("Link.bwav"), "Link");
    }
}

//! Replacing game audio in `nx2 pack`: `X.bwav.wav` (or `.flac`, `.ogg`,
//! `.mp3`, `.opus`, `.m4a`) in a mod folder becomes `X.bwav`, encoded like
//! the game's file, and the bank stubs that announce that stream are
//! rewritten to match (see [`nx2_formats::bwav_write`]).
//!
//! Loop: the `smpl` chunk of a WAV (as `nx2 audio` writes it); without one,
//! a track that looped in the game loops whole.

use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};
use nx2_formats::bwav_write::{self, Audio};
use nx2_formats::{bars, bwav};

/// Decodes any audio file to WAV with ffmpeg, at `rate` Hz and `channels`.
fn ffmpeg_wav(src: &Path, rate: u32, channels: usize) -> Result<Vec<u8>> {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(src)
        .args([
            "-vn",
            "-ac",
            &channels.to_string(),
            "-ar",
            &rate.to_string(),
        ])
        .args(["-c:a", "pcm_s16le", "-f", "wav", "-"])
        .output()
        .context("cannot run ffmpeg (needed for this file; is it installed?)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg: {}", err.trim().lines().last().unwrap_or("failed"));
    }
    Ok(out.stdout)
}

/// Encodes `src` as a BWAV like `original`. Returns the file and notes
/// for the user.
pub fn encode(src: &Path, original: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
    let o = bwav::parse(original).context("the game's BWAV")?;
    if bwav::is_header_only(original) {
        bail!("the game's file is a stub without samples");
    }
    let want_rate = o.channels[0].rate;
    let want_ch = o.channels.len();
    let mut notes = Vec::new();
    let is_wav = src
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    let mut wav = None;
    if is_wav {
        let d = std::fs::read(src).with_context(|| format!("cannot read {}", src.display()))?;
        let w = bwav_write::read_wav(&d)?;
        if w.rate == want_rate && w.channels.len() == want_ch {
            wav = Some(w);
        } else {
            notes.push(format!(
                "converted from {} Hz, {} ch to {want_rate} Hz, {want_ch} ch",
                w.rate,
                w.channels.len()
            ));
            let scale = want_rate as f64 / w.rate as f64;
            let mut c = bwav_write::read_wav(&ffmpeg_wav(src, want_rate, want_ch)?)?;
            c.loop_range = w.loop_range.map(|(s, e)| {
                (
                    (s as f64 * scale).round() as u32,
                    (e as f64 * scale).round() as u32,
                )
            });
            wav = Some(c);
        }
    }
    let wav = match wav {
        Some(w) => w,
        None => bwav_write::read_wav(&ffmpeg_wav(src, want_rate, want_ch)?)?,
    };
    let len = wav.channels[0].len();
    if len == 0 {
        bail!("no samples");
    }
    let game_loop = o.channels[0].loop_end.is_some();
    let loop_range = match (wav.loop_range, game_loop) {
        (Some(l), _) => Some(l),
        (None, true) => {
            notes.push("loops whole (add a smpl loop to the WAV to choose)".into());
            Some((0, len as u32))
        }
        (None, false) => None,
    };
    let old_len = o.channels[0].samples as f64 / want_rate as f64;
    // Opus only where the game uses it: a stream the game keeps in DSP
    // (banks with prefetch, such as Navi's) crashes the game as Opus.
    let opus = o.channels[0].codec == bwav::Codec::Opus
        && want_rate == crate::opus_enc::RATE
        && crate::opus_enc::available();
    let codec = match o.channels[0].codec {
        bwav::Codec::Pcm16 => "PCM16",
        bwav::Codec::DspAdpcm => "DSP-ADPCM",
        bwav::Codec::Opus if opus => "Opus",
        bwav::Codec::Opus => "DSP-ADPCM (the game's is Opus; libopus not found)",
    };
    notes.push(format!(
        "{:.1} s (game: {old_len:.1} s), {codec}",
        len as f64 / want_rate as f64,
    ));
    if opus {
        let channels = wav
            .channels
            .iter()
            .map(|c| crate::opus_enc::encode(c))
            .collect::<Result<Vec<_>>>()?;
        let data =
            bwav_write::build_opus_like(original, want_rate, len as u32, loop_range, &channels)?;
        return Ok((data, notes));
    }
    let audio = Audio {
        rate: want_rate,
        channels: wav.channels.iter().map(Vec::as_slice).collect(),
        loop_range,
    };
    Ok((bwav_write::build_like(original, &audio)?, notes))
}

/// The track name of a stream: `Sound/Resource/Stream/A.bwav` -> `A`.
pub fn track_name(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.strip_suffix(".bwav").unwrap_or(base)
}

/// Rewrites the stubs of `streams` (track name, new BWAV) in one bank.
/// Returns the names patched.
pub fn patch_stubs(bank: &mut [u8], streams: &[(String, Vec<u8>)]) -> Result<Vec<String>> {
    let mut done = Vec::new();
    if !bars::is_bars(bank) {
        return Ok(done);
    }
    for (name, data) in streams {
        if bwav_write::bank_lists(bank, name) && bwav_write::patch_bank(bank, name, data)? {
            done.push(name.clone());
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_streams_like_their_tracks() {
        assert_eq!(track_name("Sound/Resource/Stream/BGM_A.bwav"), "BGM_A");
        assert_eq!(track_name("BGM_B.bwav"), "BGM_B");
    }
}

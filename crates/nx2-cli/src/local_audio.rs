//! Audio for cutscenes that were already extracted. The game keeps a
//! cutscene's sound apart from its WebM (which has no audio track), as a
//! BWAV stream under `Sound/`. A video inside an extracted romfs tree
//! (`.../romfs/Event/Movie/X.webm`) is paired with the streams of the same
//! tree by the rules of [`nx2_core::pairing`], as is done inside a NUP.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use nx2_core::pairing::{self, Rule};
use nx2_formats::{bwav, zs};

/// The stream paired with a video file.
#[derive(Debug, Clone)]
pub struct Found {
    pub path: PathBuf,
    pub rule: Rule,
    /// Audio minus video length, in seconds.
    pub delta: f64,
}

/// The romfs root a file sits in: the nearest ancestor with a `Sound`
/// directory. Paths keep the form they were given in; the absolute path is
/// only searched when the given one runs out of ancestors.
fn romfs_root(file: &Path) -> Option<PathBuf> {
    let find = |p: &Path| {
        p.ancestors()
            .skip(1)
            .find(|a| a.join("Sound").is_dir())
            .map(Path::to_path_buf)
    };
    find(file).or_else(|| find(&fs::canonicalize(file).ok()?))
}

fn is_stream(p: &Path) -> bool {
    let l = p.to_string_lossy().to_ascii_lowercase();
    l.ends_with(".bwav") || l.ends_with(".bwav.zs")
}

/// `Sound/Resource/Stream/A.bwav[.zs]` -> `A`.
fn stem(p: &Path) -> String {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let lower = name.to_ascii_lowercase();
    let cut = [".bwav.zs", ".bwav"]
        .iter()
        .find(|e| lower.ends_with(*e))
        .map_or(0, |e| e.len());
    name[..name.len() - cut].to_string()
}

/// Length of a BWAV file from its header.
fn stream_duration(p: &Path) -> Option<f64> {
    let head = if p.to_string_lossy().to_ascii_lowercase().ends_with(".zs") {
        zs::decompress(&fs::read(p).ok()?).ok()?
    } else {
        let mut head = Vec::with_capacity(bwav::HEADER_LEN);
        fs::File::open(p)
            .ok()?
            .take(bwav::HEADER_LEN as u64)
            .read_to_end(&mut head)
            .ok()?;
        head
    };
    bwav::duration(&head)
}

/// Pairs video files `(path, duration)` with the streams of their romfs
/// trees. Videos outside a romfs tree get `None`.
pub fn pair(videos: &[(PathBuf, f64)]) -> Vec<Option<Found>> {
    let mut out = vec![None; videos.len()];
    let mut by_root: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (i, (p, _)) in videos.iter().enumerate() {
        if let Some(root) = romfs_root(p) {
            by_root.entry(root).or_default().push(i);
        }
    }
    for (root, members) in by_root {
        let mut files = Vec::new();
        if crate::unpack::collect(&root.join("Sound"), &mut files).is_err() {
            continue;
        }
        files.retain(|f| is_stream(f));
        files.sort();
        let stems: Vec<String> = files.iter().map(|f| stem(f)).collect();
        let stem_refs: Vec<&str> = stems.iter().map(String::as_str).collect();
        let names: Vec<String> = members
            .iter()
            .map(|&i| {
                let p = &videos[i].0;
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let wanted: Vec<(&str, f64)> = members
            .iter()
            .zip(&names)
            .map(|(&i, n)| (n.as_str(), videos[i].1))
            .collect();
        let hits = pairing::pair(&wanted, &stem_refs, |a| stream_duration(&files[a]));
        for (&i, hit) in members.iter().zip(hits) {
            out[i] = hit.map(|m| Found {
                path: files[m.audio].clone(),
                rule: m.rule,
                delta: m.delta,
            });
        }
    }
    out
}

/// Decodes a BWAV file (also `.bwav.zs`).
pub fn decode(path: &Path) -> Result<bwav::Pcm> {
    let mut data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if zs::is_frame(&data) {
        data = zs::decompress(&data)?;
    }
    Ok(bwav::decode(
        &bwav::parse(&data)?,
        crate::audio::ffmpeg_opus,
    )?)
}

/// One line per video for the pairing table, e.g. `(exact, -0.53 s)`.
pub fn describe(f: &Found) -> String {
    format!(
        "{} ({}, {:+.2} s)",
        f.path.display(),
        f.rule.as_str(),
        f.delta
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal one-channel PCM16 BWAV of `samples` samples at 48 kHz.
    fn bwav_file(samples: u32) -> Vec<u8> {
        let mut d = vec![0u8; 0x10 + 0x4C];
        d[..4].copy_from_slice(b"BWAV");
        d[4..6].copy_from_slice(&[0xFF, 0xFE]);
        d[6..8].copy_from_slice(&1u16.to_le_bytes());
        d[0x0E..0x10].copy_from_slice(&1u16.to_le_bytes());
        let b = 0x10;
        d[b + 4..b + 8].copy_from_slice(&48000u32.to_le_bytes());
        d[b + 8..b + 12].copy_from_slice(&samples.to_le_bytes());
        d[b + 12..b + 16].copy_from_slice(&samples.to_le_bytes());
        let off = d.len() as u32;
        d[b + 0x30..b + 0x34].copy_from_slice(&off.to_le_bytes());
        d[b + 0x34..b + 0x38].copy_from_slice(&off.to_le_bytes());
        d[b + 0x3C..b + 0x40].copy_from_slice(&(-1i32).to_le_bytes());
        d.extend(std::iter::repeat_n(0, samples as usize * 2));
        d
    }

    #[test]
    fn pairs_extracted_cutscenes_with_their_streams() {
        let dir = std::env::temp_dir().join(format!("nx2-local-audio-{}", std::process::id()));
        let romfs = dir.join("romfs");
        let movie = romfs.join("Event/Movie");
        let stream = romfs.join("Sound/Resource/Stream");
        fs::create_dir_all(&movie).unwrap();
        fs::create_dir_all(&stream).unwrap();
        fs::write(stream.join("Dm_A_0010.bwav"), bwav_file(48000 * 2)).unwrap();
        fs::write(stream.join("Dm_B_0020.bwav"), bwav_file(48000)).unwrap();
        let a = movie.join("Dm_A_0010.webm");
        let lone = dir.join("Other.webm");
        fs::write(&a, b"").unwrap();
        fs::write(&lone, b"").unwrap();

        let hits = pair(&[(a, 2.1), (lone, 1.0)]);
        let _ = fs::remove_dir_all(&dir);
        let hit = hits[0].as_ref().expect("paired");
        assert_eq!(stem(&hit.path), "Dm_A_0010");
        assert_eq!(hit.rule, Rule::Exact);
        assert!((hit.delta + 0.1).abs() < 1e-6);
        assert!(hits[1].is_none());
    }
}

//! `nx2 pack`: a mod folder back to game files.
//!
//! The folder is a romfs tree (as `nx2 dump` writes it, keeping only the
//! files that were edited):
//!
//! ```text
//! <name>.yml / .yaml   -> BYML (`X.bgyml.yml` -> `X.bgyml`; with the
//!                         game, `X.yml` finds `X.bgyml` / `X.byml`)
//! <name>.d/            -> SARC `<name>`; with the game, members not in
//!                         the folder are kept from the original archive
//! X.bwav.wav           -> `X.bwav` encoded from the audio (also .flac,
//!                         .ogg, .mp3, .opus, .m4a through ffmpeg); needs
//!                         the game, whose file gives the format, and the
//!                         banks' stubs of that stream are rewritten too.
//!                         Opus voices stay Opus when libopus is installed
//! X.bars.d/            -> sound bank `X.bars`: `T.wav` (or .flac...)
//!                         re-encodes track T like the game's, `+T.wav`
//!                         adds a track, `T.bwav` is taken as it is; other
//!                         tracks are kept (a new bank without the game)
//! X.webm.mp4           -> `X.webm`, a cutscene encoded like the game's
//!                         (AV1 with libsvtav1, same size and frame rate,
//!                         no audio; also .mkv, .mov, .webm, .avi, .m4v);
//!                         needs the game and ffmpeg. The cutscene's sound
//!                         is a separate stream (replace it as X.bwav.wav)
//! X.msbt.json          -> `X.msbt` with the messages in the JSON changed
//!                         (`{"label": "text"}`, as `nx2 text` writes
//!                         them; only the labels given change); a
//!                         `X.sarc.json` of a whole text archive changes
//!                         its MSBTs. With the game, `X.json` finds `X.msbt`
//!                         / `X.sarc`
//! X.bfevfl.json        -> `X.bfevfl` written from the JSON of `nx2 convert`
//!                         / `nx2 dump` (flowcharts; with the game,
//!                         `X.json` finds `X.bfevfl`)
//! X.bntx.png           -> `X.bntx` encoded from the image (as `nx2 tex`
//!                         writes it), like the game's: same size, mips and
//!                         channels; BC1/BC4/BC7/RGBA8 kept, other formats
//!                         (ASTC...) become BC7. Needs the game
//! anything else        -> copied (a `.zs` file is taken decompressed)
//! .png .glb .wav ...   -> skipped (conversions that do not go back)
//! ```
//!
//! With the game (`--game`), each file is compressed like the original
//! (same zstd dictionary, or not at all) and the resource size tables
//! (`System/Resource/ResourceSizeTable.*.rsizetable`) get their entries
//! raised for every file that grew. Without it, compression follows the
//! file types and the tables are left alone.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};

use nx2_formats::zs;
use nx2_pack::{Data, Media, Packed};

use crate::fmt::{count, size};
use crate::romfs::Romfs;

pub struct Options {
    pub input: PathBuf,
    pub output: PathBuf,
    pub level: i32,
}

impl nx2_pack::Game for Romfs<'_> {
    fn contains(&self, path: &str) -> bool {
        Romfs::contains(self, path)
    }
    fn get_raw(&self, path: &str) -> Option<Vec<u8>> {
        Romfs::get_raw(self, path)
    }
    fn paths(&self) -> Vec<String> {
        Romfs::paths(self).into_iter().map(str::to_string).collect()
    }
}

/// The encoders of the CLI (audio through ffmpeg, textures).
struct Encoders;

impl Media for Encoders {
    fn audio(&self, src: &Data, original: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
        match src {
            Data::Path(p) => crate::sound_mod::encode(p, original),
            Data::Bytes(_) => bail!("audio is encoded from a file"),
        }
    }
    fn texture(&self, png: &[u8], original: &[u8]) -> Result<(Vec<u8>, String)> {
        crate::tex::import(png, original)
    }
    fn video(&self, src: &Data, original: &[u8]) -> Result<(Vec<u8>, Vec<String>)> {
        match src {
            Data::Path(p) => crate::video::encode_like(p, original),
            Data::Bytes(_) => bail!("video is encoded from a file"),
        }
    }
}

/// Rewrites, in every sound bank of the game (or the mod's version of
/// it), the stubs of the streams the mod encoded. Returns the files
/// written and their size.
fn patch_banks(packed: &mut Packed, romfs: &Romfs, out: &Path, level: i32) -> Result<(usize, u64)> {
    let streams: Vec<(String, Vec<u8>)> = packed
        .streams
        .iter()
        .map(|(t, d)| (crate::sound_mod::track_name(t).to_string(), d.clone()))
        .collect();
    let banks: Vec<String> = romfs
        .paths()
        .into_iter()
        .filter(|p| (p.starts_with("Sound/") || p.starts_with("Voice/")) && p.ends_with(".bars"))
        .map(str::to_string)
        .collect();
    let mut found: BTreeMap<String, usize> = streams.iter().map(|s| (s.0.clone(), 0)).collect();
    let (mut files, mut bytes) = (0, 0u64);
    for path in banks {
        let o = nx2_pack::Original::from_raw(
            romfs.get_raw(&path).context("cannot read a sound bank")?,
        )?;
        let mut data = packed.banks.get(&path).cloned().unwrap_or(o.data);
        if !streams
            .iter()
            .any(|(n, _)| nx2_formats::bwav_write::bank_lists(&data, n))
        {
            continue;
        }
        let done =
            crate::sound_mod::patch_stubs(&mut data, &streams).with_context(|| path.clone())?;
        if done.is_empty() {
            continue;
        }
        for n in &done {
            *found.get_mut(n).unwrap() += 1;
        }
        let (name, stored) = match o.dict {
            Some(id) => (format!("{path}.zs"), zs::compress(&data, id, level)?),
            None => (path.clone(), data),
        };
        write_out(out, &name, &stored)?;
        eprintln!(
            "  {name} ({}, stub of {})",
            size(stored.len() as u64),
            done.join(", ")
        );
        files += usize::from(!packed.banks.contains_key(&path));
        bytes += stored.len() as u64;
    }
    for (n, k) in found {
        if k == 0 {
            packed.notes.push(format!(
                "{n}: no bank has a stub of this stream (the game may not play the new length)"
            ));
        }
    }
    Ok((files, bytes))
}

fn write_out(out: &Path, rel: &str, data: &[u8]) -> Result<()> {
    nx2_pack::safe_path(rel)?;
    let dest = out.join("romfs").join(rel);
    if let Some(d) = dest.parent() {
        fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    fs::write(&dest, data).with_context(|| format!("cannot write {}", dest.display()))
}

pub fn run(romfs: Option<&Romfs>, opts: &Options) -> Result<ExitCode> {
    let root = if opts.input.join("romfs").is_dir() {
        opts.input.join("romfs")
    } else {
        opts.input.clone()
    };
    if fs::canonicalize(&opts.output).ok() == fs::canonicalize(&opts.input).ok() {
        bail!("the output must differ from the mod folder");
    }
    let tree = nx2_pack::walk(&root)?;
    if tree.is_empty() {
        bail!("{}: no files", root.display());
    }
    let game = romfs.map(|r| r as &dyn nx2_pack::Game);
    let mut packed = nx2_pack::pack(&tree, game, &Encoders, opts.level);
    let (mut written, mut bytes) = (0, 0u64);
    let mut failed = packed.failed.len();
    for (target, e) in &packed.failed {
        eprintln!("error: {target}: {e:#}");
    }
    for (name, data) in &packed.files {
        match write_out(&opts.output, name, data) {
            Ok(()) => {
                eprintln!("  {name} ({})", size(data.len() as u64));
                written += 1;
                bytes += data.len() as u64;
            }
            Err(e) => {
                eprintln!("error: {name}: {e:#}");
                failed += 1;
            }
        }
    }
    match romfs {
        Some(r) if !packed.streams.is_empty() => {
            let (n, b) = patch_banks(&mut packed, r, &opts.output, opts.level)?;
            written += n;
            bytes += b;
        }
        _ => {}
    }
    let mut tables = 0;
    if let Some(r) = romfs.filter(|_| written > 0) {
        for (name, data, edits) in
            nx2_pack::update_tables(r, &packed.sizes, opts.level, &mut packed.notes)?
        {
            write_out(&opts.output, &name, &data)?;
            eprintln!(
                "  {}: {edits} entries",
                name.strip_suffix(".zs").unwrap_or(&name)
            );
            tables += 1;
        }
    }
    for n in &packed.notes {
        eprintln!("note: {n}");
    }
    if romfs.is_none() {
        eprintln!("note: without --game the resource size tables are not updated");
    }
    eprintln!(
        "Packed {} files ({}) into {}{}{}",
        count(written),
        size(bytes),
        opts.output.join("romfs").display(),
        if tables > 0 {
            format!(", {tables} size tables updated")
        } else {
            String::new()
        },
        if failed > 0 {
            format!(", {failed} failed")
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

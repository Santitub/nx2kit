//! `nx2 tex`: BNTX / BFRES / BFFNT textures to PNG.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rayon::prelude::*;

use nx2_formats::{dds, image, tex};

use crate::fmt::count;
use crate::unpack::collect;

const EXTENSIONS: [&str; 3] = [".bntx", ".bfres", ".bffnt"];

pub struct Options {
    pub mips: u32,
    pub list: bool,
    pub best: bool,
    pub overwrite: bool,
    /// One DDS per texture with every mip and layer instead of PNGs.
    pub dds: bool,
}

/// Output name: `<stem>.png` for a single plain texture, otherwise
/// `<stem>.<texture>[.L<layer>][.mip<n>].png`.
fn output_path(src: &Path, t: &tex::Texture, single: bool, layer: u32, mip: u32) -> PathBuf {
    let stem = src.with_extension("");
    let mut name = stem.into_os_string();
    if !single {
        name.push(format!(".{}", t.name));
    }
    if t.array_len > 1 {
        name.push(format!(".L{layer}"));
    }
    if mip > 0 {
        name.push(format!(".mip{mip}"));
    }
    name.push(".png");
    PathBuf::from(name)
}

fn convert(path: &Path, opts: &Options, failures: &Mutex<Vec<String>>) -> Result<usize> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let textures = tex::load(&data)?;
    let single = textures.len() == 1;
    let mut written = 0;
    if opts.dds {
        for t in &textures {
            let stem = path.with_extension("");
            let mut name = stem.into_os_string();
            if !single {
                name.push(format!(".{}", t.name));
            }
            name.push(".dds");
            let dest = PathBuf::from(name);
            if !opts.overwrite && dest.exists() {
                continue;
            }
            match dds::to_dds(t) {
                Ok(bytes) => {
                    fs::write(&dest, bytes)
                        .with_context(|| format!("cannot write {}", dest.display()))?;
                    written += 1;
                }
                Err(e) => {
                    failures
                        .lock()
                        .unwrap()
                        .push(format!("{}: {}: {e}", path.display(), t.name))
                }
            }
        }
        return Ok(written);
    }
    for t in &textures {
        if t.dimension != 2 {
            failures.lock().unwrap().push(format!(
                "{}: {}: not a 2D texture (dimension {})",
                path.display(),
                t.name,
                t.dimension
            ));
            continue;
        }
        for layer in 0..t.layers() {
            for mip in 0..opts.mips.min(u32::from(t.mips.max(1))) {
                let dest = output_path(path, t, single, layer, mip);
                if !opts.overwrite && dest.exists() {
                    continue;
                }
                let (w, h) = t.mip_size(mip);
                let result = match t.gray16(mip, layer) {
                    Some(px) => px.and_then(|px| image::png_gray16(w, h, &px)),
                    None => t
                        .rgba(mip, layer)
                        .and_then(|px| image::png_rgba(w, h, &px, opts.best)),
                };
                match result {
                    Ok(png) => {
                        fs::write(&dest, png)
                            .with_context(|| format!("cannot write {}", dest.display()))?;
                        written += 1;
                    }
                    Err(e) => failures.lock().unwrap().push(format!(
                        "{}: {}: {e}",
                        path.display(),
                        t.name
                    )),
                }
            }
        }
    }
    Ok(written)
}

fn list(files: &[PathBuf]) -> Result<ExitCode> {
    println!(
        "{:<28} {:>11} {:>4} {:>5}  {:<6} NAME",
        "FORMAT", "SIZE", "MIPS", "LAYERS", "TILING"
    );
    for path in files {
        let data = fs::read(path)?;
        match tex::load(&data) {
            Ok(textures) => {
                for t in textures {
                    println!(
                        "{:<28} {:>11} {:>4} {:>5}{} {:<6} {}  ({})",
                        t.format_name(),
                        format!("{}x{}", t.width, t.height),
                        t.mips,
                        t.layers(),
                        if t.is_cube() { "c" } else { " " },
                        if t.tile_mode == 1 { "pitch" } else { "block" },
                        t.name,
                        path.display()
                    );
                }
            }
            Err(e) => eprintln!("warning: {}: {e}", path.display()),
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run(paths: &[PathBuf], opts: Options) -> Result<ExitCode> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_file() {
            files.push(p.clone());
        } else {
            let mut found = Vec::new();
            collect(p, &mut found)?;
            found.retain(|f| {
                let n = f.to_string_lossy().to_ascii_lowercase();
                EXTENSIONS.iter().any(|e| n.ends_with(e))
            });
            files.extend(found);
        }
    }
    if opts.list {
        return list(&files);
    }
    let failures = Mutex::new(Vec::new());
    let written = AtomicUsize::new(0);
    files
        .par_iter()
        .for_each(|p| match convert(p, &opts, &failures) {
            Ok(n) => {
                written.fetch_add(n, Ordering::Relaxed);
            }
            Err(e) => failures
                .lock()
                .unwrap()
                .push(format!("{}: {e:#}", p.display())),
        });
    let failures = failures.into_inner().unwrap();
    eprintln!(
        "Wrote {} {} files from {} inputs, {} problems",
        count(written.into_inner()),
        if opts.dds { "DDS" } else { "PNG" },
        count(files.len()),
        count(failures.len())
    );
    for f in failures.iter().take(20) {
        eprintln!("warning: {f}");
    }
    if failures.len() > 20 {
        eprintln!("warning: … and {} more", failures.len() - 20);
    }
    Ok(if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

/// `X.bntx.png` in `nx2 pack`: the image, as `nx2 tex` exported it, back
/// to a BNTX like the game's `original`. Returns the file and a note.
pub fn import(png: &[u8], original: &[u8]) -> Result<(Vec<u8>, String)> {
    let (w, h, mut px) = nx2_formats::bntx_write::read_png(png)?;
    let t = tex::parse_bntx(original)?
        .into_iter()
        .next()
        .context("the game's BNTX has no texture")?;
    // The export maps the stored channels through the texture's selectors
    // (e.g. one-channel maps shown as gray): store them back in place.
    let mut sel = t.channels;
    if sel[3] == 0 {
        sel[3] = 1;
    }
    if sel != [2, 3, 4, 5] {
        for p in px.chunks_exact_mut(4) {
            let shown = [p[0], p[1], p[2], p[3]];
            let mut raw = [0u8, 0, 0, 255];
            for (c, s) in sel.iter().enumerate().rev() {
                if (2..=5).contains(s) {
                    raw[*s as usize - 2] = shown[c];
                }
            }
            p.copy_from_slice(&raw);
        }
    }
    let (data, wr) = nx2_formats::bntx_write::build_like(original, w, h, &px)?;
    let mut note = format!(
        "{}x{}, {} mips, {}",
        wr.width, wr.height, wr.mips, wr.format
    );
    if wr.format != wr.original_format {
        note += &format!(" (the game's is {})", wr.original_format);
    }
    if let Some((a, b)) = wr.resized_from {
        note += &format!(", resized from {a}x{b}");
    }
    Ok((data, note))
}

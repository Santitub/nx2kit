//! `nx2 nso`: decompress NSO executables (LZ4 or ZBIC segments).

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use nx2_formats::nso;

fn one(path: &Path, output: Option<&Path>, image: bool) -> Result<()> {
    let d = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let segs = nso::segments(&d)?;
    for (k, s) in segs.iter().enumerate() {
        let want = d.get(0xA0 + 0x20 * k..0xC0 + 0x20 * k).unwrap_or(&[]);
        let ok = Sha256::digest(&s.data).as_slice() == want;
        println!(
            "  {:<6} {:>10} -> {:>10} bytes at 0x{:08x} ({}, SHA-256 {})",
            s.name,
            s.compressed_size,
            s.data.len(),
            s.memory_offset,
            s.compression,
            if ok { "ok" } else { "MISMATCH" }
        );
        if !ok && want.iter().any(|&b| b != 0) {
            anyhow::bail!("{} segment does not match its hash", s.name);
        }
    }
    let (bytes, ext) = if image {
        (nso::image(&segs), "bin")
    } else {
        (nso::decompress(&d)?, "nso")
    };
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let dir = output.unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")));
    fs::create_dir_all(dir)?;
    let dest = dir.join(format!("{name}.{ext}"));
    fs::write(&dest, bytes)?;
    println!("{} -> {}", path.display(), dest.display());
    Ok(())
}

pub fn run(files: &[std::path::PathBuf], output: Option<&Path>, image: bool) -> Result<ExitCode> {
    let mut failed = 0;
    for f in files {
        if let Err(e) = one(f, output, image) {
            eprintln!("{}: {e:#}", f.display());
            failed += 1;
        }
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

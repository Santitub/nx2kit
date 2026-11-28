//! `nx2 ndve-info`: structural report of an NDVE model and extraction of
//! its SPIR-V modules.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use nx2_formats::{ndve, zs};

pub fn run(model: &Path, json: bool, extract: Option<PathBuf>) -> Result<()> {
    let raw = fs::read(model).with_context(|| format!("cannot read {}", model.display()))?;
    let data = if zs::is_frame(&raw) {
        zs::decompress(&raw)?
    } else {
        raw
    };
    let mut info = ndve::parse(&data).with_context(|| format!("{}", model.display()))?;

    if let Some(dir) = extract {
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let blobs = ndve::blobs(&data)?;
        let mut spirv = 0;
        for (i, b) in blobs.iter().enumerate() {
            let base = dir.join(format!("ndve.{i:02}"));
            let header = &data[b.file_offset..(b.file_offset + ndve::BLOB_HEADER).min(data.len())];
            fs::write(base.with_extension(format!("{i:02}.hdr")), header)
                .context("cannot write output")?;
            if let Some(p) = &b.payload {
                let is_spirv = p.get(..4) == Some(&nx2_formats::spirv::MAGIC.to_le_bytes()[..]);
                spirv += usize::from(is_spirv);
                let ext = if is_spirv { "spv" } else { "bin" };
                fs::write(base.with_extension(format!("{i:02}.{ext}")), p)
                    .context("cannot write output")?;
            }
        }
        for b in info["blobs"].as_array_mut().into_iter().flatten() {
            b.as_object_mut().map(|o| o.remove("file_off"));
        }
        let report = dir.join("ndve_report.json");
        fs::write(&report, serde_json::to_string_pretty(&info)? + "\n")
            .context("cannot write output")?;
        eprintln!(
            "Extracted {} blobs ({spirv} SPIR-V) and ndve_report.json to {}",
            blobs.len(),
            dir.display()
        );
        return Ok(());
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
    } else {
        println!("{}", ndve::render(&info));
    }
    Ok(())
}

//! Compiled shader archives: BFSHA (`FSHA`) and SHARCB (`BAHS`).
//!
//! There is no public specification; the layout below was measured on OoT
//! and Mario Kart World files.
//!
//! ```text
//! BFSHA  +0x08 version (1.1.9.0)  +0x0C BOM  +0x1C u32 file size
//!        +0x20 8 x u64 sections: [1] _STR, [3] name entry ([u16 len][bytes]),
//!        [4] string table ([u16 len][bytes]\0, as in BFRES)
//!        then one BNSH per shader of the group: 'BNSH', u32 0, version,
//!        BOM 0xFEFF, 0x000C; the NVN2 code follows in a 'grsc' block
//!        {'grsc', u32 size, u32 size, u32 0} + payload
//! SHARCB +0x04 version  +0x08 u32 file size  +0x0C count  +0x1C binary
//!        section (shader code up to the zero padding); strings are a
//!        plain blob of C strings
//! ```

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::nvn2;

fn u16_at(d: &[u8], o: usize) -> u16 {
    d.get(o..o + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn u64_at(d: &[u8], o: usize) -> u64 {
    d.get(o..o + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
}

fn find(d: &[u8], needle: &[u8], from: usize, to: usize) -> Option<usize> {
    let to = to.min(d.len());
    if from >= to {
        return None;
    }
    d[from..to]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// One BNSH block: `[offset, end)` and the position of its `grsc` block.
#[derive(Debug, Clone, Copy)]
pub struct Bnsh {
    pub offset: usize,
    pub end: usize,
    pub grsc: Option<usize>,
}

impl Bnsh {
    /// Declared size of the `grsc` payload.
    pub fn code_size(&self, d: &[u8]) -> Option<usize> {
        self.grsc.map(|g| u32_at(d, g + 4) as usize)
    }
}

/// Every valid BNSH (u32 0 at +4, BOM 0xFEFF at +0xC, 0x000C at +0xE);
/// each one ends where the next begins.
pub fn bnsh_blocks(d: &[u8]) -> Vec<Bnsh> {
    let valid = |o: usize| {
        o + 0x60 <= d.len()
            && u32_at(d, o + 4) == 0
            && u16_at(d, o + 0xC) == 0xFEFF
            && u16_at(d, o + 0xE) == 0x000C
    };
    let starts: Vec<usize> = {
        let mut v = Vec::new();
        let mut pos = 0;
        while let Some(b) = find(d, b"BNSH", pos, d.len()) {
            if valid(b) {
                v.push(b);
            }
            pos = b + 4;
        }
        v
    };
    starts
        .iter()
        .enumerate()
        .map(|(i, &offset)| {
            let end = starts.get(i + 1).copied().unwrap_or(d.len());
            Bnsh {
                offset,
                end,
                grsc: find(d, b"grsc", offset, end),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bfsha,
    Sharcb,
}

pub fn kind(d: &[u8]) -> Option<Kind> {
    match d.get(..4)? {
        b"FSHA" => Some(Kind::Bfsha),
        b"BAHS" => Some(Kind::Sharcb),
        _ => None,
    }
}

/// The archive as a JSON document; `census` adds the NVN2 census of each
/// `grsc` payload (slower on large archives).
pub fn parse(d: &[u8], census: bool) -> Result<Value> {
    match kind(d) {
        Some(Kind::Bfsha) => Ok(parse_fsha(d, census)),
        Some(Kind::Sharcb) => Ok(parse_bahs(d)),
        None => Err(Error::Format("not a BFSHA or SHARCB file")),
    }
}

fn parse_fsha(d: &[u8], census: bool) -> Value {
    const NAMES: [&str; 8] = [
        "const38",
        "str_section",
        "variations",
        "name_entry",
        "strtab",
        "programs",
        "s180",
        "s0",
    ];
    let sections: Map<String, Value> = NAMES
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_string(), json!(u64_at(d, 0x20 + 8 * i))))
        .collect();
    let mut out = json!({
        "format": "BFSHA",
        "version": d[8..12].to_vec(),
        "bom": u16_at(d, 0xC),
        "file_size_field": u32_at(d, 0x1C),
        "size_matches": u32_at(d, 0x1C) as usize == d.len(),
        "sections": sections,
    });
    let strtab = u64_at(d, 0x20 + 8 * 4) as usize;
    let mut strings: Vec<String> = if strtab != 0 && strtab < d.len() {
        crate::fmdl::strings(d, strtab).into_values().collect()
    } else {
        Vec::new()
    };
    strings.sort();
    strings.dedup();
    out["string_count"] = json!(strings.len());
    out["strings"] = json!(strings);
    let name_at = u64_at(d, 0x20 + 8 * 3) as usize;
    if name_at != 0 && name_at + 2 <= d.len() {
        let len = u16_at(d, name_at) as usize;
        if len > 0 && len < 256 && name_at + 2 + len <= d.len() {
            out["name"] = json!(String::from_utf8_lossy(&d[name_at + 2..name_at + 2 + len]));
        }
    }
    let blocks: Vec<Value> = bnsh_blocks(d)
        .iter()
        .map(|b| {
            let mut e = json!({
                "offset": b.offset,
                "size": b.end - b.offset,
                "version": d[b.offset + 8..b.offset + 12].to_vec(),
                "grsc_offset": b.grsc,
                "grsc_size1": b.grsc.map(|g| u32_at(d, g + 4)),
                "grsc_size2": b.grsc.map(|g| u32_at(d, g + 8)),
            });
            if let (true, Some(g)) = (census, b.grsc) {
                let size = u32_at(d, g + 4) as usize;
                let payload = &d[(g + 0x10).min(d.len())..(g + 0x10 + size).min(d.len())];
                if !payload.is_empty() {
                    e["nvn2"] = nvn2::census(payload);
                }
            }
            e
        })
        .collect();
    if let Ok(archive) = crate::shader_archive::parse(d) {
        out["archive"] = json!(archive.name);
        out["models"] = archive
            .models
            .iter()
            .map(|m| {
                let opt = |o: &crate::shader_archive::ShaderOption| {
                    json!({"name": o.name, "choices": o.choices, "default": o.default_value()})
                };
                json!({
                    "name": m.name,
                    "programs": m.program_count,
                    "static_options": m.static_options.iter().map(opt).collect::<Vec<_>>(),
                    "dynamic_options": m.dynamic_options.iter().map(opt).collect::<Vec<_>>(),
                    "attributes": m.attributes,
                    "samplers": m.samplers,
                    "storage_buffers": m.storage_buffers,
                    "uniform_blocks": m.blocks.iter().map(|b| json!({
                        "name": b.name,
                        "size": b.size,
                        "uniforms": b.uniforms.iter().map(|u| json!({"name": u.name, "offset": u.offset})).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
    }
    out["bnsh_count"] = json!(blocks.len());
    out["bnsh"] = json!(blocks);
    out
}

/// Binary section of a SHARCB: from its offset to the last non-zero
/// 16-byte row.
pub fn sharcb_binary(d: &[u8]) -> Option<(usize, usize)> {
    let at = u32_at(d, 0x1C) as usize;
    if at == 0 || at >= d.len() {
        return None;
    }
    let mut end = d.len();
    while end > at + 16 && d[end - 16..end].iter().all(|&b| b == 0) {
        end -= 16;
    }
    Some((at, end))
}

fn parse_bahs(d: &[u8]) -> Value {
    let mut strings: Vec<String> = Vec::new();
    let body = d.get(0x100..).unwrap_or(&[]);
    for run in body.split(|b| !(0x20..=0x7E).contains(b)) {
        if run.len() >= 4 {
            let s = String::from_utf8_lossy(run).into_owned();
            if !strings.contains(&s) {
                strings.push(s);
            }
        }
    }
    let mut out = json!({
        "format": "SHARCB",
        "version": u32_at(d, 4),
        "file_size_field": u32_at(d, 8),
        "size_matches": u32_at(d, 8) as usize == d.len(),
        "count": u32_at(d, 0xC),
        "sections": {"s10": u32_at(d, 0x10), "s1000_a": u32_at(d, 0x14), "s1000_b": u32_at(d, 0x18), "s2000": u32_at(d, 0x1C)},
        "string_count": strings.len(),
        "strings": strings.iter().take(128).collect::<Vec<_>>(),
    });
    if let Some((at, end)) = sharcb_binary(d) {
        out["binary_section"] = json!({"offset": at, "size": end - at});
    }
    out
}

/// The shader binaries to extract: each BNSH block of a BFSHA (checked to
/// hold its whole `grsc` payload), or the binary section of a SHARCB.
pub fn binaries(d: &[u8]) -> Result<Vec<&[u8]>> {
    match kind(d) {
        Some(Kind::Bfsha) => bnsh_blocks(d)
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let g = b.grsc.ok_or_else(|| Error::Invalid(format!("BNSH {} has no grsc block (truncated file?)", i + 1)))?;
                let size = u32_at(d, g + 4) as usize;
                if g + 0x10 + size > b.end {
                    return Err(Error::Invalid(format!(
                        "the grsc of BNSH {} declares {size} bytes of code but the block ends first (truncated file?)",
                        i + 1
                    )));
                }
                Ok(&d[b.offset..b.end])
            })
            .collect(),
        Some(Kind::Sharcb) => Ok(vec![sharcb_binary(d).map_or(d, |(a, e)| &d[a..e])]),
        None => Err(Error::Format("not a BFSHA or SHARCB file")),
    }
}

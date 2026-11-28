//! Structural analysis of NDVE model files (`Movie/Ndve/*.dat`).
//!
//! ```text
//! +0x00 'NDVE'  +0x04 u16 version  +0x06 u16 header size
//! +0x0C u32 size of section A  +0x10 u32 size of section B
//! +0x1C f32, +0x24 f32
//! +0x28 section A: 'NDSR' directory, a dense 1 MiB body and a tail of
//!       fp16 bias vectors
//!       section B: chained segments. Each one starts with a table
//!       {u32 count, version, table bytes, first offset} + count rows
//!       {offset, size, skip, flag} relative to the table; the segment
//!       holds its fp16 weight stream at [+0xA0, +0x3C320), a 0xA0 byte
//!       dictionary and one blob per layer. A blob is a 0x130 byte header
//!       (magic 0x98761234) followed by a zstd-compressed SPIR-V module;
//!       the `skip` bytes after it are an NVN2 command buffer
//! end   u32 footer '1ALR'
//! ```
//!
//! The network is a U-Net video filter: nine compute layers per segment
//! plus two colour converters (see [`LAYERS`]).

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};
use crate::nvn2::{self, Class};
use crate::spirv;

pub const BLOB_MAGIC: &[u8; 4] = b"\x34\x12\x76\x98";
pub const BLOB_HEADER: usize = 0x130;
const SECTION_A: usize = 0x28;
const FOOTER: u32 = 0x524C_4131;

/// Weight stream of a segment and where the NVN2 command buffers point
/// into it (offsets relative to the stream).
const STREAM_VA_BASE: u32 = 0xE0000;
const STREAM_SIZE: u32 = 0x3C280;
const STREAM_ZONES: [(u32, u32, &str); 11] = [
    (0x0000, 0x2200, "pre-L0"),
    (0x2200, 0x6200, "pre-L0 (dictionary/tails)"),
    (0x6200, 0x77E0, "L0"),
    (0x77E0, 0xA200, "L0→L1"),
    (0xA200, 0xB7E0, "L1"),
    (0xB7E0, 0xE200, "L1→L3"),
    (0xE200, 0x12DE0, "L3"),
    (0x12DE0, 0x1E200, "L3→L5"),
    (0x1E200, 0x30400, "L5"),
    (0x30400, 0x39C00, "post-L5 (second tensor population)"),
    (0x39C00, 0x3C280, "bias-like"),
];
const QMD_VA_BASE: u32 = 0xD040;
const QMD_END: u32 = 0xD1C0;

/// Weight bindings verified on the OoT model: offset in the stream and
/// span in 16-byte elements.
pub const WEIGHT_BINDINGS: [(&str, u32, u32); 4] = [
    ("L0", 0x6200, 350),
    ("L1", 0xA200, 350),
    ("L3", 0xE200, 1214),
    ("L5", 0x1E200, 4640),
];

/// SPIR-V constants that are `W×H/16` of a layer grid, mapped to the
/// side of the equivalent square (used as resolution context).
const AREA_TO_SIDE: [(u32, u32); 6] = [
    (2025, 45),
    (3600, 60),
    (8100, 90),
    (14400, 120),
    (32400, 180),
    (57600, 240),
];

pub struct Layer {
    pub name: &'static str,
    pub kind: &'static str,
    pub kernel: &'static str,
    pub stride: &'static str,
    pub channels: &'static str,
    pub resolution: &'static str,
    pub workgroup: (u32, u32),
    pub role: &'static str,
}

/// The nine layers of a segment, in execution order (= table order),
/// as read from the SPIR-V modules; resolutions are for the first segment
/// (the second one in parentheses).
pub const LAYERS: [Layer; 9] = [
    Layer {
        name: "L0",
        kind: "conv",
        kernel: "3×3",
        stride: "2",
        channels: "16×16",
        resolution: "960×540 (1280×720)",
        workgroup: (32, 1),
        role: "input: space-to-depth of the RGBA frame",
    },
    Layer {
        name: "L1",
        kind: "conv",
        kernel: "3×3",
        stride: "1",
        channels: "16×16",
        resolution: "960×540 (1280×720)",
        workgroup: (32, 1),
        role: "",
    },
    Layer {
        name: "P23",
        kind: "conv",
        kernel: "2×2",
        stride: "2",
        channels: "16×16",
        resolution: "960×540→480×270",
        workgroup: (32, 2),
        role: "downsample",
    },
    Layer {
        name: "L3",
        kind: "conv",
        kernel: "3×3",
        stride: "1",
        channels: "32×32",
        resolution: "480×270 (640×360)",
        workgroup: (32, 1),
        role: "",
    },
    Layer {
        name: "P45",
        kind: "conv",
        kernel: "2×2",
        stride: "2",
        channels: "32×32",
        resolution: "480×270→240×135",
        workgroup: (32, 4),
        role: "downsample",
    },
    Layer {
        name: "L5",
        kind: "conv",
        kernel: "3×3",
        stride: "1",
        channels: "64×64",
        resolution: "240×135 (320×180)",
        workgroup: (32, 4),
        role: "bottleneck",
    },
    Layer {
        name: "P67",
        kind: "convT",
        kernel: "2×2",
        stride: "1/2",
        channels: "64→32",
        resolution: "240×135→480×270",
        workgroup: (32, 2),
        role: "upsample",
    },
    Layer {
        name: "P7",
        kind: "convT",
        kernel: "2×2",
        stride: "1/2",
        channels: "32→16",
        resolution: "480×270→960×540",
        workgroup: (32, 1),
        role: "upsample",
    },
    Layer {
        name: "L8",
        kind: "conv",
        kernel: "3×3",
        stride: "1",
        channels: "16×16",
        resolution: "960×540 (1280×720)",
        workgroup: (32, 1),
        role: "output, with the skip connection from L1",
    },
];

fn u16_at(d: &[u8], o: usize) -> u16 {
    d.get(o..o + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn f32_at(d: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(d, o))
}

fn round(x: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (x * k).round() / k
}

fn hex(v: impl Into<u64>) -> String {
    format!("{:#x}", v.into())
}

fn find(d: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    d.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

fn fp16(buf: &[u8], n: usize) -> Vec<f64> {
    buf.chunks_exact(2)
        .take(n)
        .map(|c| crate::fmdl::f16(u16::from_le_bytes([c[0], c[1]])))
        .collect()
}

fn mean_sd(fin: &[f64]) -> (f64, f64) {
    let mean = fin.iter().sum::<f64>() / fin.len() as f64;
    let var = fin.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / fin.len() as f64;
    (mean, var.sqrt())
}

/// fp16 statistics of a sample: mean, deviation, peak, NaN share and the
/// shape of the distribution.
fn fp16_stats(buf: &[u8], n: usize) -> Value {
    let vals = fp16(buf, n);
    let fin: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    if fin.is_empty() {
        return json!({"n": vals.len(), "nan_pct": 100.0});
    }
    let (mean, sd) = mean_sd(&fin);
    let pct = |f: &dyn Fn(f64) -> bool| {
        round(
            100.0 * fin.iter().filter(|&&v| f(v)).count() as f64 / fin.len() as f64,
            1,
        )
    };
    json!({
        "n": vals.len(),
        "mean": round(mean, 5),
        "sd": round(sd, 5),
        "max_abs": round(fin.iter().fold(0f64, |m, v| m.max(v.abs())), 4),
        "nan_pct": round(100.0 * (1.0 - fin.len() as f64 / vals.len() as f64), 2),
        "zero_pct": pct(&|v| v == 0.0),
        "below_0_25_pct": pct(&|v| v.abs() < 0.25),
        "at_least_2_pct": pct(&|v| v.abs() >= 2.0),
    })
}

fn entropy(block: &[u8]) -> f64 {
    let mut hist = [0usize; 256];
    for &b in block {
        hist[b as usize] += 1;
    }
    let n = block.len() as f64;
    -hist
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| c as f64 / n * (c as f64 / n).log2())
        .sum::<f64>()
}

fn records(d: &[u8], off: usize, size: usize) -> Vec<(u16, u16, u32)> {
    (0..size / 8)
        .map(|i| off + 8 * i)
        .map(|o| (u16_at(d, o), u16_at(d, o + 2), u32_at(d, o + 4)))
        .collect()
}

fn zone(off: u32) -> Option<&'static str> {
    STREAM_ZONES
        .iter()
        .find(|z| z.0 <= off && off < z.1)
        .map(|z| z.2)
}

/// Counts in first-seen order, most frequent first (ties keep that order).
fn most_common(ops: impl Iterator<Item = u16>) -> Vec<(u16, usize)> {
    let mut order: Vec<(u16, usize)> = Vec::new();
    let mut at: HashMap<u16, usize> = HashMap::new();
    for op in ops {
        match at.get(&op) {
            Some(&i) => order[i].1 += 1,
            None => {
                at.insert(op, order.len());
                order.push((op, 1));
            }
        }
    }
    order.sort_by_key(|e| std::cmp::Reverse(e.1));
    order
}

fn class_counts(recs: &[(u16, u16, u32)]) -> (Map<String, Value>, f64) {
    let mut counts: BTreeMap<Class, usize> = BTreeMap::new();
    for &(op, a, p) in recs {
        *counts.entry(nvn2::classify(op, a, p).0).or_default() += 1;
    }
    let unknown = counts.get(&Class::Unknown).copied().unwrap_or(0);
    let coverage = if recs.is_empty() {
        0.0
    } else {
        round(100.0 * (recs.len() - unknown) as f64 / recs.len() as f64, 2)
    };
    (
        counts
            .into_iter()
            .map(|(c, n)| (c.as_str().to_string(), json!(n)))
            .collect(),
        coverage,
    )
}

/// Sublists opened by `0x7919 id` and closed by `0x7918`.
fn sublists(recs: &[(u16, u16, u32)]) -> Vec<Value> {
    let mut out = Vec::new();
    let (mut n, mut id, mut open) = (0usize, None, false);
    for &(op, a, _) in recs {
        match op {
            0x7919 => {
                if open && n > 0 {
                    out.push((id, n));
                }
                (n, id, open) = (0, Some(a), true);
            }
            0x7918 => {
                out.push((id, n));
                (n, id, open) = (0, None, false);
            }
            _ => n += 1,
        }
    }
    if n > 0 {
        out.push((id, n));
    }
    out.into_iter()
        .filter_map(|(id, n)| id.map(|id| json!({"id": id, "n": n})))
        .collect()
}

/// Summary of an NVN2 command buffer: classes, sublists and the
/// addresses it references (weight stream zones, dispatch table entries,
/// runtime pools).
fn command_buffer(recs: &[(u16, u16, u32)], top: usize) -> Value {
    let (classes, coverage) = class_counts(recs);
    let (mut zones, mut qmds, mut pools) = (Vec::new(), Vec::new(), Vec::new());
    for &(_, _, p) in recs {
        if (STREAM_VA_BASE..STREAM_VA_BASE + STREAM_SIZE).contains(&p) {
            if let Some(z) = zone(p - STREAM_VA_BASE) {
                if !zones.contains(&z) {
                    zones.push(z);
                }
            }
        }
        if (QMD_VA_BASE..QMD_END).contains(&p) && (p - QMD_VA_BASE).is_multiple_of(0x40) {
            qmds.push(hex(p));
        }
        if p >= 0x40_0000 {
            let r = format!("{}+", hex(p & 0xFFF0_0000));
            if !pools.contains(&r) {
                pools.push(r);
            }
        }
    }
    let ops = most_common(recs.iter().map(|r| r.0));
    json!({
        "records": recs.len(),
        "terminators": recs.iter().filter(|r| r.0 == 0x7918).count(),
        "coverage": coverage,
        "classes": classes,
        "sublists": sublists(recs),
        "distinct_ops": ops.len(),
        "top_ops": ops.iter().take(top).map(|&(op, n)| json!([hex(op), n, nvn2::classify(op, 0, 0).1])).collect::<Vec<_>>(),
        "stream_zones": zones,
        "dispatch_entries": qmds,
        "runtime_pools": pools,
    })
}

fn gap_summary(recs: &[(u16, u16, u32)]) -> Value {
    let mut v = command_buffer(recs, 4);
    let mut offsets: Vec<u32> = recs
        .iter()
        .filter(|&&(op, a, p)| op == 0xF000 && a == 0x21 && p % 0x200 == 0 && 0 < p && p < 0x40000)
        .map(|r| r.2)
        .collect();
    offsets.sort();
    offsets.dedup();
    v["weight_offsets"] = json!(offsets.into_iter().map(hex).collect::<Vec<_>>());
    v["va_params"] = json!(recs
        .iter()
        .filter(|r| (0x0300_0000..=0x0500_0000).contains(&r.2))
        .count());
    v
}

#[derive(Debug, Clone)]
pub struct Blob {
    /// Offset in section B.
    pub offset: usize,
    pub file_offset: usize,
    pub size: usize,
    pub skip: usize,
    pub payload: Option<Vec<u8>>,
    pub error: Option<String>,
}

fn decompress(d: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let mut dec = zstd::stream::read::Decoder::new(d)
        .map_err(|e| e.to_string())?
        .single_frame();
    let mut out = Vec::new();
    (&mut dec)
        .take(1 << 25)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Every blob of section B, with its SPIR-V payload decompressed.
pub fn blobs(d: &[u8]) -> Result<Vec<Blob>> {
    let b0 = section_b(d)?;
    let mut out = Vec::new();
    let mut at = find(d, BLOB_MAGIC, b0);
    while let Some(i) = at {
        let size = u32_at(d, i + 0x30) as usize;
        let body = &d[(i + BLOB_HEADER).min(d.len())..(i + size.max(BLOB_HEADER + 1)).min(d.len())];
        let (payload, error) = match decompress(body) {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(e)),
        };
        out.push(Blob {
            offset: i - b0,
            file_offset: i,
            size,
            skip: u32_at(d, i + 0x40) as usize,
            payload,
            error,
        });
        at = find(d, BLOB_MAGIC, i + 1);
    }
    Ok(out)
}

fn section_b(d: &[u8]) -> Result<usize> {
    if d.get(..4) != Some(b"NDVE") {
        return Err(Error::Format("not an NDVE file"));
    }
    let (sa, sb) = (u32_at(d, 0xC) as usize, u32_at(d, 0x10) as usize);
    if SECTION_A + sa + sb != d.len() {
        return Err(Error::Invalid(format!(
            "size {} is not 40 + {sa} + {sb}: truncated section or unknown layout (version {})",
            d.len(),
            u16_at(d, 4)
        )));
    }
    Ok(SECTION_A + sa)
}

fn spirv_info(payload: &[u8]) -> Result<Value> {
    let m = spirv::parse(payload)?;
    let mut entries = Vec::new();
    if let Some((model, _, name)) = &m.entry {
        let stage = match model {
            0 => "Vertex".to_string(),
            4 => "Fragment".into(),
            5 => "GLCompute".into(),
            6 => "Kernel".into(),
            n => n.to_string(),
        };
        entries.push(format!("{stage}:{name}"));
    }
    let mut bindings = Map::new();
    for v in m.interface() {
        if v.storage != "Input" {
            let key = if v.name.is_empty() {
                format!(
                    "binding{}",
                    v.binding.map_or("None".into(), |b| b.to_string())
                )
            } else {
                v.name
            };
            bindings.insert(
                key,
                json!({"set": v.set, "binding": v.binding, "storage": v.storage, "type": v.ty}),
            );
        }
    }
    let mut out = json!({
        "version": format!("{}.{}", m.version.0, m.version.1),
        "generator": format!("0x{:08X}", m.generator),
        "bound": m.bound,
        "entries": entries,
        "local_size": m.local_size(),
        "bindings": bindings,
    });
    if let Some(w) = spirv::weight_layer(&m) {
        out["weight_layer"] = w;
    }
    let mut areas: Vec<u32> = m
        .constants
        .values()
        .map(|c| c.1)
        .filter(|v| AREA_TO_SIDE.iter().any(|a| a.0 == *v))
        .collect();
    areas.sort();
    areas.dedup();
    if !areas.is_empty() {
        out["areas"] = json!(areas
            .iter()
            .map(|a| AREA_TO_SIDE.iter().find(|x| x.0 == *a).unwrap().1)
            .collect::<Vec<_>>());
    }
    Ok(out)
}

fn ndsr(d: &[u8], b0: usize) -> Value {
    let a0 = SECTION_A;
    if d.get(a0..a0 + 4) != Some(b"NDSR") {
        return json!({"magic": null});
    }
    let mut pairs = Vec::new();
    let mut o = a0 + 4;
    while o < a0 + 0x60 {
        let (off, size) = (u32_at(d, o) as usize, u32_at(d, o + 4) as usize);
        if b0.saturating_sub(0x10000) < off && off < b0 && 0 < size && size < 0x20000 {
            pairs.push(json!({"off": off, "size": size}));
        }
        o += 8;
    }
    json!({"magic": "NDSR", "bias_candidates": pairs})
}

fn segments(d: &[u8], b0: usize) -> Vec<Value> {
    let end = d.len() - b0;
    let mut out = Vec::new();
    let mut seen = Vec::new();
    let mut pos = 0usize;
    while pos + 0xA0 < end && !seen.contains(&pos) {
        seen.push(pos);
        let t = b0 + pos;
        let (count, ver, tbytes, first) = (
            u32_at(d, t) as usize,
            u32_at(d, t + 4),
            u32_at(d, t + 8) as usize,
            u32_at(d, t + 12) as usize,
        );
        if !(0 < count
            && count <= 64
            && 0 < ver
            && ver < 0x100
            && tbytes == 16 * (count + 1)
            && 0 < first
            && first < end)
        {
            break;
        }
        let mut frames: Vec<(usize, usize, usize)> = Vec::new();
        for i in 0..count {
            let r = t + 16 + 16 * i;
            let (off, size, skip) = (
                u32_at(d, r) as usize,
                u32_at(d, r + 4) as usize,
                u32_at(d, r + 8) as usize,
            );
            let fo = t + off;
            let chained = frames.last().is_none_or(|p| off == p.0 + p.1 + p.2);
            if d.get(fo..fo + 4) != Some(BLOB_MAGIC) || size == 0 || size > 0x20000 || !chained {
                break;
            }
            frames.push((off, size, skip));
        }
        if frames.len() < 2 || frames.len() < count {
            break;
        }
        let mut seg = json!({
            "off": pos, "count": count, "version": ver, "table_bytes": tbytes, "first_off": first,
            "frames": frames.iter().map(|f| json!({"off": f.0, "size": f.1, "skip": f.2})).collect::<Vec<_>>(),
        });
        let (st0, st1) = (pos + 0xA0, pos + 0x3C320);
        if st1 <= end {
            let mut w = json!({"off": st0, "size": st1 - st0, "dict_off": st1, "dict_size": 0xA0});
            let vals = fp16(&d[b0 + st0..b0 + st1], 4096);
            let fin: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
            if !fin.is_empty() {
                let (mean, sd) = mean_sd(&fin);
                w["fp16_sample"] = json!({
                    "n": vals.len(), "mean": round(mean, 5), "sd": round(sd, 5),
                    "max_abs": round(fin.iter().fold(0f64, |m, v| m.max(v.abs())), 4),
                    "nan_pct": round(100.0 * (1.0 - fin.len() as f64 / vals.len() as f64), 2),
                });
            }
            seg["weights"] = w;
        }
        out.push(seg);
        let last = frames.last().unwrap();
        pos += last.0 + last.1 + last.2;
    }
    out
}

/// Map of section A by the entropy of 0x200 byte blocks: the longest
/// dense run (H > 7), the medium tail and the near-zero tail holding the
/// bias vectors the NDSR directory points to.
fn section_a(d: &[u8], sa: usize, ndsr: &Value) -> Value {
    let a = &d[SECTION_A..SECTION_A + sa];
    let blocks = a.len().saturating_sub(0x400) / 0x200;
    let hs: Vec<(usize, f64)> = (0..blocks)
        .map(|i| 0x200 + i * 0x200)
        .map(|o| (o, entropy(&a[o..o + 0x200])))
        .collect();
    let mut dense_end = 0x200;
    let mut run = None;
    for item in hs.iter().copied().map(Some).chain([None]) {
        match item {
            Some((o, h)) if h > 7.0 => {
                run.get_or_insert(o);
            }
            _ => {
                if let Some(start) = run.take() {
                    let o = item.map_or(0x200 + blocks * 0x200, |x| x.0);
                    if o - start > dense_end - 0x200 {
                        dense_end = o;
                    }
                }
            }
        }
    }
    let zero_start = hs
        .iter()
        .find(|&&(o, h)| o >= dense_end && h <= 2.0)
        .map(|x| x.0);
    let body = &a[0x200..dense_end];
    let mut out = json!({
        "dense_body": {
            "off_a": 0x200,
            "size": dense_end - 0x200,
            "is_1mib": ((dense_end - 0x200) as i64 - (1 << 20)).abs() <= 0x400,
            "entropy_sample": round(entropy(&body[..body.len().min(65536)]), 3),
            "fp16": fp16_stats(&body[..body.len().min(16384)], 4096),
        },
    });
    if let Some(z) = zero_start.filter(|&z| z != 0) {
        out["medium_tail"] = json!({"off_a": dense_end, "size": z - dense_end});
        out["zero_tail"] = json!({"off_a": z, "size": sa - z});
    }
    let vectors: Vec<Value> = ndsr["bias_candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| {
            let (off, size) = (
                x["off"].as_u64().unwrap() as usize,
                x["size"].as_u64().unwrap() as usize,
            );
            let mut v = fp16_stats(&d[off..(off + size).min(d.len())], 4096);
            v["off"] = json!(off);
            v["size"] = json!(size);
            v
        })
        .collect();
    out["ndsr_vectors"] = json!(vectors);
    out
}

/// The four records before the footer chain the last mini-segment:
/// `(0x2A,0,off1) (size1,0,0x2B) (lo2,hi2,size2) (lo_end,hi_end,footer)`.
fn closing_chain(d: &[u8], b0: usize, sb: usize) -> Option<Value> {
    if sb < 0x28 {
        return None;
    }
    let r = records(d, b0 + sb - 0x20, 0x20);
    let [(op1, _, p1), (op2, _, p2), (op3, a3, p3), (op4, a4, p4)] = r[..] else {
        return None;
    };
    let (off1, off2) = (p1, (u32::from(a3) << 16) | u32::from(op3));
    let end = (u32::from(a4) << 16) | u32::from(op4);
    if !(op1 == 0x2A && p2 == 0x2B && u32::from(op2) + off1 == off2 && p3 + off2 == end) {
        return None;
    }
    Some(json!({
        "entries": [{"id": op1, "off": off1, "size": op2}, {"id": p2, "off": off2, "size": p3}],
        "end": end,
        "footer": hex(p4),
    }))
}

/// Matches the blobs of each nine-layer segment against [`LAYERS`]:
/// work group size, and a weight formula for the `L` layers (the `P`
/// layers read their weights inline, one load per thread).
fn architecture(segs: &[Value], blob_info: &[(usize, Value)]) -> Value {
    let mut layers = Vec::new();
    let mut coherent = true;
    for (si, seg) in segs.iter().enumerate() {
        let frames = seg["frames"].as_array().unwrap();
        if frames.len() != LAYERS.len() {
            continue;
        }
        let p = seg["off"].as_u64().unwrap() as usize;
        let first = p + frames[0]["off"].as_u64().unwrap() as usize;
        let last = frames.last().unwrap();
        let last_end =
            p + (last["off"].as_u64().unwrap() + last["size"].as_u64().unwrap()) as usize;
        let mine: Vec<&(usize, Value)> = blob_info
            .iter()
            .filter(|b| first <= b.0 && b.0 < last_end)
            .collect();
        for (li, l) in LAYERS.iter().enumerate() {
            let (off, sp) = mine
                .get(li)
                .map_or((None, &Value::Null), |b| (Some(b.0), &b.1));
            let wg = (sp["local_size"][0].as_u64(), sp["local_size"][1].as_u64());
            let wl = &sp["weight_layer"];
            let ok = wg == (Some(l.workgroup.0.into()), Some(l.workgroup.1.into()))
                && (!l.name.starts_with('L') || !wl.is_null());
            coherent &= ok;
            layers.push(json!({
                "segment": si + 1, "blob": off, "name": l.name, "kind": l.kind, "kernel": l.kernel,
                "stride": l.stride, "channels": l.channels, "resolution": l.resolution,
                "workgroup": format!("{}×{}", l.workgroup.0, l.workgroup.1), "role": l.role,
                "weight_elems": wl["elems"], "weight_bytes": wl["bytes"], "coherent": ok,
            }));
        }
    }
    json!({
        "summary": "U-Net video filter: 9 compute layers per segment (ReLU, fp16 weights, one out×in matrix per kernel tap) plus YUV→RGB and RGB→YUV converters",
        "layers": layers,
        "coherent": coherent,
    })
}

/// The whole structural report of an NDVE file.
pub fn parse(d: &[u8]) -> Result<Value> {
    let b0 = section_b(d)?;
    let (sa, sb) = (u32_at(d, 0xC) as usize, u32_at(d, 0x10) as usize);
    let ndsr = ndsr(d, b0);
    let mut segs = segments(d, b0);
    let blobs = blobs(d)?;

    let mut blob_info = Vec::new();
    let blob_json: Vec<Value> = blobs
        .iter()
        .map(|b| {
            let h = &d[b.file_offset..(b.file_offset + BLOB_HEADER).min(d.len())];
            let mut v = json!({
                "off": b.offset, "file_off": b.file_offset, "size": b.size, "skip": b.skip,
                "hash8": h.get(0x20..0x28).map(hex_bytes), "var8": h.get(0x28..0x30).map(hex_bytes),
                "const1": u32_at(h, 4), "const2": u32_at(h, 8),
            });
            match (&b.payload, &b.error) {
                (Some(p), _) => {
                    v["payload_size"] = json!(p.len());
                    v["codec"] = json!("zstd");
                    if p.len() >= 20 && u32_at(p, 0) == spirv::MAGIC {
                        match spirv_info(p) {
                            Ok(s) => {
                                blob_info.push((b.offset, s.clone()));
                                v["spirv"] = s;
                            }
                            Err(e) => v["codec"] = json!(format!("zstd-error: {e}")),
                        }
                    }
                }
                (None, e) => {
                    v["codec"] = json!(format!("zstd-error: {}", e.as_deref().unwrap_or("?")))
                }
            }
            v
        })
        .collect();

    // Resolution of each segment (from the areas of its blobs) and its gaps
    // read as NVN2 command buffers.
    let mut all = Vec::new();
    for seg in &mut segs {
        let p = seg["off"].as_u64().unwrap() as usize;
        let frames: Vec<(usize, usize, usize)> = seg["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["off"].as_u64().unwrap() as usize,
                    f["size"].as_u64().unwrap() as usize,
                    f["skip"].as_u64().unwrap() as usize,
                )
            })
            .collect();
        let (first, last) = (p + frames[0].0, frames.last().unwrap());
        let last_end = p + last.0 + last.1;
        let mut sides: Vec<u64> = blob_info
            .iter()
            .filter(|b| first <= b.0 && b.0 < last_end)
            .flat_map(|b| b.1["areas"].as_array().cloned().unwrap_or_default())
            .filter_map(|v| v.as_u64())
            .collect();
        sides.sort();
        sides.dedup();
        seg["resolution"] = json!({"output": sides.last(), "scales": sides});
        let gaps: Vec<Value> = frames
            .iter()
            .map(|f| {
                let recs = records(d, b0 + p + f.0 + f.1, f.2);
                let s = gap_summary(&recs);
                all.extend(recs);
                s
            })
            .collect();
        seg["gaps"] = json!(gaps);
    }

    let mut out = json!({
        "version": u16_at(d, 4),
        "header_size": u16_at(d, 6),
        "section_a_size": sa,
        "section_b_size": sb,
        "size": d.len(),
        "floats": [round(f32_at(d, 0x1C).into(), 4), round(f32_at(d, 0x24).into(), 4)],
        "ndsr": ndsr,
        "segments": segs,
        "blobs": blob_json,
        "footer": u32_at(d, d.len() - 4),
        "footer_ok": u32_at(d, d.len() - 4) == FOOTER,
    });
    if !all.is_empty() {
        let (classes, coverage) = class_counts(&all);
        let mut distinct: Vec<u16> = all.iter().map(|r| r.0).collect();
        distinct.sort();
        distinct.dedup();
        let mut nv = json!({"records": all.len(), "distinct_ops": distinct.len(), "coverage": coverage, "classes": classes});
        // The command buffer after the last blob closes section B.
        if let Some(last) = blobs.last() {
            let start = last.offset + last.size;
            let recs = records(
                d,
                b0 + start,
                last.skip.min(d.len().saturating_sub(b0 + start)),
            );
            if !recs.is_empty() {
                nv["closing_buffer"] = command_buffer(&recs, 6);
            }
        }
        if let Some(c) = closing_chain(d, b0, sb) {
            nv["closing_chain"] = c;
        }
        out["nvn2"] = nv;
    }
    out["section_a"] = section_a(d, sa, &out["ndsr"]);
    let mut wb = Map::new();
    for (name, off, elems) in WEIGHT_BINDINGS {
        wb.insert(name.into(), json!({"off": off, "elems": elems}));
    }
    if let [s1, s2, ..] = &out["segments"].as_array().unwrap()[..] {
        let (o1, o2) = (s1["weights"]["off"].as_u64(), s2["weights"]["off"].as_u64());
        let n = s1["weights"]["size"].as_u64();
        if let (Some(o1), Some(o2), Some(n)) = (o1, o2, n) {
            let (o1, o2, n) = (b0 + o1 as usize, b0 + o2 as usize, n as usize);
            wb.insert(
                "identical_weights".into(),
                json!(d.get(o1..o1 + n) == d.get(o2..o2 + n)),
            );
        }
    }
    out["weight_bindings"] = Value::Object(wb);
    out["architecture"] = architecture(out["segments"].as_array().unwrap(), &blob_info);
    Ok(out)
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Text report of [`parse`].
pub fn render(info: &Value) -> String {
    let mut l = Vec::new();
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    l.push(format!(
        "NDVE v{}, {} bytes (40 + {} + {}), header floats {}",
        info["version"],
        info["size"],
        info["section_a_size"],
        info["section_b_size"],
        info["floats"]
    ));
    let segs = info["segments"].as_array().cloned().unwrap_or_default();
    l.push(format!("{} segments", segs.len()));
    for (i, s) in segs.iter().enumerate() {
        let res = &s["resolution"];
        let res = match res["output"].as_u64() {
            Some(o) => format!(", resolution context {o} (scales {})", res["scales"]),
            None => String::new(),
        };
        l.push(format!(
            "  {}: B+0x{:X}, {} layers{res}",
            i + 1,
            n(&s["off"]),
            s["count"]
        ));
        if let Some(st) = s["weights"]["fp16_sample"].as_object() {
            l.push(format!(
                "     weights: {} bytes at B+0x{:X}; mean {}, sd {}, max |w| {}",
                s["weights"]["size"],
                n(&s["weights"]["off"]),
                st["mean"],
                st["sd"],
                st["max_abs"]
            ));
        }
        let gaps = s["gaps"].as_array().cloned().unwrap_or_default();
        if !gaps.is_empty() {
            let g: Vec<String> = gaps
                .iter()
                .map(|g| format!("{}/{}%", g["records"], g["coverage"]))
                .collect();
            l.push(format!(
                "     command buffers (records/known): {}",
                g.join(" ")
            ));
        }
    }
    let blobs = info["blobs"].as_array().cloned().unwrap_or_default();
    let nspv = blobs.iter().filter(|b| !b["spirv"].is_null()).count();
    l.push(format!("{} blobs, {nspv} SPIR-V", blobs.len()));
    for b in &blobs {
        let sp = &b["spirv"];
        let mut s = format!("  B+0x{:05X} 0x{:04X} bytes  ", n(&b["off"]), n(&b["size"]));
        if sp.is_null() {
            s += b["codec"].as_str().unwrap_or("?");
        } else {
            s += &format!(
                "SPIR-V {} bound {}",
                sp["version"].as_str().unwrap_or(""),
                sp["bound"]
            );
            if let Some(ls) = sp["local_size"].as_array() {
                s += &format!(", wg {}×{}×{}", ls[0], ls[1], ls[2]);
            }
            if let Some(w) = sp["weight_layer"].as_object() {
                s += &format!(
                    ", {} weight bytes: {}",
                    w["bytes"],
                    w["index"].as_str().unwrap_or("")
                );
            }
        }
        l.push(s);
    }
    if let Some(nv) = info["nvn2"].as_object() {
        let classes: Vec<String> = nv["classes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        l.push(format!(
            "NVN2: {} records, {} distinct ops, {}% known ({})",
            nv["records"],
            nv["distinct_ops"],
            nv["coverage"],
            classes.join(", ")
        ));
        if let Some(c) = nv.get("closing_chain") {
            let e: Vec<String> = c["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    format!(
                        "id 0x{:X} at 0x{:X} (0x{:X} bytes)",
                        n(&e["id"]),
                        n(&e["off"]),
                        n(&e["size"])
                    )
                })
                .collect();
            l.push(format!(
                "  closing chain: {} -> end 0x{:X}",
                e.join(" -> "),
                n(&c["end"])
            ));
        }
    }
    let d = &info["section_a"]["dense_body"];
    l.push(format!(
        "section A: dense body {} bytes at A+0x200 (entropy {}), {} NDSR bias vectors",
        d["size"],
        d["entropy_sample"],
        info["section_a"]["ndsr_vectors"]
            .as_array()
            .map_or(0, Vec::len)
    ));
    if let Some(same) = info["weight_bindings"]["identical_weights"].as_bool() {
        l.push(format!(
            "weights of segments 1 and 2: {}",
            if same { "identical" } else { "different" }
        ));
    }
    let a = &info["architecture"];
    l.push(format!(
        "architecture: {}",
        a["summary"].as_str().unwrap_or("")
    ));
    for c in a["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["segment"] == 1)
    {
        l.push(format!(
            "  {:<4} {:<5} k{} s{:<3} {:<6} {:<20} wg {:<5} {}",
            c["name"].as_str().unwrap_or(""),
            c["kind"].as_str().unwrap_or(""),
            c["kernel"].as_str().unwrap_or(""),
            c["stride"].as_str().unwrap_or(""),
            c["channels"].as_str().unwrap_or(""),
            c["resolution"].as_str().unwrap_or(""),
            c["workgroup"].as_str().unwrap_or(""),
            c["role"].as_str().unwrap_or("")
        ));
    }
    l.push(format!(
        "  matches the SPIR-V modules: {}",
        if a["coherent"].as_bool() == Some(true) {
            "yes"
        } else {
            "no"
        }
    ));
    l.push(format!(
        "footer 0x{:08X}{}",
        n(&info["footer"]),
        if info["footer_ok"].as_bool() == Some(true) {
            " (ok)"
        } else {
            ""
        }
    ));
    l.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../nx2-extractor/tests/data/Ndve-Nvn2-vid_seq5.dat"
    );

    #[test]
    fn rejects_other_files() {
        assert!(parse(b"BNSH\0\0\0\0").is_err());
    }

    #[test]
    fn oot_model() {
        let Ok(d) = std::fs::read(MODEL) else { return };
        let info = parse(&d).unwrap();
        assert_eq!(info["segments"].as_array().unwrap().len(), 2);
        assert_eq!(info["blobs"].as_array().unwrap().len(), 20);
        assert_eq!(info["nvn2"]["coverage"], 100.0);
        assert_eq!(info["architecture"]["coherent"], true);
        let l0 = &info["blobs"][0]["spirv"]["weight_layer"];
        assert_eq!(l0["elems"], 350);
    }
}

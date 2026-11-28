//! Material animations (FMAA) in Switch 2 BFRES files: animated shader
//! parameters (colours, scalars, UV scroll) and texture patterns (eye
//! blinks, mouth shapes, flipbooks).
//!
//! Layout, reverse engineered on OoT (all pointers absolute u64):
//!
//! ```text
//! BFRES +0x68 FMAA array (0x70 bytes each), +0xE4 u16 FMAA count
//! FMAA  +0x04 u32 flags (0x4 looping), +0x08 name, +0x28 materials,
//!       +0x38 texture names, +0x58 u32 frame count,
//!       +0x62 u16 material count, +0x64 u16 curve count,
//!       +0x6C u16 texture count
//! material (0x40) +0x00 name, +0x08 parameters, +0x10 texture patterns,
//!       +0x18 curves (FSKA format), +0x20 constants,
//!       +0x2A u16 first pattern curve, +0x32 u16 parameter count,
//!       +0x34 u16 pattern count, +0x36 u16 constant count,
//!       +0x38 u16 curve count
//! parameter (0x18) +0x00 u64 name hash (OoT) or name offset (MKW),
//!       +0x08 u16 first curve,
//!       +0x0A u16 float curves, +0x0C u16 int curves,
//!       +0x0E u16 first constant, +0x10 u16 constants
//! pattern (0x10) +0x00 sampler name, +0x08 u16 curve, +0x0A u16 constant
//! constant (8) u32 byte offset in the value, f32 (or u32 index) value
//! ```
//! Curve targets are byte offsets in the parameter (4 per component).

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::fmdl::param;
use crate::fska::{curve, Curve};

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}
fn ptr(d: &[u8], o: usize) -> usize {
    u64_at(d, o).unwrap_or(0) as usize
}
fn name(d: &[u8], o: usize) -> Option<String> {
    let len = u16_at(d, o)? as usize;
    d.get(o + 2..o + 2 + len)
        .map(|b| String::from_utf8_lossy(b).into_owned())
}

#[derive(Debug, Clone)]
pub struct ParamAnim {
    pub hash: u64,
    /// The name, when the file stores it instead of a hash.
    pub name: Option<String>,
    /// Curves for the components, `target / 4` is the component.
    pub curves: Vec<Curve>,
    /// Components held at a fixed value: (component, value).
    pub constants: Vec<(u32, f32)>,
}

#[derive(Debug, Clone)]
pub struct PatternAnim {
    /// Sampler name in the material (`_a0` albedo, …).
    pub sampler: String,
    /// Keys whose values index [`MaterialAnim::textures`].
    pub curve: Option<Curve>,
    /// Texture index when the pattern is constant.
    pub constant: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct MaterialTrack {
    pub material: String,
    pub params: Vec<ParamAnim>,
    pub patterns: Vec<PatternAnim>,
}

#[derive(Debug, Clone)]
pub struct MaterialAnim {
    pub name: String,
    pub frames: u32,
    pub looping: bool,
    pub textures: Vec<String>,
    pub materials: Vec<MaterialTrack>,
}

pub fn has_material_anims(data: &[u8]) -> bool {
    data.starts_with(b"FRES") && u16_at(data, 0xE4).unwrap_or(0) > 0 && {
        let p = ptr(data, 0x68);
        data.get(p..p + 4) == Some(b"FMAA")
    }
}

fn truncated(offset: usize, d: &[u8]) -> Error {
    Error::Truncated {
        offset,
        len: d.len(),
    }
}

fn material(d: &[u8], p: usize) -> Result<MaterialTrack> {
    if p + 0x40 > d.len() {
        return Err(truncated(p, d));
    }
    let n = |o| u16_at(d, p + o).unwrap_or(0) as usize;
    let curves_at = ptr(d, p + 0x18);
    let curves = (0..n(0x38))
        .map(|c| curve(d, curves_at + 0x30 * c))
        .collect::<Result<Vec<_>>>()?;
    let consts_at = ptr(d, p + 0x20);
    let consts = (0..n(0x36))
        .map(|c| {
            let at = consts_at + 8 * c;
            Some((u32_at(d, at)?, u32_at(d, at + 4)?))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| truncated(consts_at, d))?;

    let params_at = ptr(d, p + 8);
    let mut params = Vec::new();
    for i in 0..n(0x32) {
        let q = params_at + 0x18 * i;
        let f = |o| u16_at(d, q + o).map(usize::from);
        let (Some(hash), Some(first), Some(floats), Some(ints), Some(c0), Some(nc)) =
            (u64_at(d, q), f(8), f(0xA), f(0xC), f(0xE), f(0x10))
        else {
            return Err(truncated(q, d));
        };
        // Hashes are far larger than any file; small values are offsets.
        let stored = (hash < d.len() as u64)
            .then(|| name(d, hash as usize))
            .flatten()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_graphic()));
        params.push(ParamAnim {
            hash,
            name: stored,
            curves: curves
                .get(first..first + floats + ints)
                .unwrap_or_default()
                .to_vec(),
            constants: consts
                .get(c0..c0 + nc)
                .unwrap_or_default()
                .iter()
                .map(|&(off, v)| (off / 4, f32::from_bits(v)))
                .collect(),
        });
    }

    let first_pattern_curve = n(0x2A);
    let pats_at = ptr(d, p + 0x10);
    let mut patterns = Vec::new();
    for i in 0..n(0x34) {
        let q = pats_at + 0x10 * i;
        let c = u16_at(d, q + 8).ok_or_else(|| truncated(q, d))?;
        let k = u16_at(d, q + 0xA).ok_or_else(|| truncated(q, d))?;
        patterns.push(PatternAnim {
            sampler: name(d, ptr(d, q)).unwrap_or_default(),
            curve: (c != 0xFFFF)
                .then(|| curves.get(first_pattern_curve + c as usize).cloned())
                .flatten(),
            constant: (k != 0xFFFF)
                .then(|| consts.get(k as usize).map(|c| c.1))
                .flatten(),
        });
    }
    Ok(MaterialTrack {
        material: name(d, ptr(d, p)).unwrap_or_default(),
        params,
        patterns,
    })
}

fn animation(d: &[u8], p: usize) -> Result<MaterialAnim> {
    let n = |o| u16_at(d, p + o).unwrap_or(0) as usize;
    let tex_at = ptr(d, p + 0x38);
    let textures = (0..n(0x6C))
        .map(|i| name(d, ptr(d, tex_at + 8 * i)).unwrap_or_default())
        .collect();
    let mats_at = ptr(d, p + 0x28);
    Ok(MaterialAnim {
        name: name(d, ptr(d, p + 8)).unwrap_or_else(|| format!("matanim@{p:#x}")),
        frames: u32_at(d, p + 0x58).unwrap_or(0),
        looping: u32_at(d, p + 4).unwrap_or(0) & 4 != 0,
        textures,
        materials: (0..n(0x62))
            .map(|i| material(d, mats_at + 0x40 * i))
            .collect::<Result<_>>()?,
    })
}

/// Every material animation of a BFRES (empty when it has none).
pub fn parse(data: &[u8]) -> Result<Vec<MaterialAnim>> {
    if !data.starts_with(b"FRES") {
        return Err(Error::Format("not a BFRES file"));
    }
    if !has_material_anims(data) {
        return Ok(Vec::new());
    }
    let arr = ptr(data, 0x68);
    (0..u16_at(data, 0xE4).unwrap_or(0) as usize)
        .map(|i| {
            let p = arr + 0x70 * i;
            if data.get(p..p + 4) != Some(b"FMAA") {
                return Err(Error::Invalid(format!("no FMAA at {p:#x}")));
            }
            animation(data, p)
        })
        .collect()
}

/// Shader parameter name: from `names` (ExternalBinaryString), the
/// `ns_param_*` hashes known here, or the hash in hex.
pub fn param_name(hash: u64, names: &HashMap<u64, String>) -> String {
    if let Some(n) = names.get(&hash) {
        return n.clone();
    }
    let known = [
        ("ns_param_scalar", &param::SCALAR[..]),
        ("ns_param_color", &param::COLOR[..]),
        ("ns_param_vector", &param::VECTOR[..]),
    ];
    for (prefix, list) in known {
        if let Some(i) = list.iter().position(|&h| h == hash) {
            return format!("{prefix}{i}");
        }
    }
    format!("{hash:#018x}")
}

fn curve_json(c: &Curve) -> Value {
    let mut v = json!({
        "interpolation": if c.step { "step" } else if c.slopes.is_some() { "cubic" } else { "linear" },
        "frames": c.frames,
        "values": c.values,
    });
    if let Some(s) = &c.slopes {
        v["slopes"] = json!(s);
    }
    v
}

pub fn to_json(anims: &[MaterialAnim], names: &HashMap<u64, String>) -> Value {
    let tex = |a: &MaterialAnim, i: f32| -> Value {
        a.textures
            .get(i.round().max(0.0) as usize)
            .map_or(json!(i), |t| json!(t))
    };
    json!(anims
        .iter()
        .map(|a| json!({
            "name": a.name,
            "frames": a.frames,
            "looping": a.looping,
            "textures": a.textures,
            "materials": a.materials.iter().map(|m| json!({
                "material": m.material,
                "params": m.params.iter().map(|p| json!({
                    "name": p.name.clone().unwrap_or_else(|| param_name(p.hash, names)),
                    "constants": p.constants.iter()
                        .map(|&(c, v)| json!({"component": c, "value": v}))
                        .collect::<Vec<_>>(),
                    "curves": p.curves.iter().map(|c| {
                        let mut v = curve_json(c);
                        v["component"] = json!(c.target / 4);
                        v
                    }).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "textures": m.patterns.iter().map(|p| json!({
                    "sampler": p.sampler,
                    "constant": p.constant.map(|i| tex(a, i as f32)),
                    "keys": p.curve.as_ref().map(|c| c.frames.iter().zip(&c.values)
                        .map(|(&f, &v)| json!([f, tex(a, v)]))
                        .collect::<Vec<_>>()),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }))
        .collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put16(d: &mut [u8], o: usize, v: u16) {
        d[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(d: &mut [u8], o: usize, v: u32) {
        d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(d: &mut [u8], o: usize, v: u64) {
        d[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn put_name(d: &mut [u8], o: usize, s: &str) {
        put16(d, o, s.len() as u16);
        d[o + 2..o + 2 + s.len()].copy_from_slice(s.as_bytes());
    }

    /// One FMAA, one material: a scalar with a step curve and a colour
    /// with a constant component, plus a texture pattern.
    fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 0x600];
        d[..4].copy_from_slice(b"FRES");
        put64(&mut d, 0x68, 0x100);
        put16(&mut d, 0xE4, 1);
        let a = 0x100;
        d[a..a + 4].copy_from_slice(b"FMAA");
        put32(&mut d, a + 4, 4);
        put64(&mut d, a + 8, 0x500);
        put64(&mut d, a + 0x28, 0x180);
        put64(&mut d, a + 0x38, 0x4C0);
        put32(&mut d, a + 0x58, 30);
        put16(&mut d, a + 0x62, 1);
        put16(&mut d, a + 0x6C, 2);
        put64(&mut d, 0x4C0, 0x520);
        put64(&mut d, 0x4C8, 0x540);
        let m = 0x180;
        put64(&mut d, m, 0x510);
        put64(&mut d, m + 8, 0x200);
        put64(&mut d, m + 0x10, 0x240);
        put64(&mut d, m + 0x18, 0x280);
        put64(&mut d, m + 0x20, 0x300);
        put16(&mut d, m + 0x2A, 1);
        put16(&mut d, m + 0x32, 2);
        put16(&mut d, m + 0x34, 1);
        put16(&mut d, m + 0x36, 1);
        put16(&mut d, m + 0x38, 2);
        // scalar2: curve 0; colour0: constant 0 on component 3.
        put64(&mut d, 0x200, param::SCALAR[2]);
        put16(&mut d, 0x20A, 1);
        put64(&mut d, 0x218, param::COLOR[0]);
        put16(&mut d, 0x218 + 8, 1);
        put16(&mut d, 0x218 + 0x10, 1);
        put32(&mut d, 0x300, 12);
        put32(&mut d, 0x304, 0.5f32.to_bits());
        // pattern on _a0 with curve 0 (after the first pattern curve).
        put64(&mut d, 0x240, 0x530);
        put16(&mut d, 0x24A, 0xFFFF);
        // curves: 0 linear f32, 1 step u8 (scale 1).
        for (c, flags) in [(0x280, 0x4012u16), (0x2B0, 0x404A)] {
            put64(&mut d, c, 0x400 + (c - 0x280) as u64);
            put64(&mut d, c + 8, 0x440 + (c - 0x280) as u64);
            put16(&mut d, c + 0x10, flags);
            put16(&mut d, c + 0x12, 2);
            put32(&mut d, c + 0x24, 1.0f32.to_bits());
        }
        d[0x400..0x402].copy_from_slice(&[0, 10]);
        put32(&mut d, 0x440, 1.0f32.to_bits());
        put32(&mut d, 0x444, 3.0f32.to_bits());
        d[0x430..0x432].copy_from_slice(&[0, 20]);
        d[0x470..0x472].copy_from_slice(&[0, 1]);
        put_name(&mut d, 0x500, "Blink");
        put_name(&mut d, 0x510, "Mt_Eye");
        put_name(&mut d, 0x530, "_a0");
        put_name(&mut d, 0x520, "Eye.0");
        put_name(&mut d, 0x540, "Eye.1");
        d
    }

    #[test]
    fn reads_params_and_patterns() {
        let d = sample();
        let a = parse(&d).unwrap();
        assert_eq!(a.len(), 1);
        let a = &a[0];
        assert_eq!((a.name.as_str(), a.frames, a.looping), ("Blink", 30, true));
        let m = &a.materials[0];
        assert_eq!(m.material, "Mt_Eye");
        assert_eq!(m.params[0].curves[0].scalar(5.0), Some(2.0));
        assert_eq!(m.params[1].constants, vec![(3, 0.5)]);
        let p = &m.patterns[0];
        assert_eq!(p.sampler, "_a0");
        let c = p.curve.as_ref().unwrap();
        assert!(c.step);
        assert_eq!(c.scalar(15.0), Some(0.0));
        assert_eq!(c.scalar(25.0), Some(1.0));
        let v = to_json(&parse(&d).unwrap(), &HashMap::new());
        assert_eq!(
            v[0]["materials"][0]["params"][0]["name"],
            "ns_param_scalar2"
        );
        assert_eq!(v[0]["materials"][0]["textures"][0]["keys"][1][1], "Eye.1");
    }
}

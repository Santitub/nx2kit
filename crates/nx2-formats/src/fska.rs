//! Skeletal animations (FSKA) in Switch 2 BFRES files (`*.anim.bfres`).
//!
//! Layout, reverse engineered on OoT's player animations (all pointers
//! are absolute u64 offsets):
//!
//! ```text
//! BFRES +0x58 FSKA array, +0xE2 u16 FSKA count
//! FSKA  (0x50 bytes) +0x04 u32 flags (0x4 looping), +0x08 name,
//!       +0x20 bind indices, +0x28 bone animations, +0x40 u32 frame count,
//!       +0x44 u32 curve count, +0x4C u16 bone animation count
//! bone  (0x38 bytes) +0x00 name, +0x08 curves, +0x10 base values,
//!       +0x28 u32 flags, +0x2E u8 curve count
//!       flags: 0x08/0x10/0x20 base scale/rotation/translation present
//!       (3, 4 and 3 f32, in that order); 0x1000 the rotation is a
//!       quaternion (otherwise Euler XYZ, w = 1)
//! curve (0x30 bytes) +0x00 frames, +0x08 keys, +0x10 u16 flags,
//!       +0x12 u16 key count, +0x14 u32 target, +0x18 f32 start, end,
//!       frame scale, value scale, value offset
//!       targets: 0x04.. scale, 0x10.. translation, 0x20.. rotation
//!       flags bits 0-1 frame type: 0 f32, 1 u16 / 32, 2 u8 (times the
//!       frame scale when it is not 0)
//!       flags bits 2-3 key type: 0 f32 (taken as stored), 1 u16, 2 u8
//!       flags bits 4-6 curve type (seen in material animations):
//!         0 cubic: f32 keys are (value, slope) pairs; u16/u8 keys
//!           start with f32 h0, h1, then per key (value, slope)
//!         1 linear, 2/3 baked or linear, 4-7 step (integer, boolean):
//!           one value per key
//!         value = offset + scale * v, slope = h0 * s + h1 (per frame);
//!         keys are cubic Hermite, a repeated frame starts a new segment
//!       flag 0x80: one curve for the whole quaternion, 4 f32 per key
//! ```

use crate::error::{Error, Result};
use crate::math::Quat;

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn f32_at(d: &[u8], o: usize) -> Option<f32> {
    u32_at(d, o).map(f32::from_bits)
}
fn ptr(d: &[u8], o: usize) -> usize {
    d.get(o..o + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()) as usize)
}
fn name(d: &[u8], o: usize) -> Option<String> {
    let len = u16_at(d, o)? as usize;
    d.get(o + 2..o + 2 + len)
        .map(|b| String::from_utf8_lossy(b).into_owned())
}

#[derive(Debug, Clone)]
pub struct Curve {
    /// Byte offset of the animated value: 0x04.. scale, 0x10..
    /// translation, 0x20.. rotation.
    pub target: u32,
    pub frames: Vec<f32>,
    /// One value per key, or four (a quaternion) when `quaternion`.
    pub values: Vec<f32>,
    /// Slope per frame of each key (cubic curves).
    pub slopes: Option<Vec<f32>>,
    pub quaternion: bool,
    /// Values hold until the next key (integer and boolean curves).
    pub step: bool,
}

impl Curve {
    fn segment(&self, frame: f32) -> Option<(usize, f32)> {
        let f = &self.frames;
        if f.is_empty() {
            return None;
        }
        if frame <= f[0] {
            return Some((0, 0.0));
        }
        if frame >= f[f.len() - 1] {
            return Some((f.len() - 1, 0.0));
        }
        // Last key at or before the frame; a repeated frame is a jump.
        let k = f.partition_point(|&x| x <= frame) - 1;
        let len = f[k + 1] - f[k];
        Some((k, if len > 0.0 { (frame - f[k]) / len } else { 0.0 }))
    }

    /// Value at a frame (cubic Hermite between keys, held outside them).
    pub fn scalar(&self, frame: f32) -> Option<f32> {
        let (k, t) = self.segment(frame)?;
        let v = &self.values;
        if t == 0.0 || k + 1 >= self.frames.len() {
            return v.get(k).copied();
        }
        if self.step {
            return v.get(k).copied();
        }
        let (v0, v1) = (v[k], v[k + 1]);
        let Some(s) = &self.slopes else {
            return Some(v0 + (v1 - v0) * t);
        };
        let d = self.frames[k + 1] - self.frames[k];
        let (t2, t3) = (t * t, t * t * t);
        Some(
            (2.0 * t3 - 3.0 * t2 + 1.0) * v0
                + (t3 - 2.0 * t2 + t) * d * s[k]
                + (-2.0 * t3 + 3.0 * t2) * v1
                + (t3 - t2) * d * s[k + 1],
        )
    }

    /// Quaternion at a frame (normalized linear interpolation).
    pub fn quat(&self, frame: f32) -> Option<Quat> {
        let (k, t) = self.segment(frame)?;
        let q = |i: usize| -> Option<Quat> {
            let v = self.values.get(4 * i..4 * i + 4)?;
            Some(Quat([v[0], v[1], v[2], v[3]].map(f64::from)).normalized())
        };
        if t == 0.0 || k + 1 >= self.frames.len() {
            return q(k);
        }
        Some(q(k)?.nlerp(&q(k + 1)?, t as f64))
    }
}

#[derive(Debug, Clone)]
pub struct BoneAnim {
    pub name: String,
    pub scale: Option<[f32; 3]>,
    /// Euler XYZ (w = 1) or a quaternion, see `quaternion`.
    pub rotation: Option<[f32; 4]>,
    pub translation: Option<[f32; 3]>,
    pub quaternion: bool,
    pub curves: Vec<Curve>,
}

/// Pose of one bone at one frame; `None` keeps the bind pose.
#[derive(Debug, Clone, Copy)]
pub struct Pose {
    pub scale: Option<[f64; 3]>,
    pub rotation: Option<Quat>,
    pub translation: Option<[f64; 3]>,
}

impl BoneAnim {
    pub fn animates(&self, base: u32) -> bool {
        self.curves
            .iter()
            .any(|c| (base..base + 0x10).contains(&c.target))
    }

    pub fn pose(&self, frame: f32) -> Pose {
        let comp = |base: u32, init: Option<[f32; 3]>| -> Option<[f64; 3]> {
            let mut v = init?;
            for c in &self.curves {
                let i = c.target.wrapping_sub(base) / 4;
                if c.target >= base && i < 3 && !c.quaternion {
                    if let Some(x) = c.scalar(frame) {
                        v[i as usize] = x;
                    }
                }
            }
            Some(v.map(f64::from))
        };
        let rotation = if self.quaternion {
            self.curves
                .iter()
                .find(|c| c.quaternion)
                .and_then(|c| c.quat(frame))
                .or_else(|| self.rotation.map(|r| Quat(r.map(f64::from)).normalized()))
        } else {
            comp(0x20, self.rotation.map(|r| [r[0], r[1], r[2]]))
                .map(|e| Quat::from_euler_xyz(e[0], e[1], e[2]))
        };
        Pose {
            scale: comp(0x04, self.scale),
            rotation,
            translation: comp(0x10, self.translation),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SkeletalAnim {
    pub name: String,
    pub frame_count: u32,
    pub looping: bool,
    pub bones: Vec<BoneAnim>,
}

pub(crate) fn curve(d: &[u8], r: usize) -> Result<Curve> {
    let bad = |what: &str| Error::Invalid(format!("FSKA curve at {r:#x}: {what}"));
    let frames_at = ptr(d, r);
    let keys_at = ptr(d, r + 8);
    let flags = u16_at(d, r + 0x10).ok_or_else(|| bad("truncated"))?;
    let n = u16_at(d, r + 0x12).unwrap_or(0) as usize;
    let target = u32_at(d, r + 0x14).unwrap_or(0);
    let frame_scale = f32_at(d, r + 0x20).unwrap_or(0.0);
    let scale = f32_at(d, r + 0x24).unwrap_or(1.0);
    let offset = f32_at(d, r + 0x28).unwrap_or(0.0);
    let fs = if frame_scale > 0.0 { frame_scale } else { 1.0 };
    let frames = (0..n)
        .map(|k| match flags & 3 {
            0 => f32_at(d, frames_at + 4 * k),
            1 => u16_at(d, frames_at + 2 * k).map(|v| v as f32 / 32.0 * fs),
            _ => d.get(frames_at + k).map(|&v| v as f32 * fs),
        })
        .collect::<Option<Vec<f32>>>()
        .ok_or_else(|| bad("frames out of range"))?;
    if flags & 0x80 != 0 {
        let values = (0..4 * n)
            .map(|k| f32_at(d, keys_at + 4 * k))
            .collect::<Option<Vec<f32>>>()
            .ok_or_else(|| bad("keys out of range"))?;
        return Ok(Curve {
            target,
            frames,
            values,
            slopes: None,
            quaternion: true,
            step: false,
        });
    }
    let key_type = flags >> 2 & 3;
    let curve_type = flags >> 4 & 7;
    let width = [4, 2, 1, 4][key_type as usize];
    // Key `i` of a block starting at `at`: f32 as stored, integers scaled.
    let key = |at: usize, i: usize| -> Option<f32> {
        let at = at + width * i;
        match key_type {
            1 => u16_at(d, at).map(f32::from),
            2 => d.get(at).map(|&b| f32::from(b)),
            _ => f32_at(d, at),
        }
    };
    let scaled = |x: f32| {
        if key_type == 0 {
            x
        } else {
            offset + scale * x
        }
    };
    let (values, slopes): (Option<Vec<f32>>, Option<Vec<f32>>) = match (curve_type, key_type) {
        (0, 0) => (
            (0..n).map(|k| key(keys_at, 2 * k)).collect(),
            (0..n).map(|k| key(keys_at, 2 * k + 1)).collect(),
        ),
        (0, _) => {
            let h0 = f32_at(d, keys_at).ok_or_else(|| bad("keys out of range"))?;
            let h1 = f32_at(d, keys_at + 4).ok_or_else(|| bad("keys out of range"))?;
            let v = (0..n)
                .map(|k| key(keys_at + 8, 2 * k).map(scaled))
                .collect();
            let s = (0..n)
                .map(|k| key(keys_at + 8, 2 * k + 1).map(|x| h0 * x + h1))
                .collect();
            (v, s)
        }
        _ => (
            (0..n).map(|k| key(keys_at, k).map(scaled)).collect(),
            Some(Vec::new()),
        ),
    };
    let slopes = slopes.ok_or_else(|| bad("keys out of range"))?;
    Ok(Curve {
        target,
        frames,
        values: values.ok_or_else(|| bad("keys out of range"))?,
        slopes: (curve_type == 0).then_some(slopes),
        quaternion: false,
        step: curve_type >= 4,
    })
}

fn animation(d: &[u8], p: usize) -> Result<SkeletalAnim> {
    let flags = u32_at(d, p + 4).unwrap_or(0);
    let bones_at = ptr(d, p + 0x28);
    let count = u16_at(d, p + 0x4C).unwrap_or(0) as usize;
    let mut bones = Vec::with_capacity(count);
    for b in 0..count {
        let q = bones_at + 0x38 * b;
        if q + 0x38 > d.len() {
            return Err(Error::Truncated {
                offset: q,
                len: d.len(),
            });
        }
        let bf = u32_at(d, q + 0x28).unwrap_or(0);
        let mut at = ptr(d, q + 0x10);
        let mut take = |present: bool, n: usize| -> Option<Vec<f32>> {
            if !present {
                return None;
            }
            let v = (0..n)
                .map(|k| f32_at(d, at + 4 * k))
                .collect::<Option<Vec<f32>>>();
            at += 4 * n;
            v
        };
        let scale = take(bf & 0x08 != 0, 3).map(|v| [v[0], v[1], v[2]]);
        let rotation = take(bf & 0x10 != 0, 4).map(|v| [v[0], v[1], v[2], v[3]]);
        let translation = take(bf & 0x20 != 0, 3).map(|v| [v[0], v[1], v[2]]);
        let curves_at = ptr(d, q + 8);
        let curves = (0..d[q + 0x2E] as usize)
            .map(|c| curve(d, curves_at + 0x30 * c))
            .collect::<Result<Vec<_>>>()?;
        bones.push(BoneAnim {
            name: name(d, ptr(d, q)).unwrap_or_else(|| format!("bone{b}")),
            scale,
            rotation,
            translation,
            quaternion: bf & 0x1000 != 0 || curves.iter().any(|c| c.quaternion),
            curves,
        });
    }
    Ok(SkeletalAnim {
        name: name(d, ptr(d, p + 8)).unwrap_or_else(|| format!("anim@{p:#x}")),
        frame_count: u32_at(d, p + 0x40).unwrap_or(0),
        looping: flags & 4 != 0,
        bones,
    })
}

/// Whether a BFRES holds skeletal animations.
pub fn has_animations(data: &[u8]) -> bool {
    data.starts_with(b"FRES") && u16_at(data, 0xE2).unwrap_or(0) > 0 && {
        let p = ptr(data, 0x58);
        data.get(p..p + 4) == Some(b"FSKA")
    }
}

/// Every skeletal animation of a BFRES.
pub fn parse(data: &[u8]) -> Result<Vec<SkeletalAnim>> {
    if !data.starts_with(b"FRES") {
        return Err(Error::Format("not a BFRES file"));
    }
    if !has_animations(data) {
        return Err(Error::Format("BFRES without skeletal animations (FSKA)"));
    }
    let arr = ptr(data, 0x58);
    (0..u16_at(data, 0xE2).unwrap_or(0) as usize)
        .map(|i| {
            let p = arr + 0x50 * i;
            if data.get(p..p + 4) != Some(b"FSKA") {
                return Err(Error::Invalid(format!("no FSKA at {p:#x}")));
            }
            animation(data, p)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cubic(frames: &[f32], values: &[f32], slopes: &[f32]) -> Curve {
        Curve {
            target: 0x10,
            frames: frames.to_vec(),
            values: values.to_vec(),
            slopes: Some(slopes.to_vec()),
            quaternion: false,
            step: false,
        }
    }

    #[test]
    fn hermite_hits_keys_and_follows_slopes() {
        let c = cubic(&[0.0, 10.0], &[0.0, 10.0], &[1.0, 1.0]);
        for f in [0.0, 2.5, 5.0, 10.0] {
            assert!((c.scalar(f).unwrap() - f).abs() < 1e-5);
        }
        assert_eq!(c.scalar(-3.0), Some(0.0));
        assert_eq!(c.scalar(30.0), Some(10.0));
    }

    #[test]
    fn repeated_frame_is_a_jump() {
        let c = cubic(&[0.0, 5.0, 5.0, 10.0], &[1.0, 1.0, 3.0, 3.0], &[0.0; 4]);
        assert_eq!(c.scalar(4.99).map(|v| (v * 100.0).round()), Some(100.0));
        assert_eq!(c.scalar(5.0), Some(3.0));
        assert_eq!(c.scalar(7.0), Some(3.0));
    }

    #[test]
    fn decodes_u8_keys() {
        // Frames u8 (type 2), keys u8 (type 2): h0 = 1, h1 = -128.
        let mut d = vec![0u8; 0x100];
        d[0..8].copy_from_slice(&0x60u64.to_le_bytes());
        d[8..16].copy_from_slice(&0x70u64.to_le_bytes());
        d[0x10..0x12].copy_from_slice(&0x480Au16.to_le_bytes());
        d[0x12..0x14].copy_from_slice(&2u16.to_le_bytes());
        d[0x14..0x18].copy_from_slice(&0x28u32.to_le_bytes());
        d[0x20..0x24].copy_from_slice(&2.0f32.to_le_bytes());
        d[0x24..0x28].copy_from_slice(&0.5f32.to_le_bytes());
        d[0x28..0x2C].copy_from_slice(&(-1.0f32).to_le_bytes());
        d[0x60..0x62].copy_from_slice(&[0, 15]);
        d[0x70..0x74].copy_from_slice(&1.0f32.to_le_bytes());
        d[0x74..0x78].copy_from_slice(&(-128.0f32).to_le_bytes());
        d[0x78..0x7C].copy_from_slice(&[2, 128, 6, 130]);
        let c = curve(&d, 0).unwrap();
        assert_eq!(c.target, 0x28);
        assert_eq!(c.frames, vec![0.0, 30.0]);
        assert_eq!(c.values, vec![0.0, 2.0]);
        assert_eq!(c.slopes, Some(vec![0.0, 2.0]));
    }
}

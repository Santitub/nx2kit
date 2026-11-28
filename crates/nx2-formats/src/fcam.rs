//! Camera animations in `*.camera.bfres` files: scene animations (FSCN)
//! holding one camera animation (FCAM) each, and camera bookmarks
//! (`*.recb` embedded files). To glTF (an animated camera per scene) and
//! JSON.
//!
//! Layout (all pointers are absolute u64 offsets):
//!
//! ```text
//! BFRES +0x98 FSCN array (0x60 each), +0xEA u16 FSCN count
//!       +0xB8 embedded files {u64 offset, u64 size}, +0xC0 their dict
//! FSCN  +0x08 name, +0x18 FCAM array (0x40 each), +0x5A u8 FCAM count
//! FCAM  +0x04 u16 flags (0x4 looping, 0x100 Euler ZXY rotation, else
//!       the rotation fields are an aim point; 0x400 perspective),
//!       +0x08 name, +0x10 curves (the FSKA curve format), +0x18 base
//!       values, +0x30 u32 frame count, +0x3A u8 curve count
//! base  f32 near, far, aspect, vertical FOV (radians), position[3],
//!       rotation or aim point[3], twist; curve targets are byte offsets
//!       into it
//! recb  name[0x40], u32 flags, -, f32 at +0x54: FOV (degrees), eye[3],
//!       target[3], distance (more bytes follow in longer bookmarks)
//! ```

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::fska::{self, Curve};
use crate::gltf::{Animation, Channel, Glb, Path};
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
fn name(d: &[u8], o: usize) -> String {
    let Some(len) = u16_at(d, o) else {
        return String::new();
    };
    d.get(o + 2..o + 2 + len as usize)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

pub const FIELDS: [&str; 11] = [
    "near", "far", "aspect", "fov", "pos_x", "pos_y", "pos_z", "rot_x", "rot_y", "rot_z", "twist",
];

#[derive(Debug, Clone)]
pub struct CameraAnim {
    /// Name of the scene animation (one cut).
    pub scene: String,
    pub name: String,
    pub frames: u32,
    pub looping: bool,
    /// Rotation fields are Euler angles (ZXY); otherwise an aim point.
    pub euler: bool,
    pub perspective: bool,
    pub base: [f32; 11],
    pub curves: Vec<Curve>,
}

impl CameraAnim {
    /// All fields at a frame.
    pub fn sample(&self, frame: f32) -> [f32; 11] {
        let mut v = self.base;
        for c in &self.curves {
            let i = c.target as usize / 4;
            if i < v.len() {
                if let Some(x) = c.scalar(frame) {
                    v[i] = x;
                }
            }
        }
        v
    }
}

#[derive(Debug, Clone)]
pub struct Bookmark {
    pub name: String,
    pub fov_degrees: f32,
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub distance: f32,
}

pub fn has_cameras(d: &[u8]) -> bool {
    d.starts_with(b"FRES") && {
        let a = ptr(d, 0x98);
        a != 0 && d.get(a..a + 4) == Some(b"FSCN")
    }
}

pub fn parse(d: &[u8]) -> Result<Vec<CameraAnim>> {
    if !d.starts_with(b"FRES") {
        return Err(Error::Format("not a BFRES file"));
    }
    let mut out = Vec::new();
    let arr = ptr(d, 0x98);
    if arr == 0 || d.get(arr..arr + 4) != Some(b"FSCN") {
        return Ok(out);
    }
    let n = u16_at(d, 0xEA).unwrap_or(0) as usize;
    for i in 0..n {
        let f = arr + 0x60 * i;
        if d.get(f..f + 4) != Some(b"FSCN") {
            break;
        }
        let scene = name(d, ptr(d, f + 8));
        let cams = ptr(d, f + 0x18);
        for j in 0..d.get(f + 0x5A).copied().unwrap_or(0) as usize {
            let c = cams + 0x40 * j;
            if d.get(c..c + 4) != Some(b"FCAM") {
                return Err(Error::Invalid(format!("FCAM expected at {c:#x}")));
            }
            let flags = u16_at(d, c + 4).unwrap_or(0);
            let base_at = ptr(d, c + 0x18);
            let mut base = [0f32; 11];
            for (k, b) in base.iter_mut().enumerate() {
                *b = f32_at(d, base_at + 4 * k).unwrap_or(0.0);
            }
            let curves_at = ptr(d, c + 0x10);
            let curves = (0..d.get(c + 0x3A).copied().unwrap_or(0) as usize)
                .map(|k| fska::curve(d, curves_at + 0x30 * k))
                .collect::<Result<Vec<_>>>()?;
            out.push(CameraAnim {
                scene: scene.clone(),
                name: name(d, ptr(d, c + 8)),
                frames: u32_at(d, c + 0x30).unwrap_or(0),
                looping: flags & 4 != 0,
                euler: flags & 0x100 != 0,
                perspective: flags & 0x400 != 0,
                base,
                curves,
            });
        }
    }
    Ok(out)
}

/// Camera bookmarks (`*.recb` embedded files).
pub fn bookmarks(d: &[u8]) -> Vec<Bookmark> {
    let mut out = Vec::new();
    if !d.starts_with(b"FRES") {
        return out;
    }
    let (table, dict) = (ptr(d, 0xB8), ptr(d, 0xC0));
    if table == 0 || dict == 0 {
        return out;
    }
    let n = u32_at(d, dict + 4).unwrap_or(0) as usize;
    for i in 0..n.min(4096) {
        let file_name = name(d, ptr(d, dict + 8 + 16 * (i + 1) + 8));
        if !file_name.ends_with(".recb") {
            continue;
        }
        let (at, size) = (ptr(d, table + 16 * i), ptr(d, table + 16 * i + 8));
        if size < 0x74 || at + size > d.len() {
            continue;
        }
        let f = |k: usize| f32_at(d, at + k).unwrap_or(0.0);
        let raw = &d[at..at + 0x40];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        out.push(Bookmark {
            name: String::from_utf8_lossy(&raw[..end]).into_owned(),
            fov_degrees: f(0x54),
            eye: [f(0x58), f(0x5C), f(0x60)],
            target: [f(0x64), f(0x68), f(0x6C)],
            distance: f(0x70),
        });
    }
    out
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l > 1e-9).then(|| [v[0] / l, v[1] / l, v[2] / l])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Rotation of a glTF camera (looking down -Z, +Y up) at `eye` that looks
/// at `at`, rolled by `twist` radians.
pub fn look_at(eye: [f64; 3], at: [f64; 3], twist: f64) -> Quat {
    let Some(f) = normalize([at[0] - eye[0], at[1] - eye[1], at[2] - eye[2]]) else {
        return Quat([0.0, 0.0, 0.0, 1.0]);
    };
    let up = if f[1].abs() > 0.999 {
        [0.0, 0.0, -1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let r = normalize(cross(f, up)).unwrap_or([1.0, 0.0, 0.0]);
    let u = cross(r, f);
    // Columns: x = r, y = u, z = -f.
    let m = [
        [r[0], u[0], -f[0]],
        [r[1], u[1], -f[1]],
        [r[2], u[2], -f[2]],
    ];
    let q = from_matrix(m);
    if twist == 0.0 {
        return q;
    }
    let (s, c) = (twist / 2.0).sin_cos();
    mul(q, Quat([0.0, 0.0, s, c]))
}

fn from_matrix(m: [[f64; 3]; 3]) -> Quat {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [
            (m[2][1] - m[1][2]) / s,
            (m[0][2] - m[2][0]) / s,
            (m[1][0] - m[0][1]) / s,
            0.25 * s,
        ]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [
            0.25 * s,
            (m[0][1] + m[1][0]) / s,
            (m[0][2] + m[2][0]) / s,
            (m[2][1] - m[1][2]) / s,
        ]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [
            (m[0][1] + m[1][0]) / s,
            0.25 * s,
            (m[1][2] + m[2][1]) / s,
            (m[0][2] - m[2][0]) / s,
        ]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [
            (m[0][2] + m[2][0]) / s,
            (m[1][2] + m[2][1]) / s,
            0.25 * s,
            (m[1][0] - m[0][1]) / s,
        ]
    };
    Quat(q).normalized()
}

fn mul(a: Quat, b: Quat) -> Quat {
    let [ax, ay, az, aw] = a.0;
    let [bx, by, bz, bw] = b.0;
    Quat([
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ])
}

fn axis(i: usize, angle: f64) -> Quat {
    let (s, c) = (angle / 2.0).sin_cos();
    let mut q = [0.0, 0.0, 0.0, c];
    q[i] = s;
    Quat(q)
}

/// Camera rotation at the sampled values.
fn rotation(a: &CameraAnim, v: &[f32; 11]) -> Quat {
    let f = |i: usize| v[i] as f64;
    if a.euler {
        // Applied Z, then X, then Y.
        mul(mul(axis(1, f(8)), axis(0, f(7))), axis(2, f(9))).normalized()
    } else {
        look_at([f(4), f(5), f(6)], [f(7), f(8), f(9)], f(10))
    }
}

pub const FPS: f32 = 30.0;

/// One GLB with a camera node per scene animation (named after the scene)
/// and an animation for each, sampled every frame at 30 fps; bookmarks
/// become still cameras. FOV, near and far animate in each node's
/// `extras.fov` (glTF cameras cannot be animated without extensions).
pub fn to_glb(anims: &[CameraAnim], marks: &[Bookmark], generator: &str) -> Vec<u8> {
    let mut glb = Glb::empty(generator);
    let mut top = Vec::new();
    let mut clips = Vec::new();
    for a in anims {
        let v0 = a.sample(0.0);
        let cam = glb.camera(json!({
            "type": "perspective",
            "perspective": {
                "yfov": v0[3],
                "aspectRatio": v0[2],
                "znear": v0[0].max(1e-4),
                "zfar": v0[1],
            },
        }));
        let n = a.frames.max(1);
        let mut times = Vec::new();
        let mut pos = Vec::new();
        let mut rot = Vec::new();
        let mut fov = Vec::new();
        for f in 0..=n {
            let v = a.sample(f as f32);
            times.push(f as f32 / FPS);
            pos.extend_from_slice(&v[4..7]);
            let q = rotation(a, &v);
            rot.extend(q.0.iter().map(|&x| x as f32));
            fov.push(v[3]);
        }
        let q0 = rotation(a, &v0);
        let node = glb.node(json!({
            "name": a.scene,
            "camera": cam,
            "translation": [v0[4], v0[5], v0[6]],
            "rotation": q0.0.map(|x| x as f32),
            "extras": {
                "fcam": a.name,
                "frames": a.frames,
                "looping": a.looping,
                "rotation_mode": if a.euler { "euler_zxy" } else { "aim" },
                "fov": fov,
            },
        }));
        top.push(node);
        clips.push(Animation {
            name: a.scene.clone(),
            channels: vec![
                Channel {
                    bone: node,
                    path: Path::Translation,
                    times: times.clone(),
                    values: pos,
                },
                Channel {
                    bone: node,
                    path: Path::Rotation,
                    times,
                    values: rot,
                },
            ],
        });
    }
    for m in marks {
        let cam = glb.camera(json!({
            "type": "perspective",
            "perspective": {"yfov": m.fov_degrees.to_radians(), "znear": 0.01},
        }));
        let eye = m.eye.map(f64::from);
        let q = look_at(eye, m.target.map(f64::from), 0.0);
        top.push(glb.node(json!({
            "name": m.name,
            "camera": cam,
            "translation": m.eye,
            "rotation": q.0.map(|x| x as f32),
            "extras": {"target": m.target, "distance": m.distance},
        })));
    }
    glb.animations(&clips);
    glb.finish(&top)
}

/// JSON summary: each camera animation with its base values and curves
/// (keys as `[frame, value]`), and the bookmarks.
pub fn to_json(anims: &[CameraAnim], marks: &[Bookmark]) -> Value {
    let cams: Vec<Value> = anims
        .iter()
        .map(|a| {
            let base: serde_json::Map<String, Value> = FIELDS
                .iter()
                .zip(a.base)
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect();
            let curves: Vec<Value> = a
                .curves
                .iter()
                .map(|c| {
                    json!({
                        "field": FIELDS.get(c.target as usize / 4).copied().unwrap_or("?"),
                        "keys": c.frames.iter().zip(&c.values).map(|(f, v)| json!([f, v])).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "scene": a.scene,
                "name": a.name,
                "frames": a.frames,
                "looping": a.looping,
                "rotation_mode": if a.euler { "euler_zxy" } else { "aim" },
                "base": base,
                "curves": curves,
            })
        })
        .collect();
    let marks: Vec<Value> = marks
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "fov_degrees": m.fov_degrees,
                "eye": m.eye,
                "target": m.target,
                "distance": m.distance,
            })
        })
        .collect();
    json!({"cameras": cams, "bookmarks": marks})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotate(q: Quat, v: [f64; 3]) -> [f64; 3] {
        let m = crate::math::Mat4::from_trs([0.0; 3], q, [1.0; 3]);
        m.transform_vector(v)
    }

    #[test]
    fn look_at_points_minus_z_at_the_target() {
        let q = look_at([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 0.0);
        let f = rotate(q, [0.0, 0.0, -1.0]);
        assert!(
            (f[0] - 1.0).abs() < 1e-9 && f[1].abs() < 1e-9 && f[2].abs() < 1e-9,
            "{f:?}"
        );
        let up = rotate(q, [0.0, 1.0, 0.0]);
        assert!((up[1] - 1.0).abs() < 1e-9, "{up:?}");
    }

    #[test]
    fn samples_curves_over_base_values() {
        let a = CameraAnim {
            scene: "C01".into(),
            name: "cam".into(),
            frames: 10,
            looping: false,
            euler: false,
            perspective: true,
            base: [0.1, 100.0, 1.5, 0.8, 0.0, 1.0, 5.0, 0.0, 1.0, 0.0, 0.0],
            curves: vec![Curve {
                target: 16,
                frames: vec![0.0, 10.0],
                values: vec![0.0, 10.0],
                slopes: None,
                quaternion: false,
                step: false,
            }],
        };
        let v = a.sample(5.0);
        assert_eq!(v[4], 5.0);
        assert_eq!(v[6], 5.0);
        let glb = to_glb(&[a], &[], "test");
        assert!(glb.starts_with(b"glTF"));
    }
}

//! Textures for materials that the game composes in its shaders.
//!
//! Some character materials have no usable albedo of their own: the eye
//! blends an iris and a sclera through a mask, the eyeshadow is a mask
//! drawn over the face, the cornea is a transparent shell, and eyebrows
//! and eyelashes are grey strand masks tinted at run time. [`plan`]
//! recognizes them from their sampler slots and texture names, and
//! [`Bake::run`] produces an RGBA texture a standard viewer can show.
//!
//! The formulas come from the fragment shaders of the OoT (Switch 2)
//! `Model` BFSHA (programs of `Mt_Eye_Inner` and `Mt_Eyebrow` /
//! `Mt_Eyelashes`, disassembled as Ampere SASS), with the constants read
//! from each material's uniform block:
//!
//! - Eye (`Mt_Eye_Inner`: `_a0` iris, `_a1` sclera, `_gn3` iris mask):
//!   ```text
//!   mask_uv = (uv - 0.5) * scalar3 + 0.5            (mask, depth, iris normal)
//!   iris_uv = (uv - 0.5) * (scalar2 + scalar3) + 0.5 + parallax
//!   sclera  = saturate(sclera(uv) * 2 * color2.w)
//!   iris    = hsv(iris(iris_uv)) + (2 * color2.xyz - 1), saturated, back to RGB
//!   albedo  = lerp(sclera, iris, mask(mask_uv).r)
//!   ```
//!   The parallax offset (depth^2.2 * scalar1 * view.xy) vanishes for a
//!   front view and is not baked.
//! - Strands (`Mt_Eyebrow`, `Mt_Eyelashes`): the albedo's red channel is
//!   both coverage (alpha-tested) and shade:
//!   `albedo = lerp(color2, color3, _c0.x) * lerp(1, r, scalar5)`. The
//!   texture gets the shade and the coverage; the colour gradient follows
//!   the vertex colour, so it is exported per vertex ([`Bake::gradient`]).
//! - Overlay (`_gn3` only, e.g. `Mt_Eyeshadow`): a dark tint with the
//!   mask as alpha.
//! - Cornea (`Mt_Eye_Outer`: normal and emission maps only): transparent.
//! - Strand hair whose albedo is not in the game data (child Link's
//!   `Mt_Hairs` names `Player_Child_Hairs_Alb`, which no package ships):
//!   the shader (anisotropic hair, `_gn0` specular colour LUT) uses `_a0`
//!   as is, so there is nothing to compose; [`fallback_color`] gives the
//!   material's soft diffuse scatter colour (`color1`) instead. On adult
//!   Link, with the same parameters, it is within 0.06 of the mean of
//!   the real albedo (linear (0.37, 0.21, 0.045) vs (0.40, 0.16, 0.027)).

use crate::fmdl::{param, Material};

/// An RGBA8 image.
#[derive(Debug, Clone)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Rgba {
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Rgba {
        assert_eq!(pixels.len(), width * height * 4);
        Rgba {
            width,
            height,
            pixels,
        }
    }

    /// Bilinear sample at texture coordinates (clamped), 0..1 per channel.
    pub fn sample(&self, u: f64, v: f64) -> [f32; 4] {
        let x = (u * self.width as f64 - 0.5).clamp(0.0, (self.width - 1) as f64);
        let y = (v * self.height as f64 - 0.5).clamp(0.0, (self.height - 1) as f64);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
        let px =
            |x: usize, y: usize, c: usize| self.pixels[(y * self.width + x) * 4 + c] as f32 / 255.0;
        std::array::from_fn(|c| {
            let top = px(x0, y0, c) * (1.0 - fx) + px(x1, y0, c) * fx;
            let bottom = px(x0, y1, c) * (1.0 - fx) + px(x1, y1, c) * fx;
            top * (1.0 - fy) + bottom * fy
        })
    }

    /// Mean RGB of the pixels with alpha above one half.
    pub fn mean_color(&self) -> Option<[f32; 3]> {
        let mut sum = [0f64; 3];
        let mut n = 0usize;
        for p in self.pixels.chunks_exact(4).filter(|p| p[3] > 127) {
            for c in 0..3 {
                sum[c] += p[c] as f64;
            }
            n += 1;
        }
        (n > 0).then(|| sum.map(|s| (s / n as f64 / 255.0) as f32))
    }

    fn map(width: usize, height: usize, f: impl Fn(f64, f64) -> [f32; 4]) -> Rgba {
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let c = f(
                    (x as f64 + 0.5) / width as f64,
                    (y as f64 + 0.5) / height as f64,
                );
                pixels.extend(c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
            }
        }
        Rgba::new(width, height, pixels)
    }
}

/// A material that needs a composed texture, with the texture names it
/// reads and the material constants it uses.
#[derive(Debug, Clone, PartialEq)]
pub enum Bake {
    Eye {
        iris: String,
        sclera: String,
        mask: String,
        /// UV scale of the mask (`scalar3`).
        mask_scale: f32,
        /// UV scale of the iris (`scalar2 + scalar3`).
        iris_scale: f32,
        /// Sclera multiplier (`2 * color2.w`).
        sclera_gain: f32,
        /// Added to the iris hue, saturation and value (`2 * color2.xyz - 1`).
        hsv_shift: [f32; 3],
    },
    Overlay {
        mask: String,
    },
    Transparent,
    Strands {
        coverage: String,
        /// Colour at `_c0.x` = 0 and 1 (`color2`, `color3`), linear.
        root: [f32; 3],
        tip: [f32; 3],
        /// How much the texture darkens the colour (`scalar5`).
        shade: f32,
    },
}

/// `Mt_Eye_Inner` of the OoT characters, for materials without the values.
const EYE_DEFAULTS: (f32, f32, [f32; 4]) = (0.7, 1.3, [0.5, 0.5, 0.5, 0.44]);
/// `Mt_Eyebrow` of Link, likewise.
const STRAND_DEFAULTS: ([f32; 3], [f32; 3], f32) =
    ([0.171, 0.098, 0.045], [0.462, 0.257, 0.111], 0.35);

fn rgb(c: [f32; 4]) -> [f32; 3] {
    [c[0], c[1], c[2]]
}

/// How to bake a material, if it is one of the composed kinds.
pub fn plan(m: &Material) -> Option<Bake> {
    let slot = |s: &str| m.texture(s);
    let lower = m.name.to_ascii_lowercase();
    let has_albedo = m.samplers.iter().any(|s| s.starts_with("_a"));
    if let (Some(iris), Some(sclera), Some(mask)) = (slot("_a0"), slot("_a1"), slot("_gn3")) {
        if iris.to_ascii_lowercase().contains("iris")
            && sclera.to_ascii_lowercase().contains("sclera")
        {
            let s2 = m.param(param::SCALAR[2]).unwrap_or(EYE_DEFAULTS.0);
            let s3 = m.param(param::SCALAR[3]).unwrap_or(EYE_DEFAULTS.1);
            let c2 = m.param4(param::COLOR[2]).unwrap_or(EYE_DEFAULTS.2);
            let sane = |v: f32| (0.05..=8.0).contains(&v);
            let (mask_scale, iris_scale) = if sane(s3) && sane(s2 + s3) {
                (s3, s2 + s3)
            } else {
                (EYE_DEFAULTS.1, EYE_DEFAULTS.0 + EYE_DEFAULTS.1)
            };
            return Some(Bake::Eye {
                iris,
                sclera,
                mask,
                mask_scale,
                iris_scale,
                sclera_gain: 2.0 * c2[3],
                hsv_shift: [c2[0], c2[1], c2[2]].map(|v| 2.0 * v - 1.0),
            });
        }
    }
    if lower.contains("eyebrow") || lower.contains("eyelash") {
        let (root, tip) = match (m.param4(param::COLOR[2]), m.param4(param::COLOR[3])) {
            (Some(a), Some(b)) => (rgb(a), rgb(b)),
            _ => (STRAND_DEFAULTS.0, STRAND_DEFAULTS.1),
        };
        let shade = m
            .param(param::SCALAR[5])
            .filter(|v| (0.0..=1.0).contains(v))
            .unwrap_or(STRAND_DEFAULTS.2);
        return slot("_a0").map(|coverage| Bake::Strands {
            coverage,
            root,
            tip,
            shade,
        });
    }
    if !has_albedo && !m.samplers.is_empty() {
        if let Some(mask) = slot("_gn3").filter(|_| m.samplers.len() == 1) {
            return Some(Bake::Overlay { mask });
        }
        if lower.contains("eye") {
            return Some(Bake::Transparent);
        }
    }
    None
}

/// A flat base colour (linear RGB) for a hair material whose albedo
/// texture is missing, from its scatter colour (`ns_param_color1`).
pub fn fallback_color(m: &Material) -> Option<[f32; 3]> {
    let hair = m.name.to_ascii_lowercase().contains("hair") && m.texture("_gn0").is_some();
    let c = m.param4(param::COLOR[1]).map(rgb)?;
    (hair && c.iter().all(|v| (0.0..=1.0).contains(v)) && c.iter().any(|&v| v > 0.0)).then_some(c)
}

/// sRGB-encoded value to linear.
pub fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear value to sRGB encoding.
pub fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_to_hsv([r, g, b]: [f32; 3]) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    [h, if max > 0.0 { d / max } else { 0.0 }, max]
}

fn hsv_to_rgb([h, s, v]: [f32; 3]) -> [f32; 3] {
    [1.0, 2.0 / 3.0, 1.0 / 3.0].map(|k| {
        let p = ((h + k).fract() * 6.0 - 3.0).abs();
        v * (1.0 + s * ((p - 1.0).clamp(0.0, 1.0) - 1.0))
    })
}

impl Bake {
    /// Texture names the bake reads.
    pub fn inputs(&self) -> Vec<&str> {
        match self {
            Bake::Eye {
                iris, sclera, mask, ..
            } => vec![iris, sclera, mask],
            Bake::Overlay { mask } => vec![mask],
            Bake::Strands { coverage, .. } => vec![coverage],
            Bake::Transparent => Vec::new(),
        }
    }

    /// The per-vertex colour gradient (at `_c0.x` = 0 and 1) that
    /// multiplies the baked texture, for the kinds that have one.
    pub fn gradient(&self) -> Option<[[f32; 3]; 2]> {
        match self {
            Bake::Strands { root, tip, .. } => Some([*root, *tip]),
            _ => None,
        }
    }

    /// Composes the texture. `get` returns a decoded input by name.
    /// `None` for the transparent kind or when an input is missing.
    pub fn run(&self, get: impl Fn(&str) -> Option<Rgba>) -> Option<Rgba> {
        match self {
            Bake::Eye {
                iris,
                sclera,
                mask,
                mask_scale,
                iris_scale,
                sclera_gain,
                hsv_shift,
            } => {
                let (iris, sclera, mask) = (get(iris)?, get(sclera)?, get(mask)?);
                let (km, ki) = (*mask_scale as f64, *iris_scale as f64);
                let at = |uv: f64, k: f64| (uv - 0.5) * k + 0.5;
                // The albedos are sRGB textures: the shader works on linear
                // values, the baked PNG is sRGB again.
                let lin = |c: [f32; 4]| [c[0], c[1], c[2]].map(to_linear);
                Some(Rgba::map(sclera.width, sclera.height, |u, v| {
                    let s = lin(sclera.sample(u, v)).map(|c| (c * sclera_gain).clamp(0.0, 1.0));
                    let i = lin(iris.sample(at(u, ki), at(v, ki)));
                    let [h, sat, val] = rgb_to_hsv(i);
                    let i = hsv_to_rgb([
                        (h + hsv_shift[0]).clamp(0.0, 1.0),
                        (sat + hsv_shift[1]).clamp(0.0, 1.0),
                        (val + hsv_shift[2]).clamp(0.0, 1.0),
                    ]);
                    let t = mask.sample(at(u, km), at(v, km))[0];
                    let mix = |k: usize| to_srgb(s[k] + (i[k] - s[k]) * t);
                    [mix(0), mix(1), mix(2), 1.0]
                }))
            }
            Bake::Overlay { mask } => {
                let mask = get(mask)?;
                Some(Rgba::map(mask.width, mask.height, |u, v| {
                    [0.16, 0.08, 0.06, mask.sample(u, v)[0] * 0.6]
                }))
            }
            Bake::Strands {
                coverage, shade, ..
            } => {
                let src = get(coverage)?;
                Some(Rgba::map(src.width, src.height, |u, v| {
                    let r = src.sample(u, v)[0];
                    let l = to_srgb(1.0 + (to_linear(r) - 1.0) * shade);
                    [l, l, l, r]
                }))
            }
            Bake::Transparent => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(name: &str, slots: &[(&str, &str)], params: Vec<(u64, [f32; 4])>) -> Material {
        Material {
            name: name.into(),
            samplers: slots.iter().map(|s| s.0.to_string()).collect(),
            textures: slots.iter().map(|s| s.1.to_string()).collect(),
            params,
            shader: None,
            options: Vec::new(),
        }
    }

    fn solid(c: [u8; 4], n: usize) -> Rgba {
        Rgba::new(n, n, c.repeat(n * n))
    }

    fn s(v: f32) -> [f32; 4] {
        [v, 0.0, 0.0, 0.0]
    }

    #[test]
    fn plans_the_character_materials() {
        let eye = mat(
            "Mt_Eye_Inner",
            &[
                ("_a0", "Eye_Inner_Iris_X_Alb"),
                ("_n0", "Eye_Inner_Iris_X_Nrm"),
                ("_a1", "Eye_Inner_Sclera_X_Alb"),
                ("_gn3", "Eye_Inner_Mask_X_Gn3"),
            ],
            vec![
                (param::SCALAR[2], s(0.7)),
                (param::SCALAR[3], s(1.3)),
                (param::COLOR[2], [0.5, 0.75, 0.5, 0.44]),
            ],
        );
        assert_eq!(
            plan(&eye),
            Some(Bake::Eye {
                iris: "Eye_Inner_Iris_X_Alb".into(),
                sclera: "Eye_Inner_Sclera_X_Alb".into(),
                mask: "Eye_Inner_Mask_X_Gn3".into(),
                mask_scale: 1.3,
                iris_scale: 2.0,
                sclera_gain: 0.88,
                hsv_shift: [0.0, 0.5, 0.0],
            })
        );
        let brow = mat(
            "Mt_Eyebrow",
            &[("_a0", "Brow_Alb")],
            vec![
                (param::COLOR[2], [0.1, 0.2, 0.3, 1.0]),
                (param::COLOR[3], [0.4, 0.5, 0.6, 1.0]),
                (param::SCALAR[5], s(0.35)),
            ],
        );
        let plan_brow = plan(&brow).unwrap();
        assert_eq!(
            plan_brow.gradient(),
            Some([[0.1, 0.2, 0.3], [0.4, 0.5, 0.6]])
        );
        let shadow = mat("Mt_Eyeshadow", &[("_gn3", "Shadow_Gn3")], vec![]);
        assert_eq!(
            plan(&shadow),
            Some(Bake::Overlay {
                mask: "Shadow_Gn3".into()
            })
        );
        let cornea = mat(
            "Mt_Eye_Outer",
            &[("_n0", "N_Nrm"), ("_e0", "S_Emc")],
            vec![],
        );
        assert_eq!(plan(&cornea), Some(Bake::Transparent));
        let body = mat("Mt_Body", &[("_a0", "B_Alb"), ("_n0", "B_Nrm")], vec![]);
        assert_eq!(plan(&body), None);
    }

    #[test]
    fn eye_puts_the_iris_inside_the_mask() {
        let n = 16;
        // Mask: a disc of radius 0.25 in the centre of its texture.
        let mut mask = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let (u, v) = (
                    (x as f64 + 0.5) / n as f64 - 0.5,
                    (y as f64 + 0.5) / n as f64 - 0.5,
                );
                let m = if (u * u + v * v).sqrt() < 0.25 {
                    255
                } else {
                    0
                };
                mask.extend([m, m, m, 255]);
            }
        }
        let tex = |name: &str| match name {
            "iris" => Some(solid([0, 0, 255, 255], 8)),
            "sclera" => Some(solid([200, 200, 200, 255], n)),
            "mask" => Some(Rgba::new(n, n, mask.clone())),
            _ => None,
        };
        let out = Bake::Eye {
            iris: "iris".into(),
            sclera: "sclera".into(),
            mask: "mask".into(),
            mask_scale: 1.3,
            iris_scale: 2.0,
            sclera_gain: 0.88,
            hsv_shift: [0.0; 3],
        }
        .run(tex)
        .unwrap();
        let px = |x: usize, y: usize| &out.pixels[(y * out.width + x) * 4..][..4];
        // The sclera is scaled by 0.88 in linear space.
        let g = (to_srgb(to_linear(200.0 / 255.0) * 0.88) * 255.0).round() as u8;
        assert_eq!(px(0, 0), &[g, g, g, 255]);
        assert_eq!(px(8, 8), &[0, 0, 255, 255]);
        // The mask is scaled by 1.3: its edge moves inside 0.25 / 1.3.
        assert_eq!(px(3, 8), &[g, g, g, 255]);
    }

    #[test]
    fn hair_without_albedo_uses_the_scatter_colour() {
        let c1 = [0.4, 0.16, 0.03, 1.0];
        let hair = mat(
            "Mt_Hairs",
            &[("_a0", "Missing_Alb"), ("_gn0", "Hair_Gn0")],
            vec![(param::COLOR[1], c1)],
        );
        assert_eq!(fallback_color(&hair), Some([0.4, 0.16, 0.03]));
        let cloth = mat("Mt_Cloth", &[("_gn0", "X")], vec![(param::COLOR[1], c1)]);
        assert_eq!(fallback_color(&cloth), None);
        let no_lut = mat("Mt_Hair", &[("_a0", "A")], vec![(param::COLOR[1], c1)]);
        assert_eq!(fallback_color(&no_lut), None);
    }

    #[test]
    fn hsv_round_trips() {
        for c in [
            [0.2, 0.4, 0.6],
            [0.9, 0.1, 0.3],
            [0.5, 0.5, 0.5],
            [0.0, 0.7, 0.1],
        ] {
            let back = hsv_to_rgb(rgb_to_hsv(c));
            for k in 0..3 {
                assert!((back[k] - c[k]).abs() < 1e-5, "{c:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn strands_keep_shade_and_coverage() {
        let tex = |_: &str| Some(solid([0, 0, 0, 255], 4));
        let out = Bake::Strands {
            coverage: "x".into(),
            root: [0.0; 3],
            tip: [1.0; 3],
            shade: 0.35,
        }
        .run(tex)
        .unwrap();
        // r = 0: shade 1 - 0.35 (linear), coverage 0.
        let l = (to_srgb(0.65) * 255.0).round() as u8;
        assert_eq!(&out.pixels[..4], &[l, l, l, 0]);
    }
}

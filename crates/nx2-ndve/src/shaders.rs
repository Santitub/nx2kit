//! WGSL generation for the convolution kernels.
//!
//! Every thread computes `V` groups of four output channels for one pixel.
//! Accumulators are separate `vec4` variables with constant indices so they
//! stay in registers. For each channel the products of a tap are summed in
//! input-channel order, then taps are summed in order: the same order as
//! the reference implementation.

use std::fmt::Write;

use crate::model::Op;

const COMMON: &str = include_str!("shaders/common.wgsl");
const LANES: [&str; 4] = ["x", "y", "z", "w"];

fn with_common(src: &str) -> String {
    format!("{COMMON}\n{src}")
}

/// RGB8 frame to the packed 16-channel tensor.
pub fn pack() -> String {
    with_common(include_str!("shaders/pack.wgsl"))
}

/// Resampler network producing the per-pixel delta.
pub fn resampler() -> String {
    with_common(include_str!("shaders/resampler.wgsl"))
}

/// Bilinear upscale, delta and dither to RGB8.
pub fn finish() -> String {
    with_common(include_str!("shaders/final.wgsl"))
}

/// Parameters of one convolution kernel.
#[derive(Clone, Copy)]
pub struct Conv {
    pub op: Op,
    /// Input channels.
    pub k: usize,
    /// Output channels.
    pub n: usize,
    /// Interior width of the input tensor.
    pub in_w: usize,
    /// Interior size of the output tensor.
    pub out_w: usize,
    pub out_h: usize,
    /// vec4 groups per thread.
    pub v: usize,
}

impl Conv {
    /// Workgroups for an 8x8 tile of pixels and `v` vec4 groups per thread.
    pub fn workgroups(&self) -> (u32, u32, u32) {
        (
            self.out_w.div_ceil(8) as u32,
            self.out_h.div_ceil(8) as u32,
            (self.n / 4 / self.v) as u32,
        )
    }
}

fn header(c: &Conv) -> String {
    format!(
        "{COMMON}\n\
         const K: u32 = {k}u;\nconst KQ: u32 = {kq}u;\nconst NQ: u32 = {nq}u;\n\
         const IN_W: u32 = {in_w}u;\nconst OUT_W: u32 = {out_w}u;\nconst OUT_H: u32 = {out_h}u;\n",
        k = c.k,
        kq = c.k / 4,
        nq = c.n / 4,
        in_w = c.in_w,
        out_w = c.out_w,
        out_h = c.out_h,
    )
}

/// Accumulates one tap into `s0..s{v-1}`: input at `src[sb..]`, weights
/// at `w[wb..]` laid out `[k][n / 4]`.
fn tap_body(v: usize, indent: &str) -> String {
    let mut s = String::new();
    for i in 0..v {
        writeln!(s, "{indent}var s{i} = vec4<f32>(0.0);").unwrap();
    }
    writeln!(s, "{indent}for (var kq = 0u; kq < KQ; kq++) {{").unwrap();
    writeln!(s, "{indent}    let v = src[sb + kq];").unwrap();
    writeln!(s, "{indent}    let w0 = wb + kq * 4u * NQ;").unwrap();
    for (l, lane) in LANES.iter().enumerate() {
        for i in 0..v {
            writeln!(
                s,
                "{indent}    s{i} += v.{lane} * w[w0 + {l}u * NQ + {i}u];"
            )
            .unwrap();
        }
    }
    writeln!(s, "{indent}}}").unwrap();
    s
}

pub fn conv(c: &Conv) -> String {
    let v = c.v;
    let mut s = header(c);
    let (taps, pos) = match c.op {
        Op::Conv => (9, "let sy = y + t / 3u;\n        let sx = x + t % 3u;"),
        Op::Down => (
            4,
            "let sy = 1u + 2u * y + (t >> 1u);\n        let sx = 1u + 2u * x + (t & 1u);",
        ),
        Op::Up => unreachable!(),
    };
    s.push_str(
        "@group(0) @binding(0) var<storage, read> src: array<vec4<f32>>;\n\
         @group(0) @binding(1) var<storage, read> w: array<vec4<f32>>;\n\
         @group(0) @binding(2) var<storage, read> bias: array<vec4<f32>>;\n\
         @group(0) @binding(3) var<storage, read_write> dst: array<vec4<f32>>;\n\n\
         @compute @workgroup_size(8, 8, 1)\n\
         fn main(@builtin(global_invocation_id) id: vec3<u32>) {\n\
         \x20   let x = id.x;\n    let y = id.y;\n",
    );
    writeln!(s, "    let g = id.z * {v}u;").unwrap();
    s.push_str("    if (x >= OUT_W || y >= OUT_H) {\n        return;\n    }\n");
    for i in 0..v {
        writeln!(s, "    var a{i} = vec4<f32>(0.0);").unwrap();
    }
    writeln!(
        s,
        "    for (var t = 0u; t < {taps}u; t++) {{\n        {pos}"
    )
    .unwrap();
    s.push_str(
        "        let sb = (sy * (IN_W + 2u) + sx) * KQ;\n        let wb = t * K * NQ + g;\n",
    );
    s.push_str(&tap_body(v, "        "));
    for i in 0..v {
        writeln!(s, "        a{i} += s{i};").unwrap();
    }
    s.push_str("    }\n    let ob = ((y + 1u) * (OUT_W + 2u) + x + 1u) * NQ + g;\n");
    for i in 0..v {
        writeln!(
            s,
            "    dst[ob + {i}u] = f16r4(max(a{i} + bias[g + {i}u], vec4<f32>(0.0)));"
        )
        .unwrap();
    }
    s.push_str("}\n");
    s
}

/// Transposed 2x2 convolution onto a skip tensor; `c.in_w` and `c.out_*`
/// describe input and output (twice the size).
pub fn up(c: &Conv) -> String {
    let v = c.v;
    let mut s = header(c);
    s.push_str(
        "@group(0) @binding(0) var<storage, read> src: array<vec4<f32>>;\n\
         @group(0) @binding(1) var<storage, read> w: array<vec4<f32>>;\n\
         @group(0) @binding(2) var<storage, read> bias: array<vec4<f32>>;\n\
         @group(0) @binding(3) var<storage, read> skip: array<vec4<f32>>;\n\
         @group(0) @binding(4) var<storage, read_write> dst: array<vec4<f32>>;\n\n\
         @compute @workgroup_size(8, 8, 1)\n\
         fn main(@builtin(global_invocation_id) id: vec3<u32>) {\n\
         \x20   let x = id.x;\n    let y = id.y;\n",
    );
    writeln!(s, "    let g = id.z * {v}u;").unwrap();
    s.push_str(
        "    if (x >= OUT_W || y >= OUT_H) {\n        return;\n    }\n\
         \x20   let t = (y & 1u) * 2u + (x & 1u);\n\
         \x20   let sb = (((y >> 1u) + 1u) * (IN_W + 2u) + (x >> 1u) + 1u) * KQ;\n\
         \x20   let wb = t * K * NQ + g;\n",
    );
    s.push_str(&tap_body(v, "    "));
    s.push_str("    let ob = ((y + 1u) * (OUT_W + 2u) + x + 1u) * NQ + g;\n");
    for i in 0..v {
        writeln!(
            s,
            "    dst[ob + {i}u] = f16r4(max(f16r4(skip[ob + {i}u] + s{i}) + bias[g + {i}u], vec4<f32>(0.0)));"
        )
        .unwrap();
    }
    s.push_str("}\n");
    s
}

/// Output layer (3x3, 16 -> 16, no ReLU) fused with the residual add, RGB10
/// quantization and luma.
pub fn out16() -> String {
    let c = Conv {
        op: Op::Conv,
        k: 16,
        n: 16,
        in_w: 960,
        out_w: 960,
        out_h: 540,
        v: 4,
    };
    let mut s = header(&c);
    s.push_str(include_str!("shaders/out16.wgsl"));
    for i in 0..4 {
        writeln!(s, "    var a{i} = vec4<f32>(0.0);").unwrap();
    }
    s.push_str(
        "    for (var t = 0u; t < 9u; t++) {\n\
         \x20       let sb = ((y + t / 3u) * (IN_W + 2u) + x + t % 3u) * KQ;\n\
         \x20       let wb = t * K * NQ;\n",
    );
    s.push_str(&tap_body(4, "        "));
    for i in 0..4 {
        writeln!(s, "        a{i} += s{i};").unwrap();
    }
    s.push_str("    }\n");
    // Channel n of D lives in a{n/4}.{lane n%4}.
    let d = |n: usize| format!("f16r(a{}.{})", n / 4, LANES[n % 4]);
    let b = |n: usize| format!("bias[{}u].{}", n / 4, LANES[n % 4]);
    for sub in 0..4 {
        let (r, g, bl) = (2 * sub, 2 * sub + 1, 8 + 2 * sub);
        writeln!(
            s,
            "    store(2u * x + {sx}u, 2u * y + {sy}u, {dr}, {dg}, {db}, {br}, {bg}, {bb});",
            sx = sub & 1,
            sy = sub >> 1,
            dr = d(r),
            dg = d(g),
            db = d(bl),
            br = b(r),
            bg = b(g),
            bb = b(bl),
        )
        .unwrap();
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LAYERS;
    use wgpu::naga;

    fn validate(name: &str, src: &str) {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }

    #[test]
    fn shaders_are_valid_wgsl() {
        validate("pack", &pack());
        validate("resampler", &resampler());
        validate("final", &finish());
        validate("out16", &out16());
        // The geometry does not change the code shape; the channel counts do.
        for &(name, op, k, n) in &LAYERS[..11] {
            for v in [1, 2, 4, 8, 16].into_iter().filter(|v| (n / 4) % v == 0) {
                let c = Conv {
                    op,
                    k,
                    n,
                    in_w: 64,
                    out_w: 64,
                    out_h: 32,
                    v,
                };
                let src = if op == Op::Up { up(&c) } else { conv(&c) };
                validate(&format!("{name} v={v}"), &src);
            }
        }
    }
}

// Bilinear upscale of the quantized picture (clamp to edge), plus the
// resampler delta, plus dither; rounded to 8 bits. Each invocation writes
// four horizontally adjacent pixels (three packed words).

@group(0) @binding(0) var<storage, read> picture: array<f32>;
@group(0) @binding(1) var<storage, read> delta: array<f32>;
@group(0) @binding(2) var<storage, read> dither: array<f32>;
@group(0) @binding(3) var<storage, read_write> out: array<u32>;

fn px(x: i32, y: i32, c: u32) -> f32 {
    let cx = u32(clamp(x, 0, 1919));
    let cy = u32(clamp(y, 0, 1079));
    return picture[(cy * 1920u + cx) * 3u + c];
}

@compute @workgroup_size(64, 4)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let gx = id.x;
    let oy = id.y;
    if (gx >= 640u || oy >= 1440u) {
        return;
    }
    let ys = (f32(oy) + 0.5) * 0.75 - 0.5;
    let y0 = floor(ys);
    let fy = ys - y0;
    let iy = i32(y0);
    var bytes: array<u32, 12>;
    for (var q = 0u; q < 4u; q++) {
        let ox = gx * 4u + q;
        let xs = (f32(ox) + 0.5) * 0.75 - 0.5;
        let x0 = floor(xs);
        let fx = xs - x0;
        let ix = i32(x0);
        let d = delta[oy * 2560u + ox];
        let dth = ((oy % 512u) * 512u + ox % 512u) * 3u;
        for (var c = 0u; c < 3u; c++) {
            let top = px(ix, iy, c) * (1.0 - fx) + px(ix + 1, iy, c) * fx;
            let bot = px(ix, iy + 1, c) * (1.0 - fx) + px(ix + 1, iy + 1, c) * fx;
            let v = (top * (1.0 - fy) + bot * fy) + d;
            let k = clamp(round(v * 255.0 + dither[dth + c]), 0.0, 255.0);
            bytes[q * 3u + c] = u32(k);
        }
    }
    let o = (oy * 640u + gx) * 3u;
    for (var wd = 0u; wd < 3u; wd++) {
        out[o + wd] = bytes[wd * 4u] | (bytes[wd * 4u + 1u] << 8u)
            | (bytes[wd * 4u + 2u] << 16u) | (bytes[wd * 4u + 3u] << 24u);
    }
}

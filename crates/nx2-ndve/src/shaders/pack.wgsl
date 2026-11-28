// RGB8 frame -> 2x2-packed 16-channel tensor (960x540 plus a zero border).
// Channel 4s+c holds pixel (2x+sx, 2y+sy) channel c, s = 2sy+sx; alpha is 1.

@group(0) @binding(0) var<storage, read> rgb: array<u32>;
@group(0) @binding(1) var<storage, read> unorm8: array<f32>;
@group(0) @binding(2) var<storage, read_write> dst: array<f32>;

fn byte_at(i: u32) -> u32 {
    return (rgb[i >> 2u] >> ((i & 3u) * 8u)) & 0xffu;
}

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = id.x;
    let y = id.y;
    if (x >= 960u || y >= 540u) {
        return;
    }
    let base = ((y + 1u) * 962u + x + 1u) * 16u;
    for (var s = 0u; s < 4u; s++) {
        let i = ((2u * y + (s >> 1u)) * 1920u + 2u * x + (s & 1u)) * 3u;
        dst[base + 4u * s] = f16r(unorm8[byte_at(i)]);
        dst[base + 4u * s + 1u] = f16r(unorm8[byte_at(i + 1u)]);
        dst[base + 4u * s + 2u] = f16r(unorm8[byte_at(i + 2u)]);
        dst[base + 4u * s + 3u] = 1.0;
    }
}

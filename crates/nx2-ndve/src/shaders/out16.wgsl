// Output layer epilogue. Pixel (2x+sx, 2y+sy), s = 2sy+sx, channel c
// takes D[(2s, 2s+1, 8+2s)[c]]; value = (picture + D) + bias, clamped and
// quantized to 10 bits (RGB10A2). Its Rec.709 luma is stored as f16 for
// the resampler.

const KR: f32 = 0.2125999927520751953125;
const KG: f32 = 0.715200006961822509765625;
const KB: f32 = 0.072200000286102294921875;

@group(0) @binding(0) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read> w: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> bias: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> rgb: array<u32>;
@group(0) @binding(4) var<storage, read> unorm8: array<f32>;
@group(0) @binding(5) var<storage, read> unorm10: array<f32>;
@group(0) @binding(6) var<storage, read_write> picture: array<f32>;
@group(0) @binding(7) var<storage, read_write> luma: array<f32>;

fn byte_at(i: u32) -> u32 {
    return (rgb[i >> 2u] >> ((i & 3u) * 8u)) & 0xffu;
}

fn quantize10(v: f32) -> f32 {
    return unorm10[u32(round(clamp(v, 0.0, 1.0) * 1023.0))];
}

fn store(px: u32, py: u32, dr: f32, dg: f32, db: f32, br: f32, bg: f32, bb: f32) {
    let p = py * 1920u + px;
    let r = quantize10((unorm8[byte_at(p * 3u)] + dr) + br);
    let g = quantize10((unorm8[byte_at(p * 3u + 1u)] + dg) + bg);
    let b = quantize10((unorm8[byte_at(p * 3u + 2u)] + db) + bb);
    picture[p * 3u] = r;
    picture[p * 3u + 1u] = g;
    picture[p * 3u + 2u] = b;
    luma[p] = f16r((r * KR + g * KG) + b * KB);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = id.x;
    let y = id.y;
    if (x >= 960u || y >= 540u) {
        return;
    }

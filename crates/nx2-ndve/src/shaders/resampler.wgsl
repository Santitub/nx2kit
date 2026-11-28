// Resampler network: one 64-thread workgroup per 8x8 output block. The
// 16x16 luma window X starts at (6*bx - 5, 6*by - 5), clamped to the frame.
// Five blocks X <- ReLU(sum_g (W1_g X) W2_g), then a sixth without ReLU
// whose top-left 8x8 is the delta added to the bilinear upscale.
//
// Thread (j, q) computes rows 4q..4q+3 of column j, so every value loaded
// from shared memory feeds four multiply-adds.

@group(0) @binding(0) var<storage, read> luma: array<f32>;
// [block][g][k][m] as vec4 over m.
@group(0) @binding(1) var<storage, read> w1: array<vec4<f32>>;
// [block][g][k][n].
@group(0) @binding(2) var<storage, read> w2: array<f32>;
@group(0) @binding(3) var<storage, read_write> delta: array<f32>;

// X[row][col].
var<workgroup> xm: array<f32, 256>;
// H_g transposed: ht[col][row], as vec4 over rows.
var<workgroup> h0: array<vec4<f32>, 64>;
var<workgroup> h1: array<vec4<f32>, 64>;

@compute @workgroup_size(16, 4)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let j = lid.x;
    let q = lid.y;
    let c = u32(clamp(6 * i32(wg.x) - 5 + i32(j), 0, 1919));
    for (var r = 0u; r < 4u; r++) {
        let i = 4u * q + r;
        let row = u32(clamp(6 * i32(wg.y) - 5 + i32(i), 0, 1079));
        xm[i * 16u + j] = luma[row * 1920u + c];
    }
    workgroupBarrier();

    for (var blk = 0u; blk < 6u; blk++) {
        // H_g[4q..4q+3][j] = sum_k W1_g[4q..][k] * X[k][j]
        let b1 = blk * 128u;
        var a0 = vec4<f32>(0.0);
        var a1 = vec4<f32>(0.0);
        for (var k = 0u; k < 16u; k++) {
            let xv = xm[k * 16u + j];
            a0 += w1[b1 + k * 4u + q] * xv;
            a1 += w1[b1 + 64u + k * 4u + q] * xv;
        }
        h0[j * 4u + q] = a0;
        h1[j * 4u + q] = a1;
        workgroupBarrier();

        // Y[4q..4q+3][j] = sum_g sum_k H_g[4q..][k] * W2_g[k][j]
        let b2 = blk * 512u;
        var y0 = vec4<f32>(0.0);
        var y1 = vec4<f32>(0.0);
        for (var k = 0u; k < 16u; k++) {
            y0 += h0[k * 4u + q] * w2[b2 + k * 16u + j];
            y1 += h1[k * 4u + q] * w2[b2 + 256u + k * 16u + j];
        }
        var y = y0 + y1;
        if (blk < 5u) {
            y = max(y, vec4<f32>(0.0));
        }
        for (var r = 0u; r < 4u; r++) {
            xm[(4u * q + r) * 16u + j] = y[r];
        }
        workgroupBarrier();
    }
    if (q < 2u && j < 8u) {
        for (var r = 0u; r < 4u; r++) {
            let i = 4u * q + r;
            delta[(wg.y * 8u + i) * 2560u + wg.x * 8u + j] = xm[i * 16u + j];
        }
    }
}

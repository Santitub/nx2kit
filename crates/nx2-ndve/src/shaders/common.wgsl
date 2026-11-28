// Rounds an f32 to the nearest f16 value (ties to even) and returns it as
// f32. Done with integer arithmetic so the result does not depend on the
// driver's f16 conversion.
fn f16r(v: f32) -> f32 {
    let bits = bitcast<u32>(v);
    let sign = bits & 0x80000000u;
    let a = bits & 0x7fffffffu;
    if (a >= 0x7f800000u) {
        return v;
    }
    if (a >= 0x477ff000u) {
        return bitcast<f32>(sign | 0x7f800000u);
    }
    if (a < 0x38800000u) {
        // f16 subnormal range: multiples of 2^-24.
        let q = round(abs(v) * 16777216.0);
        return bitcast<f32>(sign | bitcast<u32>(q * 5.9604644775390625e-8));
    }
    let lsb = (a >> 13u) & 1u;
    return bitcast<f32>(sign | ((a + 0xfffu + lsb) & 0xffffe000u));
}

fn f16r4(v: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(f16r(v.x), f16r(v.y), f16r(v.z), f16r(v.w));
}

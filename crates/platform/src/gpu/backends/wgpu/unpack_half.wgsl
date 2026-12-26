// Convert a low binary16 word. Every nonzero subnormal is a normal
// binary32 value and an exact integer multiple of 2^-24.
fn nc_unpack_half(x: u32) -> f32 {
    let s = (x & 0x8000u) << 16u;
    let e = (x >> 10u) & 31u;
    let f = x & 0x3ffu;
    if (e == 0u) {
        return bitcast<f32>(s | bitcast<u32>(f32(f) * 0.000000059604644775390625f));
    }
    let exponent = select(e + 112u, 255u, e == 31u);
    return bitcast<f32>(s | (exponent << 23u) | (f << 13u));
}

// Unpack the two lanes without requesting native 16-bit arithmetic.
fn nc_unpack_halves(bits: u32) -> vec2<f32> {
    return vec2<f32>(nc_unpack_half(bits), nc_unpack_half(bits >> 16u));
}

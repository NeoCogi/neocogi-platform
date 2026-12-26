// Round to nearest with ties to even. A carry out of the high
// significand bit increments the exponent, including at overflow.
fn nc_pack_half(x: f32) -> u32 {
    let bits = bitcast<u32>(x);
    let s = (bits >> 16u) & 0x8000u;
    let e = (bits >> 23u) & 255u;
    let f = bits & 0x7fffffu;
    if (e >= 143u) {
        return s | select(0x7c00u, 0x7e00u, e == 255u && f != 0u);
    }
    if (e < 102u) { return s; }
    if (e < 113u) {
        // Subnormal. Retain the implicit one, shifting 14 to 24 bits.
        let v = f | 0x800000u;
        let shift = 126u - e;
        let bias = (1u << (shift - 1u)) - 1u + ((v >> shift) & 1u);
        return s | ((v + bias) >> shift);
    }
    let rounded = (f + 0xfffu + ((f >> 13u) & 1u)) >> 13u;
    return s | (((e - 112u) << 10u) + rounded);
}

// The first component is always in bits 0 through 15.
fn nc_pack_halves(v: vec2<f32>) -> u32 {
    return nc_pack_half(v.x) | (nc_pack_half(v.y) << 16u);
}

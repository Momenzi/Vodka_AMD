
uint pack_title_rgb9e5(float3 color) {
    color = float3(color.r > 0.0 ? min(color.r, 65408.0) : 0.0,
                   color.g > 0.0 ? min(color.g, 65408.0) : 0.0,
                   color.b > 0.0 ? min(color.b, 65408.0) : 0.0);
    float peak = max(asfloat(0x37800000u), max(color.r, max(color.g, color.b)));
    uint bias_bits = (asuint(peak) + 0x07804000u) & 0x7f800000u;
    precise float3 mantissa = color + asfloat(bias_bits);
    uint3 m = asuint(mantissa) & 511u;
    uint exponent = (bias_bits << 4u) + 0x10000000u;
    return m.r | (m.g << 9u) | (m.b << 18u) | exponent;
}

// NaN and negative values become 0. Infinity, a very bright sample, stays bright.
float3 finite_radiance(float3 color) {
    return min(max(color, 0.0), 65504.0);
}

float tint_scale(uint flags) {
    return asfloat(0x3f800000u | (flags >> 8u));
}

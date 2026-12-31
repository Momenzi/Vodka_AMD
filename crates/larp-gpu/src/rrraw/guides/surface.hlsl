
float3 env_brdf(float3 f0, float alpha, float ndotv) {
    ndotv = abs(ndotv);
    float4 x = float4(1.0, ndotv, ndotv * ndotv, ndotv * ndotv * ndotv);
    float4 y = float4(1.0, alpha, alpha * alpha, alpha * alpha * alpha);
    float2x2 m1 = float2x2(0.99044, -1.28514, 1.29678, -0.755907);
    float3x3 m2 = float3x3(1.0, 2.92338, 59.4188, 20.3225, -27.0302, 222.592, 121.563, 626.13, 316.627);
    float2x2 m3 = float2x2(0.0365463, 3.32707, 9.0632, -9.04756);
    float3x3 m4 = float3x3(1.0, 3.59685, -1.36772, 9.04401, -16.3174, 9.22949, 5.56589, 19.7886, -20.2123);
    float bias = dot(mul(m1, x.xy), y.xy) * rcp(dot(mul(m2, x.xyw), y.xyw));
    float scale = dot(mul(m3, x.xy), y.xy) * rcp(dot(mul(m4, x.xzw), y.xyw));
    bias *= saturate(f0.g * 50.0);
    return mad(f0, max(0.0, scale), max(0.0, bias));
}

float3 unpack_normal(uint word, bool x_high) {
    uint low = word & 0xfffu;
    uint high = (word >> 12u) & 0xfffu;
    float2 enc = float2(x_high ? uint2(high, low) : uint2(low, high)) / 2047.5 - 1.0;
    float3 n = float3(enc, 1.0 - abs(enc.x) - abs(enc.y));
    float fold = saturate(-n.z);
    n.x -= n.x >= 0.0 ? fold : -fold;
    n.y -= n.y >= 0.0 ? fold : -fold;
    return normalize(n);
}

float guide_distance(float distance) {
    return !isfinite(distance) ? 0.0 : (distance < 0.0 ? 65504.0 : distance);
}

static const int2 neighbors[24] = {
    int2(-1, 0), int2(1, 0), int2(0, -1), int2(0, 1),
    int2(-1, -1), int2(1, -1), int2(-1, 1), int2(1, 1),
    int2(-2, 0), int2(2, 0), int2(0, -2), int2(0, 2),
    int2(-2, -1), int2(-2, 1), int2(2, -1), int2(2, 1),
    int2(-1, -2), int2(1, -2), int2(-1, 2), int2(1, 2),
    int2(-2, -2), int2(2, -2), int2(-2, 2), int2(2, 2)
};


cbuffer Constants : register(b0) {
    uint2 size;
    uint unused;
    uint rough_bias_bits;
    float3 right;
    float scale_x;
    float3 up;
    float scale_y;
    float3 back;
    uint flags;
    uint2 grid;
};
Texture2D<float4> water_in : register(t0);
Texture2D<float> water_depth_in : register(t1);
Texture2D<float> depth_in : register(t2);
Texture2D<float2> water_hit_in : register(t3);
Texture2D<uint> water_owner_in : register(t4);
ByteAddressBuffer frame_in : register(t5);
RWTexture2D<float4> specular_out : register(u0);
RWTexture2D<float4> normals_out : register(u1);
RWTexture2D<float> hit_out : register(u2);

bool water_surface(float4 water) {
    return any(water.rgb) && ((uint(round(saturate(water.a) * 255.0))) & 63u) != 0u;
}

bool water_traced(uint2 p) {
    if ((flags & 2u) == 0u) return true;
    uint word = water_owner_in[p];
    return word != 0xffffffffu && (word & 0x20000000u) == 0u;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    RAW_GATE
    if (any(id.xy >= size)) return;
    float4 water = water_in[id.xy];
    float water_depth = water_depth_in[id.xy];
    if (!water_surface(water) || !(water_depth > 0.0) || water_depth < depth_in[id.xy] * 0.999) return;

    uint3 b = uint3(round(saturate(water.rgb) * 255.0));
    float3 n = unpack_normal(b.x | (b.y << 8u) | (b.z << 16u), false);
    float bias = asfloat((flags & 1u) != 0u ? frame_in.Load(rough_bias_bits) : rough_bias_bits);
    bias = isfinite(bias) ? bias : 0.0;
    uint mask = uint(round(saturate(water.a) * 255.0)) & 63u;
    float roughness = saturate(float(mask) / 63.0 + bias);
    float2 ndc = (float2(id.xy) + 0.5) / float2(size) * float2(2.0, -2.0) + float2(-1.0, 1.0);
    float3 ray = normalize(ndc.x / scale_x * right + ndc.y / scale_y * up - back);
    float ndotv = saturate(dot(n, -ray));

    bool full = all(grid == size);
    int stride = full ? 1 : 2;
    int2 center = int2(id.xy / stride);
    float distance = water_hit_in[center].x;
    if (!water_traced(center) || !isfinite(distance) || distance == 0.0) {
        distance = 0.0;
        float best = 16.0;
        [loop]
        for (uint i = 0u; i < 24u; ++i) {
            if (i == 8u && distance != 0.0) break;
            int2 tap = center + neighbors[i];
            if (any(tap < 0) || any(tap >= int2(grid))) continue;
            if (!water_traced(tap)) continue;
            float d = water_hit_in[tap].x;
            if (!isfinite(d) || d == 0.0) continue;
            int2 at = int2(id.xy) + neighbors[i] * stride;
            if (any(at < 0) || any(at >= int2(size)) || !water_surface(water_in[at])) continue;
            float separation = dot(float2(neighbors[i]), float2(neighbors[i]));
            if (separation < best) {
                distance = d;
                best = separation;
            }
        }
    }
    specular_out[id.xy] = float4(env_brdf(0.02, roughness * roughness, ndotv), 1.0);
    normals_out[id.xy] = float4(n, roughness);
    hit_out[id.xy] = guide_distance(distance);
}

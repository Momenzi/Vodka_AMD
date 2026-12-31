
cbuffer Constants : register(b0) {
    uint2 size;
    uint2 grid;
    float3 right;
    float scale_x;
    float3 up;
    float scale_y;
    float3 back;
    float unused;
    uint has_owners;
};
Texture2D<uint2> layer_in : register(t0);
Texture2D<float> depth_in : register(t1);
Texture2D<float2> distance_in : register(t2);
Texture2D<uint> owners_in : register(t3);
RWTexture2D<float4> specular_out : register(u0);
RWTexture2D<float4> normals_out : register(u1);
RWTexture2D<float> hit_out : register(u2);
#ifdef GLASS_REFLECTOR
RWTexture2D<float> reflector_out : register(u3);
RWTexture2D<float4> albedo_out : register(u4);
#else
RWTexture2D<float4> albedo_out : register(u3);
#endif

bool glass_surface(uint2 word) {
    return (word.x & 0xffffffu) != 0u && asfloat(word.y) > 0.0;
}

bool glass_traced(uint2 p) {
    if (has_owners == 0u) return true;
    uint word = owners_in[p];
    return word != 0xffffffffu && (word & 0xa0000000u) == 0x80000000u;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    RAW_GATE
    if (any(id.xy >= size)) return;
    uint2 layer = layer_in[id.xy];
    float glass_depth = asfloat(layer.y);
    float scene_depth = depth_in[id.xy];
#ifdef GLASS_REFLECTOR
    reflector_out[id.xy] = scene_depth;
#endif
    if (!glass_surface(layer) || glass_depth < scene_depth * 0.999) return;

    float3 n = unpack_normal(layer.x, false);
    float roughness = float((layer.x >> 24u) & 31u) / 31.0;
    float2 ndc = (float2(id.xy) + 0.5) / float2(size) * float2(2.0, -2.0) + float2(-1.0, 1.0);
    float3 ray = normalize(ndc.x / scale_x * right + ndc.y / scale_y * up - back);
    float ndotv = saturate(dot(n, -ray));
    int2 center = int2(min(id.xy * grid / size, grid - 1u));
    float distance = distance_in[center].x;
    if (!glass_traced(center) || !isfinite(distance) || distance == 0.0) {
        distance = 0.0;
        float best = 16.0;
        [loop]
        for (uint i = 0u; i < 24u; ++i) {
            if (i == 8u && distance != 0.0) break;
            int2 tap = center + neighbors[i];
            if (any(tap < 0) || any(tap >= int2(grid))) continue;
            if (!glass_traced(tap)) continue;
            float d = distance_in[tap].x;
            if (!isfinite(d) || d == 0.0) continue;
            int2 at = int2(id.xy) + neighbors[i];
            if (any(at < 0) || any(at >= int2(size))) continue;
            uint2 candidate = layer_in[at];
            if (!glass_surface(candidate)) continue;
            float separation = dot(float2(neighbors[i]), float2(neighbors[i]));
            if (separation < best && dot(n, unpack_normal(candidate.x, false)) > 0.95) {
                distance = d;
                best = separation;
            }
        }
    }
    float3 spec = env_brdf(0.04, roughness * roughness, ndotv);
    specular_out[id.xy] = float4(spec, 1.0);
    normals_out[id.xy] = float4(n, roughness);
    hit_out[id.xy] = guide_distance(distance);
#ifdef GLASS_REFLECTOR
    reflector_out[id.xy] = glass_depth;
#endif
    float fresnel = saturate(max(spec.r, max(spec.g, spec.b)));
    float keep = saturate(1.0 - saturate(fresnel * 2.5 + 0.35 * (1.0 - roughness)));
    float4 a = albedo_out[id.xy];
    albedo_out[id.xy] = float4(a.rgb * keep, a.a);
}

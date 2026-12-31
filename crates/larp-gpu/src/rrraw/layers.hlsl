
cbuffer Set : register(b0) {
    uint2 extent;
    uint count;
    uint flags;
};
Texture2D<float4> samples : register(t0);
Texture2D<uint> owners : register(t1);
RWTexture2D<uint> lit : register(u0);
RWTexture2D<uint> second_lit : register(u1);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    RAW_GATE
    if (any(id.xy >= extent)) return;

    uint word = owners[id.xy];
    bool filled = (word & (1u << 29u)) != 0u;
    if (word == 0xffffffffu || (filled && count == 0u && (flags & 1u) != 0u)) return;

    float3 color = samples[id.xy].rgb;
    // A sample brighter than 48 is brought down to 48 with its hue: a 0 here shows as a black hole.
    color = finite_radiance(color);
    color *= 48.0 / max(48.0, max(color.r, max(color.g, color.b)));
    float scale = 1.0;
    if ((word & (1u << 31u)) != 0u) {
        uint tag = (word >> 24u) & 3u;
        if (filled && count != 0u && count != 4u) {
            scale = 0.0;
        } else if (count == 7u) {
            scale = 4.0 / float(tag + 1u);
        } else if (count >= 5u) {
            scale = exp2(float(4u - tag));
        } else if (count != 0u) {
            scale = 4.0 / float(count);
        }
    }
    color *= scale;
    float peak = max(color.r, max(color.g, color.b));
    if (scale > 1.0 && peak > 24.0) color *= 24.0 / peak;
    color.r = (flags & 2u) != 0u ? color.r * tint_scale(flags) : color.r;

    uint packed = pack_title_rgb9e5(color);
    lit[id.xy] = packed;
    if ((flags & 4u) != 0u) second_lit[id.xy] = packed;
}

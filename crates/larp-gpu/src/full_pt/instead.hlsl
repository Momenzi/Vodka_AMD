// Puts the path traced light in the places the title's own final shading
// reads. Each entry runs on the root signature of one of the title's passes,
// right after it:
//  putLight    34fb51b8a0312e82, its filter of the indirect light
//  putWaves    the same pass, the light that waves throw on what is above them
//  putGleam    71883e40620a567a, its filter of the reflections
//  putGleamB   dce085c07b9414b6, the blur after that (-DBLUR)
//  lampsKnown, lampsTaken  307e048e4cdd99d4, its lamps of each tile
//  wideCone    117143a278e9a631, what it takes to hide a pixel's mirror
//  noProbes    b538852f58c99307, where it puts its light probes
//  noTiles     2cc4c197ee29e291, its lists of the tiles that mirror
#include "shared.hlsli"
cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
cbuffer CbMain : register(b128, space1) { uint4 cbMain_d[43]; };
RWByteAddressBuffer world : register(u247, space1);
#ifdef TABLES
ByteAddressBuffer lists : register(t252, space1);
#endif

uint pack9e5(float3 rgb)
{
    float3 c = min(max(rgb, 0.0), 65408.0);
    float m = max(1.52587891e-05, max(c.x, max(c.y, c.z)));
    uint e = (asuint(m) + 125845504u) & 2139095040u;
    float b = asfloat(e);
    uint r = asuint(b + c.x) & 511u;
    return ((e << 4) + 268435456u) | (asuint(b + c.z) << 18) | ((asuint(b + c.y) & 511u) << 9) | r;
}
float3 unpack9e5(uint v)
{
    float s = exp2(float(v >> 27) - 24.0);
    return float3(v & 511u, (v >> 9) & 511u, (v >> 18) & 511u) * s;
}
// Whether this pixel takes ours: by how much, 0 where the title's stays.
uint edgeOf(uint width) { return uint(asfloat(world.Load(108)) * float(width)) & ~7u; }
float share(uint2 id, uint2 full, out bool seam)
{
    seam = false;
    uint2 f = world.Load2(16);
    float amount = asfloat(world.Load(104)), farFade = asfloat(world.Load(116));
    if (world.Load(4) != MAGIC || amount <= 0.0 || world.Load(OFF_PATH + 392u) == 0u || any(full != f.xy) || any(id >= f.xy) || f.x * f.y > PIXELS) return 0.0;
    uint edge = edgeOf(f.x);
    if (id.x < edge) { seam = id.x + 2u > edge; return 0.0; }
    float z = asfloat(world.Load(OFF_FG + (id.y * f.x + id.x) * 16u));
    return z > 0.0 ? saturate((farFade - z) / (0.2 * farFade)) : 0.0;
}

// What of the title's own work was left out: its places hold nothing then.
uint cut() { return world.Load(112) >> 16; }
bool bare(uint2 id, uint2 full)
{
    uint2 f = world.Load2(16);
    return all(full == f.xy) && all(id < f.xy) && !(asfloat(world.Load(OFF_FG + (id.y * f.x + id.x) * 16u)) > 0.0);
}

#ifdef LIGHT
Texture2D<uint4> giFlags : register(t12, space2);
Texture2D<uint4> sorts : register(t5, space2); // the title's stencil: 8 lets light through
RWTexture2D<float4> lightFloat : register(u6, space2);
RWTexture2D<float4> lightPacked : register(u7, space2);
RWTexture2D<float4> thruPacked : register(u4, space2);
RWTexture2D<float4> thruFloat : register(u5, space2);
cbuffer CbTone : register(b131, space1) { uint4 cbTone_d[43]; };
[numthreads(8, 8, 1)]
void putLight(uint3 id : SV_DispatchThreadID)
{
    uint2 full = uint2(asfloat(cbMain_d[1].xy) + 0.5);
    if (all(id.xy == 0u)) { MARK(4u) world.Store2(OFF_PATH + 404u, full); }
    bool line_; float part = share(id.xy, full, line_);
    bool packed = cbMain_d[2].w != 0u;
    if (line_) { if (packed) lightPacked[id.xy] = asfloat(pack9e5(8.0)).xxxx; else lightFloat[id.xy] = 8.0; }
    bool tight = cbTone_d[42].x != 0u, empty = (cut() & 4u) != 0u;
    if (empty && bare(id.xy, full))
    {
        if (packed) lightPacked[id.xy] = asfloat(pack9e5(0.0)).xxxx; else lightFloat[id.xy] = 0.0;
        if (tight) thruPacked[id.xy] = asfloat(pack9e5(0.0)).xxxx; else thruFloat[id.xy] = 0.0;
    }
    if (part <= 0.0) return;
    float3 was = packed ? unpack9e5(asuint(lightPacked[id.xy].x)) : lightFloat[id.xy].rgb;
    float4 kept = unpackHalf4(world.Load2(OFF_LIGHT + (id.y * full.x + id.x) * 8u));
    uint beside = world.Load(OFF_THRU + (id.y * full.x + id.x) * 4u);
    // People's was smoothed ("skin"), and lies in the other place.
    bool skin = kept.w > 0.5 && beside != 0xffffffffu;
    float3 ours = skin ? unpack9e5(beside) : kept.rgb;
    if (all((id.xy & 15u) == 7u))
    {
        world.InterlockedAdd(OFF_PATH + 440u, uint(min(lum(was) * 4096.0, 262143.0)));
        world.InterlockedAdd(OFF_PATH + 444u, uint(min(lum(ours) * 4096.0, 262143.0)));
        world.InterlockedAdd(OFF_PATH + 448u, 1u);
    }
    if (empty) was = ours;
    // What lets light through, and what lies under a varnish or water.
    if (giFlags.Load(int3(id.xy, 0)).y & 8u)
    {
        float3 behind = tight ? unpack9e5(asuint(thruPacked[id.xy].x)) : thruFloat[id.xy].rgb;
        if (sorts.Load(int3(id.xy, 0)).y & 8u) world.Store(OFF_LEAF + ((id.y >> 3) * ((full.x + 7u) >> 3) + (id.x >> 3)) * 4u, world.Load(0));
        uint v = skin ? 0xffffffffu : beside;
        // Not known before this frame: about what comes to its front.
        float3 far_ = v != 0xffffffffu ? unpack9e5(v) : cut() & 5u ? 0.6 * ours : behind;
        behind = lerp(behind, far_, part);
        if (tight) thruPacked[id.xy] = asfloat(pack9e5(behind)).xxxx; else thruFloat[id.xy] = float4(behind, 0.0);
    }
    else if (empty) { if (tight) thruPacked[id.xy] = asfloat(pack9e5(0.0)).xxxx; else thruFloat[id.xy] = 0.0; }
    ours = lerp(was, ours, part);
    if (packed) lightPacked[id.xy] = asfloat(pack9e5(ours)).xxxx;
    else lightFloat[id.xy] = float4(ours, 0.0);
}
#endif

#ifdef WAVES
// The title lets moving patches of light play on hulls, piers and quays where water
// lies below. How strong they are its light probes tell: how high above the water
// a place is, how much of the sun and of the sky the waves send there (6, 5 and 5
// bits, for every other pixel). Those probes are left out while ours is the light
// (CUT 1), and what they last knew would be read again at places that change with
// each frame: that flickers. This works the same out from where water was seen
// ("tides", glass.hlsl), with the same ways for every pixel in every frame.
RWTexture2D<float4> waves : register(u10, space2);
cbuffer CbAll : register(b129, space1) { uint4 cbAll_d[181]; };
cbuffer CbTone : register(b131, space1) { uint4 cbTone_d[43]; };
// How surely there is water of this level around here, and how much of it has sun.
float2 waterAt(float2 at, float level)
{
    float2 f = at - 0.5;
    int2 base = int2(floor(f));
    f -= float2(base);
    float2 sum = 0.0;
    [unroll] for (uint i = 0u; i < 4u; i++)
    {
        int2 c = base + int2(i & 1u, i >> 1);
        uint2 had = world.Load2(shoreAt(c));
        if ((had.x & 255u) != shoreTag(c) || !(abs(asfloat(had.y) - level) < 1.0)) continue;
        float w = ((i & 1u) ? f.x : 1.0 - f.x) * ((i >> 1) ? f.y : 1.0 - f.y) * saturate(float(had.x >> 24) / 12.0);
        sum += float2(w, w * float((had.x >> 16) & 255u) / 255.0);
    }
    return sum;
}
bool levelAt(float2 at, out float level)
{
    float2 f = at / SHORE_WIDE;
    int2 mid = int2(floor(f));
    float best = 0.0;
    level = 0.0;
    [loop] for (int i = 0; i < 9; i++)
    {
        int2 c = mid + int2(i % 3 - 1, i / 3 - 1);
        uint2 had = world.Load2(wideAt(c));
        if ((had.x & 255u) != wideTag(c) || (had.x >> 24) < 4u) continue;
        float w = saturate(1.6 - length(float2(c) + 0.5 - f));
        if (w > best) { best = w; level = asfloat(had.y); }
    }
    float near_ = level, sum = 0.0, all_ = 0.0;
    if (!(best > 0.0)) return false;
    [loop] for (int j = 0; j < 9; j++)
    {
        int2 c = mid + int2(j % 3 - 1, j / 3 - 1);
        uint2 had = world.Load2(wideAt(c));
        if ((had.x & 255u) != wideTag(c) || (had.x >> 24) < 4u || !(abs(asfloat(had.y) - near_) < 1.0)) continue;
        float w = saturate(1.6 - length(float2(c) + 0.5 - f));
        sum += w * asfloat(had.y); all_ += w;
    }
    level = all_ > 0.0 ? sum / all_ : near_;
    return isfinite(level);
}
// How strong the title has them here: a map of the world tells.
float wavesHere(float2 at)
{
    uint3 had = world.Load3(OFF_WORN + 48u); // "materials"
    if (world.Load(976) != 1u || had.x == 0u || had.x >= 606783u || int(had.z) <= 0) return 0.0;
    ByteAddressBuffer about = ResourceDescriptorHeap[had.x];
    Texture2D<float4> tells = ResourceDescriptorHeap[min(had.z & 0xfffffffu, 606782u)];
    float3 b = asfloat(about.Load3(836u + had.y));
    float2 uv = (at - b.xy) / (b.z - b.x), size;
    if (!all(uv >= 0.0) || !all(uv <= 1.0)) return 0.0;
    tells.GetDimensions(size.x, size.y);
    float2 p = uv * size - 0.5, f = frac(p);
    int2 q = int2(floor(p));
    float v = 0.0;
    [unroll] for (uint i = 0u; i < 4u; i++)
        v += tells.Load(int3(clamp(q + int2(i & 1u, i >> 1), 0, int2(size) - 1), 0)).z * ((i & 1u) ? f.x : 1.0 - f.x) * ((i >> 1) ? f.y : 1.0 - f.y);
    v *= asfloat(cbAll_d[118].x);
    return isfinite(v) ? saturate(v) : 0.0;
}
[numthreads(8, 8, 1)]
void putWaves(uint3 id : SV_DispatchThreadID)
{
    uint2 full = uint2(asfloat(cbMain_d[1].xy) + 0.5), p = id.xy * 2u;
    if (!(cut() & 1u) || any(p >= full)) return;
    uint2 known = world.Load2(16);
    if (any(known != full)) return;
    uint found = 63u;
    uint2 g = world.Load2(OFF_FG + (p.y * full.x + p.x) * 16u);
    float z = asfloat(g.x), level = 0.0, range = asfloat(cbAll_d[172].w);
    if (z > 0.0 && z < 80.0 && range > 0.0)
    {
        uint a = OFF_CAM + (world.Load(0) & 1u) * 96u;
        float2 uv = (float2(p) + 0.5) / float2(full);
        float3 at = (asfloat(world.Load3(a)) * (uv.x * 2.0 - 1.0) + asfloat(world.Load3(a + 16u)) * (1.0 - 2.0 * uv.y) + asfloat(world.Load3(a + 32u))) * z + asfloat(world.Load3(a + 48u));
        if (levelAt(at.xy, level) && at.z > level - 0.05 && at.z < level + range)
        {
            float3 n = unpackNormal(g.y), l = asfloat(world.Load3(48));
            float high = max(at.z - level, 0.02), lobe = asfloat(cbTone_d[29].w), sky = 0.0, sun = 0.0;
            if (!(lobe >= 0.0 && lobe < 0.98)) lobe = 0.6;
            [loop] for (uint i = 0u; i < 12u; i++)
            {
                float down = (float(i) + 0.5) / 12.0, wide = sqrt(1.0 - down * down), turn = 2.39996323 * float(i);
                float3 d = float3(cos(turn) * wide, sin(turn) * wide, -down);
                float front = saturate(0.5 + 4.0 * dot(n, d)), away = high / down;
                if (front <= 0.0 || away * wide > 60.0) continue;
                float2 has = waterAt(at.xy + d.xy * away, level);
                float k = 1.0 + lobe * lobe - 2.0 * lobe * dot(l, float3(d.xy, down));
                sky += front * has.x;
                sun += front * has.y * (1.0 - lobe * lobe) / (k * sqrt(k));
            }
            if (sky > 0.0)
            {
                float much = wavesHere(at.xy) / 12.0;
                found = uint(63.0 * saturate(high / range)) | uint(31.0 * saturate(sun * much) + 0.5) << 6 | uint(31.0 * saturate(sky * much) + 0.5) << 11;
            }
        }
    }
    waves[id.xy] = asfloat(found).xxxx;
}
#endif

#ifdef GLEAM
#ifdef BLUR
RWTexture2D<float4> gleamFloat : register(u0, space2);
RWTexture2D<float4> gleamPacked : register(u1, space2);
#endif
[numthreads(8, 8, 1)]
void putGleam(uint3 id : SV_DispatchThreadID)
{
    uint2 full = uint2(asfloat(cbMain_d[3].xy) + 0.5);
    bool packed = cbMain_d[42].x != 0u;
#ifdef BLUR
    packed = packed && cbMain_d[40].z != 0u;
    if (all(id.xy == 0u)) { MARK(6u) world.Store3(OFF_PATH + 424u, uint3(full, packed)); }
#else
    if (all(id.xy == 0u)) { MARK(5u) world.Store3(OFF_PATH + 412u, uint3(full, packed)); }
    uint slot = lists.Load(((ud[1].y >> 5) << 2) + (packed ? 72u : 64u)) & 0xfffffffu;
    if (slot == 0u || slot >= 999999u) return;
    RWTexture2D<float4> gleamFloat = ResourceDescriptorHeap[slot], gleamPacked = ResourceDescriptorHeap[slot];
#endif
    bool line_; float part = share(id.xy, full, line_);
    if ((cut() & 2u) && bare(id.xy, full)) { if (packed) gleamPacked[id.xy] = asfloat(pack9e5(0.0)).xxxx; else gleamFloat[id.xy] = 0.0; }
    if (part <= 0.0) return;
    float3 was = packed ? unpack9e5(asuint(gleamPacked[id.xy].x)) : gleamFloat[id.xy].rgb;
    if (part >= 1.0) was = max(was, 0.0);
    float3 ours = unpackHalf4(world.Load2(OFF_GLOW + (id.y * full.x + id.x) * 8u)).rgb;
#ifndef BLUR
    if ((world.Load(OFF_PATH + 392u) & 4u) == 0u) return;
    if (all((id.xy & 15u) == 7u))
    {
        world.InterlockedAdd(OFF_PATH + 452u, uint(min(lum(was) * 4096.0, 262143.0)));
        world.InterlockedAdd(OFF_PATH + 456u, uint(min(lum(ours) * 4096.0, 262143.0)));
    }
#endif
    ours = lerp(was, ours, part);
    if (packed) gleamPacked[id.xy] = asfloat(pack9e5(ours)).xxxx;
    else gleamFloat[id.xy] = float4(ours, 0.0);
}
#endif

#ifdef CONE
// The final shading darkens the mirrors by how narrow this cone is. Ours come
// from rays that already met what is in the way: a full cone leaves them be.
RWTexture2D<float4> cone : register(u0, space2);
[numthreads(8, 8, 1)]
void wideCone(uint3 id : SV_DispatchThreadID)
{
    uint2 full; cone.GetDimensions(full.x, full.y);
    if (all(id.xy == 0u)) { MARK(8u) }
    if (any(id.xy >= full) || (world.Load(OFF_PATH + 392u) & 4u) == 0u) return;
    float4 v = cone[id.xy];
    uint2 f = world.Load2(16);
    if (world.Load(4) == MAGIC && all(full == f.xy) && f.x * f.y <= PIXELS)
    {
        // As it was, for "light": it has the grass, the rays' scene has not.
        uint3 c = uint3(saturate(v.xyz) * 255.0 + 0.5);
        world.Store(OFF_FG + (id.y * f.x + id.x) * 16u + 12u, c.x | c.y << 8 | c.z << 16);
    }
    bool line_; float part = share(id.xy, full, line_);
    if (part <= 0.0) return;
    float3 way = v.xyz * 2.0 - 1.0;
    float size = length(way);
    way = size > 0.02 ? way / size : float3(0.0, 0.0, 1.0);
    cone[id.xy] = float4(way * lerp(size, 1.01, part) * 0.5 + 0.5, v.w);
}
#endif

#ifdef LAMPS
ByteAddressBuffer lampBuf : register(t0, space2);
uint lampWord(uint at) { return lampBuf.Load(at + ((ud[1].w >> 28) & 12u)); }
[numthreads(32, 1, 1)]
void lampsNone(uint3 id : SV_DispatchThreadID)
{
    world.Store(OFF_PATH + id.x * 4u, 0u);
    if (id.x == 0u) { MARK(7u) world.Store(OFF_PATH + 396u, 0u); world.Store(OFF_PATH + 436u, 0x7f7fffffu); world.Store(OFF_PATH + 508u, 0u); world.Store(OFF_PATH + 504u, 0u); world.Store(OFF_PATH + 556u, 0u); }
}
// Which of the lamps the title lights the picture with are on our list.
[numthreads(64, 1, 1)]
void lampsKnown(uint3 id : SV_DispatchThreadID)
{
    uint size, i = id.x, at = i << 9;
    lampBuf.GetDimensions(size);
    if (i >= 1024u || at + 512u > size || (world.Load(OFF_PATH + 392u) & 2u) == 0u) return;
    float3 place = asfloat(uint3(lampWord(at), lampWord(at + 4u), lampWord(at + 8u)));
    if (all(place == 0.0) || !all(isfinite(place))) return;
    world.InterlockedAdd(OFF_PATH + 508u, 1u);
    uint count = min(world.Load(76), 256u);
    float nearest = 3e38;
    // The two lists name the same lamp differently: its reach, cone and size tell.
    uint3 own = uint3(asuint(f16tof32(lampWord(at + 12u) & 65535u)), lampWord(at + 28u), lampWord(at + 44u));
    uint mark = 0u, which = 255u, type = lampWord(at + 24u) >> 30;
    bool beside = false;
    // Both lists are of this frame: the same lamp lies in the very same place.
    [loop] for (uint k = 0; k < count; k++)
    {
        uint a = OFF_LAMP + k * LAMP_SIZE;
        uint v = world.Load(a + 76u);
        float away = distance(asfloat(world.Load3(a)), place);
        uint4 its = world.Load4(a + 56u);
        // Two lamps may share a place, a long one that makes a fitting shine and
        // a small one that lights the room: ours may have only one of them, and
        // the other is not to go with it.
        if (away < 0.02 && (world.Load(a + 28u) != type || its.z != own.z || (world.Load(a + 12u) != own.x && its.x != own.y))) { beside = true; continue; }
        away += world.Load(a + 12u) == own.x && its.x == own.y ? 0.0 : 0.01;
        if (away < 0.02 && away < nearest) { mark = v; which = k; }
        nearest = min(nearest, away);
    }
    world.InterlockedMin(OFF_PATH + 436u, asuint(nearest));
    if (mark != 0u) world.InterlockedAdd(OFF_PATH + 504u, 1u);
    else if (beside) world.InterlockedAdd(OFF_PATH + 556u, 1u);
    world.Store(OFF_NAME + i * 4u, which);
    if (mark == 0u || (mark & 1u)) return;
    uint slot;
    world.InterlockedAdd(OFF_PATH + 396u, 1u, slot);
    if (slot >= 256u) return;
    // Its place in the world, for the next frame's light to shine with it. The
    // title stops only once ours did: neither both nor none, or it flickers.
    world.Store4(OFF_GONE + slot * 16u, uint4(asuint(place + asfloat(world.Load3(80))), mark & ~3u));
    if ((mark & 2u) == 0u) world.InterlockedOr(OFF_PATH + (i >> 5) * 4u, 1u << (i & 31u));
}
// Takes them out of every tile's lamps: ours light the pixel already.
[numthreads(8, 8, 1)]
void lampsTaken(uint3 id : SV_DispatchThreadID)
{
    uint slot = lists.Load(((ud[1].y >> 5) << 2) + 4u) & 0xfffffffu;
    if (slot == 0u || slot >= 999999u || (world.Load(OFF_PATH + 392u) & 2u) == 0u || asfloat(world.Load(104)) <= 0.0) return;
    RWTexture3D<float4> tiles = ResourceDescriptorHeap[slot];
    uint3 size; tiles.GetDimensions(size.x, size.y, size.z);
    if (any(id.xy >= size.xy) || id.x * 8u < edgeOf(world.Load(16))) return;
    uint range = asuint(tiles[uint3(id.xy, 0u)].x);
    if (range == 0xffffffffu) return;
    uint last = min(range >> 16, 31u);
    uint2 fit = world.Load2(fitAt(id.xy, world.Load(16)));
    [loop] for (uint k = range & 65535u; k <= last; k++)
    {
        if (k + 1u >= size.z) return;
        uint3 at = uint3(id.xy, k + 1u);
        uint v = asuint(tiles[at].x), taken = v & world.Load(OFF_PATH + k * 4u);
        // But for the lamp of a bulb this tile shows: ours leaves that one out here.
        if (any(fit != 0xffffffffu)) for (uint rest = taken; rest; rest &= rest - 1u)
        {
            uint bit = firstbitlow(rest), name = world.Load(OFF_NAME + (k * 32u + bit) * 4u);
            [unroll] for (uint f = 0u; f < 8u; f++) if (name < 255u && ((fit[f >> 2] >> ((f & 3u) * 8u)) & 255u) == name) taken &= ~(1u << bit);
        }
        uint left = v & ~taken;
        if (left != v) tiles[at] = asfloat(left).xxxx;
    }
}
#endif

#ifdef SAME
// Before our light: which of our lamps the title had in the last frame. Those
// are ours to shine on what the picture shows; it leaves them out in this one.
[numthreads(64, 1, 1)]
void lampsSame(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= min(world.Load(76), 256u)) return;
    uint a = OFF_LAMP + id.x * LAMP_SIZE, v = world.Load(a + 76u), count = min(world.Load(OFF_PATH + 396u), 256u);
    float3 p = asfloat(world.Load3(a)) + asfloat(world.Load3(80));
    bool gone = false;
    [loop] for (uint k = 0; k < count && !gone; k++)
    {
        uint4 g = world.Load4(OFF_GONE + k * 16u);
        float away = distance(asfloat(g.xyz), p);
        gone = away < 0.1 || (g.w == (v & ~3u) && away < SAME_LAMP);
    }
    world.Store(a + 76u, gone ? v & ~2u : v | 2u);
}
#endif

#ifdef PROBES
// Every pixel has light of its own: none of the title's probes is worth its
// rays. They are marked as it marks those that look at the sky.
cbuffer CbTile : register(b129, space1) { uint4 cbTile_d[32]; };
RWByteAddressBuffer probes : register(u0, space2);
[numthreads(8, 8, 1)]
void noProbes(uint3 id : SV_DispatchThreadID)
{
    uint2 count = cbTile_d[4].xy;
    if (all(id.xy == 0u)) { MARK(9u) }
    if (any(id.xy >= count)) return;
    probes.Store((id.y * count.x + id.x) * 12u + ((ud[1].z >> 20) & 12u) + 4u, 0xbf800000u);
}
#endif

#ifdef TILES
// No tile left for its rays and filters of what the picture mirrors.
RWByteAddressBuffer tilesA : register(u0, space2);
RWByteAddressBuffer tilesB : register(u1, space2);
[numthreads(4, 1, 1)]
void noTiles(uint3 id : SV_DispatchThreadID)
{
    if (id.x == 0u) { MARK(10u) }
    tilesA.Store(id.x * 32u + ((ud[2].z >> 28) & 12u), 0u);
    tilesB.Store(id.x * 32u + ((ud[2].z >> 26) & 12u), 0u);
}
#endif

#ifdef FOG
// The haze in the title's own picture of it, on its last pass over the lamps
// that shine in it: how much of the light all around each stretch of air
// sends to the eye, by how much the title lets through before and after it.
ByteAddressBuffer farBuf : register(t128, space1);
Texture3D<float4> letThrough : register(t9, space2);
Texture2D<float4> ends : register(t15, space2);
Texture2D<float4> nearEnds : register(t18, space2);
RWTexture2D<float4> airNear : register(u1, space2);
RWTexture2D<float4> airAll : register(u2, space2);
uint mixed(uint x) { x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; return x ^ (x >> 16); }
[numthreads(8, 8, 1)]
void fogLight(uint3 id : SV_DispatchThreadID)
{
    uint2 made = world.Load2(OFF_FOG), size;
    uint tick = max(made.x, made.y), side = made.y > made.x ? 1u : 0u;
    float amount = asfloat(world.Load(OFF_FOG + 8u)) * asfloat(world.Load(104));
    if (all(id.xy == 0u)) { MARK(12u) }
    airAll.GetDimensions(size.x, size.y);
    if (any(id.xy >= size) || world.Load(4) != MAGIC || tick == 0u || tick + 3u < world.Load(0) || !(amount > 0.0)) return;
    float2 uv = (float2(id.xy) + 0.5) * 2.0 * asfloat(cbMain_d[27].xy);
    if (any(uv >= 1.0) || uint(uv.x * float(world.Load(16))) < edgeOf(world.Load(16))) return;
    uint shift = (ud[2].x & 3u) << 2;
    float2 rule = asfloat(farBuf.Load2(592u + shift));
    float reach = asfloat(farBuf.Load(576u + shift)), end = min(ends.Load(int3(id.xy, 0)).y, FOG_FAR), close = nearEnds.Load(int3(id.xy, 0)).x;
    if (!(end > FOG_NEAR) || !(reach > 0.0)) return;
    bool split = asuint(close) != 0xffffffffu;
    uint3 deep; letThrough.GetDimensions(deep.x, deep.y, deep.z);
    uint seed = mixed(id.x + id.y * 4096u + mixed(world.Load(0)));
    float2 u = float2(seed & 65535u, seed >> 16) / 65536.0;
    int2 column = clamp(int2(floor(uv * float2(deep.xy) - 0.5 + u)), 0, int2(deep.xy) - 1);
    int2 cell = clamp(int2(floor(uv * float2(FOG_X, FOG_Y) - 0.5 + u.yx)), 0, int2(FOG_X, FOG_Y) - 1);
    float3 sum = 0, part = 0, before = 1.0;
    [loop] for (uint k = 0u; k <= FOG_Z; k++)
    {
        // The first step is all the air before the first cell.
        float z = min(fogDepth(float(k)), end);
        float w = saturate(rule.x * log2(saturate(z / reach) * rule.y + 1.0)) * float(deep.z) - 0.5;
        int s = int(floor(w));
        float3 t = lerp(letThrough.Load(int4(column, clamp(s, 0, int(deep.z) - 1), 0)).rgb, letThrough.Load(int4(column, clamp(s + 1, 0, int(deep.z) - 1), 0)).rgb, w - floor(w));
        if (!all(isfinite(t))) break;
        t = min(t, before);
        float4 light = unpackHalf4(world.Load2(fogCell(uint3(cell, k > 0u ? k - 1u : 0u), side)));
        float3 add = all(isfinite(light)) ? light.rgb * (before - t) : 0.0;
        sum += add;
        if (split && z <= close) part += add;
        before = t;
        if (z >= end) break;
    }
    amount *= 0.9;
    if (all((id.xy & 7u) == 3u))
    {
        world.InterlockedAdd(OFF_PATH + 516u, uint(min(lum(airAll[id.xy].rgb) * 4096.0, 65535.0)));
        world.InterlockedAdd(OFF_PATH + 520u, uint(min(lum(sum) * amount * 4096.0, 65535.0)));
        world.InterlockedAdd(OFF_PATH + 524u, 1u);
    }
    airAll[id.xy] += float4(sum * amount, 0.0);
    if (split) airNear[id.xy] += float4(part * amount, 0.0);
}
#endif

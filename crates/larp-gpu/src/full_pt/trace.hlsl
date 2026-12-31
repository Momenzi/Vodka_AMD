// Diffuse path tracing over the title's live acceleration structure, with its
// own material records, textures, tint palettes, lights, sun and sky.
#include "shared.hlsli"

#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), RootConstants(num32BitConstants=16,b0), " \
    "UAV(u0), UAV(u1), UAV(u2), UAV(u3), SRV(t0), SRV(t1), SRV(t2), UAV(u4), " \
    "StaticSampler(s0,filter=FILTER_MIN_MAG_MIP_LINEAR,addressU=TEXTURE_ADDRESS_WRAP,addressV=TEXTURE_ADDRESS_WRAP,addressW=TEXTURE_ADDRESS_WRAP)"

cbuffer Settings : register(b0)
{
    uint bounces, samples;
    float plantsReach; // how far a pixel looks for plants in the picture
    uint shades;       // the title's own shade: 10 bits each of 1/100
    float strength, split;
    uint mode, second; // 8 bits of what is ours, 8 of the merge, 5 of what is cut
    float farFade, clampMax;
    float lampGap, hedge;
    float reach, sunReach;
    uint tune, picks;
};
// "tune": for how many frames a way and a lamp are kept (2 to this, 0 none),
// how many pixels around share theirs, then switches.
#define KEEP_PATHS (tune & 7u)
#define SHARED ((tune >> 6) & 7u)
#define USE_CACHE (tune & 0x200u)
#define REFERENCE (tune & 0x400u)
#define USE_PICTURE (tune & 0x800u)
#define HALF_OF_THEM (tune & 0x1000u)
#define USE_GRID (tune & 0x2000u)
#define USE_HINTS (tune & 0x4000u)
#define EARLY (tune & 0x8000u) // before the gather has counted the frame: glass.hlsl
#define OUTDOOR (float(tune >> 24) * 0.01)              // how much of the light that bounces outdoors counts, 1 as it is
#define LAMP_LEAST (float((tune >> 16) & 255u) * 0.002) // the least radius of a lamp's shadow edge
#define BUDGET (((picks >> 8) & 4095u) * 64u)           // how many cells are lit anew each frame
#define SHADE (float((picks >> 20) & 255u) * 0.01)      // how much light the shade outdoors gets, 1 as it is
#define SHARP (float(mode >> 26) * 0.02)                // how much narrower than they are mirrors spread, 0 as they are
RWByteAddressBuffer world : register(u0);
RWByteAddressBuffer instances : register(u1);
RWByteAddressBuffer triangles : register(u2);
RWByteAddressBuffer dump : register(u3);
RWByteAddressBuffer instances1 : register(u4);
RaytracingAccelerationStructure scene : register(t0);  // buildings and ground
RaytracingAccelerationStructure scene1 : register(t2); // everything else near
ByteAddressBuffer shifts : register(t1);
SamplerState wrapLinear : register(s0);

static float gLevel; // log average of the last frame's light, exposed
static uint gTick, gRecordView, gRecordShift;
static uint2 gFull;
static Camera gCam;
void materialHeader();

Camera seenFrom(uint a)
{
    uint4 v0 = world.Load4(a), v1 = world.Load4(a + 16), v2 = world.Load4(a + 32), v3 = world.Load4(a + 48);
    Camera c;
    c.x = asfloat(v0.xyz); c.exposure = asfloat(v0.w);
    c.y = asfloat(v1.xyz); c.z = asfloat(v2.xyz); c.position = asfloat(v3.xyz);
    return c;
}
Camera camera(uint parity) { return seenFrom(OFF_CAM + (parity & 1u) * 96u); }
void header()
{
    gTick = world.Load(0);
    gFull = world.Load2(16);
    uint2 r = world.Load2(32);
    gRecordView = r.x; gRecordShift = r.y;
    gLevel = asfloat(world.Load(124));
    if (!(gLevel > 1e-6)) gLevel = 0.05;
    gCam = camera(gTick);
    if (EARLY)
    {
#ifdef WATER
        gCam = seenFrom(OFF_WATER + 32u);
#else
        gCam = seenFrom(OFF_GLASS + 32u);
#endif
        // What the title's sun pass noted in this frame; at night there is none, and
        // what it noted last may be long gone: the last frame's own does then.
        if (world.Load(40) != gTick && world.Load(OFF_SILH + 16u) == gTick) { r = world.Load2(776); gRecordView = r.x; gRecordShift = r.y; }
    }
    materialHeader();
}
float3 viewRay(uint2 full)
{
    float2 uv = (float2(full) + 0.5) / float2(gFull);
    return gCam.x * (uv.x * 2.0 - 1.0) + gCam.y * (1.0 - 2.0 * uv.y) + gCam.z;
}

// ------------------------------------------------------------- random numbers
uint hash32(uint x) { x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; return x ^ (x >> 16); }
static uint gSeed;
static uint gDimension;
float rnd()
{
    // One low-discrepancy sequence in time per pixel and dimension.
    uint base = hash32(gSeed + gDimension * 0x9e3779b9u);
    gDimension++;
    uint v = base + (gTick & 1023u) * 0x9e3779b9u;
    if (gDimension > 4u) v = hash32(base ^ hash32(gTick * 0x2c1b3c6du + gDimension));
    return float(v >> 8) * (1.0 / 16777216.0);
}
float2 rnd2()
{
    uint a = hash32(gSeed + gDimension * 0x9e3779b9u);
    uint b = hash32(a ^ 0x5bd1e995u);
    gDimension += 2u;
    uint t = gTick & 4095u;
    return float2(a + t * 3242174889u, b + t * 2447445414u) * (1.0 / 4294967296.0);
}
// The first ray of each pixel: neighbours in the picture take neighbouring
// places of one even sequence, so a few pixels together see all around.
uint hilbert(uint2 p)
{
    uint i = 0;
    p &= 63u;
    [unroll] for (uint s = 32u; s > 0u; s >>= 1)
    {
        uint rx = (p.x & s) ? 1u : 0u, ry = (p.y & s) ? 1u : 0u;
        i += s * s * ((3u * rx) ^ ry);
        if (ry == 0u)
        {
            if (rx == 1u) p = 63u - p;
            p = p.yx;
        }
    }
    return i;
}
float2 evenly(uint2 p, uint t, uint2 shift = 0u)
{
    uint i = hilbert(p) + 288u * (t & 1023u);
    return float2(i * 3242174889u + shift.x, i * 2447445414u + shift.y) * (1.0 / 4294967296.0);
}
float3 cosineSample(float3 n, float2 u)
{
    float phi = 6.28318530718 * u.y, r = sqrt(u.x);
    float s = n.z >= 0.0 ? 1.0 : -1.0;
    float a = -1.0 / (s + n.z), b = n.x * n.y * a;
    float3 t = float3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    float3 k = float3(b, s + n.y * n.y * a, -n.y);
    return normalize(t * (r * cos(phi)) + k * (r * sin(phi)) + n * sqrt(max(0.0, 1.0 - u.x)));
}

void frame(float3 n, out float3 t, out float3 k)
{
    float s = n.z >= 0.0 ? 1.0 : -1.0, a = -1.0 / (s + n.z), b = n.x * n.y * a;
    t = float3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    k = float3(b, s + n.y * n.y * a, -n.y);
}

// ------------------------------------------------------------ title materials
uint viewOf(uint handle) { return min(handle & 0x7ffffffu, 606782u); }
uint shiftOf(uint slot) { return shifts.Load(slot << 2); }
uint recordWord(uint record, uint at)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[gRecordView];
    return b.Load(record + at + gRecordShift);
}
uint4 recordWord4(uint record, uint at)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[gRecordView];
    return b.Load4(record + at + gRecordShift);
}
uint3 corners(uint handle, uint prim)
{
    uint slot = viewOf(handle), s = shiftOf(slot);
    ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    uint2 h = b.Load2(s);
    uint base = ((h.x << 4) & 0x1ffff0u) | 12u;
    uint t = b.Load(s + base + prim * 4u);
    uint2 m = b.Load2(s + 12u + (32752u & (t >> 17)));
    uint ib = (base + (h.y << 2)) + ((((m.x << 2) & 65536u) | (m.y & 65535u)) << 1);
    uint3 at = ib + uint3(254u & (t << 1), 254u & (t >> 6), 254u & (t >> 13));
    uint3 v;
    [unroll] for (uint k = 0; k < 3; k++)
    {
        uint w = b.Load((at[k] & 0x7ffffffcu) + s);
        v[k] = (at[k] & 2u) ? w >> 16 : w & 65535u;
    }
    return v;
}
void texcoords(uint slot, uint3 v, out float2 a, out float2 b, out float2 c, uint which = 12u)
{
    ByteAddressBuffer buf = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    uint s = shiftOf(slot), w = buf.Load(which + s);
    uint3 at = ((w >> 3) & 60u) * v + ((w >> 7) & 0x1fffffcu) + s;
    if ((w & 15u) == 2u)
    {
        a = asfloat(buf.Load2(at.x)); b = asfloat(buf.Load2(at.y)); c = asfloat(buf.Load2(at.z));
    }
    else
    {
        float scale = asfloat(buf.Load(124u + s));
        int3 q = int3(buf.Load(at.x), buf.Load(at.y), buf.Load(at.z));
        a = max(float2((q.x << 16) >> 16, q.x >> 16) / 32767.0, -1.0) * scale;
        b = max(float2((q.y << 16) >> 16, q.y >> 16) / 32767.0, -1.0) * scale;
        c = max(float2((q.z << 16) >> 16, q.z >> 16) / 32767.0, -1.0) * scale;
    }
}
// Fences, grilles, railings: the title's rays take them for walls. Ours look
// for the holes.
bool cutOut(uint head, uint record) { return (head & 256u) && ((head & 7u) == 0u || (head & 7u) == 2u) && asfloat(recordWord(record, 84)) > 0.0; }
// Panes, water and the like: light goes through.
#define SEE_THROUGH (4096u | 2048u | 245760u | 512u)
bool holeless(uint indices, uint record, uint prim, float2 bary)
{
    uint slot = viewOf(recordWord(record, 52));
    if (slot == 0u) return true;
    float2 a, b, c;
    texcoords(viewOf(recordWord(record, 16)), corners(indices, prim), a, b, c);
    float2 uv = a + (b - a) * bary.x + (c - a) * bary.y;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    return !all(isfinite(uv)) || t.SampleLevel(wrapLinear, uv, 1.0).w >= max(asfloat(recordWord(record, 84)), 0.1);
}
// The cut-out test of the title's own resolve: type 3, alpha at least 0.1.
static uint gPane = 0xffffffffu; // the last one gone through, for the log
bool solid(uint record, uint prim, float2 bary)
{
    uint4 head = recordWord4(record, 0);
    if (head.x & SEE_THROUGH) { gPane = record; return false; }
    if ((head.x & 7u) != 3u) return !cutOut(head.x, record) || holeless(head.w, record, prim, bary);
    // Trees far off, without a texture of their own: about half of them holes.
    if (viewOf(recordWord(record, 52)) == 0u) return (hash32(prim * 0x9e3779b1u ^ uint(bary.x * 48.0) * 0x85ebca77u ^ uint(bary.y * 48.0) * 0xc2b2ae3du) & 255u) < 140u;
    uint3 v = corners(head.w, prim);
    float2 a, b, c;
    texcoords(viewOf(recordWord(record, 16)), v, a, b, c);
    float2 uv = a + (b - a) * bary.x + (c - a) * bary.y;
    float4 xform = asfloat(recordWord4(record, 68));
    uv = uv * xform.xy + xform.zw;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(viewOf(recordWord(record, 52)))];
    return t.SampleLevel(wrapLinear, uv, 1.0).w >= 0.1;
}
struct Hit
{
    uint kind;      // 0 sky, 1 hit
    float t;
    float3 position, normal;
    uint record, prim, instance;
    float2 bary;
    float worldArea; // twice the triangle's
    bool shaped;     // normal from real positions
};
#define WALK(q, limit) \
    { uint n = 0; while (q.Proceed()) { \
        if (++n > limit) { q.Abort(); break; } \
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE) { \
            uint r = ((q.CandidateInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CandidateGeometryIndex()) * 116u; \
            if (solid(r, q.CandidatePrimitiveIndex(), q.CandidateTriangleBarycentrics())) q.CommitNonOpaqueTriangleHit(); } } }

static float3x3 gTurned; // how the thing hit last stands in the world
Hit intersect1(uint which, float3 o, float3 d, float tmin, float tmax)
{
    Hit h = (Hit)0;
    RayDesc r = { o, tmin, d, tmax };
    RayQuery<RAY_FLAG_CULL_BACK_FACING_TRIANGLES> q;
    if (which) q.TraceRayInline(scene1, RAY_FLAG_NONE, 218u, r);
    else q.TraceRayInline(scene, RAY_FLAG_NONE, 218u, r);
    WALK(q, 96u)
    if (q.CommittedStatus() != COMMITTED_TRIANGLE_HIT) return h;
    h.kind = 1;
    h.t = q.CommittedRayT();
    h.position = o + d * h.t;
    h.normal = -d;
    h.bary = q.CommittedTriangleBarycentrics();
    h.prim = q.CommittedPrimitiveIndex();
    h.instance = q.CommittedInstanceID();
    uint g = q.CommittedGeometryIndex();
    h.record = ((q.CommittedInstanceContributionToHitGroupIndex() & 0xffffffu) + g) * 116u;
    uint off = which ? instances1.Load(4u * q.CommittedInstanceIndex()) : instances.Load(4u * q.CommittedInstanceIndex());
    if (off == 0xffffffffu) return h;
    uint count = triangles.Load(off);
    if (g >= count) return h;
    uint2 bounds = triangles.Load2(off + 4u * (g + 1u));
    if (bounds.y <= bounds.x || h.prim >= bounds.y - bounds.x) return h;
    uint at = off + 4u * (count + 2u) + 36u * (bounds.x + h.prim);
    float3 a = asfloat(triangles.Load3(at)), b = asfloat(triangles.Load3(at + 12)), c = asfloat(triangles.Load3(at + 24));
    float3x3 m = (float3x3)q.CommittedObjectToWorld3x4();
    gTurned = m;
    float3 n = cross(mul(m, b - a), mul(m, c - a));
    float l = length(n);
    if (!(l > 1e-12) || !isfinite(l)) return h;
    n /= l;
    h.normal = dot(n, d) > 0.0 ? -n : n;
    h.worldArea = l;
    h.shaped = true;
    return h;
}
Hit intersect(float3 o, float3 d, float tmin, float tmax)
{
    Hit h = (Hit)0;
    if (second) h = intersect1(1u, o, d, tmin, tmax);
    Hit g = intersect1(0u, o, d, tmin, h.kind ? h.t : tmax);
    if (g.kind) return g;
    return h;
}
// The rays' models are coarse: what a mirror shows of them is as round as their
// maker meant it, by the normals of their corners, read as the title reads them.
// Right after the ray that found it.
float3 cornerNormal(uint w, uint rule)
{
    if (rule == 0u) return float3(w & 1023u, (w >> 10) & 1023u, (w >> 20) & 1023u) * (2.0 / 1023.0) - 1.0;
    if (rule == 1u || int(w) < 0) return octDecode(float2(w & 1023u, (w >> 10) & 1023u) * (2.0 / 1023.0) - 1.0);
    return octDecode(float2(w & 255u, (w >> 8) & 255u) * (2.0 / 255.0) - 1.0);
}
float3 rounded(Hit h, float3 d)
{
    uint4 place = recordWord4(h.record, 28); // first corner, step; where, step
    uint2 form = recordWord4(h.record, 44).xy;
    uint apart = recordWord(h.record, 20) & 0x7ffffffu, slot = viewOf(recordWord(h.record, 16));
    bool own = form.y == 0u && apart != 0u;
    if (!h.shaped || (own ? place.y : place.w) == 0u || (!own && form.y == 0u && form.x == 1u)) return h.normal;
    uint rule = form.y != 0u ? 0u : (own ? (form.x == 2u ? 2u : 1u) : (form.x == 0u ? 0u : 2u));
    uint3 v = corners(recordWord(h.record, 12), h.prim), w;
    if (own)
    {
        Buffer<uint> b = ResourceDescriptorHeap[NonUniformResourceIndex(viewOf(apart))];
        w = uint3(b[(place.x + v.x) * place.y], b[(place.x + v.y) * place.y], b[(place.x + v.z) * place.y]);
    }
    else
    {
        ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
        uint3 at = place.z + v * place.w + shiftOf(slot);
        w = uint3(b.Load(at.x), b.Load(at.y), b.Load(at.z));
    }
    float3 n = cornerNormal(w.x, rule) * (1.0 - h.bary.x - h.bary.y) + cornerNormal(w.y, rule) * h.bary.x + cornerNormal(w.z, rule) * h.bary.y;
    n = mul(gTurned, n);
    float l = dot(n, n);
    if (!(l > 1e-8) || !isfinite(l)) return h.normal;
    n *= rsqrt(l);
    if (dot(n, h.normal) < 0.0) n = -n;
    // Too far from how the triangle lies: read wrongly, or not to be seen so.
    return dot(n, h.normal) > 0.5 && dot(n, d) < -0.01 ? n : h.normal;
}
// The same, through the holes of what the scene holds as one solid sheet.
Hit beyond(float3 o, float3 d, float tmin, float tmax)
{
    Hit h;
    [loop] for (uint i = 0; i < 4u; i++)
    {
        h = intersect(o, d, tmin, tmax);
        if (!h.kind || i == 3u) break;
        uint4 head = recordWord4(h.record, 0);
        if (!cutOut(head.x, h.record) || holeless(head.w, h.record, h.prim, h.bary)) break;
        tmin = h.t + 0.002;
    }
    return h;
}
// How near a lamp things are its own housing, and how near a pixel its own
// surroundings: hedges are thicker for the rays than they are drawn.
#define LAMP_GAP lampGap
#define HEDGE hedge
static float gSkip = 0.004;
// What is wound around a thing, a string of lights on a trunk, is a closed shell
// for the rays, a little off it. From the trunk they all run into its inside: that
// does not count. (Not of people, vehicles nor leaves.)
#define SHELL 0.4
bool inShell(bool front, float t, uint record) { return !front && t < SHELL && (recordWord(record, 0) & 7u) == 0u; }
bool clear1(uint which, float3 o, float3 d, float tmax)
{
    RayDesc r = { o, min(gSkip, 0.5 * tmax), d, tmax };
    RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH> q;
    // The ground of the rays' scene is rougher than the picture's and here and
    // there above it: from below it does not count, as for the sun.
    if (which) q.TraceRayInline(scene1, RAY_FLAG_NONE, 218u, r);
    else q.TraceRayInline(scene, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, 218u, r);
    WALK(q, 48u)
    if (q.CommittedStatus() == COMMITTED_NOTHING) return true;
    if (!which || !inShell(q.CommittedTriangleFrontFace(), q.CommittedRayT(), ((q.CommittedInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CommittedGeometryIndex()) * 116u)) return false;
    q.TraceRayInline(scene1, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, 218u, r);
    WALK(q, 48u)
    return q.CommittedStatus() == COMMITTED_NOTHING;
}
bool clear(float3 o, float3 d, float tmax)
{
    return clear1(0u, o, d, tmax) && (!second || clear1(1u, o, d, tmax));
}
#include "colour.hlsli"
// The title's generic GI colour: diffuse texture times the tint palette row
// picked by the vertex colour. Filtered at the footprint of a diffuse ray.
bool family0(uint head) { uint f = head & 7u; return f == 0u || f == 3u || f == 4u; }
static bool gCut; // whether it is a sheet with holes: leaves, or a fence
float3 albedo(Hit h, float footprint, out uint what)
{
    what = 0; gVarnish = false;
    uint4 head = recordWord4(h.record, 0);
    gCut = cutOut(head.x, h.record) || (head.x & 7u) == 3u;
    bool generic = ((head.x >> 16) & 1u) || family0(head.x);
    uint family = head.x & 7u;
    if (gKnown)
    {
        gVb = viewOf(recordWord(h.record, 16)); gVs = shiftOf(gVb);
        gV = corners(head.w, h.prim);
        gW3 = float3(1.0 - h.bary.x - h.bary.y, h.bary);
        gArea = h.worldArea; gFoot = footprint; gShaped = h.shaped;
        float3 own;
        float u = float(hash32(gSeed ^ (gTick * 0x9e3779b9u) ^ (h.prim * 0x85ebca6bu)) >> 8) * (1.0 / 16777216.0);
        if (titleColour(head, h.record, h.instance, u, own))
        {
            what = 2;
            if (all(isfinite(own))) return clamp(own, 0.01, 0.9);
            what = 3;
            return 0.32;
        }
    }
    if (family == 2u) { what = 1; return 0.28; } // vehicles: a paint mask, not a colour
    if (recordWord(h.record, 52) == 0u)          // far trees: impostors
    {
        if (family == 3u) { what = 1; return float3(0.09, 0.12, 0.04); }
        return 0.32;
    }
    uint slot = viewOf(recordWord(h.record, 16));
    uint3 v = corners(head.w, h.prim);
    float2 a, b, c;
    texcoords(slot, v, a, b, c);
    float2 uv = a + (b - a) * h.bary.x + (c - a) * h.bary.y;
    if ((head.x & 7u) == 3u)
    {
        float4 xform = asfloat(recordWord4(h.record, 68));
        uv = uv * xform.xy + xform.zw;
    }
    if (!all(isfinite(uv))) return 0.32;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(viewOf(recordWord(h.record, 52)))];
    float2 size; float mips;
    t.GetDimensions(0, size.x, size.y, mips);
    if (size.x < 1.0) return 0.32;
    float2 e = (b - a) * size, f = (c - a) * size;
    float density = sqrt(abs(e.x * f.y - e.y * f.x) / max(h.worldArea, 1e-6));
    float lod = h.shaped ? log2(max(density * footprint, 1.0)) : mips - 5.0;
    float3 colour = t.SampleLevel(wrapLinear, uv, clamp(lod, 0.0, max(mips - 1.0, 0.0))).rgb;
    if (family == 1u) colour = lerp(clamp(lum(colour), 0.08, 0.45), colour, 0.25); // people: tint masks
    what = 1;
    uint palette = recordWord(h.record, 60) & 0x7ffffffu;
    if (generic && palette != 0u)
    {
        Texture1D<float4> p = ResourceDescriptorHeap[NonUniformResourceIndex(min(palette, 606782u))];
        uint w; p.GetDimensions(w);
        uint k = w & 7u, rows = w >> (8u - k);
        ByteAddressBuffer buf = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
        uint s = shiftOf(slot), format = buf.Load(4u + s);
        uint3 at = ((format >> 3) & 60u) * v + ((format >> 7) & 0x1fffffcu) + s;
        float picked = max(f16tof32(recordWord(h.record, 112) & 65535u), 0.0);
        if (rows > 0u)
        {
            uint row = min(uint(picked), rows - 1u) * (256u >> k);
            float3 tint = p.Load(int2(row + ((buf.Load(at.x) >> 16) & 255u), 0)).rgb
                        + p.Load(int2(row + ((buf.Load(at.y) >> 16) & 255u), 0)).rgb
                        + p.Load(int2(row + ((buf.Load(at.z) >> 16) & 255u), 0)).rgb;
            colour *= tint / 3.0;
            what = 2;
        }
    }
    if (!all(isfinite(colour))) { what = 3; return 0.32; }
    return clamp(colour, 0.02, 0.9);
}

// What a surface gives off by itself, before the exposure.
float3 glow(Hit h, float3 d, float footprint)
{
#ifdef LIGHT_ONES
    return 0.0; // left to "shadeHeavy"
#else
    if (!gKnown || (mode & 8u) == 0u) return 0.0;
    uint4 head = recordWord4(h.record, 0);
    gVb = viewOf(recordWord(h.record, 16)); gVs = shiftOf(gVb);
    int row = glowRow(head.x >> 22);
    if (row < 0) return 0.0;
    gV = corners(head.w, h.prim);
    gW3 = float3(1.0 - h.bary.x - h.bary.y, h.bary);
    gArea = h.worldArea; gFoot = footprint; gShaped = h.shaped;
    return titleGlow(uint(row), h.record, h.instance, saturate(-dot(d, h.normal)));
#endif
}

// ------------------------------------------------------------- title lights
// Read from their list, not held by each group of pixels: 14 kB each of them kept
// most of the card waiting for room.
static uint gCount, gKept, gFarN; // how many; whether the title keeps any; those whose light bounces
static float3 gLampMove;
uint readyAt(uint i) { return OFF_READY + i * 64u; }
float4 lampA(uint i) { return asfloat(world.Load4(readyAt(i))) + float4(gLampMove, 0.0); } // position now, 1/radius^2
float4 lampB(uint i) { return asfloat(world.Load4(readyAt(i) + 16u)); } // direction, brightness * size^2
uint2 lampC(uint i) { return world.Load2(readyAt(i) + 32u); } // cone, type
float2 lampR(uint i) { return asfloat(world.Load2(readyAt(i) + 40u)); } // size; strength of its gleam, below 0 if the title keeps it
uint lampClip(uint i) { return world.Load(readyAt(i) + 48u); } // where it may shine, OFF_CLIP
uint lampMore(uint i) { return world.Load(readyAt(i) + 52u); } // its size for highlights, roughening, start of its cone
uint lampFar(uint j) { return world.Load(OFF_READY + 16400u + j * 4u); }
void loadLamps()
{
    uint3 v = world.Load3(OFF_READY + 16384u);
    gCount = v.x; gFarN = v.y; gKept = v.z;
    gLampMove = asfloat(world.Load3(80)) - gCam.position;
}
groupshared uint gsFarSoFar, gsKeeps;
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void ready(uint lane : SV_GroupIndex)
{
    if (lane == 0u) { gsFarSoFar = 0u; gsKeeps = 0u; }
    GroupMemoryBarrierWithGroupSync();
    uint known = min(world.Load(76), 256u);
    [loop] for (uint k = 0; k < 4; k++)
    {
        uint i = lane + 64u * k, a = OFF_LAMP + i * LAMP_SIZE, to = readyAt(i);
        if (i >= known) break;
        uint4 p = world.Load4(a), d = world.Load4(a + 32);
        float3 rgb = asfloat(world.Load3(a + 16));
        uint type = world.Load(a + 28), half_ = world.Load(a + 64), flags = world.Load(a + 76);
        uint3 own = world.Load3(OFF_CLIP + i * 256u);
        float gleam = (flags & 3u) ? -1.0 : max(asfloat(own.y), 0.0);
        world.Store4(to, p);
        world.Store4(to + 16u, uint4(d.xyz, asuint(asfloat(world.Load(a + 92)) * felt(rgb) / max(lum(rgb), 1e-12))));
        world.Store4(to + 32u, uint4(type == 2u ? half_ : world.Load(a + 56), type, asuint(f16tof32(half_)), asuint(gleam)));
        world.Store4(to + 48u, uint4(own.x, own.z, 0u, 0u));
        if (!(own.x >> 16)) continue;
        if (gleam < 0.0) gsKeeps = 1u;
        uint at;
        InterlockedAdd(gsFarSoFar, 1u, at);
        world.Store(OFF_READY + 16400u + at * 4u, i);
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0u) world.Store3(OFF_READY + 16384u, uint3(known, gsFarSoFar, gsKeeps));
}
static float gNear = 0.0;     // how near a lamp counts as not nearer (squared)
// And at least so near: 10 cm, for paths that may end anywhere. What the eye
// sees itself takes 1 cm ("chooseLamps", "lampsLit"): with 10 the wall beside a
// strip of light had a quarter of the title's light, and the strip looked out.
static float gClose = 0.01;

float window(float d2, float inv)
{
    float x = d2 * inv, w = saturate(1.0 - x * x);
    return w * w;
}
// How much of the lamp its bounds let through at p.
float clipped(uint i, float3 p)
{
    uint c = lampClip(i);
    if ((c & 256u) == 0u && (c & 255u) == 0u) return 1.0;
    float3 v = p - lampA(i).xyz;
    float open = 1.0;
    [loop] for (uint k = 0; k < min(c & 255u, 11u); k++)
    {
        float4 f = asfloat(world.Load4(OFF_CLIP + i * 256u + 16u + k * 16u));
        float x = saturate(dot(v, f.xyz) + f.w);
        open *= x * x;
    }
    return (c & 256u) ? 1.0 - open : open;
}
// A flat lamp's four doors: from its edges the light opens by their angle.
float doors(uint i, float3 v, float3 axis)
{
    uint a = OFF_LAMP + i * LAMP_SIZE, half_ = world.Load(a + 64), w28 = world.Load(a + 56), w40 = world.Load(OFF_BEAM + i * 32u + 16u);
    float3 side = asfloat(world.Load3(a + 80)), up = cross(axis, side);
    float x = -dot(v, side), y = -dot(v, up), sx = x >= 0.0 ? 1.0 : -1.0, sy = y >= 0.0 ? 1.0 : -1.0;
    float3 e = -v - up * y - side * (sx * f16tof32(half_)), k = -v - side * x - up * (sy * f16tof32(half_ >> 16));
    float p = saturate(-sx * dot(side, e) * rsqrt(max(dot(e, e), 1e-12)) * f16tof32(w28) + f16tof32(w28 >> 16));
    float q = saturate(-sy * dot(up, k) * rsqrt(max(dot(k, k), 1e-12)) * f16tof32(w40) + f16tof32(w40 >> 16));
    return p * p * (3.0 - 2.0 * p) * q * q * (3.0 - 2.0 * q);
}
float share(uint i) { return f16tof32(lampClip(i) >> 16); }
// Cheap bound used only to choose; the chosen light is evaluated in full.
float guess(uint i, float3 p, float3 n)
{
    float3 v = lampA(i).xyz - p;
    if (lampC(i).y == 2u) { float len = 0.5 * f16tof32(lampC(i).x >> 16); v += lampB(i).xyz * clamp(-dot(v, lampB(i).xyz), -len, len); }
    float d2 = dot(v, v), w = window(d2, lampA(i).w);
    if (w <= 0.0) return 0.0;
    float3 l = v * rsqrt(max(d2, 1e-8));
    float side = saturate(dot(n, l) + (lampC(i).y == 2u ? 0.3 : 0.0));
    float value = lampB(i).w * w * side / (d2 + gClose + gNear);
    if (lampC(i).y == 1u)
    {
        float c = saturate(-dot(l, lampB(i).xyz) * f16tof32(lampC(i).x & 65535u) + f16tof32(lampC(i).x >> 16));
        value *= c * c;
    }
    else if (lampC(i).y == 3u) { value *= saturate(-dot(l, lampB(i).xyz)); if (value > 0.0) value *= doors(i, v, lampB(i).xyz); }
    return value > 0.0 ? value * clipped(i, p) : 0.0;
}
// The beam as its maker measured it: a picture all around the lamp, or across
// a spot's cone, and a colour that turns with the distance.
float3 beam(uint i, uint type, float3 axis, float3 v, float3 l, float d2)
{
    uint4 b = world.Load4(OFF_BEAM + i * 32u);
    if (b.x == 0u || type == 3u) return 1.0;
    float3 side = asfloat(world.Load3(OFF_LAMP + i * LAMP_SIZE + 80u)), across = cross(axis, side), t;
    uint slot = min(b.x, 606782u);
    if (type == 1u)
    {
        uint2 w = world.Load2(OFF_BEAM + i * 32u + 16u);
        float along = dot(axis, v), scale = 0.5 * f16tof32(w.x & 65535u) / max(f16tof32(w.x >> 16), 1e-6);
        if (!(along < -1e-5)) return 0.0;
        float2 uv = scale * float2(f16tof32(w.y & 65535u) * dot(across, v), -f16tof32(w.y >> 16) * dot(side, v)) / along + 0.5;
        Texture2D<float4> flat_ = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
        t = flat_.SampleLevel(wrapLinear, saturate(uv), 0.0).rgb;
    }
    else
    {
        TextureCube<float4> round_ = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
        t = round_.SampleLevel(wrapLinear, float3(dot(across, l), -dot(side, l), dot(axis, l)), 0.0).rgb;
    }
    if (!all(isfinite(t))) return 1.0;
    if (b.w & 0xffffffu) t = saturate(float3(b.w & 255u, (b.w >> 8) & 255u, (b.w >> 16) & 255u) / 255.0 + 1.0 - t.y) * t.x;
    return lerp(t, 1.0, saturate(f16tof32(b.y & 65535u) * d2 + asfloat(b.z)));
}
// "least": from there on it is worked out for surfaces that face it less, or not
// at all, as if they did that much; "cosine" is how much they do.
float3 lampLight(uint i, float3 p, float3 n, float least, out float3 l, out float distance, out float cosine)
{
    uint a = OFF_LAMP + i * LAMP_SIZE;
    float3 centre = lampA(i).xyz, axis = lampB(i).xyz;
    float3 rgb = asfloat(world.Load3(a + 16));
    float r2 = asfloat(world.Load(a + 44));
    uint4 e = world.Load4(a + 48), g = world.Load4(a + 64);
    uint type = lampC(i).y;
    float3 v = centre - p;
    if (type == 2u)
    {
        float len = f16tof32(g.x >> 16);
        float s = clamp(dot(p - centre, axis), -0.5 * len, 0.5 * len);
        v += axis * s;
    }
    float d2 = dot(v, v);
    distance = sqrt(d2);
    l = v / max(distance, 1e-4);
    cosine = saturate(dot(n, l));
    float faces = max(cosine, least);
    float fade = saturate(d2 * asfloat(e.y) + asfloat(e.x));
    float near = gClose + gNear, value = window(d2, lampA(i).w) * fade * faces * r2 / (d2 + near);
    if (type == 1u)
    {
        float3 o = v + axis * (float(lampMore(i) >> 24) / 255.0);
        value = window(d2, lampA(i).w) * fade * faces * r2 / (dot(o, o) + r2 + near);
        float c = saturate(-dot(l, axis) * f16tof32(e.z & 65535u) + f16tof32(e.z >> 16));
        float c2 = c * c;
        value *= c * (c2 * c2 * (3.0 - 2.0 * c2) + c - c2);
        float along = -dot(v, axis);
        float t = saturate(max(0.0, along - f16tof32(e.w >> 16)) * f16tof32(e.w & 65535u));
        float width = lerp(f16tof32(g.y >> 16), f16tof32(g.y & 65535u), t * t * (3.0 - 2.0 * t));
        float x = saturate(width * length(v + axis * along));
        value *= 1.0 - x * x * (3.0 - 2.0 * x);
    }
    else if (type == 3u)
    {
        // Solid angle of the rectangle, kept below a hemisphere.
        float facing = saturate(-dot(l, axis));
        value = window(d2, lampA(i).w) * fade * faces * min(r2 * facing / (d2 + 0.25 * r2 + near), 6.2831853) * INV_PI;
        if (value > 0.0) value *= doors(i, v, axis);
    }
    if (!(value > 0.0)) return 0.0;
    value *= clipped(i, p);
    // In pools: only from below, and through the water.
    if (lampClip(i) & 2048u) { float b = max(-l.z, 0.0); rgb *= b * b * b * exp(-float3(0.35, 0.07, 0.04) * distance); }
    return rgb * value * max(beam(i, type, axis, v, l, d2), 0.0);
}
float3 lampLight(uint i, float3 p, float3 n, out float3 l, out float distance) { float cosine; return lampLight(i, p, n, 0.0, l, distance, cosine); }
// How much of the sun the clouds let through at p, as the title's own passes
// have it; p from the camera the lamps were copied with.
float cloudAt(float3 p)
{
    uint3 k = world.Load3(368);
    if (k.z == 0u) return 1.0;
    float4 q = float4(p, 1.0);
    float2 uv = float2(dot(asfloat(world.Load4(320)), q), dot(asfloat(world.Load4(336)), q));
    float cz = dot(asfloat(world.Load4(352)), q), edge = 1.0;
    float3 s = 0;
    float2 side = abs(uv * 2.0 - 1.0);
    if (all(side <= 1.0))
    {
        float2 at = uv * float(CLOUD_N) - 0.5, f = frac(at);
        int2 base = int2(floor(at));
        [unroll] for (uint i = 0; i < 4; i++)
        {
            uint2 c = uint2(clamp(base + int2(i & 1u, i >> 1), 0, int(CLOUD_N) - 1));
            uint2 v = world.Load2(OFF_CLOUD + (c.y * CLOUD_N + c.x) * 8u);
            s += float3(f16tof32(v.x), f16tof32(v.x >> 16), f16tof32(v.y)) * (((i & 1u) ? f.x : 1.0 - f.x) * ((i >> 1) ? f.y : 1.0 - f.y));
        }
        edge = saturate(10.0 * (max(side.x, side.y) - 0.9));
    }
    float depth = min(s.z, max(0.0, s.y * cz - s.x));
    float through = lerp(saturate(exp2(-1.442695 * depth) + asfloat(k.y)), asfloat(k.x), edge);
    return isfinite(through) ? saturate(through) : 1.0;
}
static uint gLit;
// Whether the lamp can shine anywhere in the block around c.
bool reaches(uint i, float3 c)
{
    const float r = 0.8661 * GRID_M;
    float3 v = c - lampA(i).xyz, axis = lampB(i).xyz;
    uint type = lampC(i).y;
    if (type == 2u) { float len = 0.5 * f16tof32(lampC(i).x >> 16); v -= axis * clamp(dot(v, axis), -len, len); }
    float d2 = dot(v, v), d = max(sqrt(d2) - r, 0.0), along = dot(v, axis);
    if (d * d * lampA(i).w >= 1.0) return false;
    if (type == 1u)
    {
        float a = f16tof32(lampC(i).x & 65535u), cut = a > 0.0 ? -f16tof32(lampC(i).x >> 16) / a : 0.0;
        if (cut > 0.0 && cut < 1.0 && sqrt(max(d2 - along * along, 0.0)) * cut - along * sqrt(1.0 - cut * cut) > r) return false;
    }
    else if (type == 3u && along < -r) return false;
    return true;
}
// Of more lamps than a block has room for, the GRID_SURE that can give the most
// there are always held; the others take turns in what is left. All by turns, a
// whole mirror went dark each time the lamp that lights what it shows was out.
#define GRID_HELD 31u
#define GRID_SURE 24u
float promise(uint i, float3 c)
{
    float3 v = c - lampA(i).xyz, axis = lampB(i).xyz;
    if (lampC(i).y == 2u) { float len = 0.5 * f16tof32(lampC(i).x >> 16); v -= axis * clamp(dot(v, axis), -len, len); }
    float d = max(length(v) - 0.8661 * GRID_M, 0.0);
    return lampB(i).w * share(i) * window(d * d, lampA(i).w) / (d * d + 0.25);
}
void hold(inout uint held[8], uint at, uint i)
{
    uint k = at + 1u, bit = (k & 3u) * 8u;
    held[k >> 2] = (held[k >> 2] & ~(255u << bit)) | (i << bit);
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void grid(uint3 id : SV_DispatchThreadID, uint lane : SV_GroupIndex)
{
    header();
    loadLamps();
    if (id.x >= uint(GRID_N.x) || id.y >= uint(GRID_N.y * GRID_N.z)) return;
    uint3 c = uint3(id.x, id.y % uint(GRID_N.y), id.y / uint(GRID_N.y));
    float3 middle = (float3(int3(c) - GRID_N / 2) + 0.5) * GRID_M;
    uint index = id.y * uint(GRID_N.x) + id.x, seed = hash32(index ^ hash32(gTick)), n = 0u;
    uint held[8] = { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u };
    [loop] for (uint i = 0; i < gCount; i++)
    {
        if (!(lampClip(i) >> 16) || !reaches(i, middle)) continue;
        if (n < GRID_HELD) hold(held, n, i);
        n++;
    }
    if (n > GRID_HELD)
    {
        float most[GRID_SURE];
        uint who[GRID_SURE], have = 0u, least_ = 0u, rest = 0u, j;
        [unroll] for (j = 0u; j < GRID_SURE; j++) { most[j] = 0.0; who[j] = 0u; }
        [loop] for (uint i = 0; i < gCount; i++)
        {
            if (!(lampClip(i) >> 16) || !reaches(i, middle)) continue;
            float gives = promise(i, middle);
            uint other = i;
            bool full = have == GRID_SURE;
            if (!full || gives > most[least_])
            {
                uint to = full ? least_ : have;
                other = who[to];
                who[to] = i; most[to] = gives;
                if (!full) have++;
                least_ = 0u;
                [loop] for (j = 1u; j < GRID_SURE; j++) if (most[j] < most[least_]) least_ = j;
            }
            if (!full) continue;
            uint at = rest;
            if (rest >= GRID_HELD - GRID_SURE) { seed = hash32(seed); at = seed % (rest + 1u); }
            rest++;
            if (at < GRID_HELD - GRID_SURE) hold(held, GRID_SURE + at, other);
        }
        [loop] for (j = 0u; j < GRID_SURE; j++) hold(held, j, who[j]);
    }
    held[0] |= min(n, 255u);
    world.Store4(OFF_GRID + index * 32u, uint4(held[0], held[1], held[2], held[3]));
    world.Store4(OFF_GRID + index * 32u + 16u, uint4(held[4], held[5], held[6], held[7]));
}
// What the light asked for counts for in the picture, for lamps too weak to be
// seen: a ray is sent to them now and then, for all the times it was not. 0:
// always. WORTH_LEAST of the picture's usual light is far below one step of it.
static float gWorth = 0.0;
#define WORTH_LEAST 0.004
// MOST: no more lamps than so many are asked for ("turns").
template<uint MOST> float3 direct(float3 p, float3 n, float3 geometric, uint turns, float near, bool kept)
{
    gNear = near;
    // Of many lamps some, each time others.
    uint count = min(gFarN, 256u), stride = 1u;
    float many = 1.0;
    uint cell = USE_GRID ? gridAt(p) : 0u;
    if (cell)
    {
        uint n = world.Load(cell) & 255u;
        count = min(n, GRID_HELD); stride = 1u;
        if (n > GRID_HELD) many = float(n - GRID_SURE) / float(GRID_HELD - GRID_SURE);
    }
    float3 e = 0;
    float3 o = p + geometric * 0.012;
    uint4 sun = world.Load4(48);
    float3 s = asfloat(sun.xyz);
    float c = dot(n, s);
    if (!kept && sun.w && c > 0.0 && clear(o, s, sunReach))
    {
        e += asfloat(world.Load3(64)) * (c * cloudAt(p + gCam.position - asfloat(world.Load3(80))));
        gLit |= 1u;
    }
    // All that are asked for are picked in one walk over the lamps.
    float total = 0.0, u[MOST], chosen[MOST], stands[MOST];
    uint pick[MOST], t;
    [unroll] for (t = 0u; t < MOST; t++) { pick[t] = 0xffffffffu; chosen[t] = 0.0; stands[t] = 1.0; u[t] = t < turns ? min((float(t) + rnd()) / float(turns), 0.99999994) : 1.0; }
    for (uint j = stride > 1u ? min(uint(rnd() * float(stride)), stride - 1u) : 0u; j < count; j += stride)
    {
        uint i = cell ? (world.Load(cell + ((j + 1u) & ~3u)) >> (((j + 1u) & 3u) * 8u)) & 255u : lampFar(j);
        if (kept && lampR(i).y >= 0.0) continue; // only those the title keeps
        float for_ = j >= GRID_SURE ? many : 1.0, w = guess(i, p, n) * share(i) * for_; // how many it stands for
        if (w <= 0.0) continue;
        total += w;
        float q = w / total;
        [unroll] for (t = 0u; t < MOST; t++)
        {
            if (u[t] < q) { pick[t] = i; chosen[t] = w; stands[t] = for_; u[t] = u[t] / q; }
            else u[t] = (u[t] - q) / max(1.0 - q, 1e-6);
            u[t] = min(u[t], 0.99999994);
        }
    }
    [loop] for (t = 0u; t < min(turns, MOST); t++)
    {
        if (pick[t] == 0xffffffffu) continue;
        float3 l; float dist;
        float3 v = lampLight(pick[t], p, n, l, dist) * (share(pick[t]) * total * stands[t] / (chosen[t] * float(turns)));
        gLit |= 4u;
        if (!any(v > 0.0) || !all(isfinite(v))) continue;
        float often = gWorth > 0.0 ? min(lum(v) * gWorth / WORTH_LEAST, 1.0) : 1.0;
        if (often < 1.0 && rnd() >= often) continue;
        if (clear(o, l, max(dist - LAMP_GAP, 0.01))) { e += v / often; gLit |= 2u; }
    }
    gNear = 0.0;
    return e;
}
float3 skyLight(float3 d)
{
    float2 at = octEncode(normalize(float3(d.xy, max(d.z, 0.012)))) * float(SKY_N) + rnd2() - 1.0;
    uint2 q = (uint2)clamp(int2(floor(at + 0.5)), 0, int(SKY_N) - 1);
    float3 v = unpackHalf4(world.Load2(OFF_SKY + (q.y * SKY_N + q.x) * 8u)).rgb;
    return d.z >= 0.0 ? v : v * 0.35;
}

// ------------------------------------------------------------ once per frame
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void settings()
{
    header();
    world.Store2(104, uint2(asuint(strength), asuint(split)));
    world.Store(380, asuint(cloudAt(0.0)));
    world.Store(OFF_PATH + 392u, mode & 255u);
    world.Store4(OFF_PATH + 464u, world.Load4(OFF_PATH + 440u));
    world.Store(OFF_PATH + 480u, world.Load(OFF_PATH + 456u));
    world.Store4(OFF_PATH + 440u, 0);
    world.Store(OFF_PATH + 456u, 0);
    uint2 sum = world.Load2(704);
    float level = sum.y > 16u ? exp2(float(sum.x) / (256.0 * float(sum.y)) - 24.0) : 0.05;
    world.Store4(112, uint4(mode, asuint(farFade), 0u, asuint(level)));
    world.Store2(720, sum);
    world.Store2(704, 0);
    [unroll] for (uint i = 0; i < 4; i++) world.Store4(OFF_CNT + 16u * i, 0);
    // How much of the light around changed since the last frame, lamps that
    // blink or a sun that jumps, decides how long light may be remembered.
    uint2 lamps = world.Load2(984);
    float change = lamps.y > 0u ? float(lamps.x) / float(lamps.y) : 0.0, before = asfloat(world.Load(992));
    // One near lamp that never stops flickering is no reason to forget all the
    // light there is, frame after frame: what counts is more change than usual.
    // Around the lamp itself each cell sees for itself that its light changed.
    float usual = asfloat(world.Load(OFF_CACHE + 64u));
    if (!(usual >= 0.0) || usual > 1.0) usual = 0.0;
    world.Store(OFF_CACHE + 64u, asuint(lerp(usual, change, 1.0 / 24.0)));
    change = max(change - 1.5 * usual, 0.0);
    uint4 sun = world.Load4(48), old = world.Load4(OFF_CACHE + 32u);
    float3 rgb = sun.w ? asfloat(world.Load3(64)) : 0.0, was = old.w ? asfloat(world.Load3(OFF_CACHE + 48u)) : 0.0;
    float most = lum(max(rgb, was)), jump = most > 0.0 ? lum(abs(rgb - was)) / most : 0.0;
    if (sun.w && old.w) jump = max(jump, 8.0 * distance(asfloat(sun.xyz), asfloat(old.xyz)));
    if (jump > 0.05) change = max(change, saturate(jump));
    world.Store4(OFF_CACHE + 32u, sun);
    world.Store3(OFF_CACHE + 48u, asuint(rgb));
    if (!(before >= 0.0) || before > 4.0) before = 0.0;
    change = max(change, before * 0.85);
    world.Store(992, asuint(change));
    world.Store2(984, 0);
    world.Store(996, asuint(clamp(0.5 / max(change, 1e-3), 4.0, 512.0)));
    [loop] for (uint n = 0; n < 256u; n++) world.Store(OFF_SLOT + n * 4u, 0xffffffffu);
    uint ours = min(world.Load(76), 256u);
    [loop] for (uint o = 0; o < ours; o++) world.Store(OFF_SLOT + (world.Load(OFF_LAMP + o * LAMP_SIZE + 72u) & 255u) * 4u, o);
    world.Store4(OFF_CACHE, uint4(0u, 0u, world.Load2(OFF_CACHE)));
    world.Store2(OFF_RAYS, uint2(0u, world.Load(OFF_RAYS)));
    Camera c = camera(gTick), k = camera(gTick ^ 1u);
    float moved = max(length(c.x - k.x) / length(c.x), max(length(c.y - k.y) / length(c.y), length(c.z - k.z) / length(c.z)));
    // How many rays the last frame asked for says nothing of another picture: 0,
    // not known ("waysOf").
    bool other = !(moved < 0.5) || !(distance(c.position, k.position) < 5.0);
    world.Store4(OFF_RAYS + 16u, uint4(0u, 0u, 0u, other ? 0u : world.Load(OFF_RAYS + 24u)));
    // The reference adds up the frames for as long as the camera rests.
    bool rests = REFERENCE && moved < 0.003 && distance(c.position, k.position) < 0.003 && jump <= 0.05;
    world.Store(24, rests ? world.Load(24) + 1u : 0u);
}

// ----------------------------------------------------------- the sun's shadow
static uint2 gSize;
static float4 gView8, gView24;
static float3 gView40;
static uint4 gSlots;
// Before the gather, which counts the frame: the tick is the last one's.
void sunHeader()
{
    gTick = world.Load(0);
    gSize = world.Load2(800);
    gView8 = asfloat(world.Load4(816)); gView24 = asfloat(world.Load4(832)); gView40 = asfloat(world.Load3(848));
    gSlots = world.Load4(864);
}
float3 sunRay(uint2 p)
{
    float2 ndc = float2(2.0 * (float(p.x) + 0.5) / float(gSize.x) - 1.0, 1.0 - 2.0 * (float(p.y) + 0.5) / float(gSize.y));
    return float3(gView8.z * ndc.x + gView8.w * ndc.y + gView24.x, gView24.y * ndc.x + gView24.z * ndc.y + gView24.w,
                  gView40.x * ndc.x + gView40.y * ndc.y + gView40.z);
}
float sunDepth(uint2 p)
{
    Texture2D<float4> t = ResourceDescriptorHeap[gSlots.x];
    float d = abs(t.Load(int3(p, 0)).x);
    return d > 0.0 ? gView8.x / ((gView8.y + 1.0) - d) : 0.0;
}
float3 sunNormal(uint2 p)
{
    Texture2D<float4> t = ResourceDescriptorHeap[gSlots.y];
    uint3 q = uint3(255.0 * t.Load(int3(p, 0)).yzw);
    return oct24(q.x | (q.y << 8) | (q.z << 16));
}
// How much of a simplified tree is in the way at a place: the title holds its
// picture as the sun sees it. Below 0: not known.
float silhouette(uint instance, float3 p)
{
    uint4 v = world.Load4(OFF_SILH);
    if (v.x == 0u || v.z == 0u || gTick - world.Load(OFF_SILH + 16u) > 2u) return -1.0;
    ByteAddressBuffer kinds = ResourceDescriptorHeap[v.x], rows = ResourceDescriptorHeap[v.z];
    uint kind = ((instance >> 10) & 8191u) * 68u + v.y;
    uint row = ((kinds.Load(kind + 60u) >> 16) + (instance & 1023u)) * 32u + v.w;
    float2 uv = float2(dot(asfloat(rows.Load4(row)), float4(p, 1.0)), dot(asfloat(rows.Load4(row + 16u)), float4(p, 1.0)));
    if (!all(isfinite(uv))) return -1.0;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(viewOf(kinds.Load(kind + 48u)))];
    return t.SampleLevel(wrapLinear, uv, 0.0).y;
}
// The title's own test of shadow casters: only cut-outs let light through.
bool solidShadow(uint record, uint prim, float2 bary, uint instance, float3 p)
{
    uint4 head = recordWord4(record, 0);
    if (head.y & 32u) { float s = silhouette(instance, p); return s >= 0.0 && s >= asfloat(recordWord(record, 84)); }
    if (head.x & SEE_THROUGH) return false;
    if ((head.x & 7u) != 3u) return !cutOut(head.x, record) || holeless(head.w, record, prim, bary);
    // Trees far off as the eye sees them: the ones above cast their shade.
    if (viewOf(recordWord(record, 52)) == 0u) return false;
    uint3 v = corners(head.w, prim);
    float2 a, b, c;
    texcoords(viewOf(recordWord(record, 16)), v, a, b, c);
    float2 uv = a + (b - a) * bary.x + (c - a) * bary.y;
    float4 xform = asfloat(recordWord4(record, 68));
    uv = uv * xform.xy + xform.zw;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(viewOf(recordWord(record, 52)))];
    return t.SampleLevel(wrapLinear, uv, 0.0).w >= max(asfloat(recordWord(record, 84)), 0.05);
}
// Distance to the first thing on the way, or a negative number.
static uint gBlocker; // its material record
static bool gInside;  // whether that is the inside of a shell around where the way starts
float block(uint which, uint mask, float3 o, float3 d, float tmin, float tmax, uint flags = RAY_FLAG_NONE)
{
    RayDesc r = { o, tmin, d, tmax };
    RayQuery<RAY_FLAG_NONE> q;
    if (which) q.TraceRayInline(scene1, flags, mask, r);
    else q.TraceRayInline(scene, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, mask, r);
    uint n = 0;
    while (q.Proceed())
    {
        if (++n > 64u) { q.Abort(); break; }
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
        {
            uint record = ((q.CandidateInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CandidateGeometryIndex()) * 116u;
            if (solidShadow(record, q.CandidatePrimitiveIndex(), q.CandidateTriangleBarycentrics(), q.CandidateInstanceID(), o + d * q.CandidateTriangleRayT())) q.CommitNonOpaqueTriangleHit();
        }
    }
    if (q.CommittedStatus() != COMMITTED_TRIANGLE_HIT) return -1.0;
    gBlocker = ((q.CommittedInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CommittedGeometryIndex()) * 116u;
    gInside = which && inShell(q.CommittedTriangleFrontFace(), q.CommittedRayT(), gBlocker);
    return q.CommittedRayT();
}
bool isPerson() { return (recordWord(gBlocker, 0) & 7u) == 1u; }
// What is known of a shadow by what casts it: 1 all, 0.8 leaves, 0.6 a tree so
// far off that the rays' scene has it as a solid lump without holes.
float castBy()
{
    uint4 head = recordWord4(gBlocker, 0);
    if (head.y & 32u) return 0.8;
    if ((head.x & 7u) != 3u) return 1.0;
    return viewOf(recordWord(gBlocker, 52)) == 0u ? 0.6 : 0.8;
}
// Things in the rays' scene are simpler than in the picture: they stand a
// little before or behind it. How far before the pixel its rays must start to
// be outside, whether it belongs to somebody, and whether the rays' scene has
// this surface at all: they start right on it then, and what touches the
// ground is dark where it does.
struct Outer { float before; bool person, found, front; };
#define OUTER_FAR 0.499 // what "packOuter" has room for
// Between the eye and what the picture shows there is nothing. A sheet that the
// rays' scene has there with its face to the surface, and as it lies, is not
// real: the back of a simplified wall, that came to lie before the wall as it is
// drawn. From behind it all would be black. The rays start before the sheet
// then, straight out from the surface.
#define PHANTOM 0.4
Hit phantom(float3 p, float3 back, float reach_)
{
    Hit h = intersect1(0u, p, back, 0.0, reach_);
    if (second)
    {
        Hit other = intersect1(1u, p, back, 0.0, h.kind ? h.t : reach_);
        if (other.kind) h = other;
    }
    return h;
}
void beforeAll(inout Outer o, float3 p, float3 n, float3 back, float z)
{
    if (o.person || z > 150.0) return;
    float begin = o.before + 0.004 + 0.0004 * z;
    float3 from = p + back * begin, t, k;
    Hit h = phantom(from, back, min(PHANTOM / max(dot(n, back), 0.02), 4.0));
    if (!h.kind || !h.shaped || dot(n, h.normal) > -0.6) return;
    uint4 head = recordWord4(h.record, 0);
    uint family = head.x & 7u;
    // People and leaves are never where they are drawn; those are no walls.
    if (family == 1u || family == 3u || cutOut(head.x, h.record)) return;
    float steep = -dot(back, h.normal), gap = (begin + h.t) * steep;
    if (gap > PHANTOM || steep < 0.01) return;
    // It is broad: right beside it goes on. The edge of a post that is a
    // little thicker for the rays than drawn does not, and keeps its shade.
    frame(back, t, k);
    uint u = hash32(asuint(p.x) ^ hash32(asuint(p.y) ^ hash32(asuint(p.z) + gTick * 0x9e3779b9u)));
    float a = 6.2831853 * float(u >> 8) / 16777216.0;
    float3 aside = (t * cos(a) + k * sin(a)) * ((0.06 + 0.002 * z) * max(steep, 0.2));
    float where = h.t - dot(aside, h.normal) / dot(back, h.normal);
    if (where <= 0.0) aside = -aside, where = 2.0 * h.t - where;
    Hit next = phantom(from + aside, back, where + 0.1 / steep);
    if (!next.kind || abs(next.t - where) * steep > 0.03) return;
    o.before = min(gap, OUTER_FAR);
    o.found = false;
    o.front = true;
}
Outer outsideNear(float3 p, float3 back, float z)
{
    Outer o = (Outer)0;
    if (!second || z > 40.0) return o;
    float r = 0.1 + 0.001 * z, t = block(1u, 218u, p + back * r, -back, 0.0, 2.0 * r);
    o.person = t >= 0.0 && isPerson();
    if (!o.person)
    {
        float g = block(0u, 218u, p + back * r, -back, 0.0, t >= 0.0 ? t : 2.0 * r);
        if (g >= 0.0) t = g;
    }
    if (t < 0.0) return o;
    float before = r - t;
    o.found = o.person || abs(before) < 0.03 + 0.0015 * z;
    if (o.found) o.before = max(before, 0.0);
    return o;
}
Outer outside(float3 p, float3 n, float3 back, float z)
{
    Outer o = outsideNear(p, back, z);
    beforeAll(o, p, n, back, z);
    return o;
}
// Whether a way that starts right behind a surface lies inside of something
// solid: marble and the like let light through as leaves do, but behind a wall
// or a floor it is dark. It leaves such a thing through a face that looks away.
#define SHEET 0.15
// Where a way leaves something solid it is in, through a face that looks away
// (below 0: nowhere, or that thing lets light through anyhow).
float leaves_(float3 o, float3 d, float tmin, float tmax)
{
    RayDesc r = { o, tmin, d, tmax };
    RayQuery<RAY_FLAG_CULL_FRONT_FACING_TRIANGLES | RAY_FLAG_CULL_NON_OPAQUE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 218u, r);
    q.Proceed();
    if (q.CommittedStatus() != COMMITTED_TRIANGLE_HIT) return -1.0;
    uint record = ((q.CommittedInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CommittedGeometryIndex()) * 116u;
    uint2 head = recordWord4(record, 0).xy;
    return (head.x & 7u) != 3u && !(head.x & SEE_THROUGH) && !(head.y & 32u) ? q.CommittedRayT() : -1.0;
}
// "met": where the way meets the next thing, if it does before "tmax".
bool buried(float3 o, float3 d, float tmin, float tmax, bool met)
{
    float t = leaves_(o, d, tmin, tmax);
    if (t < 0.0) return false;
    // A curtain with a front and a back is no wall: a sheet that is soon left,
    // with air behind it. A slab that lies on something, or in it, stays dark.
    if (t > SHEET || (met && tmax - t < 0.03)) return true;
    return leaves_(o, d, t + 0.003, tmax) >= 0.0;
}
float3 startOf(Outer o, float3 p, float3 n, float3 back, float z)
{
    // (Normal maps lean: a little more than the way straight out.)
    if (o.front) return p + n * (1.2 * o.before + 0.006 + 0.001 * z);
    return o.found && !o.person ? p + n * (0.003 + 0.0006 * z) + back * (o.before + 0.002 + 0.0004 * z)
                                : p + n * (0.008 + 0.0014 * z) + back * (o.before + 0.006 + 0.0012 * z);
}
// Whether a building is in the way: any will do.
float building(float3 o, float3 d, float tmin, float tmax)
{
    RayDesc r = { o, tmin, d, tmax };
    RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_BACK_FACING_TRIANGLES> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 0xA0u, r);
    uint n = 0;
    while (q.Proceed())
    {
        if (++n > 64u) { q.Abort(); break; }
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
        {
            uint record = ((q.CandidateInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CandidateGeometryIndex()) * 116u;
            if (solidShadow(record, q.CandidatePrimitiveIndex(), q.CandidateTriangleBarycentrics(), q.CandidateInstanceID(), o + d * q.CandidateTriangleRayT())) q.CommitNonOpaqueTriangleHit();
        }
    }
    if (q.CommittedStatus() != COMMITTED_TRIANGLE_HIT) return -1.0;
    gBlocker = ((q.CommittedInstanceContributionToHitGroupIndex() & 0xffffffu) + q.CommittedGeometryIndex()) * 116u;
    return q.CommittedRayT();
}
// What "outside" found is kept beside the sun, for the passes after it.
uint packOuter(Outer o)
{
    return 0x80000000u | (o.person || o.front ? 0x40000000u : 0u) | (o.found ? 0x20000000u : 0u) | min(uint(o.before * 16384.0), 8191u) << 16;
}
bool unpackOuter(uint v, out Outer o)
{
    o.before = float((v >> 16) & 8191u) / 16384.0; o.found = (v & 0x20000000u) != 0u; o.person = (v & 0x40000000u) != 0u && o.found; o.front = (v & 0x40000000u) != 0u && !o.found;
    return (v & 0x80000000u) != 0u;
}
// Bit 0 the sun, 1 to 3 what is in its way ("castBy"), 8 to 15 the title's own
// mask before ours lay over it.
uint packSun(float sun, float cast) { return uint(sun > 0.5) | uint(round(saturate(cast) * 7.0)) << 1; }
float2 unpackSun(uint v) { return float2(v & 1u, float((v >> 1) & 7u) / 7.0); }

#define SUN_DISC 0.0047

// Whether the title's own mask lets light through somewhere around: under a
// tree the sun's disc reaches a little into what a sharp shadow has all dark.
bool lightBeside(RWTexture2D<float4> mask, int2 id)
{
    static const int2 around[12] = { int2(6, 2), int2(-2, 6), int2(-6, -2), int2(2, -6), int2(14, -9), int2(9, 14), int2(-14, 9), int2(-9, -14), int2(30, 8), int2(-8, 30), int2(-30, -8), int2(8, -30) };
    [loop] for (uint k = 0; k < 12u; k++)
    {
        int2 q = id + around[k];
        if (all(q >= 0) && all(q < int2(gSize)) && mask[uint2(q)].x > 0.1) return true;
    }
    return false;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void sunTrace(uint3 id : SV_DispatchThreadID)
{
    sunHeader();
    if (any(id.xy >= gSize) || gSize.x * gSize.y > PIXELS) return;
    if (all(id.xy == 0u)) world.Store(OFF_SLOT + 1040u, gTick);
    uint index = id.y * gSize.x + id.x;
    float z = sunDepth(id.xy);
    RWTexture2D<float4> mask = ResourceDescriptorHeap[gSlots.z];
    float had = mask[id.xy].x;
    uint aside = uint(round(saturate(had) * 255.0)) << 8;
    if (!(z > 0.0) || z > sunReach) { world.Store(OFF_SUN + index * 4u, packSun(1.0, 1.0) | aside); return; }
    uint2 fresh = world.Load2(776);
    gRecordView = fresh.x; gRecordShift = fresh.y;
    float3 n = sunNormal(id.xy), p = sunRay(id.xy) * z, back = -normalize(p);
    float3 s = -normalize(asfloat(world.Load3(880)));
    float sun = 1.0, cast = 1.0;
    Outer place = (Outer)0;
    bool known = false;
    // Where the title's own passes found shade there is nothing to add, but
    // under leaves: theirs are ours ("sunCompose").
    if (had < 0.02 && (samples >= 2u || !lightBeside(mask, int2(id.xy)))) sun = 0.0;
    else if (strength > 0.0)
    {
        place = outside(p, n, back, z);
        known = true;
        float3 o = startOf(place, p, n, back, z);
        float2 u = evenly(id.xy, gTick, uint2(0x9e3779b9u, 0x7f4a7c15u));
        float3 side = normalize(cross(abs(s.z) < 0.9 ? float3(0, 0, 1) : float3(1, 0, 0), s)), up = cross(s, side);
        float r = SUN_DISC * sqrt(u.x), a = 6.2831853 * u.y;
        float3 d = normalize(s + side * (r * cos(a)) + up * (r * sin(a)));
        // Hair and skin are finer in the picture than in the scene of the rays.
        float skip = place.found && !place.person ? 0.002 : 0.012 + 0.001 * z;
        float t = building(o, d, skip, sunReach);
        if (t < 0.0 && second)
        {
            t = block(1u, 0xE5u, o, d, place.person ? 0.03 : skip, sunReach);
            if (t >= 0.0 && gInside && !place.person) t = block(1u, 0xE5u, o, d, skip, sunReach, RAY_FLAG_CULL_BACK_FACING_TRIANGLES);
            // Somebody's own folds and arms: the title's shadow has them as
            // they are drawn, the rays' scene only roughly.
            if (t >= 0.0 && t < 0.8 && place.person && isPerson()) t = block(1u, 0xE5u, o, d, 0.8, sunReach);
        }
        if (t >= 0.0) { sun = 0.0; cast = castBy(); }
    }
    // Of trees somebody has the title's shade, not both one upon the other: a
    // quarter says so.
    bool leafy = known && sun == 0.0 && ((cast > 0.5 && cast < 0.7 && samples >= 1u) || (cast > 0.7 && cast < 0.9));
    if (place.person && leafy) sun = 1.0;
    world.Store(OFF_SUN + index * 4u, packSun(sun, place.person ? (leafy ? 0.25 : 0.0) : cast) | aside | (known ? packOuter(place) : 0u));
}

// Ours in place of the title's, as far as it is known.
float maskAt(uint2 q) { float v = float((world.Load(OFF_SUN + (q.y * gSize.x + q.x) * 4u) >> 8) & 255u) / 255.0; return v * v; }
// Real leaves, which our own rays go through as they are.
bool leavesAt(int2 q)
{
    if (any(q < 0) || any(q >= int2(gSize))) return false;
    float y = unpackSun(world.Load(OFF_SUN + (uint(q.y) * gSize.x + uint(q.x)) * 4u)).y;
    return y > 0.7 && y < 0.9;
}
static const int2 beside[8] = { int2(5, 2), int2(-2, 5), int2(-5, -2), int2(2, -5), int2(11, -8), int2(8, 11), int2(-11, 8), int2(-8, -11) };
bool leafyAt(int2 q)
{
    if (any(q < 0) || any(q >= int2(gSize))) return false;
    float y = unpackSun(world.Load(OFF_SUN + (uint(q.y) * gSize.x + uint(q.x)) * 4u)).y;
    return (y > 0.1 && y < 0.4) || (y > 0.5 && y < 0.9);
}
// The title draws the soft edge of its shadows as a fine raster, another one
// each frame. Under a tree that is most of the shade, and it moves: a denoiser
// makes smears of it. So the raster is taken out first, over the pixels around
// that lie on the same surface.
float smooth(uint2 id, float z, float theirs)
{
    bool leafy = leafyAt(int2(id));
    [loop] for (uint k = 0; k < 8u && !leafy; k++) leafy = leafyAt(int2(id) + beside[k]);
    if (!leafy) return theirs;
    float3 n = sunNormal(id), p = sunRay(id) * z;
    float sum = theirs, total = 1.0, room = 0.004 + 0.0015 * z;
    [loop] for (int y = -2; y <= 2; y++) [loop] for (int x = -2; x <= 2; x++)
    {
        int2 q = int2(id) + int2(x, y);
        if ((x == 0 && y == 0) || any(q < 0) || any(q >= int2(gSize))) continue;
        float far = sunDepth(uint2(q));
        if (!(far > 0.0) || abs(dot(sunRay(uint2(q)) * far - p, n)) > room) continue;
        float w = (3.0 - abs(float(x))) * (3.0 - abs(float(y))) / 9.0;
        sum += maskAt(uint2(q)) * w; total += w;
    }
    return sum / total;
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void sunCompose(uint3 id : SV_DispatchThreadID)
{
    sunHeader();
    if (any(id.xy >= gSize) || gSize.x * gSize.y > PIXELS) return;
    if (split > 0.0 && float(id.x) < split * float(gSize.x)) return;
    float z = sunDepth(id.xy);
    if (all(id.xy == 0u)) MARK(2u)
    if (!(z > 0.0)) return;
    RWTexture2D<float4> shade = ResourceDescriptorHeap[gSlots.z];
    float2 kept = unpackSun(world.Load(OFF_SUN + (id.y * gSize.x + id.x) * 4u));
    float cloud = cloudAt(sunRay(id.xy) * z), was = shade[id.xy].x;
    // The rays' scene has no strands of hair, folds only roughly, and not
    // the smallest things. Somebody's shade on themselves is the title's,
    // drawn with all of it; elsewhere only where it is surely in the dark
    // (below one part of "bounces").
    float theirs = saturate(smooth(id.xy, z, saturate(was * was)) / max(cloud, 0.02));
    // Of trees the title's has every leaf as drawn, near the eye: a lump
    // in the rays' scene (or, asked so, any leaf) leaves the shade to it.
    bool lump = kept.y > 0.5 && kept.y < 0.7, leaves = kept.y > 0.7 && kept.y < 0.9;
    float ours = kept.y < 0.5 ? min(kept.x, theirs) : (lump && samples >= 1u) || (leaves && samples >= 2u) ? theirs : min(kept.x, saturate(theirs * asfloat(bounces)));
    // Under leaves the rays alone say it, with the soft edge that the sun's disc
    // gives: the title's is as sharp as a knife or, softened, one dark patch.
    if (samples < 2u && kept.y > 0.7)
    {
        bool under = leaves;
        [loop] for (uint k = 0; k < 8u && !under; k++) under = leavesAt(int2(id.xy) + beside[k]);
        if (under) ours = kept.x;
    }
    ours = sqrt(ours * cloud);
    shade[id.xy] = lerp(ours, was, saturate((z - 0.8 * sunReach) / (0.2 * sunReach))).xxxx;
}

// ------------------------------------------------------------ for the log
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void notes()
{
    [loop] for (uint i = 0; i < 64u; i++) dump.Store4(i * 16u, world.Load4(i * 16u));
    [loop] for (uint j = 0; j < 72u; j++) dump.Store4(1024u + j * 16u, world.Load4(OFF_PATH + j * 16u));
    dump.Store4(2176u, world.Load4(OFF_CACHE));
    // Told once: the next ones may be of another place.
    [loop] for (uint k = 0; k < 217u; k++) dump.Store4(4096u + k * 16u, world.Load4(OFF_PANES + k * 16u));
    [loop] for (uint m = 0; m < 8u; m++) { world.Store(OFF_PANES + m * 256u, 0u); world.Store(OFF_STRANGE + m * 32u, 0u); }
    [loop] for (uint c = 0; c < 12u; c++) world.Store(OFF_CARS + c * 96u, 0u);
}

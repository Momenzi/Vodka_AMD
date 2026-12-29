// b30b0ce52e51bc0c, pixel: PS_CopyDithering, the full-screen copy of the finished picture into the
// output (1 draw a frame from VS 89f4093036398691, no depth test, no blend, writes SV_Target0), with the
// title's blue-noise dither added.
//
// Why it is replaced: the title adds the same blue-noise value twice, once in PS_Composite
// (7c649c422f6208e4) and once here, each about +-1 step of an 8-bit output, drawn anew every frame at
// output resolution. Together that is grain of about +-2 steps over the whole picture (measured in flat
// dark areas: 1.2 steps standard deviation), plainest at night and on an upscaled picture. The copy's
// source is a 10-bit target and the output 8-bit, so half a step either way here is all the copy needs
// against banding; the amplitude is clamped to that. 7c649c422f6208e4's replacement clamps its own.
//
// Interface (matches the translation 1:1):
// - b0, space0: UserData (12 dwords): ud[2].x = slot 0 table (A), ud[2].y = slot 1 table (B)
// - t252, space1: descriptor table slot lists
// - t253, space1: per-slot raw buffer view byte shifts
// - s0, space0: immediate static sampler
// - ISG1: SV_Position0 (reg 0, xyzw, noperspective, xy used), TEXCOORD0 (reg 1, xy, linear)
// - OSG1: SV_Target0 (reg 0, xyzw)
//
// Table A: entry 6 (+0xc0) the frame's values (dword at 0x5f0: blue-noise slice), entry 21 (+0x2a0)
// the 64x64 blue-noise 2D array, 32 slices. Table B: entry 0 the picture, entry 2 (+0x40) the pass's
// constants (row 0x180 .w = dither amplitude).

cbuffer UserData : register(b0, space0)
{
    uint4 ud[3];
};

ByteAddressBuffer t_tables : register(t252, space1);
ByteAddressBuffer t_shifts : register(t253, space1);

SamplerState s0 : register(s0, space0);

static const uint HEAP_VIEW_SLOT = 606783u;
static const uint NULL_VIEW_SLOT = 999999u;
static const uint SHIFT_MAX_SLOT = 2097151u;
static const uint RAW_MAX_OFFSET = 2147483584u;

uint table_word(uint table_base, uint byte_off)
{
    return t_tables.Load(((table_base + byte_off) >> 5u) << 2u);
}

uint view_slot(uint table_base, uint byte_off)
{
    return min(table_word(table_base, byte_off), NULL_VIEW_SLOT);
}

// A buffer of a table read as raw bytes: in the heap view at the word's offset (top bit set), else
// the raw view at the word's slot, which begins `shift` bytes before the console's view.
ByteAddressBuffer open_raw(uint w, bool shifted, out uint base_off)
{
    bool hi = (w >> 31u) != 0u;
    base_off = hi ? (w << 4u) : (shifted ? t_shifts.Load(min(w, SHIFT_MAX_SLOT) << 2u) : 0u);
    ByteAddressBuffer buf = ResourceDescriptorHeap[min(hi ? HEAP_VIEW_SLOT : w, NULL_VIEW_SLOT)];
    return buf;
}

struct PSInput
{
    noperspective float4 svPos : SV_Position; // reg 0: xyzw (xy used)
    linear        float2 tc0   : TEXCOORD0;   // reg 1: xy
};

// Half a step of an 8-bit output.
static const float DITHER_MAX = 0.5f / 255.0f;

float4 main(PSInput inp) : SV_Target0
{
    const uint tabA = ud[2].x;
    const uint tabB = ud[2].y;

    Texture2D<float4> srcTex = ResourceDescriptorHeap[view_slot(tabB, 0u)];
    const float4 src = srcTex.Sample(s0, inp.tc0);

    uint frmBase;
    ByteAddressBuffer frmBuf = open_raw(table_word(tabA, 192u), true, frmBase);
    const uint slice = frmBuf.Load(min(1520u + frmBase, RAW_MAX_OFFSET)) & 31u;

    Texture2DArray<float4> noiseTex = ResourceDescriptorHeap[view_slot(tabA, 672u)];
    const uint ix = uint(inp.svPos.x) & 63u;
    const uint iy = uint(inp.svPos.y) & 63u;
    const float noise = mad(noiseTex.Load(int4(ix, iy, slice, 0)).x, 2.0f, -1.0f);

    uint cbBase;
    ByteAddressBuffer cb = open_raw(table_word(tabB, 64u), false, cbBase);
    const float amplitude =
        clamp(asfloat(cb.Load(min(cbBase + 396u, RAW_MAX_OFFSET))), -DITHER_MAX, DITHER_MAX);

    return float4(mad(amplitude, noise, src.rgb), src.a);
}

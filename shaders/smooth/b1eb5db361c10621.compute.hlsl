// b1eb5db361c10621, the filter of the local lights' ray-traced shadows, with softer edges: Smooth lamp shadows
// (`shadow_smoothing`). Vodka Continued's own form of shaders/replace/b1eb5db361c10621.compute.hlsl, which runs with the
// setting off and says what the console's program does, its inputs and its atlases. The start is that file's.
//
// The console takes eight taps, turned by a pattern that repeats every 3 pixels, and for some pixels eight more inside
// their own 8 x 8 tile. With one ray a pixel that leaves grain, and the pattern shows in it. Here:
// - up to 49 taps lie evenly over the same radius and count less the further out they are;
// - the radius is two pixels at least;
// - where fewer than three frames have gathered, as after a quick turn of the camera, up to 81 taps on every pixel
//   within a shorter radius take their place: taps some pixels apart print their own grid on one ray a pixel;
// - a tap counts where its depth lies on the plane of the pixel, so a floor seen at an angle keeps its taps.
// Its sibling for every second column (c07823591d4c66c0) has no such form.
//
// The compiled file beside it is part of the program (larp-gpu, shader_replace.rs). README.md says how to make it.
// VODKA Continued, 2026-12-27. Native's translator keeps both atlases
// in the same packed layout (larp-shader/src/emit/atlas.rs). Its history
// readers must see the six visibility bits above the two age bits.
#ifdef VODKA_NATIVE_PACKED_SHADOW_ATLAS
uint lit_byte(uint p) { return p; }
#else
#include "../replace/shadow_atlas_byte.hlsli"
#endif

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer heap_ByteAddressBuffer(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
RWByteAddressBuffer heap_RWByteAddressBuffer(uint i) { RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Texture2D<float4> heap_Texture2D_float4(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
RWTexture2D<float4> heap_RWTexture2D_float4(uint i) { RWTexture2D<float4> r = ResourceDescriptorHeap[i]; return r; }

// 3x3 coarse-cell LDS cache around group-uniform (_177, _181), SoA for zero bank conflicts (108 bytes total).
// mode: 0 = invalid (place == 0xFFFFFFFFu), 1 = constant/flat (x = asuint(tap), y = asuint(age)),
//       2 = atlas tile (x = tile_origin_x, y = tile_origin_y).
groupshared uint gs_cell_mode[9];
groupshared uint gs_cell_x[9];
groupshared uint gs_cell_y[9];

static uint3 gl_WorkGroupID;
static uint gl_LocalInvocationIndex;
struct SPIRV_Cross_Input
{
    uint3 gl_WorkGroupID : SV_GroupID;
    uint gl_LocalInvocationIndex : SV_GroupIndex;
};

void comp_main()
{
    uint4 _55 = ud[1u];
    uint _76 = gl_LocalInvocationIndex;
    uint _279 = _76 & 7u;
    uint _78 = (_76 >> 3u) & 7u;
    uint _79 = _55.y;

    uint tl_1_32  = table_lists.Load(((_79 + 32u)  >> 5u) << 2u);
    uint tl_1_64  = table_lists.Load(((_79 + 64u)  >> 5u) << 2u);
    uint tl_1_96  = table_lists.Load(((_79 + 96u)  >> 5u) << 2u);
    uint tl_1_128 = table_lists.Load(((_79 + 128u) >> 5u) << 2u);
    uint tl_1_160 = table_lists.Load(((_79 + 160u) >> 5u) << 2u);
    uint tl_1_192 = table_lists.Load(((_79 + 192u) >> 5u) << 2u);
    uint tl_1_224 = table_lists.Load(((_79 + 224u) >> 5u) << 2u);
    uint tl_1_256 = table_lists.Load(((_79 + 256u) >> 5u) << 2u);
    uint tl_1_288 = table_lists.Load(((_79 + 288u) >> 5u) << 2u);

    // Original ((_76 % 8u) >> 3u) is identically 0 -> _82, _132, _134, (_177, _181) are 100% group-uniform.
    uint _82 = (gl_WorkGroupID.x + _55.w) * 12u;
    uint _97 = tl_1_256;
    uint _112 = ((_97 >> 31u) != 0u) ? (_97 << 4u) : view_shifts.Load(min(_97, 2097151u) << 2u);
    uint _113 = _82 + _112;
    uint _116 = min(_97, 999999u);
    uint _121 = min(((_113 < _112) ? _82 : _113), 2147483584u) >> 2u;
    uint2 rec = heap_RWByteAddressBuffer(_116).Load2(_121 << 2u);
    uint _132 = rec.x;
    uint _134 = rec.y;

    uint _135 = _55.x;
    uint tl_0_5696 = table_lists.Load(((_135 + 5696u) >> 5u) << 2u);
    uint _145 = tl_0_5696;
    bool _147 = (_145 >> 31u) != 0u;
    uint _151 = _147 ? (_145 << 4u) : 0u;
    uint _152 = min((_147 ? 606783u : _145), 999999u);
    ByteAddressBuffer cb_atlas = heap_ByteAddressBuffer(_152);
    uint _162 = cb_atlas.Load((min((_151 + 80u), 2147483584u) >> 2u) << 2u);
    uint _175 = cb_atlas.Load(((min((_151 + 128u), 2147483584u) >> 2u) + 2u) << 2u);

    uint _177 = _132 & 16383u;
    uint _181 = (_132 >> 14u) & 1023u;
    int3 center_cell = int3(int(_177), int(_181), 0);

    // Hoist all coarse-cell / atlas heap handles once outside branches and loops.
    Texture2D<float4> tex_place  = heap_Texture2D_float4(min(tl_1_192, 999999u));
    Texture2D<float4> tex_flat   = heap_Texture2D_float4(min(tl_1_96,  999999u));
    Texture2D<float4> tex_flags  = heap_Texture2D_float4(min(tl_1_64,  999999u));
    Texture2D<float4> tex_age    = heap_Texture2D_float4(min(tl_1_32,  999999u));
    Texture2D<float4> tex_fage   = heap_Texture2D_float4(min(tl_1_224, 999999u));
    Texture2D<float4> tex_atlas  = heap_Texture2D_float4(min(tl_1_128, 999999u));
    Texture2D<float4> tex_radius = heap_Texture2D_float4(min(tl_1_160, 999999u));
    RWTexture2D<float4> tex_out  = heap_RWTexture2D_float4(min(tl_1_288, 999999u));

    uint _201 = asuint(tex_place.Load(center_cell).x);
    uint _235 = asuint(tex_flat.Load(center_cell).x);
    bool _319 = 1u == (1u & (asuint(tex_flags.Load(center_cell).x) >> 2u));
    float _544 = float(int(asuint(tex_radius.Load(center_cell).x)));
    bool _925 = 0u == uint(_544); // 100% group-uniform!

    // Exact output tile coordinates (_328, _327) from console reciprocal sequence.
    float _270 = 1.0f / float(_162);
    float _272 = 4294966784.0f * _270;
    uint _278 = uint((_270 == 0.0f) ? 0.0f : _272);
    uint _293 = (4u & (~(_175 << 2u))) + 4u;
    uint _294 = 4294967040u + _201;
    uint64_t _299 = uint64_t(_278 + uint((uint64_t(_278) * uint64_t((-_162) * _278)) >> 32ull));
    uint _302 = uint((uint64_t(_294) * _299) >> 32ull);
    uint _306 = _294 - (_302 * _162);
    bool _307 = _162 <= _306;
    uint _309 = _307 ? (1u + _302) : _302;
    uint _313 = (_162 <= (_307 ? (_306 - _162) : _306)) ? (1u + _309) : _309;
    uint _327 = _313 << 3u;
    uint _328 = _293 * (_294 - (_313 * _162));

    // Exact center pixel (value = asfloat(_434), frames = _483); check flat_override first to skip wasted loads.
    float _363 = 1.0f / asfloat(((1u & _175) == 1u) ? 1097859072u : 1132396544u);
    bool _421 = (256u > _235) && _319;
    uint _434;
    float _483;
    if (_421)
    {
        float fv = float(_235);
        _434 = asuint(((fv == 0.0f) || (_363 == 0.0f)) ? 0.0f : (fv * _363));
        _483 = float(asuint(tex_fage.Load(center_cell).x));
    }
    else if (_201 == 4294967295u)
    {
        _434 = 0u;
        _483 = 0.0f;
    }
    else if (_201 < 256u)
    {
        float pv = float(_201);
        _434 = asuint(((pv == 0.0f) || (_363 == 0.0f)) ? 0.0f : (pv * _363));
        _483 = float(asuint(tex_age.Load(center_cell).x));
    }
    else
    {
        uint _400 = asuint(tex_atlas.Load(int3(uint2(_328 + _279, _327 + _78), 0u)).x);
        float _405 = float((_400 >> 2u) & 255u);
        float _409 = 0.01587301678955554962158203125f * _405;
        float _412 = (_405 == 0.0f) ? 0.0f : _409;
        _434 = asuint(_412 * _412);
        _483 = float((_400 & 3u) & 255u);
    }

    // Group-uniform fast path (radius == 0): skips all normal/tangent/depth/LDS/barrier work.
    if (_925)
    {
        uint age0 = min(uint(0.5f + _483), 3u);
        uint b0 = lit_byte((uint(mad(63.0f, sqrt(asfloat(_434)), 0.5f)) << 2u) | age0);
        tex_out[uint2(_328 + _279, _327 + _78)] = asfloat(b0).xxxx;
        return;
    }

    // All 64 lanes reach here together (100% group-uniform !_925).
    // Kick off 3x3 coarse-cell LDS fill on Wave 0 lanes 0..8 BEFORE per-pixel setup to hide latency.
    if (_76 < 9u)
    {
        uint dy_u = _76 / 3u;
        uint dx_u = _76 - dy_u * 3u;
        int3 cell = int3(int(_177) + int(dx_u) - 1, int(_181) + int(dy_u) - 1, 0);
        uint place = asuint(tex_place.Load(cell).x);
        if (place == 4294967295u)
        {
            gs_cell_mode[_76] = 0u;
        }
        else
        {
            uint flat_value = asuint(tex_flat.Load(cell).x);
            if (flat_value < 256u && ((asuint(tex_flags.Load(cell).x) >> 2u) & 1u) != 0u)
            {
                gs_cell_mode[_76] = 1u;
                gs_cell_x[_76] = asuint(float(flat_value) * (1.0f / 255.0f));
                gs_cell_y[_76] = asuint(float(asuint(tex_fage.Load(cell).x)));
            }
            else if (place < 256u)
            {
                gs_cell_mode[_76] = 1u;
                gs_cell_x[_76] = asuint(float(place) * (1.0f / 255.0f));
                gs_cell_y[_76] = asuint(float(asuint(tex_age.Load(cell).x)));
            }
            else
            {
                uint tile_idx = place - 256u;
                uint tile_row = tile_idx / _162;
                uint tile_col = tile_idx - tile_row * _162;
                gs_cell_mode[_76] = 2u;
                gs_cell_x[_76] = tile_col * _293;
                gs_cell_y[_76] = tile_row << 3u;
            }
        }
    }

    // Per-pixel setup (independent of LDS; overlaps with Wave 0's 9-cell fill).
    uint tl_1_0    = table_lists.Load((_79 >> 5u) << 2u);
    uint tl_1_320  = table_lists.Load(((_79 + 320u)  >> 5u) << 2u);
    uint tl_0_3520 = table_lists.Load(((_135 + 3520u) >> 5u) << 2u);
    uint tl_0_4672 = table_lists.Load(((_135 + 4672u) >> 5u) << 2u);

    uint _323 = ((_134 << 3u) & 524280u) | _279;
    uint _326 = (((_134 >> 16u) & 65535u) << 3u) + _78;
    int2 here = int2(int(_323), int(_326));

    float4 _564 = heap_Texture2D_float4(min(tl_0_4672, 999999u)).Load(int3(here, 0));
    float _566 = _564.y;
    float _567 = _564.z;
    float _568 = _564.w;

    uint _578 = tl_1_320;
    bool _580 = (_578 >> 31u) != 0u;
    uint _583 = _580 ? (_578 << 4u) : 0u;
    uint _584 = min((_580 ? 606783u : _578), 999999u);
    ByteAddressBuffer cb_basis = heap_ByteAddressBuffer(_584);
    uint _588 = min((_583 + 128u), 2147483584u) >> 2u;
    float3 _598 = asfloat(cb_basis.Load3(_588 << 2u));
    float _600 = _598.y;
    uint _605 = min((_583 + 144u), 2147483584u) >> 2u;
    float3 _615 = asfloat(cb_basis.Load3(_605 << 2u));
    float _617 = _615.y;

    float _619 = 255.0f * _566;
    float _623 = 255.0f * _567;
    float _626 = 255.0f * _568;
    uint _633 = (uint((_567 == 0.0f) ? 0.0f : _623) << 8u) | uint((_566 == 0.0f) ? 0.0f : _619);
    float _642 = mad(0.0004884005174972116947174072265625f, float(4095u & _633), -1.0f);
    float _645 = mad(0.0004884005174972116947174072265625f, float((((uint((_568 == 0.0f) ? 0.0f : _626) << 16u) | _633) >> 12u) & 4095u), -1.0f);
    float _647 = 1.0f - abs(_642);
    float _650 = _647 - abs(_645);
    float _651 = (-0.0f) - _650;
    float _658 = clamp(_651, 0.0f, 1.0f);
    float _659 = (-0.0f) - _658;
    float _662 = ((0.0f <= _645) ? _659 : _658) + _645;
    float _665 = _662 * _662;
    bool _666 = _662 == 0.0f;
    float _668 = ((0.0f <= _642) ? _659 : _658) + _642;
    float _669 = 0.636619746685028076171875f * _544;
    float _672 = (_544 == 0.0f) ? 0.0f : _669;
    float _675 = rsqrt(mad(_650, _650, mad(_668, _668, _665)));
    float _676 = _662 * _675;
    bool _677 = _675 == 0.0f;
    float _679 = (_666 || _677) ? 0.0f : _676;
    float _680 = _668 * _675;
    float _683 = ((_668 == 0.0f) || _677) ? 0.0f : _680;
    float _684 = _675 * _650;
    float _687 = (_677 || (_650 == 0.0f)) ? 0.0f : _684;
    float _688 = _600 * _679;
    bool _690 = _679 == 0.0f;
    float _693 = _617 * _679;
    float _701 = abs(mad(_598.z, _687, mad(_598.x, _683, ((_600 == 0.0f) || _690) ? 0.0f : _688)));
    float _702 = 1.0f - _701;
    float _703 = abs(mad(_615.z, _687, mad(_615.x, _683, ((_617 == 0.0f) || _690) ? 0.0f : _693)));
    float _704 = 1.0f - _703;
    float _705 = _701 * _701;
    bool _706 = _701 == 0.0f;
    float _711 = _703 * _703;
    bool _712 = _703 == 0.0f;
    float _715 = sqrt(_702);
    float _716 = 0.0187292993068695068359375f * _701;
    float _721 = 0.0187292993068695068359375f * _703;
    float _724 = sqrt(_704);
    float _725 = (-0.0f) - (_706 ? 0.0f : _716);
    float _726 = mad(_725, _705, mad(0.074261002242565155029296875f, _705, mad(-0.212114393711090087890625f, _701, 1.570728778839111328125f)));
    float _727 = (-0.0f) - (_712 ? 0.0f : _721);
    float _728 = mad(_727, _711, mad(0.074261002242565155029296875f, _711, mad(-0.212114393711090087890625f, _703, 1.570728778839111328125f)));
    float _729 = _672 * _715;
    bool _730 = _672 == 0.0f;
    float _733 = (_730 || (_715 == 0.0f)) ? 0.0f : _729;
    float _738 = _672 * _724;
    float _741 = (_730 || (_724 == 0.0f)) ? 0.0f : _738;
    float _742 = _733 * _726;
    float _747 = (-0.0f) - _733;
    float _750 = _741 * _728;
    float _755 = (-0.0f) - _741;
    float _757 = mad(0.25f, mad(_726, _747, _544), ((_733 == 0.0f) || (_726 == 0.0f)) ? 0.0f : _742);
    float _762 = mad(0.25f, mad(_728, _755, _544), ((_741 == 0.0f) || (_728 == 0.0f)) ? 0.0f : _750);

    Texture2D<float4> depths = heap_Texture2D_float4(min(tl_0_3520, 999999u));
    float _872 = depths.Load(int3(here, 0)).x;

    uint _881 = tl_1_0;
    bool _883 = (_881 >> 31u) != 0u;
    uint _886 = min((_883 ? 606783u : _881), 999999u);
    uint _896 = _883 ? (_881 << 4u) : view_shifts.Load(min(_881, 2097151u) << 2u);
    uint _905 = 12u + _896;
    float _914 = asfloat(heap_ByteAddressBuffer(_886).Load((min(((_905 < _896) ? 12u : _905), 2147483584u) >> 2u) << 2u)) + 1.0f;
    float _915 = _914 - _872;

    bool young = _483 < 3.0f;
    float2 reach = clamp(float2(_757, _762), 2.0f, young ? 6.0f : 1000000.0f);
    float2 stride = young ? 1.0f : max(reach * (1.0f / 3.0f), 1.0f);
    int side = young ? 4 : 3;
    float value = asfloat(_434), frames = _483, weight = 1.0f, youngest = _483;

    float right = depths.Load(int3(here + int2(1, 0), 0)).x - _872;
    float left  = _872 - depths.Load(int3(here - int2(1, 0), 0)).x;
    float below = depths.Load(int3(here + int2(0, 1), 0)).x - _872;
    float above = _872 - depths.Load(int3(here - int2(0, 1), 0)).x;
    float2 slope = float2(abs(right) < abs(left) ? right : left, abs(below) < abs(above) ? below : above);
    float room = 0.0025f * abs(_915);

    // 100% group-uniform barrier: all 64 lanes reach here together after Wave 0 finishes LDS fill.
    GroupMemoryBarrierWithGroupSync();

    [loop] for (int sy = -side; sy <= side; sy++)
    {
        int off_y = int(round(float(sy) * stride.y));
        float foff_y = float(off_y);
        float away_y = foff_y / reach.y;
        int py = here.y + off_y;
        int at_y = int(_78) + off_y;
        int dy = at_y >> 3;
        uint uy = uint(dy + 1);
        bool uy_in_cache = uy < 3u;
        uint uy3 = uy * 3u;
        int cell_y = int(_181) + dy;
        uint ly = uint(at_y & 7);
        bool sy_zero = (sy == 0);
        bool sy_near = (abs(sy) <= 1);

        [loop] for (int sx = -side; sx <= side; sx++)
        {
            if (sy_zero && sx == 0)
                continue;
            int off_x = int(round(float(sx) * stride.x));
            float foff_x = float(off_x);
            float2 away = float2(foff_x / reach.x, away_y);
            float w = exp(-2.0f * dot(away, away));
            if (w < 0.02f)
                continue;

            int at_x = int(_279) + off_x;
            int dx = at_x >> 3;
            uint ux = uint(dx + 1);
            uint idx = uy3 + ux;
            uint mode = 3u;
            if (uy_in_cache && ux < 3u)
                mode = gs_cell_mode[idx];
            if (mode == 0u)
                continue;

            float depth = depths.Load(int3(here.x + off_x, py, 0)).x;
            if (!(abs(depth - _872 - dot(slope, float2(foff_x, foff_y))) < room))
                continue;

            float tap, age;
            if (mode == 1u)
            {
                tap = asfloat(gs_cell_x[idx]);
                age = asfloat(gs_cell_y[idx]);
            }
            else if (mode == 2u)
            {
                uint b = asuint(tex_atlas.Load(int3(int(gs_cell_x[idx] + uint(at_x & 7)), int(gs_cell_y[idx] + ly), 0)).x);
                tap = float((b >> 2u) & 63u) * (1.0f / 63.0f);
                tap *= tap;
                age = float(b & 3u);
            }
            else
            {
                // Exact fallback when |dx| > 1 || |dy| > 1 (settled tiles with reach >= 8.5px).
                int3 cell = int3(int(_177) + dx, cell_y, 0);
                uint place = asuint(tex_place.Load(cell).x);
                if (place == 4294967295u)
                    continue;
                uint flat_value = asuint(tex_flat.Load(cell).x);
                if (flat_value < 256u && ((asuint(tex_flags.Load(cell).x) >> 2u) & 1u) != 0u)
                {
                    tap = float(flat_value) * (1.0f / 255.0f);
                    age = float(asuint(tex_fage.Load(cell).x));
                }
                else if (place < 256u)
                {
                    tap = float(place) * (1.0f / 255.0f);
                    age = float(asuint(tex_age.Load(cell).x));
                }
                else
                {
                    uint tile_idx = place - 256u;
                    uint tile_row = tile_idx / _162;
                    uint tile_col = tile_idx - tile_row * _162;
                    uint b = asuint(tex_atlas.Load(int3(int(tile_col * _293 + uint(at_x & 7)), int((tile_row << 3u) + ly), 0)).x);
                    tap = float((b >> 2u) & 63u) * (1.0f / 63.0f);
                    tap *= tap;
                    age = float(b & 3u);
                }
            }

            value += w * tap;
            frames += w * age;
            weight += w;
            if (sy_near && abs(sx) <= 1)
                youngest = min(youngest, age);
        }
    }

    value /= weight;
    uint age = youngest == 0.0f ? 0u : min(uint(frames / weight + 0.5f), 3u);
    uint b = lit_byte((uint(mad(63.0f, sqrt(value), 0.5f)) << 2u) | age);
    tex_out[uint2(_328 + _279, _327 + _78)] = asfloat(b).xxxx;
}

[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(SPIRV_Cross_Input stage_input)
{
    gl_WorkGroupID = stage_input.gl_WorkGroupID;
    gl_LocalInvocationIndex = stage_input.gl_LocalInvocationIndex;
    comp_main();
}

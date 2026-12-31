// The title's own base colours, read as its resolve programs read them: the
// material's texture list and constants, the palette row of the instance, the
// vertex colours and the paint layers.
#include "rules.hlsli"
static uint4 gLists; // material buffer, instance table: slot, shift
static uint4 gLooks; // instance looks, tint rows
static bool gKnown;
static uint gVb, gVs;
static uint3 gV;
static float3 gW3;
static float gArea, gFoot;
static bool gShaped;

void materialHeader()
{
    gLists = world.Load4(944); gLooks = world.Load4(960);
    gKnown = world.Load(976) == 1u && all(gLists.xz != 0u) && all(gLooks.xz != 0u);
}
uint rawWord(uint2 view, uint at) { ByteAddressBuffer b = ResourceDescriptorHeap[view.x]; return b.Load(at + view.y); }
uint matWord(uint at) { return rawWord(gLists.xy, at); }
float matReal(uint at) { return asfloat(matWord(at)); }
uint3 vertexAt(uint header)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(gVb)];
    uint f = b.Load(header + gVs);
    return ((f >> 3) & 60u) * gV + ((f >> 7) & 0x1fffffcu) + gVs;
}
float4 bytes4(uint v) { return float4(v & 255u, (v >> 8) & 255u, (v >> 16) & 255u, v >> 24); }
float4 vertexColour(uint header)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(gVb)];
    uint3 at = vertexAt(header);
    return (bytes4(b.Load(at.x)) * gW3.x + bytes4(b.Load(at.y)) * gW3.y + bytes4(b.Load(at.z)) * gW3.z) / 255.0;
}
uint3 paletteIndex(uint shift)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(gVb)];
    uint3 at = vertexAt(4u);
    return (uint3(b.Load(at.x), b.Load(at.y), b.Load(at.z)) >> shift) & 255u;
}
struct Uv { float2 at, e, f; };
Uv coordinates(uint header)
{
    float2 a, b, c;
    texcoords(gVb, gV, a, b, c, header);
    Uv u; u.at = a * gW3.x + b * gW3.y + c * gW3.z; u.e = b - a; u.f = c - a;
    if (!all(isfinite(u.at))) { u.at = 0; u.e = 0; u.f = 0; }
    return u;
}
Uv either(bool first, Uv a, Uv b)
{
    Uv u; u.at = select(first, a.at, b.at); u.e = select(first, a.e, b.e); u.f = select(first, a.f, b.f);
    return u;
}
Uv moved(Uv u, float2 scale, float2 shift) { u.at = u.at * scale + shift; u.e *= scale; u.f *= scale; return u; }
float4 tap(uint handle, Uv u, float4 none)
{
    uint slot = handle & 0x7ffffffu;
    if (slot == 0u || slot >= 606782u) return none;
    Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    float2 size; float mips;
    t.GetDimensions(0, size.x, size.y, mips);
    if (size.x < 1.0) return none;
    float2 e = u.e * size, f = u.f * size;
    float density = sqrt(abs(e.x * f.y - e.y * f.x) / max(gArea, 1e-6));
    float lod = gShaped ? log2(max(density * gFoot, 1.0)) : mips - 5.0;
    float4 v = t.SampleLevel(wrapLinear, u.at, clamp(lod, 0.0, max(mips - 1.0, 0.0)));
    return all(isfinite(v)) ? v : none;
}
float3 paletteTint(uint handle, uint row, uint3 index)
{
    uint slot = handle & 0x7ffffffu;
    if (slot == 0u || slot >= 606782u) return 1.0;
    Texture1D<float4> p = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    uint w; p.GetDimensions(w);
    uint k = w & 7u, rows = w >> (8u - k);
    if (rows == 0u) return 1.0;
    uint from = min(row, rows - 1u) * (256u >> k);
    float3 v = p.Load(int2(from + index.x, 0)).rgb * gW3.x + p.Load(int2(from + index.y, 0)).rgb * gW3.y
             + p.Load(int2(from + index.z, 0)).rgb * gW3.z;
    return all(isfinite(v)) ? v : 1.0;
}
// Which row of its palettes this instance wears; the material's own if none.
uint tintRow(uint instance, uint constants)
{
    uint look = rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 20u);
    uint which = rawWord(gLooks.xy, look * 48u) & 65535u;
    float row = asfloat(rawWord(gLooks.zw, which << 3));
    if (!(row >= 0.0)) row = matReal(constants);
    return uint(clamp(row, 0.0, 65535.0));
}
// A picture as its surface wears it now: turned, shifted or scaled by a matrix of
// this very thing (scrolling signs, or the one ad of a sheet that a screen shows).
Uv carried(Uv u, uint instance, uint at, float2 part)
{
    uint2 table = world.Load2(OFF_MOVES);
    float which = matReal(at);
    if (table.x == 0u || !(which >= 0.0)) return u;
    uint look = rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 20u);
    uint row = (rawWord(gLooks.xy, look * 48u + 4u) >> 16) * 96u + min(uint(which), 3u) * 12u + table.y;
    ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(table.x)];
    float3 x = asfloat(b.Load3(row)), y = asfloat(b.Load3(row + 48u));
    if (!all(isfinite(x)) || !all(isfinite(y)) || !(any(x.xy != 0.0) || any(y.xy != 0.0))) return u;
    Uv v;
    v.at = float2(dot(x.xy, u.at), dot(y.xy, u.at)) + float2(x.z, y.z) * part;
    v.e = float2(dot(x.xy, u.e), dot(y.xy, u.e));
    v.f = float2(dot(x.xy, u.f), dot(y.xy, u.f));
    return v;
}
// Things that stand in series: each may show a cell of its own of the picture.
//  constants: how far each is from the next; then from where (2), how large (2), whole ones
Uv celled(Uv u, uint number, uint instance, uint constants)
{
    uint apart = constants + (number == 34u ? 72u : (number == 322u ? 76u : (number == 167u ? 68u : 24u)));
    uint from = constants + (number == 167u ? 72u : ((number == 34u || number == 322u) ? 80u : 32u));
    float2 start = float2(matReal(from), matReal(from + 4u)), size = float2(matReal(from + 8u), matReal(from + 12u));
    if (matWord(from + 16u) != 0u) { float2 n = round(size); size = select(n == 0.0, 0.0, n / select(size == 0.0, 1.0, size)); }
    uint2 table = world.Load2(OFF_MOVES + 8u);
    if (table.x != 0u)
    {
        ByteAddressBuffer b = ResourceDescriptorHeap[NonUniformResourceIndex(table.x)];
        uint3 own = b.Load3((instance & 1023u) * 128u + 108u + table.y);
        float2 step_ = float2(f16tof32(own.x & 65535u), f16tof32(own.x >> 16)) * matReal(apart);
        if (own.z >> 31 && all(abs(step_) < 64.0)) start += step_;
    }
    if (!all(isfinite(start)) || !all(isfinite(size))) return u;
    return moved(u, size, -start * size);
}
// What the material of that number does to its coordinates, either set of them.
Uv placed(Uv u, uint number, uint instance, uint constants)
{
    uint how = (MOVES[number >> 2] >> ((number & 3u) * 8u)) & 255u;
    if (how == 0u) return u;
    if (how & 64u) u = celled(u, number, instance, constants);
    if ((how & 63u) == 0u) return u;
    return carried(u, instance, constants + ((how & 63u) - 1u) * 4u, (how & 128u) ? float2(matReal(constants + 4u), matReal(constants + 8u)) : 1.0);
}
float smooth3(float x) { return x * x * (3.0 - 2.0 * x); }
float3 linearOf(float3 c) { return select(c > 0.04045, pow(max((c + 0.055) / 1.055, 0.0), 2.4), c / 12.92); }

// A base and one to three layers over it, each where its mask and the vertices'
// red leave it: which settings are where, says LAYERS.
float3 layered(uint list, uint constants, Uv uv0, uint row, uint which)
{
    #define PLACE(word, byte) ((((word) >> ((byte) * 8u)) & 255u) * 4u)
    #define SET(word, byte) matReal(constants + PLACE(word, byte))
    uint at = which * LAYER_ROW, h = LAYERS[at], whole = LAYERS[at + 1u], many = min(h & 255u, 3u);
    Uv uv1 = coordinates(16u);
    uint palette = matWord(list + 4u);
    float3 ta = paletteTint(palette, row, paletteIndex(16u)), tb = paletteTint(palette, row + 1u, paletteIndex(24u));
    float3 colour = tap(matWord(list), either(SET(h, 1u) == 1.0, uv0, uv1), float4(1, 1, 1, 1)).rgb;
    colour *= lerp(1.0, SET(h, 3u) > 1.05 ? tb : ta, saturate(SET(h, 2u)));
    float red = vertexColour(48u).r, most = SET(whole, 0u), from = SET(whole, 1u), part = red;
    if (many > 1u) red = saturate(min(most, 3.0) * red + from);
    [loop] for (uint i = 0u; i < many; i++)
    {
        // Of several, each has its stretch of the red.
        if (many == 2u) part = saturate(i ? 2.0408163 * (red - 0.51) : 2.0 * red);
        else if (many == 3u) part = saturate(i == 0u ? 3.0 * red : (i == 1u ? 3.0 * (red - 0.34) : 3.0612247 * (red - 0.6733333)));
        if (many > 1u && !(part > 0.0)) break;
        uint x = LAYERS[at + 2u + i * 3u], y = LAYERS[at + 3u + i * 3u], z = LAYERS[at + 4u + i * 3u], w = constants + PLACE(z, 0u);
        float4 mask = tap(matWord(list + PLACE(x, 1u)), either(SET(y, 2u) == 1.0, uv0, uv1), 0.0);
        float amount = dot(mask, float4(matReal(w), matReal(w + 4u), matReal(w + 8u), matReal(w + 12u)));
        if (SET(y, 3u) != 0.0) amount = 1.0 - amount;
        amount = saturate(amount * part + part);
        float hard = SET(z, 1u), q = 1.0 / max(0.001, hard * hard);
        amount = saturate(amount / max(0.01, (1.0 - q) * amount + q));
        if (many == 1u) amount = saturate(amount * most + from);
        if (!(amount > 0.004)) continue;
        Uv over = either(SET(x, 2u) == 1.0, uv0, uv1);
        float su = SET(x, 3u), sv = SET(z, 3u);
        over.at = float2(over.at.x * su, 1.0 - sv * (1.0 - over.at.y)); over.e *= float2(su, sv); over.f *= float2(su, sv);
        float4 b = tap(matWord(list + PLACE(x, 0u)), over, float4(1, 1, 1, 0));
        if (SET(z, 2u) == 0.0) amount *= b.a;
        colour = lerp(colour, b.rgb * lerp(1.0, SET(y, 1u) > 1.05 ? tb : ta, saturate(SET(y, 0u))), saturate(amount));
    }
    return colour;
}
// One of the four paints of a wall, as often as it covers the place.
float3 walls(uint list, uint c, Uv uv0, float u, uint moved16)
{
    uint late = c + moved16 * 16u - 128u; // where those after 288 are, less that
    Uv uv1 = coordinates(16u), uv2 = coordinates(56u);
    float ma = matReal(c + 112u), pa = matReal(c + 120u);
    float3 m = tap(matWord(list + 8u), either(ma == 1.0, uv0, either(ma == 2.0, uv1, uv2)), float4(1, 0, 0, 0)).rgb;
    float4 paint = vertexColour(48u);
    float4 w = lerp(float4(m, saturate(1.0 - m.x - m.y - m.z)), float4(paint.rgb, saturate(1.0 - paint.r - paint.g - paint.b)), paint.a);
    w = max(w, 0.0);
    float sum = w.x + w.y + w.z + w.w;
    uint i = 0u;
    if (sum > 1e-4)
    {
        u *= sum;
        i = u < w.x ? 0u : (u < w.x + w.y ? 1u : (u < w.x + w.y + w.z ? 2u : 3u));
    }
    static const uint at[4] = { 56u, 48u, 36u, 52u };
    bool first = matReal(c + 32u + 4u * i) == 1.0;
    float4 place = float4(matReal(c + (first ? 0u : 16u)), matReal(c + (first ? 4u : 20u)), matReal(c + (first ? 8u : 24u)), matReal(c + (first ? 12u : 28u)));
    Uv uv = either(first, uv0, uv1);
    float4 t = tap(matWord(list + at[i]), moved(uv, place.xy, place.zw), float4(0.5, 0.5, 0.5, 1));
    float3 before = t.rgb;
    float4 tint = vertexColour(4u);
    if (matReal(late + 384u) != 0.0)
    {
        float3 over = linearOf(tint.rgb) * matReal(late + 352u + 4u * i);
        before = lerp(before, matReal(late + 336u + 4u * i) == 1.0 ? saturate(over * t.rgb) : over * lum(t.rgb), saturate(matReal(late + 368u + 4u * i)));
    }
    float3 hue = tap(matWord(list + 64u), either(pa == 1.0, uv0, either(pa == 2.0, uv1, uv2)), float4(1, 1, 1, 1)).rgb * matReal(late + 304u + 4u * i);
    float strong = saturate(matReal(late + 320u + 4u * i));
    float3 after = lerp(before, matReal(late + 288u + 4u * i) == 1.0 ? saturate(hue * before) : hue * lum(before), strong);
    return lerp(after, before, saturate(tint.a));
}
// Vehicles: each part (the vertex's alpha) wears one of the paints of its
// instance: a colour, three that turn into each other, or a row of the
// material's table of paints that change. Where between its ends a paint is, the
// second colour of the part's own picture says; and the picture itself may lie
// over the paint. The title's own rule ("standard_vehicle_2lyr").
// Parked and far cars wear a simpler material (10), their rims another (186).
// How much of the picture lies over the paint each program keeps in a place of
// its own: read from another's, the picture showed raw (yellow bodies, red rims,
// pink lamps), for it holds places in the paint, not colours.
void unruled(uint number)
{
    // For the log: which numbers no rule is known for.
    uint old_;
    if (!((world.Load(OFF_UNKNOWN + (number >> 5) * 4u) >> (number & 31u)) & 1u)) world.InterlockedOr(OFF_UNKNOWN + (number >> 5) * 4u, 1u << (number & 31u), old_);
}
// For the log: a row of its own for each key, as long as there are any left.
bool newRow(uint first, uint size, uint many, uint key, out uint at)
{
    at = first;
    [loop] for (uint i = 0; i < many; i++, at += size)
    {
        uint was = world.Load(at);
        if (!was) world.InterlockedCompareExchange(at, 0u, key, was);
        if (!was) return true;
        if (was == key) return false;
    }
    return false;
}
// What a vehicle's colour was made of, for the log, and panes likewise: with -DNOTES
// only (shaders.ps1 -Notes). To write it down for every ray that met a car took
// longer than to find its colour.
#ifdef NOTES
static uint gCar[23];
#define NOTE(at, value) gCar[at] = value;
#else
#define NOTE(at, value)
#endif
static bool gVarnish = false; // it is painted: see "varnish"
static float2 gFinish;        // how much of a metal it is, and how rough
// Stripes, signs and names over the paint, each in a frame of its own. The
// title's: a picture that is the colour, or says where three colours go.
void marked(uint2 rows, uint which, inout float3 colour)
{
    uint at = which * 64u + rows.y;
    ByteAddressBuffer b = ResourceDescriptorHeap[rows.x];
    uint4 w = b.Load4(at);
    uint form = w.x & 255u, picture = b.Load(at + 36u);
    if (picture == 0u) return;
    Uv u = coordinates(form < 3u ? (form == 1u ? 12u : 16u) : (form > 3u ? 60u : 56u)), v;
    float2 x = float2(f16tof32(w.z), f16tof32(w.z >> 16)), y = float2(f16tof32(w.w), f16tof32(w.w >> 16));
    v.at = float2(dot(u.at, x), dot(u.at, y)) + float2(f16tof32(w.y), f16tof32(w.y >> 16));
    v.e = float2(dot(u.e, x), dot(u.e, y)); v.f = float2(dot(u.f, x), dot(u.f, y));
    if (any(v.at <= 0.0) || any(v.at >= 1.0)) return;
    float4 c = tap(picture, v, 0.0);
    float much = c.a;
    float3 its = c.rgb * c.a;
    if (asfloat(b.Load(at + 48u)) != 0.0)
    {
        uint3 of = b.Load3(at + 20u);
        float4 one = bytes4(of.x) / 255.0, two = bytes4(of.y) / 255.0, three = bytes4(of.z) / 255.0;
        float3 k = c.rgb * float3(one.a, two.a, three.a);
        much = saturate((k.x + k.y + k.z) * c.a);
        its = saturate((one.rgb * k.x + two.rgb * k.y + three.rgb * k.z) * c.a);
    }
    colour = colour * (1.0 - much) + its * much;
}
bool carPart(uint number)
{
    return number == 1u || number == 10u || number == 16u || number == 40u || number == 58u || number == 145u || number == 147u || number == 156u
        || number == 186u || number == 191u || number == 204u || number == 264u || number == 300u;
}
// Those that glow (the numbers of GLOWS below), a bit each.
static const uint GLOWING[16] = { 0x0u, 0x2004u, 0x0u, 0x24100000u, 0x40000000u, 0x400080u, 0x0u, 0x4000u, 0x10002000u, 0x1000000u, 0x4u, 0x40u, 0x0u, 0x0u, 0x0u, 0x0u };
bool glowing(uint number) { return number < 512u && ((GLOWING[number >> 5] >> (number & 31u)) & 1u); }
// Materials whose colour takes long to find: vehicles, people, layers of paint,
// walls, and what glows. "shade" (-DLIGHT_ONES) leaves them to "shadeHeavy", for in
// one program for all every ray pays for what the longest needs to remember.
bool heavy(uint head)
{
    uint number = head >> 22;
    if (!gKnown || number >= 512u) return false;
    uint kind = ruleOf(number) & 7u;
    return carPart(number) || glowing(number) || kind == 2u || kind == 3u || kind == 6u || (kind == 0u && (head & 7u) == 2u);
}
bool painted(uint number, uint family, uint record, uint instance, out float3 colour)
{
    [unroll] for (uint i = 0; i < 23u; i++) { NOTE(i, 0u) }
    colour = 0.05;
    if (number == 16u || number == 147u) return true;                  // tyres
    bool rim = number == 156u || number == 40u || number == 186u, far = number == 10u;
    bool ours = rim || far || number == 1u || number == 58u || number == 300u || number == 264u || number == 145u || number == 191u || number == 204u;
    // One whose number was never seen, but the title calls it a vehicle.
    if (!ours && !(family == 2u && ((ruleOf(number)) & 7u) == 0u)) return false;
    colour = rim ? 0.30 : 0.28;
    if (!ours) unruled(number);
    // 255: none, or not known.
    uint over = (number == 156u || number == 40u) ? 196u : (number == 204u ? 224u : ((!ours || number == 191u) ? 255u : 208u));
    uint2 coats = world.Load2(OFF_WORN + 32u), said = world.Load2(OFF_PATH + 568u);
    uint paints = rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 48u) & 0x7ffffffu;
    NOTE(14, paints)
    // As the title does: a vehicle without paints of its own wears the plain ones.
    if (paints == 0u) paints = world.Load(OFF_WORN + 24u) & 0x7ffffffu;
    if (coats.x == 0u || paints == 0u || paints >= 606782u) return true;
    ByteAddressBuffer vb = ResourceDescriptorHeap[NonUniformResourceIndex(gVb)];
    ByteAddressBuffer p = ResourceDescriptorHeap[NonUniformResourceIndex(paints)];
    uint shift = shiftOf(paints), part = vb.Load(vertexAt(4u).x) >> 24;
    uint paint = p.Load(part * 4u + shift), first = p.Load(1024u + shift);
    NOTE(1, part) NOTE(8, first) NOTE(9, paint) NOTE(17, shift) NOTE(21, vb.Load(vertexAt(4u).x))
    // An empty list is no paint: the first of all coats made every car alike.
    if (first == 0u) return true;
    if (paint >= 256u) paint = 0u;
    uint list = recordWord(record, 64), constants = recordWord(record, 96);
    float4 own = tap(matWord(list), either(matReal(constants + 20u) == 1.0, coordinates(12u), coordinates(16u)), 0.5);
    float along = saturate(own.y);
    uint coat = (first + paint) * 228u, rgb = rawWord(coats, coat + 16u) & 0xffffffu;
    NOTE(3, rgb) NOTE(4, rawWord(coats, coat + 20u)) NOTE(5, over == 255u ? 0u : matWord(constants + over)) NOTE(6, rawWord(coats, coat + 24u))
    NOTE(7, uint(own.r * 255.0) | uint(own.g * 255.0) << 8 | uint(own.b * 255.0) << 16) NOTE(10, rawWord(coats, coat)) NOTE(20, rawWord(coats, coat + 4u))
    NOTE(18, said.x ? rawWord(said, (first + paint) * 100u + 48u) : 0u)
    if (rgb != 0u)
    {
        colour = bytes4(rgb).rgb / 255.0;
        if (said.x != 0u && (rawWord(said, (first + paint) * 100u + 48u) & 0x10000000u))
            colour = (bytes4(rawWord(coats, coat + 4u)).rgb * saturate(1.0 - 2.0 * along)
                    + bytes4(rawWord(coats, coat + 80u)).rgb * saturate(1.0 - 2.0 * abs(along - 0.5))
                    + bytes4(rawWord(coats, coat + 156u)).rgb * saturate(2.0 * along - 1.0)) / 255.0;
    }
    else
    {
        uint row = rawWord(coats, coat + 20u), table = matWord(list + (far ? 28u : 32u)) & 0x7ffffffu;
        if (table == 0u || table >= 606782u || (row & 0xffffu) == 0xffffu) return true; // (all ones: none)
        // A pile of pictures: the row's second byte says which. Read as how
        // blurred the first one is, whole cars came out magenta.
        Texture2DArray<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(table)];
        colour = t.SampleLevel(wrapLinear, float3(clamp(along, 0.004, 0.996), (float(row & 255u) + 0.5) / 256.0, float((row >> 8) & 255u)), 0.0).rgb;
    }
    if (over != 255u) colour = lerp(colour, own.rgb, saturate(matReal(constants + over)));
    // How much of a metal, and how rough: from, to, as a picture says; and how
    // much light gets into the folds.
    if (number != 191u)
    {
        float4 finish = bytes4(rawWord(coats, coat + 24u)) / 255.0;
        float3 wear = tap(matWord(list + (far ? 60u : 68u)), either(matReal(constants + 20u) == 1.0, coordinates(12u), coordinates(16u)), float4(0.5, 0.5, 1.0, 1.0)).xyz;
        gFinish = float2(lerp(finish.x, finish.y, wear.x), lerp(finish.z, finish.w, wear.y));
        gVarnish = true;
        colour *= wear.z;
    }
    if (ours && !rim && !far)
    {
        uint marks = rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 60u) & 0x7ffffffu;
        if (marks == 0u) marks = world.Load(OFF_WORN + 28u) & 0x7ffffffu;
        uint2 rows = world.Load2(OFF_WORN + 40u);
        if (rows.x != 0u && marks != 0u && marks < 606782u)
        {
            ByteAddressBuffer m = ResourceDescriptorHeap[NonUniformResourceIndex(marks)];
            uint2 which = uint2(m.Load(part * 16u + 8u + shiftOf(marks)), m.Load(part * 16u + shiftOf(marks))) & 65535u;
            NOTE(15, which.x) NOTE(16, which.y)
            if (which.x) marked(rows, which.x, colour);
            if (which.y) marked(rows, which.y, colour);
        }
    }
    return true;
}
bool vehicle(uint number, uint family, uint record, uint instance, out float3 colour)
{
    if (!painted(number, family, record, instance, colour)) return false;
#ifdef NOTES
    uint row;
    if (number != 16u && number != 147u && newRow(OFF_CARS, 96u, 12u, 1u + number + (instance << 10), row))
    {
        gCar[0] = instance; gCar[2] = record; gCar[19] = recordWord(record, 0);
        gCar[11] = asuint(colour.r); gCar[12] = asuint(colour.g); gCar[13] = asuint(colour.b);
        [loop] for (uint i = 0; i < 23u; i++) world.Store(row + 4u + i * 4u, gCar[i]);
    }
#endif
    return true;
}
// People. What they wear is a mask and up to three rows of a palette, which of
// them is said for each; or, of several cloths, a picture of which cloth is
// where, and of each a dark, a middle and a light colour (its print is left out).
//  how: 0, 4 the place of the mask; 8 and more, less 4, that of a picture that is
//  the colour itself: skin, faces, eyes; 32 cloths, 33 a weapon's
float3 person(uint record, uint instance, uint how)
{
    uint list = recordWord(record, 64);
    if (how >= 8u && how < 32u) return tap(matWord(list + (how - 4u) * 4u), coordinates(12u), float4(0.3, 0.2, 0.15, 1)).rgb;
    uint2 worn = world.Load2(OFF_WORN), cloths = world.Load2(OFF_WORN + (how == 33u ? 16u : 8u));
    if (worn.x == 0u || cloths.x == 0u) return 0.2;
    uint mine = (((rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 52u) >> 13) & 8191u) + ((recordWord(record, 92) >> 8) & 255u)) * 48u;
    if (how >= 32u)
    {
        uint at = how == 32u ? rawWord(worn, mine + 28u) : recordWord(record, 56), which;
        if (rawWord(cloths, at + 3600u) & (1u << (((recordWord(record, 108) >> 24) + 1u) & 31u)))
        {
            uint slot = rawWord(cloths, at) & 0x7ffffffu;
            if (slot == 0u || slot >= 606782u) return 0.2;
            Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
            uint2 size; t.GetDimensions(size.x, size.y);
            which = uint(63.0 * t.Load(int3(int2(frac(coordinates(12u).at) * float2(size)), 0)).x);
        }
        else
        {
            ByteAddressBuffer vb = ResourceDescriptorHeap[NonUniformResourceIndex(gVb)];
            which = uint(0.2470588 * float((vb.Load(vertexAt(4u).x) >> 8) & 255u));
        }
        at += min(which, 7u) * 16u;
        // How light its weave is, over all of it.
        float weave = 0.5;
        uint slot = rawWord(cloths, at + 1936u) & 0x7ffffffu;
        if (slot != 0u && slot < 606782u)
        {
            Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
            weave = saturate(t.SampleLevel(wrapLinear, 0.5, 16.0).y);
        }
        float4 mid = bytes4(rawWord(cloths, at + 2324u)) / 255.0;
        float3 end = bytes4(rawWord(cloths, at + (weave < 0.5 ? 2320u : 2328u))).rgb / 255.0;
        return lerp(weave, lerp(mid.rgb, end, abs(weave - 0.5) * 2.0), mid.a);
    }
    float3 m = tap(matWord(list + how * 4u), coordinates(12u), 0.5).rgb;
    uint slot = recordWord(record, 60) & 0x7ffffffu, rows = rawWord(worn, mine + 4u);
    if (slot == 0u || slot >= 606782u || (rows & 255u) == 255u) return m;
    Texture2D<float4> p = ResourceDescriptorHeap[NonUniformResourceIndex(slot)];
    float step_ = asfloat(rawWord(worn, mine)), along = clamp(m.y, 0.002, 0.998);
    float3 colour = p.SampleLevel(wrapLinear, float2(along, step_ * (0.5 + float(rows & 255u))), 0.0).rgb;
    uint second = (rows >> 8) & 255u, third = (rows >> 16) & 255u;
    if (second != 255u) colour = lerp(colour, p.SampleLevel(wrapLinear, float2(along, step_ * (0.5 + float(second))), 0.0).rgb, m.x);
    if (third != 255u) colour = lerp(colour, p.SampleLevel(wrapLinear, float2(along, step_ * (0.5 + float(third))), 0.0).rgb, m.z);
    return colour;
}
// False where the material's program is not one of those known.
bool titleColour(uint4 head, uint record, uint instance, float u, out float3 colour)
{
    colour = 0;
    uint number = head.x >> 22;
    if (!gKnown || number >= 512u) return false;
#ifndef LIGHT_ONES
    if (vehicle(number, head.x & 7u, record, instance, colour)) return true;
#endif
    uint rule = ruleOf(number), kind = rule & 7u;
    if (kind == 0u)
    {
        if (rule != 0u)
        {
            // Road signs: the board. Their letters, each drawn from a list, are left out.
            uint board = recordWord(record, 96) + (rule >> 3);
            colour = saturate(float3(matReal(board), matReal(board + 4u), matReal(board + 8u)));
            return true;
        }
        unruled(number);
        uint strange;
        if (newRow(OFF_STRANGE, 32u, 8u, 1u + number, strange))
        {
            world.Store3(strange + 4u, uint3(head.x, head.y, instance));
            world.Store4(strange + 16u, uint4(recordWord(record, 52), recordWord(record, 60), recordWord(record, 64), recordWord(record, 96)));
        }
        return false;
    }
    uint list = recordWord(record, 64), constants = recordWord(record, kind == 3u ? 56 : 96);
    Uv uv0 = placed(coordinates(12u), number, instance, constants);
#ifndef LIGHT_ONES
    if (kind == 6u) { colour = person(record, instance, rule >> 3); return true; }
    if (kind == 3u) { colour = walls(list, constants, uv0, u, rule >> 3); return true; }
#endif
    if (kind == 7u) { colour = tap(matWord(list), uv0, float4(0.3, 0.3, 0.3, 1)).rgb; return true; }
    uint row = tintRow(instance, constants);
#ifndef LIGHT_ONES
    if (kind == 2u) { colour = layered(list, constants, uv0, row, rule >> 3); return true; }
#endif
    uint palette = matWord(list + (kind == 1u ? 8u : (kind == 5u ? 12u : 4u)));
    float3 tint = paletteTint(palette, row, paletteIndex(16u));
    if (kind == 4u) { colour = tint; return true; }
    float3 base = tap(matWord(list + (kind == 5u ? 4u : 0u)), uv0, float4(1, 1, 1, 1)).rgb;
    uint edge = EDGES[rule >> 3];
    if (edge != 0u)
    {
        // Worn edges: the tint gives way, or another paint takes over.
        float width = (edge & 255u) == 255u ? 0.0 : matReal(constants + (edge & 255u) * 4u);
        float amount = matReal(constants + ((edge >> 8) & 255u) * 4u);
        if (width != 0.0 || amount != 0.0)
        {
            float wear = 0.0;
            if (width != 0.0) wear = kind == 5u ? tap(matWord(list + 16u), uv0, 0.0).z : 1.0 - tap(matWord(list + 4u), uv0, float4(1, 1, 1, 1)).w;
            float keep = 1.0 - wear * width, sharp = smooth3(saturate(2.0 * keep));
            tint = lerp(1.0, tint, amount * (sharp - keep) + keep);
            uint at = constants + (edge >> 16) * 4u;
            float3 other = linearOf(float3(matReal(at), matReal(at + 4u), matReal(at + 8u)));
            tint = lerp(tint, other, saturate(amount * smooth3(saturate(1.0 - 2.0 * wear * width))));
        }
    }
    colour = saturate(tint * base);
    return true;
}

// ----------------------------------------------------------- what glows
// Signs, screens, tubes, lit panels: as the title's resolve programs make
// their light. Places in the material's constants and texture list, 255 none:
//  number, picture, its turn, hour (day, night), colour, share of the base,
//  other coordinates, facing, power, mask
struct Glow { uint number, picture, turn, hour, colour, share, other, facing, power, mask; };
static const Glow GLOWS[16] = {
    { 122u, 24u, 52u, 24u, 32u, 44u, 64u, 76u, 80u, 255u },
    { 125u, 24u, 84u, 52u, 64u, 76u, 96u, 108u, 112u, 255u },
    { 284u, 24u, 216u, 188u, 196u, 208u, 228u, 240u, 244u, 255u },
    { 116u, 28u, 132u, 100u, 112u, 124u, 144u, 156u, 160u, 255u },
    { 34u, 24u, 52u, 24u, 32u, 44u, 64u, 108u, 112u, 255u },
    { 322u, 24u, 56u, 28u, 36u, 48u, 68u, 112u, 116u, 255u },
    { 238u, 28u, 52u, 24u, 32u, 44u, 255u, 72u, 80u, 24u },
    { 167u, 28u, 52u, 24u, 32u, 44u, 255u, 100u, 112u, 24u },
    { 312u, 32u, 52u, 24u, 32u, 44u, 255u, 84u, 96u, 24u },
    { 45u, 32u, 52u, 24u, 32u, 44u, 255u, 76u, 80u, 24u },
    { 358u, 255u, 255u, 24u, 255u, 44u, 255u, 76u, 80u, 255u },
    { 158u, 255u, 255u, 24u, 255u, 44u, 255u, 76u, 80u, 255u },
    { 182u, 28u, 52u, 24u, 32u, 44u, 64u, 76u, 80u, 255u },
    { 269u, 28u, 52u, 24u, 32u, 44u, 64u, 76u, 80u, 255u },
    { 1023u, 255u, 255u, 255u, 255u, 255u, 255u, 255u, 255u, 255u },
    { 1023u, 255u, 255u, 255u, 255u, 255u, 255u, 255u, 255u, 255u } };
int glowRow(uint number)
{
    if (!glowing(number)) return -1;
    [loop] for (uint i = 0; i < 14u; i++) if (GLOWS[i].number == number) return int(i);
    return -1;
}
// The switch, dimmer, colour and blinking of this very sign.
float3 stateOf(uint instance)
{
    uint2 states = world.Load2(OFF_PATH + 484u);
    if (states.x == 0u) return 1.0;
    uint look = rawWord(gLists.zw, ((instance >> 10) & 8191u) * 68u + 20u);
    uint at = (rawWord(gLooks.xy, look * 48u + 16u) >> 16) * 24u;
    uint rgb = rawWord(states, at + 4u), curve = rawWord(states, at + 12u);
    float3 v = asfloat(rawWord(states, at)) / 255.0 * bytes4(rgb).rgb;
    if (int(curve) >= 0)
    {
        uint a = rawWord(states, at + 16u) & 0x7ffffffu, b = rawWord(states, at + 20u) & 0x7ffffffu;
        float2 uv = float2(asfloat(rawWord(states, at + 8u)), asfloat(curve));
        if (a != 0u && a < 606782u) { Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(a)]; v *= t.SampleLevel(wrapLinear, uv, 0.0).rgb; }
        if (b != 0u && b < 606782u) { Texture2D<float4> t = ResourceDescriptorHeap[NonUniformResourceIndex(b)]; v *= t.SampleLevel(wrapLinear, uv, 0.0).x; }
    }
    return all(isfinite(v)) ? max(v, 0.0) : 0.0;
}
// What a screen shows. Its other picture is the grid of its diodes, many times over
// the screen; this one has coordinates of its own, and a matrix that says which part
// of a sheet of ads is on. Read as the grid is, the sheet came out as many times.
float3 shown(Glow g, uint list, uint c, uint instance)
{
    Uv uv = coordinates(16u);
    if (g.number == 167u) uv = celled(uv, g.number, instance, c);
    Uv now = carried(uv, instance, c + 8u, 1.0);
    if (g.number == 45u)
    {
        // Wavy: another picture says how far off each point is.
        uv.at += matReal(c + 64u) * (tap(matWord(list + 28u), now, 0.5).xy * 2.0 - 1.0);
        return tap(matWord(list + g.mask), uv, 1.0).rgb;
    }
    float3 one = tap(matWord(list + g.mask), now, 1.0).rgb;
    if (g.number != 312u) return one;
    // A third picture that slides over it.
    Uv over = coordinates(56u);
    over.at += float2(matReal(c + 64u), matReal(c + 68u)) * asfloat(world.Load(OFF_MOVES + 16u)) * 0.1591549;
    float4 two = tap(matWord(list + 28u), over, 0.0);
    float3 screen = 1.0 - saturate(1.0 - one) * saturate(1.0 - two.rgb), both = two.rgb;
    uint how = uint(max(matReal(c + 72u), 0.0));
    if (how == 1u) both = min(one, two.rgb);
    else if (how == 2u) both = one * two.rgb;
    else if (how == 3u) both = screen;
    else if (how == 4u) both = lerp(2.0 * one * two.rgb, 2.0 * screen - 1.0, round(one));
    else if (how > 4u) both = 1.0;
    return lerp(one, both, two.a);
}
float3 titleGlow(uint row, uint record, uint instance, float facing)
{
    Glow g = GLOWS[row];
    uint list = recordWord(record, 64), c = recordWord(record, 96);
    float day = matReal(c + g.hour), night = matReal(c + g.hour + 4u);
    float amount = night < 0.0 ? day : lerp(day, night, asfloat(world.Load(OFF_PATH + 492u)));
    if (!(amount > 0.0) || !isfinite(amount)) return 0.0;
    float3 light = stateOf(instance) * amount;
    if (!any(light > 0.0)) return 0.0;
    if (g.facing != 255u) { float k = matReal(c + g.facing); if (k > 0.0) light *= pow(facing, k); }
    Uv uv0 = placed(coordinates(12u), g.number, instance, c), uv = uv0;
    if (g.other != 255u && round(matReal(c + g.other)) != 0.0) uv = placed(coordinates(16u), g.number, instance, c);
    float3 hue = vertexColour(48u).rgb;
    if (g.colour != 255u) hue *= float3(matReal(c + g.colour), matReal(c + g.colour + 4u), matReal(c + g.colour + 8u));
    if (g.picture != 255u)
    {
        float2 r = float2(matReal(c + g.turn), matReal(c + g.turn + 4u));
        uv.at = float2(r.x * uv.at.x - r.y * uv.at.y, r.y * uv.at.x + r.x * uv.at.y);
        uv.e = float2(r.x * uv.e.x - r.y * uv.e.y, r.y * uv.e.x + r.x * uv.e.y);
        uv.f = float2(r.x * uv.f.x - r.y * uv.f.y, r.y * uv.f.x + r.x * uv.f.y);
        hue *= tap(matWord(list + g.picture), uv, 0.0).rgb;
    }
    if (g.mask != 255u) hue *= shown(g, list, c, instance);
    float3 p = float3(matReal(c + g.power), matReal(c + g.power + 4u), matReal(c + g.power + 8u));
    light *= select(p == 0.0, 1.0, pow(max(hue, 1e-8), p));
    float4 base = tap(matWord(list), uv0, float4(1, 1, 1, 1));
    if (vertexColour(4u).w * base.w <= 0.0001) return 0.0;
    light *= lerp(1.0, base.rgb, saturate(matReal(c + g.share)));
    return all(isfinite(light)) ? clamp(light, 0.0, 65000.0) : 0.0;
}

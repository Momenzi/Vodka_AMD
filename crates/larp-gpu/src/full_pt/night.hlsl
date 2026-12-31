// Runs on the root signature of shadowmask:CS_TraceShadowRays_Checkerboard
// (559d9f0184e15fe3): the view, the depth and the normals when no sun pass of
// this frame has named them. Same words as "sunInputs".
cbuffer UserData : register(b0, space0) { uint4 ud[3]; };
ByteAddressBuffer lists : register(t252, space1);
ByteAddressBuffer shifts : register(t253, space1);
RWByteAddressBuffer world : register(u247, space1);
uint slotOf(uint table, uint at) { return min(lists.Load(((table + at) >> 5u) << 2u), 999999u); }

[numthreads(1, 1, 1)]
void nightInputs()
{
    if (world.Load(808) == 1u) return;
    uint e = slotOf(ud[1].y, 0x80u), s = shifts.Load(e << 2u);
    ByteAddressBuffer cam = ResourceDescriptorHeap[e];
    float2 size = asfloat(cam.Load2(s + 68u));
    if (!all(size >= 64.0) || !all(size <= 8192.0)) return;
    world.Store3(800, uint3(uint2(size + 0.5), 2u));
    world.Store4(816, cam.Load4(s + 8u));
    world.Store4(832, cam.Load4(s + 24u));
    world.Store3(848, cam.Load3(s + 40u));
    world.Store2(864, uint2(slotOf(ud[1].x, 3520u), slotOf(ud[1].x, 4672u)));
}

// Runs on the root signatures of two of the title's shadow passes.
// "sunRecords", on CS_RTDistantShadowTrace32_Tiled (a1b20bc47e3c9597): where
// this frame's material records are. "sunInputs", on
// CS_ShadowRenderTiledCascades (191ecaed66eea3b1): its view, depth, normals,
// light and the two targets the sun's shadow is written to.
//  776 record view, shift     784 fresh records
//  800 size, valid            816 view (44 bytes)       864 depth, normal, mask, colour
//  880 light direction        896 taken over by the gather
//  912 camera, absolute
cbuffer UserData : register(b0, space0) { uint4 ud[2]; };
ByteAddressBuffer lists : register(t252, space1);
ByteAddressBuffer shifts : register(t253, space1);
RWByteAddressBuffer world : register(u247, space1);
uint slotOf(uint table, uint at) { return lists.Load(((table + at) >> 5u) << 2u); }
uint shiftOf(uint slot) { return shifts.Load(min(slot, 2097151u) << 2u); }
// A view and where it starts: bit 31 says it lies in the heap-wide one.
uint2 viewAt(uint table, uint at)
{
    uint v = slotOf(table, at);
    return (v >> 31) ? uint2(0x9423fu, v << 4) : uint2(min(v, 999999u), shiftOf(v));
}

[numthreads(1, 1, 1)]
void sunRecords()
{
    uint slot = slotOf(ud[1].x, 256u);
    world.Store3(776, uint3(min(slot, 999999u), shiftOf(slot), 1u));
    // Trees far off cast their shade through a picture of them.
    world.Store4(9792, uint4(viewAt(ud[1].x, 0x20u), viewAt(ud[1].x, 0x2a0u)));
    world.Store(9808, world.Load(0));
}

[numthreads(1, 1, 1)]
void sunInputs()
{
    uint e = slotOf(ud[1].y, 0x80u), s = shiftOf(e);
    ByteAddressBuffer cam = ResourceDescriptorHeap[min(e, 999999u)];
    uint l = slotOf(ud[1].y, 0x0u), t = shiftOf(l);
    ByteAddressBuffer light = ResourceDescriptorHeap[min(l, 999999u)];
    float2 size = asfloat(cam.Load2(s + 68u));
    world.Store3(800, uint3(uint2(size + 0.5), 1u));
    world.Store4(816, cam.Load4(s + 8u));
    world.Store4(832, cam.Load4(s + 24u));
    world.Store3(848, cam.Load3(s + 40u));
    world.Store4(864, uint4(min(slotOf(ud[1].x, 0x540u), 999999u), min(slotOf(ud[1].x, 0x680u), 999999u),
                            min(slotOf(ud[1].x, 0x7e0u), 999999u), min(slotOf(ud[1].x, 0x7c0u), 999999u)));
    world.Store3(880, light.Load3(t + 272u));
    // A constant view: bit 31 says it lies in the heap-wide one.
    uint c = lists.Load(((ud[1].y + 0x100u) >> 5u) << 2u);
    bool placed = (c >> 31u) != 0u;
    ByteAddressBuffer place = ResourceDescriptorHeap[min(placed ? 606783u : c, 999999u)];
    world.Store3(912, asuint(-asfloat(place.Load3((placed ? c << 4u : 0u) + 192u))));
}

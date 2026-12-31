// NVAPI shader-extension fake-UAV protocol for native RT triangle-vertex fetch (opcode 98).
// Adapted from sh4rron/vcrr 72e89aa6d0 (GPL-3.0) and NVIDIA NVAPI nvHLSLExtnsInternal.h.
#ifndef LARP_NVAPI_OP98_HLSLI
#define LARP_NVAPI_OP98_HLSLI

#define NV_EXTN_OP_RT_CANDIDATE_TRIANGLE_OBJECT_POSITIONS 97u
#define NV_EXTN_OP_RT_COMMITTED_TRIANGLE_OBJECT_POSITIONS 98u

struct NvShaderExtnStruct
{
    uint opcode;
    uint rid;
    uint sid;
    uint4 dst1u;
    uint4 src3u;
    uint4 src4u;
    uint4 src5u;
    uint4 src0u;
    uint4 src1u;
    uint4 src2u;
    uint4 dst0u;
    uint markUavRef;
    uint numOutputsForIncCounter;
    float padding1[27];
};

RWStructuredBuffer<NvShaderExtnStruct> g_NvidiaExt : register(u127, space99);

template<uint RAY_FLAGS>
void nv_rt_committed_triangle_object_positions(
    inout RayQuery<RAY_FLAGS> q,
    out float3 p0,
    out float3 p1,
    out float3 p2)
{
    uint ray_flags = q.RayFlags();
    uint index = g_NvidiaExt.IncrementCounter();
    g_NvidiaExt[index].opcode = NV_EXTN_OP_RT_COMMITTED_TRIANGLE_OBJECT_POSITIONS;
    g_NvidiaExt[index].src0u.x = ray_flags;
    float v0x = asfloat(g_NvidiaExt.IncrementCounter());
    float v0y = asfloat(g_NvidiaExt.IncrementCounter());
    float v0z = asfloat(g_NvidiaExt.IncrementCounter());
    float v1x = asfloat(g_NvidiaExt.IncrementCounter());
    float v1y = asfloat(g_NvidiaExt.IncrementCounter());
    float v1z = asfloat(g_NvidiaExt.IncrementCounter());
    float v2x = asfloat(g_NvidiaExt.IncrementCounter());
    float v2y = asfloat(g_NvidiaExt.IncrementCounter());
    float v2z = asfloat(g_NvidiaExt.IncrementCounter());
    p0 = float3(v0x, v0y, v0z);
    p1 = float3(v1x, v1y, v1z);
    p2 = float3(v2x, v2y, v2z);
}

#endif

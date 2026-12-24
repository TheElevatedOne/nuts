// Development only. Compares the first surface that rays from the camera hit with the depth the engine drew.
#include "common.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    Texture2D<float> depths = ResourceDescriptorHeap[P0.x];
    RWTexture2D<float4> output = ResourceDescriptorHeap[P0.y];
    RWByteAddressBuffer counts = ResourceDescriptorHeap[P0.z];
    if (any(id >= (uint2)ViewSize.xy))
        return;
    float depth = depths[id];
    float3 far = PositionAt(id + 0.5, max(depth, 1e-7));
    float expected = length(far);
    RayDesc ray;
    ray.Origin = 0.0;
    ray.Direction = far / expected;
    ray.TMin = 1.0;
    ray.TMax = 1e8;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> query;
    query.TraceRayInline(Level, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, 0xFF & ~MASK_SHADOW, ray);
    query.Proceed();
    bool hit = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT;
    float t = hit ? query.CommittedRayT() : 1e8;
    float shade = 0.2 + 0.8 * frac(log2(expected) * 2.0);
    uint kind;
    float3 color;
    if (depth <= 0.0)
    {
        kind = hit ? 3 : 0; // the engine shows the sky
        color = hit ? float3(1, 1, 0) * 0.5 : 0.05;
    }
    else if (abs(t - expected) < max(expected * 0.01, 3.0))
    {
        kind = 1;
        color = float3(0, shade, 0);
    }
    else
    {
        kind = t < expected ? 4 : 2; // something is in front that the engine doesn't draw, or something is missing
        color = t < expected ? float3(shade, 0, 0) : float3(0, 0, shade);
    }
    counts.InterlockedAdd(kind * 4, 1);
    output[id] = float4(color, 1.0);
}

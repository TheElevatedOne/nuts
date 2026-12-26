// Distances and motion, in the form that the other passes use, and the lists of pixels that get a ray.
// P0: guide, motion, raw mirror light, raw sunlight. P1: list of mirror rays, list of sun rays, which one of 2 x 2 pixels
// gets one where a ray for each is too many.
#include "common.hlsli"

RAY_LIST(Mirror)
RAY_LIST(Sun)

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID, uint index : SV_GroupIndex)
{
    if (index == 0)
    {
        MirrorCount = 0;
        SunCount = 0;
    }
    GroupMemoryBarrierWithGroupSync();
    if (all(id < Size))
    {
        Texture2D<float2> velocities = ResourceDescriptorHeap[VelocityMap];
        RWTexture2D<uint2> outGuide = ResourceDescriptorHeap[P0.x];
        RWTexture2D<float4> outMotion = ResourceDescriptorHeap[P0.y];

        Pixel p = LoadPixel(id);
        float depth = max(p.depth, 1e-7);
        float2 uv = (id + 0.5) / Size;
        float2 screen = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        float4 old = mul(float4(screen, depth, 1.0), ClipToPrevClip);
        float2 before = old.xy / old.w;
        float oldDistance = old.w * p.distance;
        float2 velocity = velocities[id];
        float moving = 0.0;
        if (velocity.x > 0.0)
        {
            const float inverse = 1.0 / (0.499 * 0.5);
            before = screen - (velocity * inverse - (32767.0 / 65535.0) * inverse);
            moving = 1.0;
        }
        if (p.ball)
        {
            // The ball rolls, but what it mirrors and what shades it stays with its place, not with its surface.
            float4 q = mul(float4(p.position - BallMove - PreViewTranslation + PrevPreViewTranslation, 1.0), PrevTranslatedWorldToClip);
            before = q.xy / q.w;
            oldDistance = q.w;
            moving = 1.0;
        }
        float2 oldUv = float2(before.x * 0.5 + 0.5, 0.5 - before.y * 0.5);
        Texture2D<float4> surfaces = ResourceDescriptorHeap[SurfaceMap];
        bool solid = p.depth > 0.0 && p.model != 0;
        outGuide[id] = PackGuide(p.depth > 0.0 ? p.distance : 1e8, surfaces[id].xy, p.roughness);
        outMotion[id] = float4(oldUv - uv, oldDistance, moving);
        bool turn = ((id.x & 1) | (id.y & 1) << 1) == P1.z;

        if (P1.x != NOTHING)
        {
            RWTexture2D<float4> outMirror = ResourceDescriptorHeap[P0.z];
            float part = solid && p.roughness <= RoughnessLimit ? MirrorPart(p) : 0.0;
            if (part < 0.004)
                outMirror[id] = float4(0, 0, 0, -1); // never
            else if (turn || p.ball || (p.roughness < 0.2 && part > 0.08))
                MirrorAdd(id);
            else
                outMirror[id] = float4(0, 0, 0, -2); // not in this frame
        }
        if (P1.y != NOTHING)
        {
            RWTexture2D<float2> outSun = ResourceDescriptorHeap[P0.w];
            Texture2D<float> calm = ResourceDescriptorHeap[CalmMap];
            if (!solid)
                outSun[id] = float2(1, -3); // nothing to shade: it must not count as lit for what lies next to it
            else if (dot(p.normal, SunTo) <= 0.0 && p.model < 2)
                outSun[id] = float2(0, -1); // faces away; thin things let light through
            else if (turn || OldValid.x == 0.0 || any(abs(oldUv - 0.5) >= 0.5) || calm[uint2(oldUv * Size) / 8] < 0.5)
                SunAdd(id);
            else
                outSun[id] = float2(1, -2);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (P1.x != NOTHING)
    {
        RWByteAddressBuffer list = ResourceDescriptorHeap[P1.x];
        if (index == 0 && MirrorCount > 0)
            MirrorReserve(list);
    }
    if (P1.y != NOTHING)
    {
        RWByteAddressBuffer list = ResourceDescriptorHeap[P1.y];
        if (index == 0 && SunCount > 0)
            SunReserve(list);
    }
    GroupMemoryBarrierWithGroupSync();
    if (P1.x != NOTHING)
    {
        RWByteAddressBuffer list = ResourceDescriptorHeap[P1.x];
        MirrorStore(list, index);
    }
    if (P1.y != NOTHING)
    {
        RWByteAddressBuffer list = ResourceDescriptorHeap[P1.y];
        SunStore(list, index);
    }
}

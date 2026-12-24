// Remembers the light of what the picture shows, a pixel of each block of 4 x 4 per frame, and every 16th block also what
// its material looks like.
#include "shade.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 block : SV_DispatchThreadID)
{
    uint n = Mix(block.x + Mix(block.y + Mix(Count)));
    uint2 id = block * 4 + uint2(n & 3, (n >> 2) & 3);
    if (any(id >= Size))
        return;
    Pixel p = LoadPixel(id);
    if (p.depth <= 0.0 || p.ball || p.distance > 2e5)
        return;
    float3 light;
    if (FromPicture(p.position, 0.0, p.normal, light))
    {
        float3 world = p.position - PreViewTranslation;
        float distance = length(p.position);
        uint level = CellLevel(distance);
        Remember(world, p.normal, level, light * OneOverPreExposure);
        Remember(world, p.normal, level + 1, light * OneOverPreExposure);
    }
    if (((n >> 4) & 15) != 0)
        return;
    float distance = length(p.position);
    Hit hit = Trace(0.0, p.position / distance, 1.0, distance * 1.05, MASK_VISIBLE);
    if (!hit.any || abs(hit.t - distance) > distance * 0.01 + 3.0 || hit.material >= 4096)
        return;
    RWByteAddressBuffer sums = ResourceDescriptorHeap[LearnMap];
    uint at = hit.material * 32;
    uint3 color = uint3(p.color * 255.0 + 0.5);
    uint before;
    sums.InterlockedAdd(at + 24, 1, before);
    if (before > 100000)
        return; // enough is known, and the sums must not overflow
    sums.InterlockedAdd(at, color.x);
    sums.InterlockedAdd(at + 4, color.y);
    sums.InterlockedAdd(at + 8, color.z);
    sums.InterlockedAdd(at + 12, (uint)(p.roughness * 255.0));
    sums.InterlockedAdd(at + 16, (uint)(p.metal * 255.0));
}

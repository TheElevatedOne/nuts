// One ray for each pixel of the list towards a random point of the sun. P0: output, list.
#include "common.hlsli"

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void main(uint index : SV_DispatchThreadID)
{
    uint2 id;
    if (!FromList(P0.y, index, id))
        return;
    // Light; distance of what blocks it, as pixels of half-shadow. -1: faces away from the sun, -2: no ray in this frame, -3: nothing to shade.
    RWTexture2D<float2> output = ResourceDescriptorHeap[P0.x];
    Pixel p = LoadPixel(id);
    bool through = p.model >= 2;
    float4 noise = Noise(id, 0);
    float3 x, y;
    Frame3(SunTo, x, y);
    float2 disk = float2(cos(noise.y * 2.0 * PI), sin(noise.y * 2.0 * PI)) * sqrt(noise.x) * SunSpread;
    float3 direction = normalize(SunTo + x * disk.x + y * disk.y);
    float bias = Bias(p.distance);
    // Off the surface itself: along the bumps of the material the edge of a shadow would be a little elsewhere in every pixel.
    float3 origin = p.position + FlatNormal(id, p) * bias * (through ? 0.2 : 1.0);
    float t;
    if (Blocked(origin, direction, bias, 4e6, MASK_SHADOW | (p.ball ? 0 : MASK_BALL), t))
        output[id] = float2(0.0, clamp(t * SunSpread / (p.distance * PixelSize), 0.0, 64.0));
    else
        output[id] = float2(1.0, 0.0);
}

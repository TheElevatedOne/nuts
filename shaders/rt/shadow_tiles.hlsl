// What 8 x 8 pixels have in common: how much of them is lit, and the widest half-shadow. P0: input, output.
#include "common.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 tile : SV_DispatchThreadID)
{
    if (any(tile >= (Size + 7) / 8))
        return;
    Texture2D<float2> input = ResourceDescriptorHeap[P0.x];
    RWTexture2D<float2> output = ResourceDescriptorHeap[P0.y];
    float lit = 0.0, count = 0.0, widest = 0.0;
    for (uint i = 0; i < 16; i++)
    {
        float2 at = (tile * 8 + uint2(i & 3, i >> 2) * 2 + 1) / float2(Size);
        float4 light = input.GatherRed(Clamp, at);
        float4 width = input.GatherGreen(Clamp, at);
        float4 used = select(width >= 0.0, 1.0, 0.0);
        lit += dot(light, used);
        count += dot(1.0, used);
        widest = max(widest, max(max(width.x, width.y), max(width.z, width.w)));
    }
    output[tile] = float2(count > 0.0 ? lit / count : 2.0, widest);
}

// The results in the form in which the engine's own passes take them.
// P0: shadows, ambient light, mirrors. P1: the four outputs. P2.xy: which of 2 x 2 pixels the ambient light stands for.
#include "common.hlsli"

float4 Ambient(uint2 id)
{
    Texture2D<float4> ambient = ResourceDescriptorHeap[P0.y];
    Texture2D<uint2> guides = ResourceDescriptorHeap[GuideMap];
    Guide g = UnpackGuide(guides[id]);
    if (g.distance > 9e7)
        return float4(0, 0, 0, 1);
    float3 position = Along(id + 0.5) * g.distance;
    float slope = PixelSize * g.distance * 2.0;
    float2 at = (float2(id) - P2.xy) * 0.5;
    int2 corner = int2(floor(at));
    float2 f = at - corner;
    float weights[4] = {(1 - f.x) * (1 - f.y), f.x * (1 - f.y), (1 - f.x) * f.y, f.x * f.y};
    float4 sum = 0.0;
    float weight = 0.0;
    for (uint i = 0; i < 4; i++)
    {
        int2 q = clamp(corner + int2(i & 1, i >> 1), 0, int2((Size + 1) / 2) - 1);
        uint2 full = min(uint2(q) * 2 + P2.xy, Size - 1);
        Guide n = UnpackGuide(guides[full]);
        float off = abs(dot(Along(full + 0.5) * n.distance - position, g.normal));
        float w = (weights[i] + 0.02) * (exp(-off / (slope + 0.3)) + 1e-4);
        float same = saturate(dot(n.normal, g.normal));
        same *= same;
        w *= same * same + 1e-3;
        sum += ambient[q] * w;
        weight += w;
    }
    return sum / weight;
}

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    if (any(id >= Size))
        return;
    Texture2D<float2> shadows = ResourceDescriptorHeap[P0.x];
    Texture2D<float4> mirrors = ResourceDescriptorHeap[P0.z];
    RWTexture2D<float2> outShadow = ResourceDescriptorHeap[P1.x];
    RWTexture2D<float4> outLight = ResourceDescriptorHeap[P1.y];
    RWTexture2D<float> outOpen = ResourceDescriptorHeap[P1.z];
    RWTexture2D<float4> outMirror = ResourceDescriptorHeap[P1.w];
    outShadow[id] = shadows[id].xx;
    float4 a = Ambient(id);
    outLight[id] = float4(a.xyz, 1.0);
    outOpen[id] = saturate(a.w);
    float4 m = mirrors[id];
    Texture2D<float4> surfaces = ResourceDescriptorHeap[SurfaceMap];
    float part = m.w < 0.0 ? 0.0 : saturate((RoughnessLimit - surfaces[id].z) / (RoughnessLimit * 0.25));
    Texture2D<uint2> guides = ResourceDescriptorHeap[GuideMap];
    if (OnBall(Along(id + 0.5) * UnpackGuide(guides[id]).distance))
        part *= 1.0 - BallShine;
    outMirror[id] = float4(max(m.xyz, 0.0) * part, part);
}

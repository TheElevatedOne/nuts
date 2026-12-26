// One ray for every 2 x 2 pixels into the half space above them: what is near darkens the ambient light, and in levels without
// baked light, what is hit sends back its own. In all levels things that glow light up what is around them.
// P0.x: output. P2.xy: which of the 2 x 2 pixels it is this time.
#include "shade.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 half_ : SV_DispatchThreadID)
{
    if (any(half_ >= (Size + 1) / 2))
        return;
    uint2 id = min(half_ * 2 + P2.xy, Size - 1);
    RWTexture2D<float4> output = ResourceDescriptorHeap[P0.x];
    Pixel p = LoadPixel(id);
    if (p.depth <= 0.0 || p.model == 0)
    {
        output[half_] = float4(0, 0, 0, 1);
        return;
    }
    float4 noise = Noise(half_, 1);
    float3 x, y;
    Frame3(p.normal, x, y);
    float r = sqrt(noise.x);
    float a = noise.y * 2.0 * PI;
    float3 direction = normalize(x * r * cos(a) + y * r * sin(a) + p.normal * sqrt(max(1.0 - noise.x, 1e-4)));
    float bias = Bias(p.distance);
    float reach = AmbientReach + p.distance * 0.05;
    Hit hit = Trace(p.position + p.normal * bias, direction, bias * 0.5, SunBounce > 0.0 ? 20000.0 : max(reach, 1000.0),
        MASK_VISIBLE | (p.ball ? 0 : MASK_BALL));
    float open = 1.0;
    float3 light = 0.0;
    if (hit.any)
    {
        float near = saturate(hit.t / reach);
        open = near * near * (3.0 - 2.0 * near);
        if (!hit.back)
        {
            if (!FromPicture(hit.position, direction, hit.normal, light))
                light = Estimate(hit, p.distance + hit.t, Noise(half_, 4).xyz, false);
            // Where light is baked in, only what no light could make so bright is new: it glows by itself.
            if (SunBounce == 0.0)
                light = max(light - (Sun * 2.5 + SkyLight(hit.normal)) * PreExposure, 0.0);
            light *= min(1.0, 6.0 / max(max(light.x, max(light.y, light.z)), 1e-5));
        }
    }
    output[half_] = float4(light, open);
}

// Smooths what rough surfaces mirror, over as many pixels as their roughness spreads it.
// P0: input, output, ages. P1.x: number of the pass.
#include "common.hlsli"

// How far neighbours of a bumpy surface count: 1 lets a usual one in by a third.
#define SOFT 1.0

static const float3 DISK[6] = {
    float3(-0.4706, -0.7427, 0.35), float3(0.8152, -0.4586, 0.3), float3(-0.1500, 0.3000, 0.9),
    float3(-0.9155, 0.2160, 0.3), float3(0.4000, 0.8000, 0.3), float3(0.2700, -0.2900, 0.85)};

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    if (any(id >= Size))
        return;
    Texture2D<float4> input = ResourceDescriptorHeap[P0.x];
    RWTexture2D<float4> output = ResourceDescriptorHeap[P0.y];
    Texture2D<float> ages = ResourceDescriptorHeap[P0.z];
    Texture2D<uint2> guides = ResourceDescriptorHeap[GuideMap];
    float4 center = input[id];
    if (center.w < 0.0)
    {
        output[id] = center;
        return;
    }
    Guide g = UnpackGuide(guides[id]);
    float slope = PixelSize * g.distance;
    // A mirror is sharp, and even a rough surface is where it touches what it shows.
    float cone = g.roughness * g.roughness * 1.2 * min(center.w, 5000.0) / max(slope, 1e-3);
    float width = min(cone, 24.0) * lerp(1.0, 0.4, saturate(ages[id] * 255.0 / 12.0));
    if (width < 0.7)
    {
        output[id] = center;
        return;
    }
    if (P1.x == 1)
        width *= 0.5;
    width = max(width, 1.0);
    float3 position = Along(id + 0.5) * g.distance;
    // The surface itself, without its bumps, says which neighbours lie on it.
    Texture2D<float> depths = ResourceDescriptorHeap[DepthMap];
    float3 flat = FlatNormalAt(id, depths[id], position, g.normal);
    float sharp = lerp(200.0, 24.0, saturate(g.roughness * 2.0));
    // The neighbours stay the same from frame to frame: others each time would turn every difference between them into flicker.
    float4 noise = StillNoise(id, 5 + P1.x);
    float2 turn = float2(cos(noise.x * 2.0 * PI), sin(noise.x * 2.0 * PI));
    float3 lights[6];
    float weights[6], alike[6];
    float same = 0.0, turned = 0.0;
    for (uint i = 0; i < 6; i++)
    {
        weights[i] = 0.0;
        float2 offset = float2(DISK[i].x * turn.x - DISK[i].y * turn.y, DISK[i].x * turn.y + DISK[i].y * turn.x) * width;
        int2 at = int2(round(float2(id) + offset));
        if (any(at < 0) || any(at >= int2(Size)))
            continue;
        float4 s = input[at];
        if (s.w < 0.0)
            continue;
        Guide n = UnpackGuide(guides[at]);
        float off = abs(dot(Along(at + 0.5) * n.distance - position, flat));
        lights[i] = s.xyz;
        weights[i] = DISK[i].z * exp(-off / (slope * width * 0.5 + 0.3) - abs(n.roughness - g.roughness) * 16.0);
        alike[i] = saturate(dot(n.normal, g.normal));
        same += weights[i];
        turned += weights[i] * (1.0 - alike[i]);
    }
    // Where the neighbours on the same surface face other ways, it has bumps as small as pixels: each mirrors another place,
    // and what they show together is what a rougher surface would. Without them every bump would glitter on its own.
    if (same > 0.0)
        sharp = min(sharp, SOFT * same / max(turned, same * 1e-3));
    float3 sum = center.xyz;
    float weight = 1.0;
    for (uint j = 0; j < 6; j++)
    {
        if (weights[j] <= 0.0)
            continue;
        float w = weights[j] * pow(alike[j], sharp);
        sum += lights[j] * w;
        weight += w;
    }
    output[id] = float4(sum / weight, center.w);
}

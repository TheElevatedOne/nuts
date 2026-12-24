// Adds this frame's mirror rays to those of the previous frames.
// P0: input, history, old ages, output. P1: most rays to keep, new ages.
#include "common.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    if (any(id >= Size))
        return;
    Texture2D<float4> input = ResourceDescriptorHeap[P0.x];
    Texture2D<float4> history = ResourceDescriptorHeap[P0.y];
    Texture2D<float> ages = ResourceDescriptorHeap[P0.z];
    RWTexture2D<float4> output = ResourceDescriptorHeap[P0.w];
    RWTexture2D<float> outAge = ResourceDescriptorHeap[P1.y];
    float4 now = input[id];
    if (now.w == -1.0)
    {
        output[id] = now;
        outAge[id] = 0.0;
        return;
    }
    Texture2D<float4> motions = ResourceDescriptorHeap[MotionMap];
    Texture2D<uint2> guides = ResourceDescriptorHeap[GuideMap];
    Texture2D<uint2> oldGuides = ResourceDescriptorHeap[OldGuideMap];
    Guide g = UnpackGuide(guides[id]);
    bool traced = now.w >= 0.0;
    float4 mean = 0.0, square = 0.0;
    float count = 0.0;
    for (int y = -1; y <= 1; y++)
        for (int x = -1; x <= 1; x++)
        {
            float4 s = input[clamp(int2(id) + int2(x, y), 0, int2(Size) - 1)];
            if (s.w < 0.0)
                continue;
            mean += s;
            square += s * s;
            count += 1.0;
        }
    if (count > 0.0)
    {
        mean /= count;
        square = sqrt(max(square / count - mean * mean, 0.0));
        if (!traced)
            now = mean;
    }
    float4 spread = square;

    float4 motion = motions[id];
    float2 uv = (id + 0.5) / Size + motion.xy;
    bool ball = motion.w > 0.0;
    float3 position = Along(id + 0.5) * g.distance;
    if (g.roughness < 0.35 && !ball && now.w > 0.0)
    {
        // What a smooth surface shows moves like a point behind it, not like the surface.
        float3 behind = position + normalize(position) * min(now.w, 20000.0);
        float4 q = mul(float4(behind - PreViewTranslation + PrevPreViewTranslation, 1.0), PrevTranslatedWorldToClip);
        if (q.w > 0.0)
        {
            float2 s = q.xy / q.w;
            float2 virtual_ = float2(s.x * 0.5 + 0.5, 0.5 - s.y * 0.5);
            uv = lerp(virtual_, uv, saturate(g.roughness / 0.35));
        }
    }
    float2 at = uv * Size - 0.5;
    int2 corner = int2(floor(at));
    float2 f = at - corner;
    float weights[4] = {(1 - f.x) * (1 - f.y), f.x * (1 - f.y), (1 - f.x) * f.y, f.x * f.y};
    float4 old = 0.0;
    float age = 0.0, weight = 0.0;
    for (uint i = 0; i < 4; i++)
    {
        int2 q = corner + int2(i & 1, i >> 1);
        if (any(q < 0) || any(q >= int2(Size)))
            continue;
        Guide o = UnpackGuide(oldGuides[q]);
        if (abs(o.distance - motion.z) > motion.z * 0.02 + 1.0 || (!ball && dot(o.normal, g.normal) < 0.6))
            continue;
        float4 h = history[q];
        if (h.w < 0.0)
            continue;
        old += h * weights[i];
        age += ages[q] * weights[i];
        weight += weights[i];
    }
    if (weight > 0.05 && OldValid.x > 0.0)
    {
        old /= weight;
        age = age * 255.0 / weight;
        old.xyz *= OldExposure;
        float most = lerp(8.0, P1.x, saturate(g.roughness * 4.0));
        if (count > 1.0)
        {
            float k = lerp(1.0, 2.5, saturate(g.roughness * 3.0)) * (count > 4.0 ? 1.0 : 1.6);
            old.xyz = clamp(old.xyz, mean.xyz - spread.xyz * k - 0.01, mean.xyz + spread.xyz * k + 0.01);
        }
        if (traced)
        {
            age = min(age + 1.0, most);
            now = lerp(old, now, 1.0 / (age + 1.0));
        }
        else
            now = old; // a ray of its own comes in one of the next frames
    }
    else
        age = 0.0;
    if (now.w < 0.0)
        now = float4(0, 0, 0, -1); // nothing known yet: the engine's own reflection
    output[id] = now;
    outAge[id] = age / 255.0;
}

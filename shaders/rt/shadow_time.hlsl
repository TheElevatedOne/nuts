// Mixes the sunlight with that of the previous frames, as far as it still fits what is seen now.
#include "common.hlsli"

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    if (any(id >= Size))
        return;
    Texture2D<float2> input = ResourceDescriptorHeap[P0.x];
    Texture2D<float2> history = ResourceDescriptorHeap[P0.y];
    RWTexture2D<float2> output = ResourceDescriptorHeap[P0.z];
    Texture2D<float4> motions = ResourceDescriptorHeap[MotionMap];
    Texture2D<uint2> oldGuides = ResourceDescriptorHeap[OldGuideMap];
    float2 now = input[id];
    if (now.y < 0.0)
    {
        output[id] = float2(now.x, 0.0);
        return;
    }
    float mean = 0.0, square = 0.0, count = 0.0;
    for (int y = -2; y <= 2; y++)
        for (int x = -2; x <= 2; x++)
        {
            float2 s = input[clamp(int2(id) + int2(x, y), 0, int2(Size) - 1)];
            if (s.y < 0.0)
                continue;
            mean += s.x;
            square += s.x * s.x;
            count += 1.0;
        }
    mean /= count;
    float spread = sqrt(max(square / count - mean * mean, 0.0));
    float4 motion = motions[id];
    float2 uv = (id + 0.5) / Size + motion.xy;
    float2 at = uv * Size - 0.5;
    int2 corner = int2(floor(at));
    float2 f = at - corner;
    float weights[4] = {(1 - f.x) * (1 - f.y), f.x * (1 - f.y), (1 - f.x) * f.y, f.x * f.y};
    float2 old = 0.0;
    float weight = 0.0;
    for (uint i = 0; i < 4; i++)
    {
        int2 q = corner + int2(i & 1, i >> 1);
        if (any(q < 0) || any(q >= int2(Size)))
            continue;
        float d = asfloat(oldGuides[q].x);
        if (abs(d - motion.z) > motion.z * 0.02 + 1.0)
            continue;
        old += history[q] * weights[i];
        weight += weights[i];
    }
    float age = 0.0;
    float light = now.x;
    if (weight > 0.05 && OldValid.x > 0.0)
    {
        old /= weight;
        age = min(old.y + 1.0, 12.0);
        float kept = clamp(old.x, mean - spread * 1.25 - 0.02, mean + spread * 1.25 + 0.02);
        // The farther the old value is from what fits, the less it is worth.
        age *= 1.0 - saturate(abs(kept - old.x) * 2.5);
        light = lerp(kept, now.x, 1.0 / (age + 1.0));
    }
    output[id] = float2(light, age);
}

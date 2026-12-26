// Smooths the traced sunlight over as many pixels as the half-shadow is wide.
// P0: input, output, tiles, where nothing changes (output).
#include "common.hlsli"

static const float2 DISK[8] = {
    float2(-0.4706, -0.7427), float2(0.8152, -0.4586), float2(0.0000, 0.3000), float2(-0.9155, 0.2160),
    float2(0.4000, 0.8900), float2(0.1700, -0.2900), float2(-0.3300, 0.6000), float2(0.6500, 0.1500)};

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void main(uint2 id : SV_DispatchThreadID)
{
    if (any(id >= Size))
        return;
    Texture2D<float2> input = ResourceDescriptorHeap[P0.x];
    RWTexture2D<float2> output = ResourceDescriptorHeap[P0.y];
    Texture2D<float2> tiles = ResourceDescriptorHeap[P0.z];
    Texture2D<uint2> guides = ResourceDescriptorHeap[GuideMap];
    float2 center = input[id];
    Guide g = UnpackGuide(guides[id]);
    float distance = g.distance;
    // A quick way out where all around is lit, or all is dark.
    int2 tile = id / 8;
    float least = 1.0, most = 0.0, widest = 0.0;
    int2 last = int2((Size + 7) / 8) - 1;
    for (int ty = -1; ty <= 1; ty++)
        for (int tx = -1; tx <= 1; tx++)
        {
            float2 t = tiles[clamp(tile + int2(tx, ty), 0, last)];
            if (t.x > 1.5)
                continue;
            least = min(least, t.x);
            most = max(most, t.x);
            widest = max(widest, t.y);
        }
    if (all((id & 7) == 0))
    {
        RWTexture2D<float> calm = ResourceDescriptorHeap[P0.w];
        calm[tile] = least >= most ? 1.0 : 0.0;
    }
    if (distance > 9e7 || least >= most)
    {
        output[id] = float2(least > most ? center.x : least, center.y == -1.0 || center.y == -3.0 ? center.y : 0.0);
        return;
    }
    float3 position = Along(id + 0.5) * distance;
    // Whether a neighbour lies on the same surface is asked of the surface itself, not of its bumps: with those the
    // neighbours would count differently in every pixel, and the edge of a shadow would come out ragged.
    Texture2D<float> depths = ResourceDescriptorHeap[DepthMap];
    float3 flat = FlatNormalAt(id, depths[id], position, g.normal);
    // How wide the half-shadow is here, from what blocks the light nearby.
    float width = 0.0, blockers = 0.0;
    float4 noise = Noise(id, 3);
    float2 turn = float2(cos(noise.x * 2.0 * PI), sin(noise.x * 2.0 * PI));
    float reach = clamp(widest, 1.0, 40.0);
    float2 samples[8];
    float used[8];
    float slope = PixelSize * distance; // of a pixel in the world
    for (uint i = 0; i < 8; i++)
    {
        float2 offset = float2(DISK[i].x * turn.x - DISK[i].y * turn.y, DISK[i].x * turn.y + DISK[i].y * turn.x) * reach;
        int2 at = clamp(int2(round(float2(id) + offset)), 0, int2(Size) - 1);
        float2 s = input[at];
        float off = abs(dot(Along(at + 0.5) * asfloat(guides[at].x) - position, flat));
        float w = s.y < 0.0 ? 0.0 : exp(-off / (slope * 1.5 + 0.2));
        samples[i] = s;
        used[i] = w;
        if (s.x < 1.0 && s.y > 0.0)
        {
            width += s.y * w * (1.0 - s.x);
            blockers += w * (1.0 - s.x);
        }
    }
    if (center.y > 0.0)
    {
        width += center.y * (1.0 - center.x + 0.01);
        blockers += 1.0 - center.x + 0.01;
    }
    width = blockers > 0.0 ? width / blockers : 0.0;
    // Samples farther away than the half-shadow is wide say nothing about this pixel.
    float sum = center.y < 0.0 ? 0.0 : center.x;
    float weight = center.y < 0.0 ? 1e-4 : 1.0;
    width = max(width, 0.7);
    for (uint k = 0; k < 8; k++)
    {
        float2 offset = float2(DISK[k].x * turn.x - DISK[k].y * turn.y, DISK[k].x * turn.y + DISK[k].y * turn.x) * min(width, 40.0);
        int2 at = clamp(int2(round(float2(id) + offset)), 0, int2(Size) - 1);
        float2 s = input[at];
        float off = abs(dot(Along(at + 0.5) * asfloat(guides[at].x) - position, flat));
        float w = s.y < 0.0 ? 0.0 : exp(-off / (slope * 1.5 + 0.2));
        sum += s.x * w;
        weight += w;
    }
    output[id] = float2(sum / weight, center.y == -1.0 || center.y == -3.0 ? center.y : width);
}

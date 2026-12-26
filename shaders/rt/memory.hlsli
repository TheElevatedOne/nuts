// Light of places that the camera has seen, kept in cells of space: for rays that hit what is out of the picture now.
// An entry has four numbers: key, light (three half floats), samples so far, frame of the last one.
// Cells come in sizes of 40 cm times powers of four, chosen by the distance from the camera; each sample goes into two sizes.
// Much larger cells, for all directions together, know what surfaces out of the sun send back around there.
#include "common.hlsli"

static const uint BUCKET = 4;
static const uint AROUND = 3; // how many sizes larger those cells are

float CellSize(uint level)
{
    return 40.0 * float(1u << (2 * level));
}

uint CellLevel(float distance)
{
    return (uint)clamp(log2(max(distance * 0.012, 1.0) ) * 0.5, 0.0, 4.0);
}

void CellKey(float3 world, float3 normal, uint level, out uint key, out uint slot)
{
    int3 cell = int3(floor(world / CellSize(level)));
    float3 a = abs(normal);
    uint side = a.x > a.y && a.x > a.z ? (normal.x > 0.0 ? 0 : 1) : a.y > a.z ? (normal.y > 0.0 ? 2 : 3) : (normal.z > 0.0 ? 4 : 5);
    if (!any(normal))
        side = 6;
    uint h = Mix(asuint(cell.x) + Mix(asuint(cell.y) + Mix(asuint(cell.z) + Mix(side + level * 8 + Epoch * 64))));
    key = max(Mix(h ^ 0x9E3779B9) ^ (h >> 7), 1u);
    slot = (h & (MemorySize / BUCKET - 1)) * BUCKET;
}

void Remember(float3 world, float3 normal, uint level, float3 light)
{
    RWByteAddressBuffer memory = ResourceDescriptorHeap[MemoryMap];
    uint key, slot;
    CellKey(world, normal, level, key, slot);
    uint chosen = NOTHING, oldest = 0, oldestAge = 0;
    for (uint i = 0; i < BUCKET; i++)
    {
        uint4 entry = memory.Load4((slot + i) * 16);
        if (entry.x == key)
        {
            chosen = slot + i;
            break;
        }
        uint age = entry.x == 0 ? NOTHING : Count - (entry.w & 0xFFFFFF);
        if (age >= oldestAge)
        {
            oldestAge = age;
            oldest = slot + i;
        }
    }
    if (chosen == NOTHING)
    {
        memory.Store4(oldest * 16, uint4(key, f32tof16(light.x) | f32tof16(light.y) << 16, f32tof16(light.z) | 1u << 16, Count & 0xFFFFFF));
        return;
    }
    uint4 entry = memory.Load4(chosen * 16);
    float3 old = float3(f16tof32(entry.y), f16tof32(entry.y >> 16), f16tof32(entry.z));
    uint samples = min((entry.z >> 16) + 1, 48);
    light = lerp(old, light, 1.0 / samples);
    memory.Store4(chosen * 16, uint4(key, f32tof16(light.x) | f32tof16(light.y) << 16, f32tof16(light.z) | samples << 16, Count & 0xFFFFFF));
}

// One cell's light, if it is known.
bool RecallCell(float3 world, float3 normal, uint level, out float3 light)
{
    RWByteAddressBuffer memory = ResourceDescriptorHeap[MemoryMap];
    uint key, slot;
    CellKey(world, normal, level, key, slot);
    light = 0.0;
    for (uint i = 0; i < BUCKET; i++)
    {
        uint4 entry = memory.Load4((slot + i) * 16);
        if (entry.x == key)
        {
            light = float3(f16tof32(entry.y), f16tof32(entry.y >> 16), f16tof32(entry.z));
            return true;
        }
    }
    return false;
}

// The light of a place without steps from cell to cell, for mirrors, which would show them: of the four cells around it
// in the plane of the surface, each by how near it is. `known` says how much of that the memory had.
float3 RecallSmooth(float3 world, float3 normal, uint level, out float known)
{
    float size = CellSize(level);
    // The two directions along the surface, by the side that CellKey sorts the normal into.
    float3 a = abs(normal);
    float3 u = a.x > a.y && a.x > a.z ? float3(0, 1, 0) : float3(1, 0, 0);
    float3 v = (a.x > a.y && a.x > a.z) || a.y > a.z ? float3(0, 0, 1) : float3(0, 1, 0);
    float3 at = world / size;
    float2 along = float2(dot(at, u), dot(at, v));
    float2 base = floor(along - 0.5);
    float2 f = along - 0.5 - base;
    float3 sum = 0.0;
    known = 0.0;
    for (uint i = 0; i < 4; i++)
    {
        float2 corner = float2(i & 1, i >> 1);
        float2 part = lerp(1.0 - f, f, corner);
        float w = part.x * part.y;
        float2 middle = base + corner + 0.5;
        float3 light;
        if (w > 0.002 && RecallCell((at + u * (middle.x - along.x) + v * (middle.y - along.y)) * size, normal, level, light))
        {
            sum += light * w;
            known += w;
        }
    }
    return known > 0.0 ? sum / known : 0.0;
}

// The light is as it leaves the surface, without exposure.
bool Recall(float3 world, float3 normal, uint first, out float3 light)
{
    RWByteAddressBuffer memory = ResourceDescriptorHeap[MemoryMap];
    light = 0.0;
    for (uint level = first; level < first + 2; level++)
    {
        uint key, slot;
        CellKey(world, normal, level, key, slot);
        for (uint i = 0; i < BUCKET; i++)
        {
            uint4 entry = memory.Load4((slot + i) * 16);
            if (entry.x == key)
            {
                light = float3(f16tof32(entry.y), f16tof32(entry.y >> 16), f16tof32(entry.z));
                return true;
            }
        }
    }
    return false;
}

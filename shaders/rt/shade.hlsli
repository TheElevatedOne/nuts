// The light that comes from a point a ray has hit.
#include "memory.hlsli"

// What the engine showed at this place in the previous frame, if it was in the picture.
bool FromPicture(float3 position, float3 direction, float3 normal, out float3 light)
{
    light = 0.0;
    if (OldPictureMap == NOTHING || OldValid.x == 0.0)
        return false;
    float4 p = mul(float4(position - PreViewTranslation + PrevPreViewTranslation, 1.0), PrevTranslatedWorldToClip);
    if (p.w <= 1.0)
        return false;
    float2 screen = p.xy / p.w;
    if (any(abs(screen) > 0.985))
        return false;
    float2 uv = float2(screen.x * 0.5 + 0.5, 0.5 - screen.y * 0.5);
    Texture2D<uint2> oldGuides = ResourceDescriptorHeap[OldGuideMap];
    float seen = asfloat(oldGuides[uint2(uv * Size)].x);
    if (abs(seen - p.w) > p.w * 0.01 + 4.0)
        return false;
    Texture2D<float4> picture = ResourceDescriptorHeap[OldPictureMap];
    light = picture.SampleLevel(Clamp, uv, 0).xyz * OldExposure;
    light = any(isnan(light)) ? 0.0 : clamp(light, 0.0, 200.0);
    return true;
}

float3 SkyAlong(float3 direction, float blur)
{
    if (SkyMap == NOTHING)
        return SkyLight(direction) * PreExposure;
    TextureCube<float4> sky = ResourceDescriptorHeap[SkyMap];
    return sky.SampleLevel(Clamp, direction, blur * SkyMips).xyz * SkyLightColor.xyz * PreExposure;
}

// Sunlight on a surface, already as what a white one would send back.
float3 SunOn(float3 position, float3 normal, float distance, float2 noise)
{
    float towards = dot(normal, SunTo);
    if (towards <= 0.0 || !any(Sun))
        return 0.0;
    float t;
    float bias = Bias(distance);
    if (Blocked(position + normal * bias, SunTo, bias, 4e6, MASK_SHADOW | MASK_BALL, t))
        return 0.0;
    return Sun * towards * PreExposure;
}

// Everything that a hit surface sends back, for places the picture doesn't show: as it was when it was last seen, or a guess.
// For a mirror nothing here may change by chance from frame to frame: it would show that as flicker.
float3 Estimate(Hit hit, float distance, float3 noise, bool mirror)
{
    float3 seen;
    float3 world = hit.position - PreViewTranslation;
    // A random shift of the place blends neighbouring cells into each other.
    float3 shift = mirror ? 0.0 : (noise - 0.5) * 0.8;
    uint level = CellLevel(length(hit.position));
    float3 remembered = 0.0;
    float known = 0.0;
    if (mirror)
    {
        remembered = RecallSmooth(world, hit.normal, level, known);
        if (known < 0.99)
        {
            float more;
            float3 wide = RecallSmooth(world, hit.normal, level + 1, more);
            more *= 1.0 - known;
            remembered = (remembered * known + wide * more) / max(known + more, 1e-4);
            known += more;
        }
        remembered *= PreExposure;
        if (known >= 0.99)
            return remembered;
    }
    else if (Recall(world + shift * CellSize(level), hit.normal, level, seen))
        return seen * PreExposure;
    // What the memory lacks is guessed, and for a mirror blended with what it has.
    if (Glows(hit.material, seen))
        return lerp(seen * PreExposure, remembered, known);
    float3 light = SunOn(hit.position, hit.normal, distance, noise.xy);
    // Lamps are not known here, but other surfaces near it show what they and the sky do.
    if (Recall(world + shift * CellSize(level + AROUND), 0.0, level + AROUND, seen))
        return lerp(light * LearnedColor(hit.material) + seen * PreExposure, remembered, known);
    light += SkyLight(hit.normal) * PreExposure * 0.3;
    return lerp(light * LearnedColor(hit.material), remembered, known);
}

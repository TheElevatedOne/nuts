// Shared by all ray tracing shaders: the root signature, the engine's view and the level.

#define ROOT \
    "RootConstants(num32BitConstants=16, b0)," \
    "CBV(b1), CBV(b2)," \
    "SRV(t0, flags=DATA_VOLATILE), SRV(t1, flags=DATA_VOLATILE), SRV(t2, flags=DATA_VOLATILE)," \
    "DescriptorTable(" \
    "SRV(t0, space=1, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "SRV(t0, space=2, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "SRV(t0, space=3, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "SRV(t0, space=4, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "SRV(t0, space=5, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "SRV(t0, space=6, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "UAV(u0, space=1, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "UAV(u0, space=2, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "UAV(u0, space=3, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "UAV(u0, space=4, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE)," \
    "UAV(u0, space=5, numDescriptors=unbounded, offset=0, flags=DESCRIPTORS_VOLATILE | DATA_VOLATILE))," \
    "StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)," \
    "StaticSampler(s1, filter=FILTER_MIN_MAG_MIP_LINEAR)"

// Everything in the mod's descriptor heap by its number, once for each kind of thing. Shader model 6.6 can do that without a
// table, but Windows 10 only has 6.5.
Texture2D<float> Values[] : register(t0, space1);
Texture2D<float2> Pairs[] : register(t0, space2);
Texture2D<float4> Pictures[] : register(t0, space3);
Texture2D<uint2> Codes[] : register(t0, space4);
TextureCube<float4> Cubes[] : register(t0, space5);
ByteAddressBuffer Bytes[] : register(t0, space6);
RWTexture2D<float> OutValues[] : register(u0, space1);
RWTexture2D<float2> OutPairs[] : register(u0, space2);
RWTexture2D<float4> OutPictures[] : register(u0, space3);
RWTexture2D<uint2> OutCodes[] : register(u0, space4);
RWByteAddressBuffer OutBytes[] : register(u0, space5);

// Per pass: mostly numbers of textures in the descriptor heap.
cbuffer Pass : register(b0)
{
    uint4 P0;
    uint4 P1;
    uint4 P2;
    uint4 P3;
};

// The parts of FViewUniformShaderParameters that are needed, where the engine has them.
cbuffer View : register(b1)
{
    row_major float4x4 TranslatedWorldToClip : packoffset(c0);
    row_major float4x4 SvToTranslatedWorld : packoffset(c44);
    float3 ViewForward : packoffset(c56);
    float4 InvDeviceZToWorldZ : packoffset(c61);
    float3 WorldCameraOrigin : packoffset(c63);
    float3 PreViewTranslation : packoffset(c66);
    row_major float4x4 PrevTranslatedWorldToClip : packoffset(c87);
    float3 PrevPreViewTranslation : packoffset(c109);
    row_major float4x4 ClipToPrevClip : packoffset(c118);
    float4 Jitter : packoffset(c122);
    float4 ViewRectMin : packoffset(c125);
    float4 ViewSize : packoffset(c126); // size, 1 / size
    float PreExposure : packoffset(c129.y);
    float OneOverPreExposure : packoffset(c129.z);
    uint FrameNumber : packoffset(c138.x);
    float CameraCut : packoffset(c138.w);
    float4 SunColor : packoffset(c140);     // DirectionalLightColor
    float3 SunDirection : packoffset(c141); // to the light
    float4 SkyLightColor : packoffset(c162);
    float4 SkySh[7] : packoffset(c163);
};

// What the mod itself passes for the frame. Names with "Map" are numbers of textures in the descriptor heap.
cbuffer Own : register(b2)
{
    uint DepthMap;      // as the engine has it
    uint SurfaceMap;    // normal, roughness, metal and specular
    uint ColorMap;      // base color (square root), shading model
    uint VelocityMap;
    uint GuideMap;      // distance along the view direction, normal and roughness in 8 bytes
    uint MotionMap;     // to the previous frame in texture coordinates, expected distance there
    uint OldGuideMap;
    uint CalmMap;       // where the sun's light was the same all around in the previous frame, per 8 x 8 pixels
    uint NoiseMap;
    uint OldPictureMap; // the finished picture of the previous frame, 0xFFFFFFFF if there is none
    uint SkyMap;        // 0xFFFFFFFF if there is none
    uint Count;         // of frames
    float3 SunTo;       // towards the sun
    float SunSpread;    // tangent of its radius
    float3 Sun;         // light, 0 if there is none
    float SunBounce;    // 1 if the level has no baked light from the sun
    float4 Ball;        // center relative to the camera, radius
    float3 BallMove;    // from its place in the previous frame
    float PixelSize;    // of a pixel at distance 1
    float OldExposure;  // of OldPictureMap, relative to this frame
    float AmbientReach;
    float RoughnessLimit;
    float SkyMips;
    uint2 Size;
    float2 OldValid;    // 0 after a cut
    uint MemoryMap;     // light of places seen before
    uint MemorySize;    // entries, a power of two
    uint LearnMap;      // sums of what the materials look like
    uint Epoch;         // a new number for every level
    float BallShine;    // how much of the engine's own reflections the ball keeps
};

struct Surface
{
    uint vertices;
    uint indices;
    uint flags;
    uint material;
};

RaytracingAccelerationStructure Level : register(t0);
StructuredBuffer<Surface> Surfaces : register(t1);
ByteAddressBuffer Geometry : register(t2);
SamplerState Clamp : register(s0);
SamplerState Wrap : register(s1);

static const float PI = 3.14159265;
static const uint MASK_SHADOW = 1;
static const uint MASK_VISIBLE = 2;
static const uint MASK_BALL = 4;

float3 Unfold(float2 o)
{
    o = o * 2.0 - 1.0;
    float3 n = float3(o, 1.0 - abs(o.x) - abs(o.y));
    float t = saturate(-n.z);
    n.xy += float2(n.x >= 0.0 ? -t : t, n.y >= 0.0 ? -t : t);
    return normalize(n);
}

// Where a pixel is, relative to the camera. The pixel's center is at +0.5.
float3 PositionAt(float2 pixel, float depth)
{
    float4 p = mul(float4(pixel + ViewRectMin.xy, depth, 1.0), SvToTranslatedWorld);
    return p.xyz / p.w;
}

// The place at distance 1 along the view direction that a pixel shows. Times its distance: where the pixel is.
float3 Along(float2 pixel)
{
    pixel += ViewRectMin.xy;
    float3 start = SvToTranslatedWorld[3].xyz + SvToTranslatedWorld[2].xyz * 0.01;
    return (pixel.x * SvToTranslatedWorld[0].xyz + pixel.y * SvToTranslatedWorld[1].xyz + start) /
        (dot(start, ViewForward) + pixel.x * dot(SvToTranslatedWorld[0].xyz, ViewForward) + pixel.y * dot(SvToTranslatedWorld[1].xyz, ViewForward));
}

struct Guide
{
    float distance; // along the view direction; more than 9e7: the sky
    float3 normal;
    float roughness;
};

uint2 PackGuide(float distance, float2 folded, float roughness)
{
    uint2 n = uint2(saturate(folded) * 2047.0 + 0.5);
    return uint2(asuint(distance), n.x | n.y << 11 | (uint)(saturate(roughness) * 1023.0 + 0.5) << 22);
}

Guide UnpackGuide(uint2 g)
{
    Guide o;
    o.distance = asfloat(g.x);
    o.normal = Unfold(float2(g.y & 2047, (g.y >> 11) & 2047) / 2047.0);
    o.roughness = float(g.y >> 22) / 1023.0;
    return o;
}

// Distance along the view direction.
float LinearDepth(float depth)
{
    return depth * InvDeviceZToWorldZ.x + InvDeviceZToWorldZ.y + 1.0 / (depth * InvDeviceZToWorldZ.z - InvDeviceZToWorldZ.w);
}

uint3 Triangle(Surface surface, uint index)
{
    if (surface.flags & 1)
        return Geometry.Load3(surface.indices + index * 12);
    uint at = surface.indices + index * 6;
    uint2 pair = Geometry.Load2(at & ~3u);
    return (at & 2) ? uint3(pair.x >> 16, pair.y & 0xFFFF, pair.y >> 16) : uint3(pair.x & 0xFFFF, pair.x >> 16, pair.y & 0xFFFF);
}

static const uint NOTHING = 0xFFFFFFFF;

struct Pixel
{
    float depth;    // the engine's, 0 is the sky
    float distance; // along the view direction
    float3 position; // relative to the camera
    float3 normal;
    float roughness;
    float metal;
    float specular;
    float3 color;
    uint model; // 0: unlit
    bool ball;
};

bool OnBall(float3 position)
{
    return Ball.w > 0.0 && abs(length(position - Ball.xyz) - Ball.w) < Ball.w * 0.06;
}

Pixel LoadPixel(uint2 id)
{
    Texture2D<float> depths = Values[DepthMap];
    Texture2D<float4> surfaces = Pictures[SurfaceMap];
    Texture2D<float4> colors = Pictures[ColorMap];
    Pixel p;
    p.depth = depths[id];
    float4 surface = surfaces[id];
    float4 color = colors[id];
    p.position = PositionAt(id + 0.5, max(p.depth, 1e-7));
    p.distance = LinearDepth(max(p.depth, 1e-7));
    p.normal = Unfold(surface.xy);
    p.roughness = surface.z;
    uint both = (uint)(surface.w * 65535.0 + 0.5);
    p.metal = float(both >> 8) / 255.0;
    p.specular = float(both & 255) / 255.0;
    p.color = color.xyz * color.xyz;
    p.model = (uint)(color.w * 15.0 + 0.5);
    p.ball = OnBall(p.position);
    return p;
}

// The direction of the surface itself at a pixel, from where the pixels next to it are. The engine's normal has the bumps
// of the material in it, which would push the start of a ray, or a comparison of places, another way in every pixel.
float3 FlatNormalAt(uint2 id, float depth, float3 position, float3 normal)
{
    Texture2D<float> depths = Values[DepthMap];
    int2 last = int2(Size) - 1;
    float4 near = float4(depths[clamp(int2(id) + int2(-1, 0), 0, last)], depths[clamp(int2(id) + int2(1, 0), 0, last)],
        depths[clamp(int2(id) + int2(0, -1), 0, last)], depths[clamp(int2(id) + int2(0, 1), 0, last)]);
    float4 apart = abs(near - depth);
    // Of two neighbours the one with the closer depth is on the same surface, if any is.
    bool2 first = apart.xz < apart.yw;
    if (min(apart.x, apart.y) > depth * 0.03 || min(apart.z, apart.w) > depth * 0.03)
        return normal;
    float2 center = float2(id) + 0.5;
    float3 x = first.x ? position - PositionAt(center - float2(1, 0), max(near.x, 1e-7)) : PositionAt(center + float2(1, 0), max(near.y, 1e-7)) - position;
    float3 y = first.y ? position - PositionAt(center - float2(0, 1), max(near.z, 1e-7)) : PositionAt(center + float2(0, 1), max(near.w, 1e-7)) - position;
    float3 n = cross(x, y);
    float length_ = length(n);
    if (length_ < 1e-12)
        return normal;
    n /= dot(n, position) > 0.0 ? -length_ : length_;
    // Bumps tilt the engine's normal, they don't turn it round.
    return dot(n, normal) > 0.25 ? n : normal;
}

float3 FlatNormal(uint2 id, Pixel p)
{
    return FlatNormalAt(id, p.depth, p.position, p.normal);
}

// How much of what it mirrors a surface sends back, as the engine reckons it (Karis's fit of the split sum).
float MirrorPart(Pixel p)
{
    float3 f0 = lerp(p.specular * 0.08, p.color, p.metal);
    float facing = saturate(dot(p.normal, -normalize(p.position)));
    float4 r = p.roughness * float4(-1.0, -0.0275, -0.572, 0.022) + float4(1.0, 0.0425, 1.04, -0.04);
    float a = min(r.x * r.x, exp2(-9.28 * facing)) * r.x + r.y;
    float2 ab = float2(-1.04, 1.04) * a + r.zw;
    return max(f0.x, max(f0.y, f0.z)) * ab.x + saturate(50.0 * f0.y) * ab.y;
}

// Adds a pixel to those of its group that get a ray, and the group's to a list: how many groups of 64 (three numbers for
// the indirect dispatch), how many rays, then the pixels.
#define RAY_LIST(NAME) \
    groupshared uint NAME##Rays[64]; \
    groupshared uint NAME##Count; \
    groupshared uint NAME##First; \
    void NAME##Add(uint2 id) \
    { \
        uint slot; \
        InterlockedAdd(NAME##Count, 1, slot); \
        NAME##Rays[slot] = id.x | id.y << 16; \
    } \
    void NAME##Reserve(RWByteAddressBuffer list) \
    { \
        uint first, ignored; \
        list.InterlockedAdd(12, NAME##Count, first); \
        list.InterlockedMax(0, (first + NAME##Count + 63) / 64, ignored); \
        NAME##First = first; \
    } \
    void NAME##Store(RWByteAddressBuffer list, uint index) \
    { \
        if (index < NAME##Count) \
            list.Store(16 + (NAME##First + index) * 4, NAME##Rays[index]); \
    }

// The pixel that a ray of a list belongs to.
bool FromList(uint list, uint index, out uint2 id)
{
    ByteAddressBuffer rays = Bytes[list];
    id = 0;
    if (index >= rays.Load(12))
        return false;
    uint packed = rays.Load(16 + index * 4);
    id = uint2(packed & 0xFFFF, packed >> 16);
    return true;
}

// Four numbers per pixel, spread evenly over the picture and over time.
float4 Noise(uint2 id, uint salt)
{
    Texture2D<float4> noise = Pictures[NoiseMap];
    uint n = Count + salt * 37;
    uint2 shift = uint2(n * 47u, n * 29u) + salt * uint2(17u, 41u);
    float4 blue = noise[(id + (salt == 0 ? 0u : shift / 64u + salt * uint2(23u, 11u))) & 63];
    return frac(blue + float(Count & 1023) * float4(0.61803399, 0.75487767, 0.56984029, 0.81917251));
}

// The same without time: for work on what many frames have already brought together, which new numbers would make flicker.
float4 StillNoise(uint2 id, uint salt)
{
    Texture2D<float4> noise = Pictures[NoiseMap];
    return noise[(id + salt * uint2(23u, 11u)) & 63];
}

void Frame3(float3 n, out float3 x, out float3 y)
{
    float s = n.z >= 0.0 ? 1.0 : -1.0;
    float a = -1.0 / (s + n.z);
    float b = n.x * n.y * a;
    x = float3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    y = float3(b, s + n.y * n.y * a, -n.y);
}

// How far a ray has to start from the surface: the engine may draw a simpler shape than the rays see, and more so far away.
float Bias(float distance)
{
    return 0.15 + distance * 0.0012;
}

float3 SkyLight(float3 n)
{
    float4 v = float4(n, 1.0);
    float3 a = float3(dot(SkySh[0], v), dot(SkySh[1], v), dot(SkySh[2], v));
    float4 w = v.xyzz * v.yzzx;
    float3 b = float3(dot(SkySh[3], w), dot(SkySh[4], w), dot(SkySh[5], w));
    float3 c = SkySh[6].xyz * (v.x * v.x - v.y * v.y);
    return max(0.0, a + b + c) * SkyLightColor.xyz;
}

uint Mix(uint a)
{
    a = (a ^ 61) ^ (a >> 16);
    a *= 9;
    a ^= a >> 4;
    a *= 0x27d4eb2d;
    return a ^ (a >> 15);
}

struct Hit
{
    bool any;
    bool back;
    float t;
    float3 position;
    float3 normal; // of the triangle, towards the ray
    uint material;
};

// Rays towards the sun. As in the engine's shadow maps, only the sides that face the sun stop the light.
bool Blocked(float3 origin, float3 direction, float from, float to, uint mask, out float t)
{
    RayDesc ray;
    ray.Origin = origin;
    ray.Direction = direction;
    ray.TMin = from;
    ray.TMax = to;
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> query;
    query.TraceRayInline(Level, RAY_FLAG_CULL_FRONT_FACING_TRIANGLES, mask, ray);
    query.Proceed();
    bool hit = query.CommittedStatus() == COMMITTED_TRIANGLE_HIT;
    t = hit ? query.CommittedRayT() : to;
    return hit;
}

// Rays that see: what the engine wouldn't draw from there, they don't hit.
Hit Trace(float3 origin, float3 direction, float from, float to, uint mask)
{
    RayDesc ray;
    ray.Origin = origin;
    ray.Direction = direction;
    ray.TMin = from;
    ray.TMax = to;
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> query;
    query.TraceRayInline(Level, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, mask, ray);
    query.Proceed();
    Hit hit = (Hit)0;
    hit.t = to;
    if (query.CommittedStatus() != COMMITTED_TRIANGLE_HIT)
        return hit;
    hit.any = true;
    hit.t = query.CommittedRayT();
    hit.position = origin + direction * hit.t;
    Surface surface = Surfaces[query.CommittedInstanceID() + query.CommittedGeometryIndex()];
    uint3 corners = Triangle(surface, query.CommittedPrimitiveIndex());
    float3 a = asfloat(Geometry.Load3(surface.vertices + corners.x * 12));
    float3 b = asfloat(Geometry.Load3(surface.vertices + corners.y * 12));
    float3 c = asfloat(Geometry.Load3(surface.vertices + corners.z * 12));
    float3x4 world = query.CommittedObjectToWorld3x4();
    float3 n = cross(mul((float3x3)world, b - a), mul((float3x3)world, c - a));
    // The engine's triangles are counterclockwise seen from the front, in a left-handed world.
    n = determinant((float3x3)world) < 0.0 ? n : -n;
    n = normalize(n);
    hit.back = dot(n, direction) > 0.0;
    hit.normal = hit.back ? -n : n;
    hit.material = surface.material;
    return hit;
}

// What the materials look like, from the pictures so far. 32 bytes each: color in 255ths, samples; light in 256ths, samples that glow.
float3 LearnedColor(uint index)
{
    RWByteAddressBuffer sums = OutBytes[LearnMap];
    uint4 color = sums.Load4(index * 32);
    return color.w >= 4 ? color.xyz / (255.0 * min(color.w, 100001)) : 0.35;
}

// Whether a material shines by itself, and what it sends out on average, without exposure.
bool Glows(uint index, out float3 light)
{
    RWByteAddressBuffer sums = OutBytes[LearnMap];
    uint count = min(sums.Load(index * 32 + 12), 100001);
    uint4 sum = sums.Load4(index * 32 + 16);
    light = sum.xyz / (256.0 * max(count, 1));
    return count >= 16 && sum.w * 2 > count;
}

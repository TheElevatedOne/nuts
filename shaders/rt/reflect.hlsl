// One ray for each pixel of the list, in a direction that its surface mirrors to the camera. P0: output, list.
#include "shade.hlsli"

// A normal of the rough surface that faces the viewer, spread as GGX says (Heitz 2018).
float3 RoughNormal(float3 view, float alpha, float2 u)
{
    float3 v = normalize(float3(alpha * view.xy, view.z));
    float l = v.x * v.x + v.y * v.y;
    float3 a = l > 0.0 ? float3(-v.y, v.x, 0.0) / sqrt(l) : float3(1, 0, 0);
    float3 b = cross(v, a);
    float r = sqrt(u.x);
    float angle = 2.0 * PI * u.y;
    float s = 0.5 * (1.0 + v.z);
    float p = r * cos(angle);
    float q = lerp(sqrt(1.0 - p * p), r * sin(angle), s);
    float3 n = p * a + q * b + sqrt(max(0.0, 1.0 - p * p - q * q)) * v;
    return normalize(float3(alpha * n.xy, max(1e-6, n.z)));
}

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void main(uint index : SV_DispatchThreadID)
{
    uint2 id;
    if (!FromList(P0.y, index, id))
        return;
    RWTexture2D<float4> output = ResourceDescriptorHeap[P0.x]; // light, length of the ray
    Pixel p = LoadPixel(id);
    float4 noise = Noise(id, 2);
    float3 view = -normalize(p.position);
    float3 normal = p.normal;
    // A bumpy normal can face away from the camera.
    float facing = dot(normal, view);
    if (facing < 0.05)
        normal = normalize(normal + view * (0.05 - facing));
    float3 x, y;
    Frame3(normal, x, y);
    float alpha = max(p.roughness * p.roughness, 0.0005);
    // The longest tail of the spread only makes noise.
    float2 u = float2(noise.x * 0.85, noise.y);
    float3 local = float3(dot(view, x), dot(view, y), dot(view, normal));
    float3 half_ = p.roughness < 0.04 ? float3(0, 0, 1) : RoughNormal(local, alpha, u);
    float3 h = x * half_.x + y * half_.y + normal * half_.z;
    float3 direction = reflect(-view, h);
    if (dot(direction, normal) < 0.02)
        direction = normalize(direction + normal * (0.02 - dot(direction, normal)));
    float bias = Bias(p.distance);
    Hit hit = Trace(p.position + p.normal * bias, direction, bias * 0.5, 4e6, MASK_VISIBLE | (p.ball ? 0 : MASK_BALL));
    float3 light;
    if (!hit.any)
        light = SkyAlong(direction, p.roughness * 0.5);
    else if (!FromPicture(hit.position, direction, hit.normal, light))
        light = hit.back ? 0.0 : Estimate(hit, p.distance + hit.t, Noise(id, 4).xyz);
    // A single bright spot must not shine for many frames.
    float brightest = max(light.x, max(light.y, light.z));
    float limit = lerp(60.0, 8.0, saturate(p.roughness * 3.0));
    light *= min(1.0, limit / max(brightest, 1e-5));
    output[id] = float4(light, hit.any ? hit.t : 1e5);
}

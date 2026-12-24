// Direct3D 11. Hands the engine's G-buffer to the ray tracing device in a compact form.

Texture2D<float> SceneDepth : register(t0);
Texture2D<float4> GBufferA : register(t1); // world normal
Texture2D<float4> GBufferB : register(t2); // metal, specular, roughness, shading model
Texture2D<float4> GBufferC : register(t3); // base color
Texture2D<float2> Velocity : register(t4); // only where something moved
Texture2D<float4> Picture : register(t5);  // the previous frame, before the lens effects
SamplerState Smooth : register(s0);

RWTexture2D<float> OutDepth : register(u0);
RWTexture2D<unorm float4> OutSurface : register(u1); // normal (octahedral), roughness, metal and specular in 8 bits each
RWTexture2D<unorm float4> OutColor : register(u2);   // base color (square root), shading model / 15
RWTexture2D<unorm float2> OutVelocity : register(u3);
RWTexture2D<float4> OutPicture : register(u4);

cbuffer Constants : register(b0)
{
    int4 Rect; // minimum and size
    int HasVelocity;
    int HasPicture;
    float2 PictureScale; // from pixels to texture coordinates
    float2 PictureStart;
};

float2 Octahedral(float3 n)
{
    n /= abs(n.x) + abs(n.y) + abs(n.z);
    float2 folded = (1.0 - abs(n.yx)) * float2(n.x >= 0.0 ? 1.0 : -1.0, n.y >= 0.0 ? 1.0 : -1.0);
    float2 o = n.z >= 0.0 ? n.xy : folded;
    return o * 0.5 + 0.5;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)Rect.z || id.y >= (uint)Rect.w)
        return;
    int3 p = int3((int2)id.xy + Rect.xy, 0);
    float3 normal = GBufferA.Load(p).xyz * 2.0 - 1.0;
    float4 b = GBufferB.Load(p);
    float4 c = GBufferC.Load(p);
    uint model = (uint)(b.w * 255.0 + 0.5) & 15;
    OutDepth[id.xy] = SceneDepth.Load(p);
    float both = floor(saturate(b.x) * 255.0 + 0.5) * 256.0 + floor(saturate(b.y) * 255.0 + 0.5);
    OutSurface[id.xy] = float4(Octahedral(normal), b.z, both / 65535.0);
    OutColor[id.xy] = float4(sqrt(saturate(c.xyz)), (float)model / 15.0);
    OutVelocity[id.xy] = HasVelocity != 0 ? Velocity.Load(p) : float2(0.0, 0.0);
    if (HasPicture != 0)
        OutPicture[id.xy] = Picture.SampleLevel(Smooth, PictureStart + ((float2)id.xy + 0.5) * PictureScale, 0.0);
}

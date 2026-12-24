// Direct3D 11. What FSR needs of a frame, on textures that the other device sees: the picture, its depth, and for each pixel
// where it was in the previous frame.

Texture2D<float4> SceneColor : register(t0);
Texture2D<float> SceneDepth : register(t1);
Texture2D<float2> Velocity : register(t2); // only where something moved

RWTexture2D<float4> OutColor : register(u0);
RWTexture2D<float> OutDepth : register(u1);
RWTexture2D<float2> OutMotion : register(u2); // to the old place, in parts of the picture

cbuffer Constants : register(b0)
{
    int4 Rect; // minimum and size
    int HasVelocity;
    int3 Unused;
    float4 ClipToOldClip[4]; // rows
};

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)Rect.z || id.y >= (uint)Rect.w)
        return;
    int3 p = int3((int2)id.xy + Rect.xy, 0);
    float3 color = SceneColor.Load(p).xyz;
    float depth = SceneDepth.Load(p);
    float2 uv = ((float2)id.xy + 0.5) / (float2)Rect.zw;
    float2 screen = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    float4 old = screen.x * ClipToOldClip[0] + screen.y * ClipToOldClip[1] + depth * ClipToOldClip[2] + ClipToOldClip[3];
    float2 before = old.xy / old.w;
    if (HasVelocity != 0)
    {
        float2 velocity = Velocity.Load(p);
        if (velocity.x > 0.0)
        {
            const float inverse = 1.0 / (0.499 * 0.5);
            before = screen - (velocity * inverse - (32767.0 / 65535.0) * inverse);
        }
    }
    OutColor[id.xy] = float4(clamp(color, 0.0, 65000.0), 1.0);
    OutDepth[id.xy] = depth;
    OutMotion[id.xy] = float2(before.x - screen.x, screen.y - before.y) * 0.5;
}

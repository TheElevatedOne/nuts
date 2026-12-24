// Direct3D 11. The traced shadows as the engine keeps them: the square root of the light that arrives.
Texture2D<float2> Shadows : register(t0);

cbuffer Constants : register(b0)
{
    int4 Rect;
};

float4 main(float4 position : SV_Position) : SV_Target
{
    float light = sqrt(saturate(Shadows.Load(int3((int2)position.xy - Rect.xy, 0)).x));
    return float4(light, light, 1.0, 1.0);
}

Texture2D srcTex : register(t0);
SamplerState linSamp : register(s0);

cbuffer BlurCB : register(b0) {
    float2 invTexSize;
    float2 dir;
    float radius;
    float3 _pad;
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float4 main(PSIn input) : SV_Target {
    static const float offsets[5] = { 0.0, 1.3846154, 3.2307692, 5.0769231, 6.9230769 };
    static const float weights[5] = { 0.2041636, 0.3040055, 0.0750496, 0.0170147, 0.0018484 };

    float stepScale = max(0.35, radius / 7.0);
    float4 acc = srcTex.SampleLevel(linSamp, input.uv, 0) * weights[0];
    [unroll]
    for (int i = 1; i < 5; ++i) {
        float2 d = dir * invTexSize * (offsets[i] * stepScale);
        acc += srcTex.SampleLevel(linSamp, clamp(input.uv + d, 0.001, 0.999), 0) * weights[i];
        acc += srcTex.SampleLevel(linSamp, clamp(input.uv - d, 0.001, 0.999), 0) * weights[i];
    }
    return acc;
}

// For timings: a pixel program that uses every output of the mesh program, so that the driver leaves none out.
float4 main(float4 pos : SV_Position, nointerpolation uint4 t0 : TEXCOORD0, float4 t1 : TEXCOORD1, float4 t2 : TEXCOORD2, float2 t4 : TEXCOORD4, float2 t5 : TEXCOORD5, float3 t6 : TEXCOORD6, float t7 : TEXCOORD7) : SV_Target0 {
    return t1 + t2 + float4(t4, t5) + float4(t6, t7) + (float4)(t0 & 7);
}

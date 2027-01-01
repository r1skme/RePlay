// The decoder and encoder share a D3D11 device. Keep limited-range YUV
// throughout the edit: no unnecessary RGB round trip for text or fine UI.
cbuffer Edit : register(b0) {
    float4 source;       // source origin and extent, normalized
    float4 output;       // W H 1/W 1/H
    float4 area;         // active picture area, in output pixels
    float4 grade;
    float4 whole;        // source dimensions, blur texture dimensions
    float4 background;   // centred fill region, normalized
    float4 options;      // blur on, downsampling offset x/y
};
Texture2D<float> luma : register(t0);
Texture2D<float2> chroma : register(t1);
Texture2D<float4> blurred : register(t2);
SamplerState linearClamp : register(s0);

float3 yuv(float2 uv) {
    return float3(luma.SampleLevel(linearClamp, uv, 0), chroma.SampleLevel(linearClamp, uv, 0));
}

float4 edit_back(float4 pos : SV_Position) : SV_Target {
    // One small, filtered copy per picture rather than many reads for
    // every background pixel. Surrounding samples overlap for a soft edge.
    float2 uv = background.xy + pos.xy / whole.zw * background.zw;
    float3 sum = 0;
    [unroll] for (int y = 0; y < 5; y++) {
        [unroll] for (int x = 0; x < 5; x++) {
            float2 d = (float2(x,y) - 2) * 0.25 * background.zw / whole.zw;
            sum += yuv(uv + d);
        }
    }
    float3 black = float3(16,128,128) / 255;
    return float4(lerp(black, sum / 25, 0.55), 1);
}

bool outside(float2 p) {
    return any(p < area.xy) || any(p >= area.xy + area.zw);
}

float3 bars(float2 p) {
    if (options.x > 0) return blurred.SampleLevel(linearClamp, p * output.zw, 0).rgb;
    return float3(16,128,128) / 255;
}

// A separable bicubic kernel for fine text and thin outlines.
// Keep three lobes on each side when scaling down by up to 1.8x.
float kernel(float distance, float step) {
    float t = abs(distance) / max(1, step);
    return t < 1 ? (1.4*t-2.4)*t*t+1 : (t < 2 ? ((-0.6*t+3.0)*t-4.8)*t+2.4 : 0);
}

float3 textSample(float2 uv, float2 scale, bool uvPlane) {
    float2 dims = whole.xy * (uvPlane ? 0.5 : 1);
    float2 px = uv * dims - 0.5;
    float2 base = floor(px) + 0.5;
    float2 f = frac(px);
    float3 sum = 0;
    float norm = 0;
    [unroll] for (int j = -2; j <= 3; j++) {
        float y = kernel(f.y - j, scale.y);
        [unroll] for (int i = -2; i <= 3; i++) {
            float weight = y * kernel(f.x - i, scale.x);
            float2 at = (base + float2(i,j)) / dims;
            norm += weight;
            sum += weight * yuv(at);
        }
    }
    return saturate(sum / norm);
}

float sampleY(float4 pos) {
    float2 p = pos.xy;
    if (outside(p)) return bars(p).x;
    float2 uv = source.xy + ((p - area.xy) / area.zw) * source.zw;
    float2 d = options.yz;
    float2 scale = whole.xy * source.zw / area.zw;
    if (all(scale < 1.8) && any(abs(scale - 1) > 0.001)) return textSample(uv,scale,false).x;
    if (all(d == 0)) return luma.SampleLevel(linearClamp, uv, 0);
    return 0.25 * (luma.SampleLevel(linearClamp, uv + d, 0) +
        luma.SampleLevel(linearClamp, uv - d, 0) +
        luma.SampleLevel(linearClamp, uv + float2(d.x,-d.y), 0) +
        luma.SampleLevel(linearClamp, uv + float2(-d.x,d.y), 0));
}

float2 sampleUV(float4 pos) {
    float2 p = pos.xy * 2;
    if (outside(p)) return bars(p).yz;
    float2 uv = source.xy + ((p - area.xy) / area.zw) * source.zw;
    float2 scale = whole.xy * source.zw / area.zw;
    if (all(scale < 1.8) && any(abs(scale - 1) > 0.001)) return textSample(uv,scale,true).yz;
    float2 d = options.yz * 2;
    if (all(d == 0)) return chroma.SampleLevel(linearClamp, uv, 0);
    return 0.25 * (chroma.SampleLevel(linearClamp, uv + d, 0) +
        chroma.SampleLevel(linearClamp, uv - d, 0) +
        chroma.SampleLevel(linearClamp, uv + float2(d.x,-d.y), 0) +
        chroma.SampleLevel(linearClamp, uv + float2(-d.x,d.y), 0));
}

float edit_y(float4 pos : SV_Position) : SV_Target {
    return saturate(sampleY(pos) * grade.x + grade.y);
}

float2 edit_uv(float4 pos : SV_Position) : SV_Target {
    return saturate(sampleUV(pos) * grade.z + grade.w);
}

// For a stamp, source is the full stamp rectangle and t2 holds premultiplied
// BGRA. Blend into both NV12 views with ONE / INV_SRC_ALPHA.
float4 ink(float2 pixel) {
    float2 uv = (pixel * output.zw - source.xy) / source.zw;
    return blurred.SampleLevel(linearClamp, uv, 0) * options.x;
}

float4 stamp_y(float4 pos : SV_Position) : SV_Target {
    float4 c = ink(pos.xy);
    float y = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
    return float4((y*219 + 16*c.a)/255,0,0,c.a);
}

float4 stamp_uv(float4 pos : SV_Position) : SV_Target {
    float4 c = ink(pos.xy * 2);
    float y = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
    float2 uv = (c.br-y) / float2(1.8556, 1.5748);
    return float4((uv * 224 + 128*c.a) / 255,0,c.a);
}

// Average the current picture once per block. Reading back the whole
// frame to system memory would add a sync point to every export frame.
// Only the selected NV12 rectangle was copied into t0/t1, at (0,0).
float4 edit_tiles(float4 pos : SV_Position) : SV_Target {
    uint step = (uint)options.x;
    uint2 tile = uint2(pos.xy) * step;
    uint2 extent = min((uint2)source.zw - tile, uint2(step,step));
    float3 sum = 0;
    [unroll] for (uint j=1; j<8; j+=2) {
        [unroll] for (uint i=1; i<8; i+=2) {
            uint2 at = tile + (extent * uint2(i,j) / 8);
            sum += float3(luma.Load(int3(at,0)), chroma.Load(int3(at/2,0)));
        }
    }
    return float4(sum/16,1);
}

float edit_tiles_y(float4 pos : SV_Position) : SV_Target {
    uint2 tile=(uint2(pos.xy)-(uint2)source.xy)/(uint)options.x;
    return blurred.Load(int3(tile,0)).r;
}

float2 edit_tiles_uv(float4 pos : SV_Position) : SV_Target {
    uint2 tile=(uint2(pos.xy)*2-(uint2)source.xy)/(uint)options.x;
    return blurred.Load(int3(tile,0)).gb;
}

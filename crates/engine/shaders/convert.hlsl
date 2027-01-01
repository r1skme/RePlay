// Turns the picture of the screen into the one the encoder wants, in two small draws and without a copy in between:
// scaling, bars, rotation, the mouse pointer, HDR and the conversion to YCbCr.

cbuffer Settings : register(b0) {
    float4 source;   // left, top, width, height of the wanted part, in pixels as people see them
    float4 output;   // width, height, 1/width, 1/height of the video
    float4 area;     // left, top, width, height of the picture inside the video
    float4 pointer;  // left, top, width, height in source pixels; no pointer when the width is 0
    float4 whole;    // width and height of the whole texture as people see it, rotation (0 to 3), 1 for one pixel to one
    float4 light;    // what the source is (0 SDR, 1 linear HDR), what the video is (0 SDR, 1 PQ), SDR white / 80 nits, peak / SDR white
    float4 range;    // levels - 1, lowest, span of luma, span of chroma
};

Texture2D<float4> picture : register(t0);
Texture2D<float4> shape : register(t1);
Texture2D<float> flip : register(t2);
SamplerState smooth : register(s0);

float4 corner(uint n : SV_VertexID) : SV_Position {
    return float4(n == 1 ? 3 : -1, n == 2 ? -3 : 1, 0, 1);
}

float3 raw(float2 p, bool exact) {
    // Bilinear taps near a window/region edge must never mix in pixels
    // outside the selected area, even when enlargement is requested.
    if (any(source.zw != whole.xy))
        p = clamp(p, source.xy + 0.5, source.xy + source.zw - 0.5);
    float2 at = p / whole.xy;
    if (whole.z == 1) at = float2(at.y, 1 - at.x);
    else if (whole.z == 2) at = 1 - at;
    else if (whole.z == 3) at = float2(1 - at.y, at.x);
    if (exact) {
        uint w, h;
        picture.GetDimensions(w, h);
        return picture.Load(int3(at * float2(w, h), 0)).rgb;
    }
    return picture.SampleLevel(smooth, at, 0).rgb;
}

float3 srgb(float3 x) {
    return x <= 0.0031308 ? x * 12.92 : 1.055 * pow(max(x, 1e-6), 1 / 2.4) - 0.055;
}

float3 linear_of(float3 x) {
    return x <= 0.04045 ? x / 12.92 : pow(max((x + 0.055) / 1.055, 1e-6), 2.4);
}

float3 pq(float3 nits) {
    float3 y = pow(saturate(nits / 10000), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1 + 18.6875 * y), 78.84375);
}

// Colours as they are stored in the video, not yet split into luma and chroma.
float3 encode(float3 c) {
    if (light.x == 0 && light.y == 0) return saturate(c);
    float3 l = light.x == 0 ? linear_of(saturate(c)) * light.z : c;
    if (light.y == 1) {
        // BT.709 to BT.2020, then the PQ curve.
        float3 wide = float3(dot(l, float3(0.627404, 0.329283, 0.043313)), dot(l, float3(0.069097, 0.919540, 0.011362)), dot(l, float3(0.016391, 0.088013, 0.895595)));
        return pq(max(wide, 0) * 80);
    }
    // HDR for an ordinary video: everything up to paper white stays as it is, brighter parts are pressed together.
    l = max(l / light.z, 0);
    float top = max(l.r, max(l.g, l.b));
    // Extended Reinhard above the knee: it starts with the same slope and ends exactly at white.
    const float knee = 0.8;
    if (top > knee) {
        float x = (top - knee) / (1 - knee);
        float most = max((light.w - knee) / (1 - knee), 1.0001);
        float pressed = knee + (1 - knee) * x * (1 + x / (most * most)) / (1 + x);
        l *= min(pressed, 1) / top;
    }
    return srgb(saturate(l));
}

float3 with_pointer(float2 p, float3 c, bool exact) {
    if (pointer.z <= 0) return c;
    float2 at = (p - pointer.xy) / pointer.zw;
    if (any(at < 0) || any(at >= 1)) return c;
    float4 s;
    float f;
    if (exact) {
        int3 spot = int3(p - pointer.xy, 0);
        s = shape.Load(spot);
        f = flip.Load(spot);
    } else {
        s = shape.SampleLevel(smooth, at, 0);
        f = flip.SampleLevel(smooth, at, 0);
    }
    c = lerp(c, 1 - c, f);
    return c * (1 - s.a) + s.rgb;
}

// `p` counts in pixels of the video, `reach` is the size of the area that one value stands for.
float3 colour(float2 p, float2 reach) {
    float2 at = (p - area.xy) / area.zw;
    if (any(at < 0) || any(at >= 1)) return light.y == 1 ? pq(0) : 0;
    float2 spot = source.xy + at * source.zw;
    bool exact = whole.w == 1 && reach.x == 1;
    if (exact) return with_pointer(spot, encode(raw(spot, true)), true);
    // Four smooth samples cover the whole area when the picture gets smaller, and a pair covers the chroma of 1:1.
    float2 step = source.zw / area.zw * reach * 0.25;
    if (whole.w == 1) {
        float3 a = encode(raw(spot + float2(-0.5, 0), false)), b = encode(raw(spot + float2(0.5, 0), false));
        return with_pointer(spot, (a + b) * 0.5, false);
    }
    float3 sum = encode(raw(spot + float2(-step.x, -step.y), false)) + encode(raw(spot + float2(step.x, -step.y), false))
               + encode(raw(spot + float2(-step.x, step.y), false)) + encode(raw(spot + float2(step.x, step.y), false));
    return with_pointer(spot, sum * 0.25, false);
}

static const float3 K709 = float3(0.2126, 0.7152, 0.0722);
static const float3 K2020 = float3(0.2627, 0.6780, 0.0593);

float luma_of(float3 c) {
    return dot(c, light.y == 1 ? K2020 : K709);
}

// 10 bits sit in the upper part of 16.
float store(float code) {
    return range.x > 256 ? floor(code + 0.5) * 64 / 65535 : code / 255;
}

float luma(float4 at : SV_Position) : SV_Target {
    return store(range.y + range.z * luma_of(colour(at.xy, 1)));
}

float2 chroma(float4 at : SV_Position) : SV_Target {
    // One value for 2x2 pixels, placed on the left column as H.264 and HEVC expect it.
    float2 p = float2(floor(at.x) * 2 + 0.5, floor(at.y) * 2 + 1);
    float3 c = colour(p, 2);
    float y = luma_of(c);
    float2 d = light.y == 1 ? float2(1.8814, 1.4746) : float2(1.8556, 1.5748);
    float middle = range.x > 256 ? 512 : 128;
    return float2(store(middle + range.w * (c.b - y) / d.x), store(middle + range.w * (c.r - y) / d.y));
}

// For screenshots and the scaled copy of a picture: plain colours.
float4 plain(float4 at : SV_Position) : SV_Target {
    return float4(colour(at.xy, 1), 1);
}

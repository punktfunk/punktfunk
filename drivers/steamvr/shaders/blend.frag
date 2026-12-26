#version 450
// One eye of one frame: every layer SteamVR submitted, the scene first, each overlay over it by
// its alpha, in linear light. Then sRGB for an XB24 buffer, clipped at 1.0, or BT.2020 PQ for an
// XB30 buffer with 1.0 at 80 nits, as scRGB counts. `src/colour.rs` holds the same colours and
// `src/footprint.rs` the same `mean`. Rebuild: glslangValidator -V blend.frag -o blend.frag.spv
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 frag;

// Per layer and eye (index layer * 2 + eye) a texture. Unused entries repeat the scene.
layout(set = 0, binding = 0) uniform sampler2D layers[14];
// This eye's draw: per layer, the region of its texture (uMin vMin uMax vMax), then x the layer
// count, y 1 to write PQ, z bit n set when layer n holds sRGB codes in a UNORM format, w the eye.
layout(push_constant) uniform Draw {
    vec4 bounds[7];
    uvec4 meta;
};
// How this frame is squeezed: `Squeeze` in `src/squeeze.rs`. Per eye the window's first tangent
// across and down with one over its width and height, then the window on the curve: its first S
// across and down with its width and height.
layout(set = 0, binding = 1) uniform Squeeze {
    vec4 flat_window[2];
    vec4 curve_window[2];
    vec2 k_squared;
    vec2 stream; // one eye's pixels
    uint once;   // 1: each layer is read once, at the pixel's own place in a flat picture
};

// The most texels of a footprint that are read along one axis. A PS VR2's outer edge has 13 under
// SteamVR's own scene at 1.5 times the named size. Reads of a wider footprint leave even gaps.
const float TEXELS = 16.0;
// A read this far inside a region takes no texel beside it, however the GPU rounds its place.
const float INSET = 0.5 + 1.0 / 512.0;

vec3 srgb_decode(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}

vec3 srgb_encode(vec3 l) {
    l = clamp(l, 0.0, 1.0);
    return mix(l * 12.92, 1.055 * pow(l, vec3(1.0 / 2.4)) - 0.055, greaterThan(l, vec3(0.0031308)));
}

vec3 pq_encode(vec3 c) {
    vec3 bt2020 = vec3(dot(vec3(0.627403914, 0.329283038, 0.043313048), c),
                       dot(vec3(0.069097292, 0.919540405, 0.011362303), c),
                       dot(vec3(0.016391439, 0.088013308, 0.895595253), c));
    vec3 y = pow(clamp(bt2020 * (80.0 / 10000.0), 0.0, 1.0), vec3(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), vec3(78.84375));
}

// The way back through the curve: from a place in the stream's picture to the place in the flat
// one, both 0 to 1. `tangent` in pf-vr-proto's shape.rs.
vec2 flat_place(vec2 u) {
    vec4 flat_eye = flat_window[meta.w], curve = curve_window[meta.w];
    vec2 p = curve.xy + u * curve.zw;
    return clamp((p / sqrt(1.0 - k_squared * p * p) - flat_eye.xy) * flat_eye.zw, 0.0, 1.0);
}

// Read `i` along one axis of the footprint from `a` to `b`, in texels: where it stands and the
// part of the footprint it takes, 0 past the end. A read takes `both` texels, 1 or 2: a bilinear
// one stands between two by their parts. A footprint of at most one texel is one bilinear read.
vec2 take(float a, float b, float i, float both) {
    if (b - a <= 1.0) {
        return vec2(0.5 * (a + b), i == 0.0 ? 1.0 : 0.0);
    }
    float stride = max(both, (b - floor(a)) * both / TEXELS);
    float first = floor(a) + floor(i * stride);
    float one = max(min(b, first + 1.0) - max(a, first), 0.0);
    float two = both < 2.0 ? 0.0 : max(min(b, first + 2.0) - max(a, first + 1.0), 0.0);
    return vec2(first + 0.5 + two / max(one + two, 1e-6), one + two);
}

vec4 texel_light(uint n, vec4 t) {
    return ((meta.z >> n) & 1u) != 0u ? vec4(srgb_decode(t.rgb), t.a) : t;
}

// Layer `n` over the stream pixel's footprint, the upright rectangle that the curve puts under the
// pixel: the mean light, each texel by the part of it inside, an overlay's by its alpha too. sRGB
// codes and an overlay's texels are read one by one, as a bilinear read mixes them before they are
// light or weighed. Along an axis with at most one texel they still get one bilinear read.
vec4 mean(uint n) {
    vec2 size = vec2(textureSize(layers[n * 2u + meta.w], 0));
    vec2 from = bounds[n].xy * size, to = bounds[n].zw * size;
    vec2 pixel = floor(uv * stream);
    vec2 p = mix(from, to, flat_place(pixel / stream));
    vec2 q = mix(from, to, flat_place((pixel + 1.0) / stream));
    vec2 a = min(p, q), b = max(p, q);
    vec2 low = floor(min(from, to)) + INSET, high = ceil(max(from, to)) - INSET;
    float both = n > 0u || ((meta.z >> n) & 1u) != 0u ? 1.0 : 2.0;
    vec3 light = vec3(0.0);
    float alpha = 0.0, whole = 0.0;
    for (float j = 0.0; j < TEXELS / both; j++) {
        vec2 y = take(a.y, b.y, j, both);
        if (!(y.y > 0.0)) break;
        for (float i = 0.0; i < TEXELS / both; i++) {
            vec2 x = take(a.x, b.x, i, both);
            if (!(x.y > 0.0)) break;
            vec2 at = max(low, min(high, vec2(x.x, y.x)));
            vec4 t = texel_light(n, textureLod(layers[n * 2u + meta.w], at / size, 0.0));
            float part = x.y * y.y, covers = n == 0u ? part : part * clamp(t.a, 0.0, 1.0);
            light += covers * t.rgb;
            alpha += covers;
            whole += part;
        }
    }
    return vec4(light / max(alpha, 1e-6), alpha / max(whole, 1e-6));
}

void main() {
    vec3 c = vec3(0.0);
    for (uint n = 0u; n < meta.x; n++) {
        vec4 t;
        if (once != 0u) {
            vec2 at = mix(bounds[n].xy, bounds[n].zw, uv);
            t = texel_light(n, texture(layers[n * 2u + meta.w], at));
        } else {
            t = mean(n);
        }
        c = n == 0u ? t.rgb : mix(c, t.rgb, clamp(t.a, 0.0, 1.0));
    }
    frag = vec4(meta.y != 0u ? pq_encode(c) : srgb_encode(c), 1.0);
}

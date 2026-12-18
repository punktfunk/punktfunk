#version 450
// One eye of one frame: every layer SteamVR submitted, the scene first, each overlay over it by
// its alpha, in linear light. Then sRGB for an XB24 buffer, clipped at 1.0, or BT.2020 PQ for an
// XB30 buffer with 1.0 at 80 nits, as scRGB counts. `src/colour.rs` holds the same maths and the
// tests. Rebuild: glslangValidator -V blend.frag -o blend.frag.spv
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

void main() {
    vec3 c = vec3(0.0);
    for (uint n = 0u; n < meta.x; n++) {
        vec4 t = texture(layers[n * 2u + meta.w], mix(bounds[n].xy, bounds[n].zw, uv));
        if (((meta.z >> n) & 1u) != 0u) {
            t.rgb = srgb_decode(t.rgb);
        }
        c = n == 0u ? t.rgb : mix(c, t.rgb, clamp(t.a, 0.0, 1.0));
    }
    frag = vec4(meta.y != 0u ? pq_encode(c) : srgb_encode(c), 1.0);
}

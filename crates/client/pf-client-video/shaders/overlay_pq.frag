// overlay.frag for an HDR10 swapchain. The console UI is premultiplied sRGB; its white sits at
// 203 nits. The SDR overlay mixes sRGB codes: `(1 - a) * video + texel`. This gives the same mix
// over HDR video, whose light has sRGB codes above 1 for a highlight and below 0 outside BT.709.
// No fixed blend on PQ codes does, so the pass reads the video from a copy and writes the result
// unblended. A pixel with no overlay keeps the video's bytes.
//
// Regenerate: shaders/build.sh (committed .spv, no build-time toolchain).
#version 450
#extension GL_GOOGLE_include_directive : require

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 frag;

layout(set = 0, binding = 0) uniform sampler2D u_tex;
// The swapchain image under the overlay, pixel for pixel.
layout(set = 0, binding = 1) uniform sampler2D u_video;

#include "tonemap.glsl"

const float WHITE = 203.0 / 10000.0;

// BT.709 → BT.2020 primaries (BT.2087), linear light, and its inverse. The two must cancel to
// these digits: PQ is steep at black, so a rounded inverse lifts the dark channel of a pure
// BT.2020 colour by many codes.
const mat3 TO_2020 = mat3(
    0.627403896, 0.069097289, 0.016391439,
    0.329283038, 0.919540395, 0.088013308,
    0.043313066, 0.011362316, 0.895595253
);
const mat3 TO_709 = mat3(
     1.660491002, -0.124550475, -0.018150763,
    -0.587641139,  1.132899897, -0.100578898,
    -0.072849863, -0.008349422,  1.118729661
);

// The sRGB curves, odd around 0 and running on above 1.
vec3 srgb_code(vec3 light) {
    vec3 v = abs(light);
    bvec3 lo = lessThanEqual(v, vec3(0.0031308));
    return sign(light) * mix(1.055 * pow(v, vec3(1.0 / 2.4)) - 0.055, v * 12.92, vec3(lo));
}

vec3 srgb_light(vec3 code) {
    vec3 v = abs(code);
    bvec3 lo = lessThanEqual(v, vec3(0.04045));
    return sign(code) * mix(pow((v + 0.055) / 1.055, vec3(2.4)), v / 12.92, vec3(lo));
}

void main() {
    vec4 t = texture(u_tex, v_uv);
    if (t.a <= 0.0) {
        discard;
    }
    vec3 video = pq_eotf(texelFetch(u_video, ivec2(gl_FragCoord.xy), 0).rgb) / WHITE;
    vec3 code = (1.0 - t.a) * srgb_code(TO_709 * video) + t.rgb;
    vec3 light = TO_2020 * srgb_light(code) * WHITE;
    frag = vec4(pq_oetf(light.r), pq_oetf(light.g), pq_oetf(light.b), 1.0);
}

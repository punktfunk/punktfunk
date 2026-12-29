// FSR 1 sharpen (RCAS), the pass after easu.frag: texel for texel from the upscaled
// image into the destination rect. `pf_client_video::video_upscale::rcas_params`
// fills the constants.
//
// FSR_RCAS_DENOISE holds the sharpening back where the neighbourhood is noisy, which
// is where a video codec leaves its artefacts.
//
// Regenerate: shaders/build.sh (committed .spv, no build-time toolchain).
#version 450

layout(location = 0) out vec4 frag;

layout(set = 0, binding = 0) uniform sampler2D u_src;

layout(push_constant) uniform Params {
    uvec4 con;       // FsrRcasCon's constant: floats, read by the header as their bits
    vec2 dst_offset; // destination rect origin, in framebuffer pixels
} pc;

#define A_GPU 1
#define A_GLSL 1
#include "vendor/fsr1/ffx_a.h"

#define FSR_RCAS_F 1
#define FSR_RCAS_DENOISE 1
// The filter reads one texel past each edge; clamp, as a fetch outside the image is undefined.
AF4 FsrRcasLoadF(ASU2 p) {
    return texelFetch(u_src, clamp(p, ASU2(0), textureSize(u_src, 0) - ASU2(1)), 0);
}
void FsrRcasInputF(inout AF1 r, inout AF1 g, inout AF1 b) {}
#include "vendor/fsr1/ffx_fsr1.h"

void main() {
    AF3 color;
    FsrRcasF(color.r, color.g, color.b, AU2(gl_FragCoord.xy - pc.dst_offset), pc.con);
    frag = vec4(color, 1.0);
}

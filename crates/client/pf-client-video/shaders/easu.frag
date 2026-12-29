// FSR 1 upscale (EASU): an RGB image drawn larger, edges kept along their direction.
// `pf_client_video::video_upscale::easu_params` fills the constants.
//
// The source holds display-encoded values in 0..1 (gamma or PQ), which is the
// perceptual space the filter expects. It reads up to two texels past the source
// rect; the sampler clamps at the image edge.
//
// Regenerate: shaders/build.sh (committed .spv, no build-time toolchain).
#version 450

layout(location = 0) out vec4 frag;

layout(set = 0, binding = 0) uniform sampler2D u_src;

layout(push_constant) uniform Params {
    // FsrEasuConOffset's four constants: floats, read by the header as their bits.
    uvec4 con0;
    uvec4 con1;
    uvec4 con2;
    uvec4 con3;
    vec2 dst_offset; // destination rect origin, in framebuffer pixels
} pc;

#define A_GPU 1
#define A_GLSL 1
#include "vendor/fsr1/ffx_a.h"

#define FSR_EASU_F 1
AF4 FsrEasuRF(AF2 p) { return textureGather(u_src, p, 0); }
AF4 FsrEasuGF(AF2 p) { return textureGather(u_src, p, 1); }
AF4 FsrEasuBF(AF2 p) { return textureGather(u_src, p, 2); }
#include "vendor/fsr1/ffx_fsr1.h"

void main() {
    AF3 color;
    FsrEasuF(color, AU2(gl_FragCoord.xy - pc.dst_offset), pc.con0, pc.con1, pc.con2, pc.con3);
    frag = vec4(color, 1.0);
}

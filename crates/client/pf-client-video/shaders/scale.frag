// One axis of the video scale (punktfunk_core::video_fit's filter ladder). Two passes:
// x from the frame into an intermediate, then y into the destination rect. The other
// axis passes through texel for texel.
//
// Kernel 0 is nearest, 1 Catmull-Rom (upscale), 2 Lanczos-3 widened by the downscale
// ratio. Texel i covers [i, i+1); weights are normalised, so edge clamping keeps the
// brightness of the border rows.
//
// A picture on an HDR10 swapchain holds PQ codes. Catmull-Rom filters the codes, Lanczos the
// light in nits, and the result stays between the taps it lies on: PQ has room above white,
// where an overshoot would glow. An SDR picture is filtered on its codes and clips at white.
//
// Regenerate: shaders/build.sh (committed .spv, no build-time toolchain).
#version 450

layout(location = 0) out vec4 frag;

layout(set = 0, binding = 0) uniform sampler2D u_src;

layout(push_constant) uniform Params {
    float origin;       // source coordinate at the destination edge on the filtered axis
    float step;         // source texels per destination pixel
    float dst_offset;   // destination edge on the filtered axis, in framebuffer pixels
    float other_offset; // destination edge on the pass-through axis
    int axis;           // 0 = filter x, 1 = filter y
    int kernel;
    int size;           // source texels along the filtered axis
    int other_size;     // source texels along the pass-through axis
    int src_pq;         // the source holds PQ codes; 0 for SDR codes, or nits from the x pass
    int dst_pq;         // the destination takes PQ codes; 0 for SDR codes, or nits for the y pass
} pc;

// Footprint cap: a 10x downscale still fits the tap loop.
const float MAX_STRETCH = 10.0;
const int MAX_TAPS = 64;

vec4 fetch(int i, int other) {
    return pc.axis == 0 ? texelFetch(u_src, ivec2(i, other), 0)
                        : texelFetch(u_src, ivec2(other, i), 0);
}

float catmull_rom(float x) {
    x = abs(x);
    if (x < 1.0) return (1.5 * x - 2.5) * x * x + 1.0;
    if (x < 2.0) return ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0;
    return 0.0;
}

float lanczos3(float x) {
    x = abs(x);
    if (x < 1e-5) return 1.0;
    if (x >= 3.0) return 0.0;
    float px = 3.14159265358979 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

// PQ (ST 2084) signal in 0..1 to light in nits, and back.
vec3 pqToNits(vec3 e) {
    vec3 p = pow(max(e, vec3(0.0)), vec3(1.0 / 78.84375));
    return 10000.0 * pow(max(p - 0.8359375, vec3(0.0)) / (18.8515625 - 18.6875 * p), vec3(1.0 / 0.1593017578125));
}
vec3 nitsToPq(vec3 n) {
    vec3 p = pow(clamp(n / 10000.0, 0.0, 1.0), vec3(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3(78.84375));
}

// A result as the destination takes it. A PQ source reaches here as nits after Lanczos and
// as codes after the other kernels.
vec3 store(vec3 c) {
    if (pc.src_pq != 0 && pc.kernel != 2) return pc.dst_pq != 0 ? c : pqToNits(c);
    return pc.dst_pq != 0 ? nitsToPq(c) : c;
}

void main() {
    vec2 fc = gl_FragCoord.xy;
    float d = (pc.axis == 0 ? fc.x : fc.y) - pc.dst_offset;
    int other = clamp(int(floor((pc.axis == 0 ? fc.y : fc.x) - pc.other_offset)), 0, pc.other_size - 1);
    float s = pc.origin + d * pc.step;
    if (pc.kernel == 0) {
        vec4 t = fetch(clamp(int(floor(s)), 0, pc.size - 1), other);
        frag = vec4(store(t.rgb), t.a);
        return;
    }
    float stretch = pc.kernel == 2 ? clamp(pc.step, 1.0, MAX_STRETCH) : 1.0;
    float support = (pc.kernel == 2 ? 3.0 : 2.0) * stretch;
    int first = int(floor(s - support - 0.5)) + 1;
    int last = int(ceil(s + support - 0.5)) - 1;
    last = min(last, first + MAX_TAPS - 1);
    vec4 acc = vec4(0.0);
    float total = 0.0;
    // The smallest and largest tap: of the nearest two for Catmull-Rom, of all for Lanczos.
    vec3 lo = vec3(1e9);
    vec3 hi = vec3(-1e9);
    for (int i = first; i <= last; i++) {
        float x = (float(i) + 0.5 - s) / stretch;
        float w = pc.kernel == 2 ? lanczos3(x) : catmull_rom(x);
        vec4 t = fetch(clamp(i, 0, pc.size - 1), other);
        if (pc.kernel == 2 && pc.src_pq != 0) t.rgb = pqToNits(t.rgb);
        if (pc.kernel == 2 || abs(x) < 1.0) {
            lo = min(lo, t.rgb);
            hi = max(hi, t.rgb);
        }
        acc += w * t;
        total += w;
    }
    vec3 c = (acc / total).rgb;
    if (pc.src_pq != 0 || pc.dst_pq != 0) c = clamp(c, lo, hi);
    frag = vec4(store(c), 1.0);
}

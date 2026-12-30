// Stage-2 presenter, present half: draw a decoded NV12 / P010 / 4:4:4 CVPixelBuffer, or a
// PyroWave planar frame, into a CAMetalLayer drawable with a Y′CbCr→RGB shader. `render` runs on
// Stage2Pipeline's dedicated RENDER THREAD, so `nextDrawable()`'s blocking never lands on main.
//
// Threading: created during view setup (main). `render`/`configure` and every layer format,
// colour and size write run on the render thread, except under deadline pacing, where the
// CAMetalDisplayLink's thread applies the queued writes between vends (`deferLayerWrites`).
// Main touches only the layer's geometry (SessionPresenter.layout), which also pushes the
// resulting pixel size here via `setDrawableTarget`, so the render thread never reads layer
// geometry cross-thread. `setHdrMeta` (pump thread) and `setDrawableTarget` (main) only write
// lock-guarded staging state the render thread drains.

#if canImport(Metal) && canImport(QuartzCore)
import CoreGraphics
import CoreVideo
import Metal
import MetalPerformanceShaders
import QuartzCore
import os
import simd

private let presenterLog = ClientLog(category: "presenter")

/// HDR reference white (BT.2408 "HDR Reference White"): the absolute luminance, in nits, that the
/// PQ signal's diffuse white sits at. Passed to `CAEDRMetadata.hdr10(opticalOutputScale:)`, it anchors
/// 203-nit diffuse white at EDR 1.0 (the display's SDR-white level) and lets the system tone-map the
/// brighter highlights into the panel's headroom. A LARGER value renders dimmer.
///
/// ⚠️ One half of a pair: hosts map SDR into the PQ container at the same 203 nits (gamescope's
/// `SDR_REFERENCE_WHITE_NITS`). A host-side SDR brightness setting deliberately moves SDR off it.
let hdrReferenceWhiteNits: Float = 203.0

/// The SDR layer's colour tag, sRGB. An untagged layer (`colorspace = nil`) draws the BT.709
/// stream in the display's native space: mild oversaturation on a P3 Mac or iPad, and on a tvOS
/// display composited for HDR a lifted black floor. Tagged, CoreAnimation colour-matches the
/// stream into whatever the output is.
///
/// `PUNKTFUNK_SDR_COLORSPACE=none` leaves the layer untagged, the A/B lever if a panel regresses.
private let sdrColorspace: CGColorSpace? = {
    guard ProcessInfo.processInfo.environment["PUNKTFUNK_SDR_COLORSPACE"] != "none" else {
        return nil
    }
    return CGColorSpace(name: CGColorSpace.sRGB)
}()

/// The SDR drawable of a 10-bit session: the same gamma-encoded BT.709 samples as the 8-bit
/// path in a 10-bit unorm drawable, so the decode's depth reaches the panel instead of being
/// requantised at present. Tagged by `sdrColorspace` like the 8-bit one. Not an extended-range
/// format: those re-map the [0,1] range and want a different shader output.
///
/// `PUNKTFUNK_SDR10_DRAWABLE=8` keeps the 8-bit drawable — the A/B lever if a panel composites
/// the wide format wrong.
let sdr10Drawable: MTLPixelFormat =
    ProcessInfo.processInfo.environment["PUNKTFUNK_SDR10_DRAWABLE"] == "8"
    ? .bgra8Unorm : .bgr10a2Unorm

/// How an HDR frame reaches the layer.
///
/// - `linear` (iOS, visionOS): the shader decodes PQ, rolls highlights off onto the display's EDR
///   headroom and writes linear Display P3 (1.0 = 203 nits) into a half-float extended-linear
///   layer with no EDR metadata. The system has nothing to tone-map, and the iPad scans it out
///   Direct. visionOS writes the same into its screen's half-float texture.
/// - `pq` (macOS, tvOS): PQ code values under `itur_2100_PQ`, with the HDR10 grade as EDR
///   metadata; the system tone-maps. Composites on the iPad Pro.
///
/// `PUNKTFUNK_HDR_MODE=pq|linear` overrides the platform's choice, for A/B runs, except on
/// visionOS: its screen texture takes linear values only.
enum HdrMode {
    case pq, linear
    static let current: HdrMode = {
        #if os(visionOS)
        return .linear
        #else
        switch ProcessInfo.processInfo.environment["PUNKTFUNK_HDR_MODE"] {
        case "pq": return .pq
        case "linear": return .linear
        default:
            #if os(iOS)
            return .linear
            #else
            return .pq
            #endif
        }
        #endif
    }()
}

/// The shaders' `HdrTarget`: content peak and display peak, in nits.
struct HdrTargetUniform {
    var srcNits: Float
    var dstNits: Float
}

/// The shaders' `Panel`, as `VrPanel` fills it.
struct PanelUniform {
    var toPanel: simd_float3x3
    var white: Float
}

/// The HDR drawable (see `hdrDrawableFormat`).
let hdrDrawable = hdrDrawableFormat(
    linear: HdrMode.current == .linear,
    env: ProcessInfo.processInfo.environment["PUNKTFUNK_HDR_DRAWABLE"],
    halfFloatPQ: preA15AppleTV)

/// Linear EDR values exceed 1, so `linear` takes half-float, as `CurveTarget`'s HDR queue does.
/// PQ fits 10 bits, the pairing Apple documents for HDR10, except where `halfFloatPQ`: Apple TVs
/// before the A15 (an A12 shows 20–40 of 60 fps on the 10-bit PQ layer; A10X is unmeasured).
/// `PUNKTFUNK_HDR_DRAWABLE=16|10` picks the PQ drawable for an A/B.
func hdrDrawableFormat(linear: Bool, env: String?, halfFloatPQ: Bool) -> MTLPixelFormat {
    if linear { return .rgba16Float }
    switch env {
    case "16": return .rgba16Float
    case "10": return .bgr10a2Unorm
    default: return halfFloatPQ ? .rgba16Float : .bgr10a2Unorm
    }
}

/// An Apple TV with an A10X or A12: its GPU stops short of the Apple 8 family (A15).
private let preA15AppleTV: Bool = {
    #if os(tvOS)
    return MTLCreateSystemDefaultDevice().map { !$0.supportsFamily(.apple8) } ?? false
    #else
    return false
    #endif
}()

/// Runtime-compiled (no metallib build step needed in SwiftPM): a fullscreen triangle and Y′CbCr→RGB
/// fragment shaders whose conversion arrives as three constant rows computed per frame on the CPU
/// (`CscRows` — the Swift port of pf-client-video's `csc_rows`, from the decoded buffer's actual
/// signaling). One set of coefficients honors BT.601/709/2020 × full/limited × 8/10-bit. uv.y is
/// flipped (1 - p.y) so the top-left-origin texture presents upright (NDC y is up). Under
/// `HdrMode.pq` the HDR shader outputs PQ-encoded R′G′B′ as-is — the CAMetalLayer's
/// `itur_2100_PQ` colour space + `edrMetadata` tell the system compositor the samples are PQ and
/// how to tone-map them (no EOTF here, matching the host's BT.2020 PQ emission). Under `.linear`
/// the shader decodes PQ itself.
private let shaderSource = """
#include <metal_stdlib>
using namespace metal;

// `uv` addresses the visible part of the frame (chroma, and luma drawn as decoded); `luv` is luma's
// own, the unit square once `lumaForTarget` has already cropped and scaled it. `upscale` is 1 while
// the bound luma is smaller than the target and the pass affords Catmull-Rom (`oneTapLuma` in
// Swift), 0 at 1:1 or on one tap.
struct VOut { float4 pos [[position]]; float2 uv; float2 luv; float upscale [[flat]]; };

// Origin + size of each, in texture UV, and the mode (see `UvRects` in Swift).
struct UvRects { float4 frame; float4 luma; float4 mode; };

// The CPU-computed CSC rows (CscRows.swift, layout-matched): rgb[i] = dot(ri.xyz, yuv) + ri.w.
// Range expansion, the matrix, and the 10-bit MSB-packing factor are all folded in.
struct CscUniform { float4 r0; float4 r1; float4 r2; };

vertex VOut pf_vtx(uint vid [[vertex_id]], constant UvRects& rects [[buffer(0)]]) {
    float2 p = float2(float((vid << 1) & 2), float(vid & 2));
    VOut o;
    o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0);
    float2 unit = float2(p.x, 1.0 - p.y);
    o.uv = rects.frame.xy + unit * rects.frame.zw;
    o.luv = rects.luma.xy + unit * rects.luma.zw;
    o.upscale = rects.mode.x;
    return o;
}

// The upscaler's output into the drawable, texel for texel (`MetalUpscaler`).
fragment float4 pf_frag_copy(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]]) {
    return tex.read(uint2(in.pos.xy));
}

// Catmull-Rom luma for a drawable at or above the frame size: crisp upscale, exact texel at 1:1.
// A smaller drawable binds luma already Lanczos-scaled to its size (`lumaForTarget`), sampled 1:1.
// Nine bilinear taps (TheRealMJP's 16-tap optimisation); `s` MUST be linear. Chroma stays bilinear.
float catmullRomLuma(texture2d<float> tex, sampler s, float2 uv) {
    float2 texSize = float2(tex.get_width(), tex.get_height());
    float2 samplePos = uv * texSize;
    float2 tc1 = floor(samplePos - 0.5) + 0.5;
    float2 f = samplePos - tc1;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);
    float2 w12 = w1 + w2;
    float2 off12 = w2 / w12;
    float2 tc0 = (tc1 - 1.0) / texSize;
    float2 tc3 = (tc1 + 2.0) / texSize;
    float2 tc12 = (tc1 + off12) / texSize;
    float r = 0.0;
    r += tex.sample(s, float2(tc0.x,  tc0.y)).r  * (w0.x  * w0.y);
    r += tex.sample(s, float2(tc12.x, tc0.y)).r  * (w12.x * w0.y);
    r += tex.sample(s, float2(tc3.x,  tc0.y)).r  * (w3.x  * w0.y);
    r += tex.sample(s, float2(tc0.x,  tc12.y)).r * (w0.x  * w12.y);
    r += tex.sample(s, float2(tc12.x, tc12.y)).r * (w12.x * w12.y);
    r += tex.sample(s, float2(tc3.x,  tc12.y)).r * (w3.x  * w12.y);
    r += tex.sample(s, float2(tc0.x,  tc3.y)).r  * (w0.x  * w3.y);
    r += tex.sample(s, float2(tc12.x, tc3.y)).r  * (w12.x * w3.y);
    r += tex.sample(s, float2(tc3.x,  tc3.y)).r  * (w3.x  * w3.y);
    return r;
}

// Luma at `luv`: Catmull-Rom while upscaling. At 1:1 one bilinear tap lands on the texel centre
// and returns it exactly, so the nine taps would buy nothing.
// PUNKTFUNK_BILINEAR_LUMA=1 forces the single tap everywhere: if that visibly changes a 1:1
// picture, the present is not 1:1.
float sampleLuma(texture2d<float> tex, sampler s, float2 luv, float upscale) {
#ifdef PF_BILINEAR_LUMA
    return tex.sample(s, luv).r;
#else
    return upscale > 0.5 ? catmullRomLuma(tex, s, luv) : tex.sample(s, luv).r;
#endif
}

// 4:2:0 chroma is left-cosited horizontally, centered vertically (H.273 chroma_loc 0); sampling at
// the luma UV assumes center siting, so shift +0.25 chroma texels. The shift self-disables when
// chroma is not narrower than the bound luma: 4:4:4, and 4:2:0 luma pre-scaled under 0.5×, where
// the missed shift stays under a quarter output pixel.
float2 chromaUV(texture2d<float> lumaTex, texture2d<float> chromaTex, float2 uv) {
    if (chromaTex.get_width() < lumaTex.get_width()) {
        uv.x += 0.25 / float(chromaTex.get_width());
    }
    return uv;
}

// The shared sample + row-multiply: Y′CbCr (bicubic luma, siting-corrected bilinear chroma) →
// RGB via the per-frame rows. A full-size 4:4:4 chroma plane needs no change vs 4:2:0 (the siting
// offset self-disables). What the result MEANS depends on the stream: an SDR frame's rows yield
// gamma-encoded RGB, an HDR frame's rows yield PQ-encoded R′G′B′ — the fragment variants below
// differ only in what they do next.
float3 sampleRgb(texture2d<float> lumaTex, texture2d<float> chromaTex, float2 luv, float2 uv,
                 float upscale, constant CscUniform& csc) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    float lumaY = sampleLuma(lumaTex, s, luv, upscale);
    float3 yuv = float3(lumaY,
                        chromaTex.sample(s, chromaUV(lumaTex, chromaTex, uv)).rg);
    return saturate(float3(dot(csc.r0.xyz, yuv) + csc.r0.w,
                           dot(csc.r1.xyz, yuv) + csc.r1.w,
                           dot(csc.r2.xyz, yuv) + csc.r2.w));
}

// SDR: 8-bit NV12 / 4:4:4, or 10-bit P010 into `sdr10Drawable` → full-range RGB, transfer left
// baked (shown as-is).
fragment float4 pf_frag(VOut in [[stage_in]],
                        texture2d<float> lumaTex [[texture(0)]],
                        texture2d<float> chromaTex [[texture(1)]],
                        constant CscUniform& csc [[buffer(0)]]) {
    return float4(sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc), 1.0);
}

// `sampleRgb` for three separate planes, the Metal wavelet decoder's.
float3 samplePlanarRgb(texture2d<float> lumaTex, texture2d<float> cbTex, texture2d<float> crTex,
                       float2 luv, float2 uv, float upscale, constant CscUniform& csc) {
    constexpr sampler s(filter::linear, address::clamp_to_edge);
    float lumaY = sampleLuma(lumaTex, s, luv, upscale);
    float2 cuv = chromaUV(lumaTex, cbTex, uv);
    float3 yuv = float3(lumaY, cbTex.sample(s, cuv).r, crTex.sample(s, cuv).r);
    return saturate(float3(dot(csc.r0.xyz, yuv) + csc.r0.w,
                           dot(csc.r1.xyz, yuv) + csc.r1.w,
                           dot(csc.r2.xyz, yuv) + csc.r2.w));
}

// PyroWave planar SDR: three separate R8 planes (Y full-res, Cb/Cr half-res 4:2:0) from the
// Metal wavelet decoder — the Metal twin of pf-client-video's planar_csc.frag. Same bicubic luma
// and left-cosited chroma correction as the biplanar path (chromaUV self-disables at 4:4:4).
fragment float4 pf_frag_planar(VOut in [[stage_in]],
                               texture2d<float> lumaTex [[texture(0)]],
                               texture2d<float> cbTex [[texture(1)]],
                               texture2d<float> crTex [[texture(2)]],
                               constant CscUniform& csc [[buffer(0)]]) {
    return float4(samplePlanarRgb(lumaTex, cbTex, crTex, in.luv, in.uv, in.upscale, csc), 1.0);
}

// HdrMode.pq: 10-bit P010 / 4:4:4 (BT.2020, PQ-encoded Y′CbCr) → full-range PQ R′G′B′, output as-is —
// the CAMetalLayer's itur_2100_PQ colour space + edrMetadata tell the compositor the samples are
// PQ, so it does the PQ→display tone-map. No EOTF here. The rows fold in the exact 10-bit
// MSB-packing factor.
fragment float4 pf_frag_hdr(VOut in [[stage_in]],
                            texture2d<float> lumaTex [[texture(0)]],
                            texture2d<float> chromaTex [[texture(1)]],
                            constant CscUniform& csc [[buffer(0)]]) {
    return float4(sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc), 1.0);
}

// tvOS outside an HDR output mode composites a PQ tag untone-mapped (see `configureColor`), so
// PQ becomes SDR in-shader for the sRGB-tagged layer. Same curve as pf-client-video's tonemap.glsl and the
// host's gamescope capture: BT.2390 EETF in PQ from a 1000-nit source onto 203-nit white, on
// max(R,G,B) in linear BT.709, then the sRGB OETF.
static inline float pqEotf(float e) {
    float p = pow(max(e, 0.0), 1.0 / 78.84375);
    return pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125);
}

static inline float pqOetf(float y) {
    float p = pow(clamp(y, 0.0, 1.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}

// BT.2390 EETF on luminance `l` (linear, 1.0 = 10 000 nits): content up to `srcNits` rolls off
// onto `dstNits`, applied in PQ. Returns the factor that scales linear RGB.
static inline float eetfScale(float l, float srcNits, float dstNits) {
    if (l <= 0.0 || dstNits >= srcNits) return 1.0;
    float src = pqOetf(srcNits / 10000.0);
    float maxLum = pqOetf(dstNits / 10000.0) / src;
    float ks = 1.5 * maxLum - 0.5;
    float e = min(pqOetf(l) / src, 1.0);
    if (e <= ks) return 1.0;
    float t = (e - ks) / (1.0 - ks);
    float t2 = t * t;
    float t3 = t2 * t;
    e = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks)
        + (-2.0 * t3 + 3.0 * t2) * maxLum;
    return pqEotf(e * src) / l;
}

static inline float3 srgbEotf(float3 e) {
    return select(pow((e + 0.055) / 1.055, 2.4), e / 12.92, e <= 0.04045);
}

static inline float3 srgbOetf(float3 l) {
    return select(1.055 * pow(l, 1.0 / 2.4) - 0.055, 12.92 * l, l <= 0.0031308);
}

static inline float3 pqToSdr(float3 pq) {
    float3 lin = float3(pqEotf(pq.r), pqEotf(pq.g), pqEotf(pq.b));
    lin = max(float3(
        dot(lin, float3( 1.6605, -0.5876, -0.0728)),
        dot(lin, float3(-0.1246,  1.1329, -0.0083)),
        dot(lin, float3(-0.0182, -0.1006,  1.1187))), 0.0);
    const float white = 203.0 / 10000.0;
    lin *= eetfScale(max(lin.r, max(lin.g, lin.b)), 1000.0, 203.0);
    return srgbOetf(saturate(lin / white));
}

// HdrMode.linear: the content's peak and the display's (EDR headroom × 203 nits).
struct HdrTarget { float srcNits; float dstNits; };

// PQ BT.2020 → linear Display P3 with 1.0 = 203 nits, highlights rolled onto the display's peak.
static inline float3 pqToLinearP3(float3 pq, constant HdrTarget& t) {
    float3 lin = float3(pqEotf(pq.r), pqEotf(pq.g), pqEotf(pq.b));
    lin = float3(dot(lin, float3( 1.3435783, -0.2821797, -0.0613986)),
                 dot(lin, float3(-0.0652975,  1.0757879, -0.0104905)),
                 dot(lin, float3( 0.0028218, -0.0195985,  1.0167767)));
    float l = max(max(lin.r, max(lin.g, lin.b)), 0.0);
    return lin * eetfScale(l, t.srcNits, t.dstNits) * (10000.0 / 203.0);
}

fragment float4 pf_frag_hdr_linear(VOut in [[stage_in]],
                                   texture2d<float> lumaTex [[texture(0)]],
                                   texture2d<float> chromaTex [[texture(1)]],
                                   constant CscUniform& csc [[buffer(0)]],
                                   constant HdrTarget& target [[buffer(1)]]) {
    float3 pq = sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc);
    return float4(pqToLinearP3(pq, target), 1.0);
}

fragment float4 pf_frag_hdr_tv(VOut in [[stage_in]],
                               texture2d<float> lumaTex [[texture(0)]],
                               texture2d<float> chromaTex [[texture(1)]],
                               constant CscUniform& csc [[buffer(0)]]) {
    // Y′CbCr → full-range PQ R′G′B′ via the per-frame rows (as pf_frag_hdr), then the tail.
    return float4(pqToSdr(sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc)), 1.0);
}

// PyroWave planar HDR tone-map: three separate R16 planes (P010-style studio codes; the rows
// fold in depth-10 MSB packing) → PQ R′G′B′ → the shared SDR tail. Used when a PQ pyrowave
// stream must land on an 8-bit surface: tvOS without HDR headroom. The passthrough planar
// HDR pipeline reuses pf_frag_planar itself on the HDR drawable (identical math — the
// layer's itur_2100_PQ colour space + EDR metadata do the interpretation).
fragment float4 pf_frag_planar_tm(VOut in [[stage_in]],
                                  texture2d<float> lumaTex [[texture(0)]],
                                  texture2d<float> cbTex [[texture(1)]],
                                  texture2d<float> crTex [[texture(2)]],
                                  constant CscUniform& csc [[buffer(0)]]) {
    float3 pq = samplePlanarRgb(lumaTex, cbTex, crTex, in.luv, in.uv, in.upscale, csc);
    return float4(pqToSdr(pq), 1.0);
}

// PyroWave planar HDR under HdrMode.linear: the planar sample, then pqToLinearP3.
fragment float4 pf_frag_planar_hdr_linear(VOut in [[stage_in]],
                                          texture2d<float> lumaTex [[texture(0)]],
                                          texture2d<float> cbTex [[texture(1)]],
                                          texture2d<float> crTex [[texture(2)]],
                                          constant CscUniform& csc [[buffer(0)]],
                                          constant HdrTarget& target [[buffer(1)]]) {
    float3 pq = samplePlanarRgb(lumaTex, cbTex, crTex, in.luv, in.uv, in.upscale, csc);
    return float4(pqToLinearP3(pq, target), 1.0);
}

// A VR headset's frame (`VrRenderer.convert`) in the codes of the headset's panel. `toPanel` takes
// the picture's linear colours to the panel's. `white` is the code SDR white gets, 1 being the
// panel's top code.
struct Panel { float3x3 toPanel; float white; };

static inline float3 srgbToPanel(float3 srgb, constant Panel& p) {
    return p.white * srgbOetf(saturate(p.toPanel * srgbEotf(srgb)));
}

// A PQ picture whose SDR white is 80 nits. Up to white it gets the codes `srgbToPanel` gives. The
// highlights above roll off onto the top code, spread as the panel answers: light is code^2.2.
static inline float3 pqToPanel(float3 pq, constant Panel& p, constant HdrTarget& t) {
    float3 lin = max(p.toPanel * float3(pqEotf(pq.r), pqEotf(pq.g), pqEotf(pq.b)), 0.0);
    lin *= eetfScale(max(lin.r, max(lin.g, lin.b)), t.srcNits, t.dstNits) * (10000.0 / 80.0);
    return p.white * select(pow(lin, 1.0 / 2.2), srgbOetf(lin), lin <= 1.0);
}

fragment float4 pf_frag_panel(VOut in [[stage_in]],
                              texture2d<float> lumaTex [[texture(0)]],
                              texture2d<float> chromaTex [[texture(1)]],
                              constant CscUniform& csc [[buffer(0)]],
                              constant Panel& panel [[buffer(1)]]) {
    float3 srgb = sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc);
    return float4(srgbToPanel(srgb, panel), 1.0);
}

fragment float4 pf_frag_planar_panel(VOut in [[stage_in]],
                                     texture2d<float> lumaTex [[texture(0)]],
                                     texture2d<float> cbTex [[texture(1)]],
                                     texture2d<float> crTex [[texture(2)]],
                                     constant CscUniform& csc [[buffer(0)]],
                                     constant Panel& panel [[buffer(1)]]) {
    float3 srgb = samplePlanarRgb(lumaTex, cbTex, crTex, in.luv, in.uv, in.upscale, csc);
    return float4(srgbToPanel(srgb, panel), 1.0);
}

fragment float4 pf_frag_pq_panel(VOut in [[stage_in]],
                                 texture2d<float> lumaTex [[texture(0)]],
                                 texture2d<float> chromaTex [[texture(1)]],
                                 constant CscUniform& csc [[buffer(0)]],
                                 constant Panel& panel [[buffer(1)]],
                                 constant HdrTarget& target [[buffer(2)]]) {
    float3 pq = sampleRgb(lumaTex, chromaTex, in.luv, in.uv, in.upscale, csc);
    return float4(pqToPanel(pq, panel, target), 1.0);
}

fragment float4 pf_frag_planar_pq_panel(VOut in [[stage_in]],
                                        texture2d<float> lumaTex [[texture(0)]],
                                        texture2d<float> cbTex [[texture(1)]],
                                        texture2d<float> crTex [[texture(2)]],
                                        constant CscUniform& csc [[buffer(0)]],
                                        constant Panel& panel [[buffer(1)]],
                                        constant HdrTarget& target [[buffer(2)]]) {
    float3 pq = samplePlanarRgb(lumaTex, cbTex, crTex, in.luv, in.uv, in.upscale, csc);
    return float4(pqToPanel(pq, panel, target), 1.0);
}

// Late latch: the pass is encoded at the vend and the pick names the frame through `Latch`,
// an argument buffer written after the encode — the planes as resource IDs, kept resident on
// the queue. A slot below zero discards: that drawable is never presented.
struct Latch {
    UvRects rects; CscUniform csc; HdrTarget target; int slot; int pad0; int pad1; int pad2;
    texture2d<float> luma; texture2d<float> chroma;
};

fragment float4 pf_frag_latched(VOut in [[stage_in]], constant Latch& l [[buffer(0)]]) {
    if (l.slot < 0) discard_fragment();
    return float4(sampleRgb(l.luma, l.chroma, in.luv, in.uv, in.upscale, l.csc), 1.0);
}

fragment float4 pf_frag_hdr_linear_latched(VOut in [[stage_in]], constant Latch& l [[buffer(0)]]) {
    if (l.slot < 0) discard_fragment();
    float3 pq = sampleRgb(l.luma, l.chroma, in.luv, in.uv, in.upscale, l.csc);
    return float4(pqToLinearP3(pq, l.target), 1.0);
}

// 3 sin(px) sin(px/3) / px^2, on one sine: sin(3a) = 3 sin(a) - 4 sin^3(a).
static inline float lanczos3(float x) {
    x = abs(x);
    if (x < 1e-5) return 1.0;
    if (x >= 3.0) return 0.0;
    float px = M_PI_F * x;
    float t = sin(px / 3.0);
    t *= t;
    return 3.0 * t * (3.0 - 4.0 * t) / (px * px);
}

// One axis of the scale for a PQ luma plane larger than its target: Lanczos-3, widened by the
// downscale ratio, on light. Averaged PQ codes darken thin bright lines and ring far above white.
// The x pass decodes each tap to nits, the y pass encodes, and no result leaves its taps' range.
// `gain` and `offset` turn a sample into a PQ signal in 0..1 (`neutralLuma` in Swift).
constant bool FILTER_Y [[function_constant(0)]];
struct LumaAxis { float origin; float step; float gain; float offset; };

kernel void pf_pq_luma(texture2d<float, access::read> src [[texture(0)]],
                       texture2d<float, access::write> dst [[texture(1)]],
                       constant LumaAxis& a [[buffer(0)]],
                       uint2 at [[thread_position_in_grid]]) {
    if (at.x >= dst.get_width() || at.y >= dst.get_height()) return;
    float s = a.origin + (float(FILTER_Y ? at.y : at.x) + 0.5) * a.step;
    // A 10x downscale still fits the 64 taps.
    float stretch = clamp(a.step, 1.0, 10.0);
    float support = 3.0 * stretch;
    int first = int(floor(s - support - 0.5)) + 1;
    int last = min(int(ceil(s + support - 0.5)) - 1, first + 63);
    int edge = int(FILTER_Y ? src.get_height() : src.get_width()) - 1;
    float sum = 0.0, total = 0.0, low = 10000.0, high = 0.0;
    for (int i = first; i <= last; i++) {
        uint tap = uint(clamp(i, 0, edge));
        float v = src.read(FILTER_Y ? uint2(at.x, tap) : uint2(tap, at.y)).r;
        float nits = FILTER_Y ? v : 10000.0 * pqEotf(saturate(v * a.gain + a.offset));
        float w = lanczos3((float(i) + 0.5 - s) / stretch);
        sum += w * nits;
        total += w;
        low = min(low, nits);
        high = max(high, nits);
    }
    float nits = clamp(sum / total, low, high);
    dst.write(FILTER_Y ? (pqOetf(nits / 10000.0) - a.offset) / a.gain : nits, at);
}
"""

public final class MetalVideoPresenter {
    /// The layer the hosting view installs (as a sublayer) and sizes to its bounds.
    public let layer: CAMetalLayer
    /// Each frame's GPU start and end, `CACurrentMediaTime` seconds, on a Metal completion
    /// thread. Read as each frame encodes, so deadline pacing sets it per present on the render
    /// thread.
    var onGPUTime: (@Sendable (_ start: CFTimeInterval, _ end: CFTimeInterval) -> Void)?
    /// When each frame's `present()` goes out, `CACurrentMediaTime` seconds, on a Metal callback
    /// thread. Set like `onGPUTime`.
    var onPresentCall: (@Sendable (_ at: CFTimeInterval) -> Void)?
    /// Luma upscales with one bilinear tap instead of Catmull-Rom's nine. Deadline pacing sets it
    /// once the pass runs over half the refresh (`DeadlinePacer.overBudget`); a 1:1 or
    /// Lanczos-scaled luma takes one tap regardless. RENDER THREAD.
    var oneTapLuma = false
    /// The refresh each present has to fit, for the super-resolution step's budget. Deadline
    /// pacing sets it per present; 0 budgets by the time between frames. RENDER THREAD.
    var refreshPeriod: CFTimeInterval = 0

    private let device: MTLDevice
    private let queue: MTLCommandQueue
    /// SDR (BT.709 8-bit → bgra8) and HDR (BT.2020 PQ 10-bit → `hdrDrawable`) pipelines. Selected per
    /// frame in `render`; the layer is reconfigured to match when the session flips (HDR toggle).
    private let pipelineSDR: MTLRenderPipelineState
    /// `pf_frag` into `sdr10Drawable`: the SDR shader, wider attachment.
    private let pipelineSDR10: MTLRenderPipelineState
    private let pipelineHDR: MTLRenderPipelineState
    /// The in-shader PQ→SDR tone-map (pf_frag_hdr_tv → bgra8): tvOS without display headroom
    /// (see `setDisplayHeadroom`). nil elsewhere.
    private let pipelineHDRToneMap: MTLRenderPipelineState?
    /// PyroWave's 3-plane SDR path (pf_frag_planar → bgra8) — see `renderPlanar`.
    private let pipelinePlanar: MTLRenderPipelineState
    /// `pf_frag_planar` into `sdr10Drawable`: a 10-bit SDR PyroWave stream.
    private let pipelinePlanarSDR10: MTLRenderPipelineState
    /// PyroWave planar HDR passthrough (pf_frag_planar → `hdrDrawable`; the layer's PQ colour
    /// space + EDR interpret the samples) and the planar PQ→SDR tone-map (pf_frag_planar_tm →
    /// bgra8; tvOS without HDR headroom, nil elsewhere).
    private let pipelinePlanarHDR: MTLRenderPipelineState
    private let pipelinePlanarToneMap: MTLRenderPipelineState?
    private let textureCache: CVMetalTextureCache
    /// Apple's Lanczos scaler for SDR luma whenever the render target is smaller than the frame; nil
    /// without MPS or under `PUNKTFUNK_DOWNSCALE=bicubic`, and then the shader's Catmull-Rom scales
    /// PQ and SDR alike. Render-thread confined, like `scaledLuma`, the reused target it writes.
    private lazy var lanczos: MPSImageLanczosScale? = {
        guard ProcessInfo.processInfo.environment["PUNKTFUNK_DOWNSCALE"] != "bicubic",
              MPSSupportsMTLDevice(device)
        else { return nil }
        let kernel = MPSImageLanczosScale(device: device)
        kernel.edgeMode = .clamp
        return kernel
    }()
    private var scaledLuma: MTLTexture?
    /// The image between `scalePQLuma`'s two passes, in nits: the target's width, luma's height.
    private var lumaNits: MTLTexture?
    /// What `upscaling(env:setting:)` chose for this presenter.
    private let upscaling: (superResolution: Bool, metalFX: Bool)

    /// The scalers a growing picture goes through. With the player's `setting` on, both run:
    /// VideoToolbox's super resolution, then MetalFX for the growth it leaves. `env` is
    /// `PUNKTFUNK_UPSCALE` and wins over the setting: `on` is both, `vt` or `metalfx` one alone,
    /// and any other value, `off` included, neither. Internal for tests.
    static func upscaling(env: String?, setting: Bool) -> (superResolution: Bool, metalFX: Bool) {
        let value = env ?? (setting ? "on" : "off")
        return (value == "on" || value == "vt", value == "on" || value == "metalfx")
    }
    #if !targetEnvironment(simulator)
    /// The `SuperResolver`, nil unless switched on and the OS has the scaler. `AnyObject` for
    /// the reason `latchResidency` is.
    private lazy var superResolver: AnyObject? = {
        guard #available(macOS 26, iOS 26, tvOS 26, visionOS 26, *), upscaling.superResolution
        else { return nil }
        return SuperResolver()
    }()
    #endif
    #if canImport(MetalFX)
    /// MetalFX between the colour pass and the drawable while the picture grows
    /// (`upscaleTarget`). nil unless switched on and the device has a scaler.
    private lazy var upscaler: MetalUpscaler? = Self.pipelines.flatMap {
        upscaling.metalFX ? MetalUpscaler(device: device, library: $0.library) : nil
    }
    #endif

    /// The PyroWave Metal decoder records on the presenter's device + queue: one device means
    /// decode, CSC and present share textures with zero interop, and one queue means Metal's
    /// hazard tracking orders a ring-slot rewrite after the render still sampling it.
    var metalDevice: MTLDevice { device }
    var metalQueue: MTLCommandQueue { queue }

    /// Current layer configuration — switched in `configure(hdr:)` when a frame's HDR-ness differs.
    /// Render-thread confined once the pipeline runs (Stage2Pipeline.start's one pre-thread
    /// `configure` call is ordered before the thread starts, so it doesn't race).
    private var hdrActive = false
    /// The SDR layer holds `sdr10Drawable` (a 10-bit session). Switched beside `hdrActive` in
    /// `configure`; not read while `hdrActive`.
    private var tenBitSDRActive = false
    /// Has `configureColor` run even once? `hdrActive` starts `false`, so a session that is SDR from
    /// the first frame matches the initial state and would skip `configure`'s guard: the layer
    /// would keep `make()`'s bare config, which assigns no colour space. Same-state calls after
    /// the first stay no-ops.
    private var didConfigureColor = false
    /// tvOS only: whether HDR frames currently present as PQ PASSTHROUGH (display has HDR headroom
    /// — its own tone-map applies) vs the in-shader tone-map fallback. Render-thread confined;
    /// derived from the staged display headroom at the top of every `render`.
    private var hdrPassthroughActive = false
    /// Last HDR mastering grade received via `setHdrMeta` (the host's 0xCE). Cached so a mid-session
    /// SDR→HDR flip's `configureColor` re-applies the real grade instead of clobbering it back to the
    /// bare reference-white anchor (an out-of-order race otherwise: `setHdrMeta` and the flip both write
    /// `edrMetadata`). Render-thread confined (drained from `pendingHdrMeta` at the top of `render`).
    private var lastHdrMeta: PunktfunkConnection.HdrMeta?
    #if os(visionOS)
    /// The volume's screen: frames draw into its queue in place of the layer. Set before the
    /// render thread starts.
    var curve: CurveTarget?
    #endif
    /// The screen takes the frames: the layer keeps its SDR config, and a 10-bit SDR session
    /// draws 8-bit into the screen's sRGB queue.
    private var onCurve: Bool {
        #if os(visionOS)
        return curve != nil
        #else
        return false
        #endif
    }

    /// Cross-thread staging, all under `stagingLock`: the pump thread parks a fresh 0xCE grade in
    /// `pendingHdrMeta` and the main thread parks the layout-derived drawable pixel size in
    /// `drawableTarget`; the render thread drains both at the top of `render`, so every layer
    /// format/colour mutation stays on the one thread that also calls `nextDrawable()`.
    private let stagingLock = NSLock()
    private var pendingHdrMeta: PunktfunkConnection.HdrMeta?
    private var drawableTarget: CGSize = .zero
    /// The visible part of the frame in texture UV, staged by `setSourceRect`. The unit square
    /// except under Crop to fill (or a few-pixel snap).
    private var sourceRect = CGRect(x: 0, y: 0, width: 1, height: 1)
    /// The display's current EDR headroom (UIScreen.currentEDRHeadroom), pushed from the main
    /// thread: on tvOS by SessionPresenter.layout and the mode-switch observers, on iOS by a
    /// timer. tvOS: > 1 ⇒ the display is composited with HDR headroom, so HDR frames present as
    /// PQ passthrough; otherwise the in-shader tone-map. iOS: the linear HDR shaders roll
    /// highlights onto it (`hdrTarget`). 1 (the default) is the safe start.
    private var stagedDisplayHeadroom: CGFloat = 1.0
    /// tvOS: the box switched into the HDR output mode our display criteria asked for.
    private var stagedHDROutput = false
    /// The most headroom the display could give (`potentialEDRHeadroom`): read out only.
    private var stagedPotentialHeadroom: CGFloat = 0

    /// Deadline pacing's layer handoff. The link thread vends every drawable there and reads the
    /// layer's format, colour space and EDR metadata as it allocates one, so a write from the
    /// render thread can free the metadata mid-vend. After `deferLayerWrites`, `writeLayer` queues
    /// and the link thread applies the queue between vends (`applyLayerWrites`).
    private let layerWriteLock = NSLock()
    private var layerWritesDeferred = false
    private var layerWrites: [(CAMetalLayer) -> Void] = []
    /// The pixel format and drawable size last written or queued. Render-thread confined: the
    /// config the next vend carries, which a queued write has not reached the layer with yet.
    private var layerFormat: MTLPixelFormat = .bgra8Unorm
    private var layerSize: CGSize?

    #if DEBUG
    /// Last logged "decoded→drawable" signature, so the diagnostic logs only on a size/HDR change.
    private var lastSizeSig = ""
    #endif

    struct Pipelines {
        let device: MTLDevice
        /// The compiled `shaderSource`: `VrRenderer` builds its own pipelines from it.
        let library: MTLLibrary
        let sdr, sdr10, hdr: MTLRenderPipelineState
        let hdrToneMap: MTLRenderPipelineState?
        let planar, planarSDR10, planarHDR: MTLRenderPipelineState
        let planarToneMap: MTLRenderPipelineState?
        /// The late-latch twins of `sdr`, `sdr10` and `hdr`; the tone-map variants have none.
        let latchedSDR, latchedSDR10, latchedHDR: MTLRenderPipelineState
        /// `scalePQLuma`'s two passes.
        let pqLumaX, pqLumaY: MTLComputePipelineState
    }

    /// Compiled once per process: the source and its env lever never change, and every session
    /// start, wedge rebuild and monitor move would otherwise recompile on the main thread.
    static let pipelines: Pipelines? = {
        guard let device = MTLCreateSystemDefaultDevice() else { return nil }
        let library: MTLLibrary
        let pipelineSDR: MTLRenderPipelineState
        let pipelineSDR10: MTLRenderPipelineState
        let pipelineHDR: MTLRenderPipelineState
        let pipelineHDRToneMap: MTLRenderPipelineState?
        let pipelinePlanar: MTLRenderPipelineState
        let pipelinePlanarSDR10: MTLRenderPipelineState
        let pipelinePlanarHDR: MTLRenderPipelineState
        let pipelinePlanarToneMap: MTLRenderPipelineState?
        let latchedSDR: MTLRenderPipelineState
        let latchedSDR10: MTLRenderPipelineState
        let latchedHDR: MTLRenderPipelineState
        let pqLumaX: MTLComputePipelineState
        let pqLumaY: MTLComputePipelineState
        do {
            // DEBUG A/B lever: PUNKTFUNK_BILINEAR_LUMA=1 compiles the shader with Catmull-Rom OFF
            // (plain bilinear luma) by prepending a #define ahead of the source. Default (unset) is
            // the normal bicubic path. Read once per process — set it in the environment and
            // relaunch to flip; the log line confirms which path built.
            let bilinearLuma = ProcessInfo.processInfo.environment["PUNKTFUNK_BILINEAR_LUMA"] == "1"
            let source = (bilinearLuma ? "#define PF_BILINEAR_LUMA 1\n" : "") + shaderSource
            if bilinearLuma {
                presenterLog.info("stage2: PUNKTFUNK_BILINEAR_LUMA=1 — Catmull-Rom luma DISABLED (bilinear)")
            }
            library = try device.makeLibrary(source: source, options: nil)
            let vtx = library.makeFunction(name: "pf_vtx")
            let sdr = MTLRenderPipelineDescriptor()
            sdr.vertexFunction = vtx
            sdr.fragmentFunction = library.makeFunction(name: "pf_frag")
            sdr.colorAttachments[0].pixelFormat = .bgra8Unorm
            pipelineSDR = try device.makeRenderPipelineState(descriptor: sdr)
            let sdr10 = MTLRenderPipelineDescriptor()
            sdr10.vertexFunction = vtx
            sdr10.fragmentFunction = library.makeFunction(name: "pf_frag")
            sdr10.colorAttachments[0].pixelFormat = sdr10Drawable
            pipelineSDR10 = try device.makeRenderPipelineState(descriptor: sdr10)
            let hdr = MTLRenderPipelineDescriptor()
            hdr.vertexFunction = vtx
            let linear = HdrMode.current == .linear
            hdr.fragmentFunction = library.makeFunction(
                name: linear ? "pf_frag_hdr_linear" : "pf_frag_hdr")
            hdr.colorAttachments[0].pixelFormat = hdrDrawable
            pipelineHDR = try device.makeRenderPipelineState(descriptor: hdr)
            #if os(tvOS)
            // tvOS carries BOTH HDR pipelines: PQ passthrough when the display is composited
            // with HDR headroom, the in-shader tone-map (→ the 8-bit SDR config) when it isn't.
            // See setDisplayHeadroom / configureColor.
            let tm = MTLRenderPipelineDescriptor()
            tm.vertexFunction = vtx
            tm.fragmentFunction = library.makeFunction(name: "pf_frag_hdr_tv")
            tm.colorAttachments[0].pixelFormat = .bgra8Unorm
            pipelineHDRToneMap = try device.makeRenderPipelineState(descriptor: tm)
            #else
            pipelineHDRToneMap = nil
            #endif
            let planar = MTLRenderPipelineDescriptor()
            planar.vertexFunction = vtx
            planar.fragmentFunction = library.makeFunction(name: "pf_frag_planar")
            planar.colorAttachments[0].pixelFormat = .bgra8Unorm
            pipelinePlanar = try device.makeRenderPipelineState(descriptor: planar)
            planar.colorAttachments[0].pixelFormat = sdr10Drawable
            pipelinePlanarSDR10 = try device.makeRenderPipelineState(descriptor: planar)
            let planarHdr = MTLRenderPipelineDescriptor()
            planarHdr.vertexFunction = vtx
            planarHdr.fragmentFunction = library.makeFunction(
                name: linear ? "pf_frag_planar_hdr_linear" : "pf_frag_planar")
            planarHdr.colorAttachments[0].pixelFormat = hdrDrawable
            pipelinePlanarHDR = try device.makeRenderPipelineState(descriptor: planarHdr)
            #if os(tvOS)
            let planarTm = MTLRenderPipelineDescriptor()
            planarTm.vertexFunction = vtx
            planarTm.fragmentFunction = library.makeFunction(name: "pf_frag_planar_tm")
            planarTm.colorAttachments[0].pixelFormat = .bgra8Unorm
            pipelinePlanarToneMap = try device.makeRenderPipelineState(descriptor: planarTm)
            #else
            pipelinePlanarToneMap = nil
            #endif
            // The latched twins: the pool-indexed fragment on the same three attachments.
            func latched(_ name: String, _ format: MTLPixelFormat) throws -> MTLRenderPipelineState {
                let d = MTLRenderPipelineDescriptor()
                d.vertexFunction = vtx
                d.fragmentFunction = library.makeFunction(name: name)
                d.colorAttachments[0].pixelFormat = format
                return try device.makeRenderPipelineState(descriptor: d)
            }
            latchedSDR = try latched("pf_frag_latched", .bgra8Unorm)
            latchedSDR10 = try latched("pf_frag_latched", sdr10Drawable)
            latchedHDR = try latched(
                linear ? "pf_frag_hdr_linear_latched" : "pf_frag_latched", hdrDrawable)
            func pqLuma(filterY: Bool) throws -> MTLComputePipelineState {
                let values = MTLFunctionConstantValues()
                var filterY = filterY
                values.setConstantValue(&filterY, type: .bool, index: 0)
                return try device.makeComputePipelineState(
                    function: library.makeFunction(name: "pf_pq_luma", constantValues: values))
            }
            pqLumaX = try pqLuma(filterY: false)
            pqLumaY = try pqLuma(filterY: true)
        } catch {
            return nil
        }
        return Pipelines(
            device: device, library: library,
            sdr: pipelineSDR, sdr10: pipelineSDR10, hdr: pipelineHDR,
            hdrToneMap: pipelineHDRToneMap, planar: pipelinePlanar,
            planarSDR10: pipelinePlanarSDR10,
            planarHDR: pipelinePlanarHDR, planarToneMap: pipelinePlanarToneMap,
            latchedSDR: latchedSDR, latchedSDR10: latchedSDR10, latchedHDR: latchedHDR,
            pqLumaX: pqLumaX, pqLumaY: pqLumaY)
    }()

    /// Compiles the shader library and pipelines on the calling thread. Run at launch, off the
    /// main actor, it leaves the first session's `make()` nothing to build.
    public static func warm() { _ = pipelines }

    /// nil if Metal is unavailable (no GPU / a headless CI) or a shader fails to compile — the caller
    /// falls back to stage-1. `upscale` is the player's setting, fixed for this presenter.
    public static func make(upscale: Bool = false) -> MetalVideoPresenter? {
        guard let p = pipelines, let queue = p.device.makeCommandQueue() else { return nil }
        let device = p.device
        var cache: CVMetalTextureCache?
        CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard let textureCache = cache else { return nil }

        let layer = CAMetalLayer()
        layer.device = device
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = true
        layer.isOpaque = true
        #if os(macOS)
        // Off until the render thread decides otherwise (`Stage2Pipeline.displaySync`): on
        // macOS 26 a synced present in a composited window waits for unrelated damage, so
        // presents queue and `nextDrawable()` sleeps.
        layer.displaySyncEnabled = false
        #endif
        // The drawable is rendered at the LAYER's pixel size (set per-frame in `render`), so the
        // shader — not the compositor — performs the decoded→on-screen scale (bicubic luma; the
        // compositor's contentsGravity path is plain bilinear). The gravity stays aspect-fit as a
        // transient fallback: during a live resize the compositor may composite a drawable from
        // the previous layout before the next render catches up.
        layer.contentsGravity = .resizeAspect
        // Three drawables: the render thread's `nextDrawable()` blocks only once all are in
        // flight. Deadline pacing never calls it; `Stage2Pipeline.startDeadlinePresenter`
        // sets the count for its link from `drawableCount(env:)`.
        layer.maximumDrawableCount = 3

        return MetalVideoPresenter(
            device: device, queue: queue, pipelineSDR: p.sdr, pipelineSDR10: p.sdr10,
            pipelineHDR: p.hdr,
            pipelineHDRToneMap: p.hdrToneMap, pipelinePlanar: p.planar,
            pipelinePlanarSDR10: p.planarSDR10,
            pipelinePlanarHDR: p.planarHDR, pipelinePlanarToneMap: p.planarToneMap,
            textureCache: textureCache, layer: layer,
            upscaling: upscaling(
                env: ProcessInfo.processInfo.environment["PUNKTFUNK_UPSCALE"], setting: upscale))
    }

    private init(
        device: MTLDevice, queue: MTLCommandQueue, pipelineSDR: MTLRenderPipelineState,
        pipelineSDR10: MTLRenderPipelineState,
        pipelineHDR: MTLRenderPipelineState, pipelineHDRToneMap: MTLRenderPipelineState?,
        pipelinePlanar: MTLRenderPipelineState,
        pipelinePlanarSDR10: MTLRenderPipelineState,
        pipelinePlanarHDR: MTLRenderPipelineState,
        pipelinePlanarToneMap: MTLRenderPipelineState?,
        textureCache: CVMetalTextureCache, layer: CAMetalLayer,
        upscaling: (superResolution: Bool, metalFX: Bool)
    ) {
        self.device = device
        self.queue = queue
        self.pipelineSDR = pipelineSDR
        self.pipelineSDR10 = pipelineSDR10
        self.pipelineHDR = pipelineHDR
        self.pipelineHDRToneMap = pipelineHDRToneMap
        self.pipelinePlanar = pipelinePlanar
        self.pipelinePlanarSDR10 = pipelinePlanarSDR10
        self.pipelinePlanarHDR = pipelinePlanarHDR
        self.pipelinePlanarToneMap = pipelinePlanarToneMap
        self.textureCache = textureCache
        self.layer = layer
        self.upscaling = upscaling
    }

    /// Configure the layer + active pipeline for an SDR or HDR session. Called once at session start
    /// (main, before the render thread exists) and again per-frame from `render` on the RENDER THREAD
    /// (idempotent — the guard makes a same-state call a no-op), so a mid-session HDR toggle (the host
    /// re-inits its encoder; the decoded frame's HDR flag flips) reconfigures here automatically. HDR uses
    /// `hdrDrawable`, with the BT.2020 PQ colour space + EDR (a 203-nit reference-white anchor) under
    /// `HdrMode.pq` and extended-linear Display P3 without metadata under `.linear`;
    /// SDR uses the sRGB-tagged 8-bit drawable, or `sdr10Drawable` when `tenBitSDR` (a 10-bit
    /// session — HDR outranks it, an HDR frame never lands on the SDR-10 drawable).
    public func configure(hdr: Bool, tenBitSDR: Bool = false) {
        let wide = tenBitSDR && !hdr && !onCurve
        #if os(tvOS)
        // Reconfigure on an HDR flip AND on a passthrough↔tone-map flip. Passthrough needs the
        // box in an HDR output mode: the switch our criteria asked for landed (`setHDROutput`),
        // or the screen reports headroom above 1.
        stagingLock.lock()
        let headroom = stagedDisplayHeadroom
        let hdrOutput = stagedHDROutput
        stagingLock.unlock()
        let passthrough = headroom > 1.0 || hdrOutput
        guard !didConfigureColor || hdr != hdrActive || wide != tenBitSDRActive
            || (hdr && passthrough != hdrPassthroughActive)
        else { return }
        hdrActive = hdr
        tenBitSDRActive = wide
        hdrPassthroughActive = passthrough
        if hdr {
            presenterLog.info(
                "tvOS HDR \(passthrough ? "passthrough" : "tone-map") headroom=\(headroom, format: .fixed(precision: 2)) hdrOutput=\(hdrOutput) drawable=\(hdrDrawable == .rgba16Float ? "rgba16Float" : "bgr10a2Unorm")")
        }
        #else
        guard !didConfigureColor || hdr != hdrActive || wide != tenBitSDRActive else { return }
        hdrActive = hdr
        tenBitSDRActive = wide
        #endif
        didConfigureColor = true
        configureColor(hdr: hdr && !onCurve, tenBitSDR: wide)
    }

    /// Park the display's current EDR headroom (a MAIN-thread `UIScreen` read, pushed by
    /// SessionPresenter). tvOS: > 1 flips HDR frames to PQ passthrough, ≤ 1 keeps the in-shader
    /// tone-map. iOS: the linear HDR shaders roll highlights onto it. Applied on the next frame.
    /// `potential` is only read out.
    public func setDisplayHeadroom(_ headroom: CGFloat, potential: CGFloat) {
        stagingLock.lock()
        stagedDisplayHeadroom = headroom
        stagedPotentialHeadroom = potential
        stagingLock.unlock()
    }

    /// tvOS: whether the HDMI output is in the HDR mode our display criteria asked for — the
    /// AVDisplayManager switch landed, pushed from the main thread. Applied on the next frame.
    public func setHDROutput(_ on: Bool) {
        stagingLock.lock()
        stagedHDROutput = on
        stagingLock.unlock()
    }

    /// The headroom last parked, current and potential, and the tvOS HDR output flag, for the
    /// deadline window line.
    var stagedHeadroom: (current: CGFloat, potential: CGFloat, hdrOutput: Bool) {
        stagingLock.lock()
        defer { stagingLock.unlock() }
        return (stagedDisplayHeadroom, stagedPotentialHeadroom, stagedHDROutput)
    }

    /// Set the layer's pixel format + colour config for SDR or HDR through `writeLayer`, on
    /// `configure`'s thread. EDR is requested on macOS + iOS. The tvOS 27.0 SDK lacks
    /// `wantsExtendedDynamicRangeContent`, `edrMetadata` and `CAEDRMetadata`; it has
    /// `CALayer.toneMapMode` from tvOS 18, which this presenter does not set. A bare PQ
    /// colour-space tag composites untone-mapped into an SDR output, so without an HDR output
    /// tvOS tone-maps PQ→SDR in the shader (pf_frag_hdr_tv) and keeps the SDR layer config.
    private func configureColor(hdr: Bool, tenBitSDR: Bool) {
        if hdr {
            #if os(tvOS)
            // With HDR headroom (the session's AVDisplayManager request landed) PQ passes through
            // and the TV tone-maps. Without it PQ would composite blown out, so pf_frag_hdr_tv
            // tone-maps to BT.709 and the layer carries the SDR tag.
            let passthrough = hdrPassthroughActive
            let format: MTLPixelFormat = passthrough ? hdrDrawable : .bgra8Unorm
            let space = passthrough ? CGColorSpace(name: CGColorSpace.itur_2100_PQ) : sdrColorspace
            layerFormat = format
            writeLayer {
                $0.pixelFormat = format
                $0.colorspace = space
            }
            #else
            // PQ: anchor reference white with the real grade if one already arrived (0xCE before
            // the flip), else the bare 203-nit anchor; without it the PQ signal is too bright.
            // Linear carries no metadata: the shader already tone-mapped (see HdrMode).
            let edr = HdrMode.current == .pq ? makeEDR(lastHdrMeta) : nil
            let space = HdrMode.current == .linear
                ? CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)
                : CGColorSpace(name: CGColorSpace.itur_2100_PQ)
            layerFormat = hdrDrawable
            writeLayer {
                $0.pixelFormat = hdrDrawable
                $0.colorspace = space
                $0.wantsExtendedDynamicRangeContent = true
                $0.edrMetadata = edr
            }
            #endif
        } else {
            // SDR: gamma-encoded BT.709 [0,1], tagged so CoreAnimation colour-matches it into
            // the output rather than drawing it in the panel's native space (see sdrColorspace;
            // PUNKTFUNK_SDR_COLORSPACE=none restores untagged). A 10-bit session takes the
            // 10-bit drawable so the decode's depth reaches the panel.
            let format = tenBitSDR ? sdr10Drawable : .bgra8Unorm
            layerFormat = format
            writeLayer {
                $0.pixelFormat = format
                $0.colorspace = sdrColorspace
                #if !os(tvOS)
                $0.wantsExtendedDynamicRangeContent = false
                $0.edrMetadata = nil
                #endif
            }
        }
    }

    /// Apply `write` to the layer now, or queue it for the link thread once `deferLayerWrites`
    /// ran. Queued writes apply in order.
    private func writeLayer(_ write: @escaping (CAMetalLayer) -> Void) {
        layerWriteLock.lock()
        defer { layerWriteLock.unlock() }
        if layerWritesDeferred { layerWrites.append(write) } else { write(layer) }
    }

    /// Deadline pacing, RENDER THREAD, before the link starts: every later layer write queues
    /// for `applyLayerWrites`. The layer already carries the first frame's config.
    func deferLayerWrites() {
        layerWriteLock.lock()
        layerWritesDeferred = true
        layerWriteLock.unlock()
    }

    /// Deadline pacing, LINK THREAD, once per update: apply the queued writes. The update's
    /// drawable is already vended, so they reach the next vend and never race one. Applied
    /// under the lock: a retired link thread that outlives its join still runs this, and its
    /// batch must not land after a newer one.
    func applyLayerWrites() {
        layerWriteLock.lock()
        defer { layerWriteLock.unlock() }
        for write in layerWrites { write(layer) }
        layerWrites.removeAll()
    }

    /// Size the next drawable. Compared against the last requested size, not the layer's: a
    /// queued write has not reached the layer yet.
    private func sizeLayer(_ size: CGSize) {
        guard layerSize != size else { return }
        layerSize = size
        writeLayer { $0.drawableSize = size }
    }

    /// The `HdrTarget` the linear HDR shaders roll highlights with: the grade's peak (MaxCLL,
    /// else mastering max, else 1000 nits) onto the display's (headroom × reference white). No
    /// staged headroom means no roll-off. RENDER THREAD (`lastHdrMeta` is its own).
    private func hdrTarget() -> HdrTargetUniform {
        stagingLock.lock()
        let headroom = stagedDisplayHeadroom
        stagingLock.unlock()
        var src: Float = 1000
        if let meta = lastHdrMeta {
            if meta.maxCLL > 0 {
                src = Float(meta.maxCLL)
            } else if meta.maxMasteringLuminance > 0 {
                src = Float(meta.maxMasteringLuminance) / 10_000
            }
        }
        let dst = headroom > 1 ? Float(headroom) * hdrReferenceWhiteNits : .greatestFiniteMagnitude
        return HdrTargetUniform(srcNits: max(src, 400), dstNits: dst)
    }

    #if !os(tvOS)
    private func makeEDR(_ meta: PunktfunkConnection.HdrMeta?) -> CAEDRMetadata {
        CAEDRMetadata.hdr10(
            displayInfo: meta?.masteringDisplayColorVolume(),
            contentInfo: meta?.contentLightLevelInfo(),
            opticalOutputScale: hdrReferenceWhiteNits)
    }
    #endif

    /// Update the HDR mastering metadata (drained from the host's 0xCE datagram) to refine the system
    /// tone-map from the real grade. Called from the PUMP thread — the grade is only PARKED here (lock-
    /// guarded); the render thread applies it at the top of the next `render`, keeping every layer
    /// colour mutation on the one thread that also vends drawables.
    public func setHdrMeta(_ meta: PunktfunkConnection.HdrMeta) {
        stagingLock.lock()
        pendingHdrMeta = meta
        stagingLock.unlock()
    }

    /// Park the drawable pixel size the shader should render at: the metal layer's laid-out frame ×
    /// contentsScale, both owned by the MAIN thread (SessionPresenter.layout pushes it on every layout/
    /// backing change). The render thread reads this instead of the layer's geometry so it never
    /// touches main-owned CALayer state. Zero until the first layout → `render` falls back to the
    /// decoded frame size.
    public func setDrawableTarget(_ size: CGSize) {
        stagingLock.lock()
        drawableTarget = size
        stagingLock.unlock()
    }

    /// Park the visible part of the frame (texture UV, top-left origin) the drawable shows —
    /// SessionPresenter.layout's placement. MAIN thread; drained per present.
    public func setSourceRect(_ rect: CGRect) {
        stagingLock.lock()
        sourceRect = rect
        stagingLock.unlock()
    }

    /// Drain the staged HDR grade and apply it through `writeLayer`. RENDER THREAD (or
    /// `reconcileLayer`'s caller): idempotent, so every present path can call it and the first
    /// one to run wins. Every path must — a stream whose path skipped it tone-maps against the
    /// bare reference-white anchor with no mastering volume for the whole session. The host
    /// repeats the grade on every keyframe (every PyroWave frame); an unchanged one leaves the
    /// layer alone.
    private func applyStagedHdrMeta() {
        stagingLock.lock()
        let newHdrMeta = pendingHdrMeta
        pendingHdrMeta = nil
        stagingLock.unlock()
        guard let newHdrMeta, newHdrMeta != lastHdrMeta else { return }
        lastHdrMeta = newHdrMeta
        // tvOS has no edrMetadata — the cached grade still matters for a later flip's
        // configureColor. macOS/iOS refine the live tone-map now.
        #if !os(tvOS)
        if hdrActive, HdrMode.current == .pq {
            let edr = makeEDR(newHdrMeta)
            writeLayer { $0.edrMetadata = edr }
        }
        #endif
    }

    /// A 10-bit decode (P010 / `x444`, either range) — the buffer's own word, not the session's.
    static func tenBitBuffer(_ buffer: CVPixelBuffer) -> Bool {
        let pf = CVPixelBufferGetPixelFormatType(buffer)
        return pf == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
            || pf == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange
            || pf == kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange
            || pf == kCVPixelFormatType_444YpCbCr10BiPlanarFullRange
    }

    // MARK: Late latch

    /// `PUNKTFUNK_LATE_LATCH=0` encodes every pass at the pick: the A/B lever.
    static let lateLatchEnabled =
        ProcessInfo.processInfo.environment["PUNKTFUNK_LATE_LATCH"] != "0"
    /// Parked passes queue apart from `queue`: one waiting on its event would hold the
    /// wavelet decoder's work behind it.
    private lazy var latchQueue: MTLCommandQueue? = device.makeCommandQueue()
    private lazy var latchEvent: MTLSharedEvent? = device.makeSharedEvent()
    private var latchValue: UInt64 = 0
    /// The value of the newest parked pass the GPU has finished, raised by its completed
    /// handler. A queued pass reads its uniform and its planes only when it runs, so neither is
    /// reused or made non-resident before this reaches the pass.
    private let latchDone = OSAllocatedUnfairLock(initialState: UInt64(0))
    /// Uniforms in rotation, three unless an allocation failed: `park` rotates over the ones
    /// that exist, and takes one only once its last pass has run.
    private lazy var latchUniforms: [MTLBuffer] = (0..<3).compactMap { _ in
        device.makeBuffer(length: MemoryLayout<LatchUniform>.stride, options: .storageModeShared)
    }

    /// Whether pass `value` may take its uniform. The buffer last served pass `value - slots`:
    /// still queued, that pass would run on this one's uniform.
    static func latchUniformFree(value: UInt64, done: UInt64, slots: Int) -> Bool {
        slots > 0 && value <= done + UInt64(slots)
    }
    /// The planes a latch names reach the GPU by resource ID, so they must be resident on the
    /// latch queue: this set holds every surface `latchTextures` wrapped. nil before iOS 18,
    /// tvOS 18 or macOS 15, or without Metal 3 — no latching there. Typed `AnyObject` because a
    /// stored property cannot be conditionally available; the readers cast under the same check.
    private lazy var latchResidency: AnyObject? = {
        guard #available(iOS 18, tvOS 18, macOS 15, *),
              device.supportsFamily(.metal3), let queue = latchQueue
        else { return nil }
        let desc = MTLResidencySetDescriptor()
        desc.initialCapacity = 64
        guard let set = try? device.makeResidencySet(descriptor: desc) else { return nil }
        queue.addResidencySet(set)
        return set
    }()
    /// Decoded surfaces as textures, made on the surface (not through the texture cache, so
    /// the pool can reuse a buffer), keyed by surface ID and checked against the surface
    /// itself: the pool allocates freely, so an ID can come back on a new surface. An entry
    /// keeps its surface's memory alive, 50 MB at 4K 4:4:4, so one the pool stopped cycling
    /// must leave: 120 calls is two seconds at 60 Hz, and a live one comes round in a dozen.
    private var latchCache = RecentCache<IOSurfaceID, LatchedSurface>(capacity: 48, idle: 120)
    private var latchTenBit = false
    /// The other depth's surfaces after a depth flip. They stay resident until `latchDone`
    /// reaches `latchRetiredAt`: the passes parked before the flip name them.
    private var latchRetired: [LatchedSurface] = []
    private var latchRetiredAt: UInt64 = 0
    /// The last wrapped surface's luma size and pixel format, for the park's scaling checks.
    private var latchLumaSize: CGSize?
    private var latchFormat: OSType = 0

    /// The planes of `pixelBuffer` as resident textures, wrapped on first sight. nil when the
    /// device cannot latch or the surface cannot be wrapped. RENDER THREAD.
    private func latchTextures(
        for pixelBuffer: CVPixelBuffer, tenBit: Bool
    ) -> (luma: MTLTexture, chroma: MTLTexture)? {
        guard #available(iOS 18, tvOS 18, macOS 15, *),
              let residency = latchResidency as? MTLResidencySet,
              let surface = CVPixelBufferGetIOSurface(pixelBuffer)?.takeUnretainedValue()
        else { return nil }
        let id = IOSurfaceGetID(surface)
        func release(_ gone: [LatchedSurface]) {
            for entry in gone {
                residency.removeAllocation(entry.luma)
                residency.removeAllocation(entry.chroma)
            }
        }
        if latchTenBit != tenBit {
            latchRetired += latchCache.removeAll()
            latchRetiredAt = latchValue
            latchTenBit = tenBit
        }
        var released = false
        if !latchRetired.isEmpty, latchDone.withLock({ $0 }) >= latchRetiredAt {
            release(latchRetired)
            latchRetired.removeAll()
            released = true
        }
        let hit = latchCache.touch(id)
        let idle = latchCache.sweep()
        release(idle)
        released = released || !idle.isEmpty
        if let hit, hit.surface === surface {
            if released { residency.commit() }
            return (hit.luma, hit.chroma)
        }
        func plane(_ i: Int, _ format: MTLPixelFormat) -> MTLTexture? {
            let desc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: format, width: CVPixelBufferGetWidthOfPlane(pixelBuffer, i),
                height: CVPixelBufferGetHeightOfPlane(pixelBuffer, i), mipmapped: false)
            desc.usage = .shaderRead
            return device.makeTexture(descriptor: desc, iosurface: surface, plane: i)
        }
        guard let luma = plane(0, tenBit ? .r16Unorm : .r8Unorm),
              let chroma = plane(1, tenBit ? .rg16Unorm : .rg8Unorm)
        else {
            if released { residency.commit() }
            return nil
        }
        release(latchCache.insert(
            LatchedSurface(surface: surface, luma: luma, chroma: chroma), for: id))
        residency.addAllocation(luma)
        residency.addAllocation(chroma)
        residency.commit()
        latchLumaSize = CGSize(width: luma.width, height: luma.height)
        latchFormat = CVPixelBufferGetPixelFormatType(pixelBuffer)
        if presentDebug { print("pf-latch surface \(id) wrapped (\(latchCache.count) live)") }
        return (luma, chroma)
    }

    /// Encode the deadline path's pass for `drawable` now and park it on the GPU behind the
    /// event; `latch` names its frame at the pick. nil when the pass cannot park — no frame
    /// wrapped yet, the drawable's format lags the layer, a smaller target wants the Lanczos
    /// pass, a larger one the upscaler or super resolution, or the pipeline has no latched twin —
    /// and the pick encodes as before. The pass starts as a skip, so a signal that passes it over
    /// runs it as a discard. RENDER THREAD.
    func park(_ drawable: CAMetalDrawable) -> ParkedPass? {
        guard Self.lateLatchEnabled, !onCurve, latchResidency != nil,
              drawable.texture.pixelFormat == layerFormat,
              let queue = latchQueue, let event = latchEvent, let pipelines = Self.pipelines,
              let lumaSize = latchLumaSize,
              lanczos == nil || visibleLuma(size: lumaSize, target: drawable.texture).fits,
              !upscales(lumaSize: lumaSize, target: drawable.texture),
              superResolution(format: latchFormat, size: lumaSize, target: drawable.texture) == nil
        else { return nil }
        let pipeline: MTLRenderPipelineState?
        #if os(tvOS)
        pipeline = hdrActive
            ? (hdrPassthroughActive ? pipelines.latchedHDR : nil)
            : (tenBitSDRActive ? pipelines.latchedSDR10 : pipelines.latchedSDR)
        #else
        pipeline = hdrActive
            ? pipelines.latchedHDR : (tenBitSDRActive ? pipelines.latchedSDR10 : pipelines.latchedSDR)
        #endif
        let uniforms = latchUniforms
        let value = latchValue + 1
        let done = latchDone
        guard let pipeline,
              Self.latchUniformFree(
                  value: value, done: done.withLock({ $0 }), slots: uniforms.count),
              let commandBuffer = queue.makeCommandBuffer()
        else { return nil }
        let uniform = uniforms[Int(value % UInt64(uniforms.count))]
        uniform.contents().storeBytes(of: Int32(-1), toByteOffset: LatchUniform.slotOffset, as: Int32.self)
        commandBuffer.encodeWaitForEvent(event, value: value)
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = drawable.texture
        pass.colorAttachments[0].loadAction = .dontCare
        // A skipped pass still stores its untouched tile; a store the pick could cancel would
        // save that write.
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else { return nil }
        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBuffer(uniform, offset: 0, index: 0)
        encoder.setFragmentBuffer(uniform, offset: 0, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
        latchValue = value
        let parked = ParkedPass(
            drawable: drawable, value: value, uniform: uniform, hdr: hdrActive,
            tenBit: latchTenBit)
        // The present goes out as the GPU schedules the pass, not from the pick: presented
        // earlier, the drawable has no pending write yet and CoreAnimation shows what it held.
        commandBuffer.addScheduledHandler { _ in
            parked.lock.lock()
            let presents = parked.presents, onPresent = parked.onPresent
            parked.lock.unlock()
            guard presents else { return }
            onPresent?(CACurrentMediaTime())
            parked.drawable.present()
        }
        commandBuffer.addCompletedHandler { cb in
            done.withLock { $0 = max($0, value) }
            Self.noteUnfinished(cb, "parked")
            parked.lock.lock()
            let onGPU = parked.onGPU, signalAt = parked.signalAt
            parked.keep.removeAll()
            parked.lock.unlock()
            if let onGPU, cb.gpuEndTime > signalAt {
                onGPU(max(cb.gpuStartTime, signalAt), cb.gpuEndTime)
            }
        }
        commandBuffer.commit()
        return parked
    }

    /// At the pick: name the frame a parked pass samples, release it and let it present.
    /// false when the pass cannot show this frame — its kind differs from the park's, or the
    /// surface cannot be wrapped — then the pass is skipped and the caller re-rings the frame.
    /// The GPU time reported runs from the signal. RENDER THREAD.
    func latch(
        _ parked: ParkedPass, _ pixelBuffer: CVPixelBuffer, isHDR: Bool,
        onPresented: ((Int64?) -> Void)?
    ) -> Bool {
        let tenBit = Self.tenBitBuffer(pixelBuffer)
        configure(hdr: isHDR, tenBitSDR: tenBit)
        applyStagedHdrMeta()
        guard parked.hdr == isHDR, parked.tenBit == tenBit, hdrActive == isHDR,
              let planes = latchTextures(for: pixelBuffer, tenBit: tenBit)
        else {
            skip(parked)
            return false
        }
        var uniform = LatchUniform(
            rects: visibleLuma(size: CGSize(width: planes.luma.width, height: planes.luma.height),
                               target: parked.drawable.texture).rects,
            csc: CscRows.rows(CscRows.signal(of: pixelBuffer), depth: tenBit ? 10 : 8, msbPacked: tenBit),
            target: hdrTarget(), slot: 0,
            luma: planes.luma.gpuResourceID, chroma: planes.chroma.gpuResourceID)
        parked.uniform.contents().copyMemory(from: &uniform, byteCount: MemoryLayout<LatchUniform>.stride)
        #if targetEnvironment(simulator)
        onPresented?(nil)
        #else
        if let onPresented {
            parked.drawable.addPresentedHandler { d in
                onPresented(
                    d.presentedTime > 0
                        ? Stage2Pipeline.realtimeNs(forDisplayLinkTimestamp: d.presentedTime) : nil)
            }
        }
        #endif
        parked.lock.lock()
        parked.keep = [pixelBuffer, planes.luma, planes.chroma]
        parked.onGPU = onGPUTime
        parked.onPresent = onPresentCall
        parked.presents = true
        parked.signalAt = CACurrentMediaTime()
        parked.lock.unlock()
        latchEvent?.signaledValue = parked.value
        return true
    }

    /// Release a parked pass without a frame: it runs as a discard and its drawable goes back
    /// to the pool unpresented. RENDER THREAD.
    func skip(_ parked: ParkedPass) {
        guard let latchEvent, latchEvent.signaledValue < parked.value else { return }
        latchEvent.signaledValue = parked.value
    }

    /// Release every parked pass: the render thread's exit.
    func flushParked() {
        guard let latchEvent, latchEvent.signaledValue < latchValue else { return }
        latchEvent.signaledValue = latchValue
    }

    /// Deadline pacing, RENDER THREAD, on every frame arrival: bring the layer's size and colour
    /// config in line with the frame before a drawable exists. The link vends from the layer's
    /// current config, and the layer starts at `drawableSize` 0×0, where every vend fails
    /// allocation — so the first frame's reconcile is what lets the first vend succeed. Drains
    /// the same staging as the render path; both are idempotent about it.
    func reconcileLayer(decodedSize: CGSize, isHDR: Bool, tenBitSDR: Bool = false) {
        stagingLock.lock()
        let targetFromLayout = drawableTarget
        stagingLock.unlock()
        configure(hdr: isHDR, tenBitSDR: tenBitSDR)
        applyStagedHdrMeta()
        sizeLayer(
            (targetFromLayout.width > 0 && targetFromLayout.height > 0)
                ? targetFromLayout : decodedSize)
    }

    /// Draw one decoded frame to the next drawable and present it. RENDER THREAD;
    /// `nextDrawable()` may block, so it never runs on main. `isHDR` selects and reconciles the
    /// HDR/SDR layer path. Returns false when no drawable or texture is available or Metal fails.
    ///
    /// `onPresented` fires on a Metal callback with the drawable's CLOCK_REALTIME on-glass stamp,
    /// or nil when the system drops it. `presentAtMediaTime` schedules an absolute display-link
    /// target; nil presents when the GPU finishes. `into` supplies a CAMetalDisplayLink drawable
    /// for deadline pacing instead of calling `nextDrawable()`.
    @discardableResult
    public func render(
        _ pixelBuffer: CVPixelBuffer, isHDR: Bool = false,
        presentAtMediaTime: CFTimeInterval? = nil,
        into drawable: CAMetalDrawable? = nil,
        onPresented: ((Int64?) -> Void)? = nil
    ) -> Bool {
        // Drain the cross-thread staging (see `stagingLock`): the layout-derived drawable size and
        // any freshly-arrived HDR grade, both applied from this thread.
        stagingLock.lock()
        let targetFromLayout = drawableTarget
        stagingLock.unlock()

        // P010/x444 store 10-bit luma/chroma in 16-bit samples → R16/RG16; NV12/444v is 8-bit → R8/RG8.
        // Derived from the actual decoded buffer so a 4:4:4 (full chroma plane) frame just works.
        let tenBit = Self.tenBitBuffer(pixelBuffer)
        // Reconcile the layer with the decoded frame's HDR-ness and depth (a mid-session SDR↔HDR
        // flip, and the 10-bit SDR drawable).
        configure(hdr: isHDR, tenBitSDR: tenBit)
        applyStagedHdrMeta()
        // The frame's Y′CbCr→RGB rows, from its ACTUAL signaling (buffer attachments + pixel
        // format) — a BT.601-signaled stream gets 601 coefficients, full-range gets full-range
        // expansion; recomputed per frame because the host can flip colour in-band (SDR↔HDR).
        var csc = CscRows.rows(
            CscRows.signal(of: pixelBuffer), depth: tenBit ? 10 : 8, msbPacked: tenBit)
        var target = hdrTarget()
        guard let luma = Self.makeTexture(
                pixelBuffer, plane: 0, format: tenBit ? .r16Unorm : .r8Unorm, cache: textureCache),
              let chroma = Self.makeTexture(
                pixelBuffer, plane: 1, format: tenBit ? .rg16Unorm : .rg8Unorm, cache: textureCache),
              let lumaTexture = CVMetalTextureGetTexture(luma)
        else { return false }
        // The cache holds a reference to every IOSurface it has wrapped until asked not to, which
        // pins the decoder pool's buffers — including the previous mode's full-size ones across a
        // mid-stream resize. The two textures above are retained locally, so flushing now only
        // drops what nothing is using.
        CVMetalTextureCacheFlush(textureCache, 0)
        // Warm the latch: the first park needs a plane size, and a wrapped surface saves the
        // pick the wrap. Only where a link vends the drawable: no other pacing parks, and a
        // wrapped surface holds its memory past the decoder pool.
        if Self.lateLatchEnabled, drawable != nil {
            _ = latchTextures(for: pixelBuffer, tenBit: tenBit)
        }

        #if os(tvOS)
        // HDR splits by the display's headroom (kept in step with the layer by `configure` above):
        // PQ passthrough into an HDR-composited display, the tone-map shader otherwise.
        let hdrPipeline = hdrPassthroughActive ? pipelineHDR : (pipelineHDRToneMap ?? pipelineHDR)
        let pipeline = hdrActive ? hdrPipeline : (tenBitSDRActive ? pipelineSDR10 : pipelineSDR)
        #else
        let pipeline = hdrActive ? pipelineHDR : (tenBitSDRActive ? pipelineSDR10 : pipelineSDR)
        #endif
        let decodedSize = CGSize(
            width: CVPixelBufferGetWidth(pixelBuffer), height: CVPixelBufferGetHeight(pixelBuffer))
        return encodePresent(
            decodedSize: decodedSize, targetFromLayout: targetFromLayout, pipeline: pipeline,
            presentAtMediaTime: presentAtMediaTime, providedDrawable: drawable,
            onPresented: onPresented, luma: lumaTexture, csc: csc, source: pixelBuffer,
            // Hold the CVMetalTextures + source pixel buffer (its IOSurface) alive until the GPU
            // finishes sampling — releasing them at scope exit could free the backing mid-read.
            keepAlive: [luma, chroma, pixelBuffer]
        ) { encoder in
            encoder.setFragmentTexture(CVMetalTextureGetTexture(chroma), index: 1)
            encoder.setFragmentBytes(&csc, length: MemoryLayout<CscUniform>.stride, index: 0)
            encoder.setFragmentBytes(&target, length: MemoryLayout<HdrTargetUniform>.stride, index: 1)
        }
    }

    /// Draw one PyroWave planar frame (three planes off the Metal wavelet decoder) and present
    /// it. RENDER THREAD, same contract as `render`. The layer follows the planes: PQ takes
    /// the HDR config, 10-bit SDR the 10-bit drawable, 8-bit the plain one. The CSC rows arrive
    /// precomputed from the stream's own sequence-header signaling (no CVPixelBuffer to inspect).
    @discardableResult
    func renderPlanar(
        _ planes: WaveletPlanes,
        presentAtMediaTime: CFTimeInterval? = nil,
        into drawable: CAMetalDrawable? = nil,
        onPresented: ((Int64?) -> Void)? = nil
    ) -> Bool {
        stagingLock.lock()
        let targetFromLayout = drawableTarget
        stagingLock.unlock()
        // A PQ (HDR) pyrowave stream drives the same layer/EDR machinery as the biplanar path.
        configure(hdr: planes.pq, tenBitSDR: planes.tenBitSDR)
        applyStagedHdrMeta()
        var csc = planes.csc
        var target = hdrTarget()
        // PQ passthrough needs the HDR drawable. On tvOS without display headroom the drawable
        // stays 8-bit, so a PQ frame tone-maps in-shader (the pipeline must match the
        // drawable's pixel format).
        #if os(tvOS)
        let planarPassthrough = hdrActive && hdrPassthroughActive
        #else
        let planarPassthrough = hdrActive
        #endif
        let planarPipeline: MTLRenderPipelineState =
            planes.pq
                ? (planarPassthrough ? pipelinePlanarHDR : (pipelinePlanarToneMap ?? pipelinePlanarHDR))
                : (tenBitSDRActive ? pipelinePlanarSDR10 : pipelinePlanar)
        return encodePresent(
            decodedSize: CGSize(width: planes.width, height: planes.height),
            targetFromLayout: targetFromLayout, pipeline: planarPipeline,
            presentAtMediaTime: presentAtMediaTime, providedDrawable: drawable,
            onPresented: onPresented, luma: planes.y, csc: csc,
            // The ring textures stay valid by ring depth; retaining them here also pins the
            // slot's set until the sample completes (mirrors the biplanar keep-alive).
            keepAlive: [planes.y, planes.cb, planes.cr]
        ) { encoder in
            encoder.setFragmentTexture(planes.cb, index: 1)
            encoder.setFragmentTexture(planes.cr, index: 2)
            encoder.setFragmentBytes(&csc, length: MemoryLayout<CscUniform>.stride, index: 0)
            encoder.setFragmentBytes(&target, length: MemoryLayout<HdrTargetUniform>.stride, index: 1)
        }
    }

    /// The shared present tail of `render`/`renderPlanar`: size the drawable, encode one
    /// fullscreen triangle with `pipeline` (`luma` through `lumaForTarget` at index 0, `bind` the
    /// rest), schedule the present and the on-glass callback. `csc` is the frame's rows, which
    /// `bind` hands the shader as well. A biplanar `source` goes through
    /// super resolution first where that applies, and its result's planes are drawn instead.
    /// While the upscaler applies, the triangle draws into its input and the scaler fills the
    /// drawable.
    ///
    /// `providedDrawable` (deadline pacing) is the CAMetalDisplayLink-vended drawable to render
    /// into instead of `nextDrawable()`. It was vended against the layer's config at vend time,
    /// so after a mid-session reconfigure (HDR flip) its pixel format can lag `layerFormat`, the
    /// pipeline's attachment format — encoding would be a Metal validation failure. The guard
    /// returns false instead: the drawable drops back to the pool, the caller re-rings the frame,
    /// and a vend after the link applied the queued write carries the new format.
    private func encodePresent(
        decodedSize: CGSize, targetFromLayout: CGSize, pipeline: MTLRenderPipelineState,
        presentAtMediaTime: CFTimeInterval?, providedDrawable: CAMetalDrawable? = nil,
        onPresented: ((Int64?) -> Void)?,
        luma decodedLuma: MTLTexture, csc: CscUniform, source: CVPixelBuffer? = nil,
        keepAlive: [Any],
        bind: (MTLRenderCommandEncoder) -> Void
    ) -> Bool {
        // The drawable takes the layer's pixel size (staged by SessionPresenter.layout), so this draw
        // is the only decoded→on-screen scale; before the first layout it takes the frame size.
        // drawableSize never tracks bounds: set it before nextDrawable, and only on a change.
        let targetSize = (targetFromLayout.width > 0 && targetFromLayout.height > 0)
            ? targetFromLayout : decodedSize
        // Under a provided (link-vended) drawable this sizes the NEXT vend — the one in hand
        // keeps its size, and a live-resize transient composites via contentsGravity as ever.
        sizeLayer(targetSize)
        #if DEBUG
        logSizeIfChanged(decoded: decodedSize, drawable: targetSize)
        #endif
        if let providedDrawable, providedDrawable.texture.pixelFormat != layerFormat {
            return false // config outran the vend (HDR flip) — a later vend has the new format
        }
        guard let target = presentTarget(provided: providedDrawable, decodedSize: decodedSize),
              let commandBuffer = queue.makeCommandBuffer()
        else { return false }
        let resolved = source.flatMap {
            superResolved($0, target: target.texture, commandBuffer: commandBuffer)
        }
        let luma = resolved.flatMap { CVMetalTextureGetTexture($0.luma) } ?? decodedLuma
        let upscaled = upscaleTarget(luma: luma, drawable: target.texture)
        let (lumaTexture, uvRects) = upscaled.map { (luma, $0.rects) }
            ?? lumaForTarget(luma, csc: csc, target: target.texture, commandBuffer: commandBuffer)
        var rects = uvRects

        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = upscaled?.color ?? target.texture
        pass.colorAttachments[0].loadAction = .dontCare // the fullscreen triangle writes every pixel
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else {
            return false
        }
        encoder.setRenderPipelineState(pipeline)
        encoder.setFragmentTexture(lumaTexture, index: 0)
        encoder.setVertexBytes(&rects, length: MemoryLayout<UvRects>.stride, index: 0)
        bind(encoder)
        if let resolved {
            encoder.setFragmentTexture(CVMetalTextureGetTexture(resolved.chroma), index: 1)
        }
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
        #if canImport(MetalFX)
        if upscaled != nil {
            upscaler?.encode(into: target.texture, commandBuffer: commandBuffer)
        }
        #endif
        if let onPresented {
            #if targetEnvironment(simulator)
            // The simulator SDK exposes neither addPresentedHandler nor presentedTime — report
            // nil so the caller stamps with its display-link estimate.
            onPresented(nil)
            #else
            // Registered BEFORE present. presentedTime is CACurrentMediaTime-based; 0 means the
            // system never put this drawable on glass (dropped) — report nil, the caller falls
            // back to its display-link estimate. The curve reports none: done is its stamp.
            if let drawable = target.drawable {
                drawable.addPresentedHandler { d in
                    onPresented(
                        d.presentedTime > 0
                            ? Stage2Pipeline.realtimeNs(forDisplayLinkTimestamp: d.presentedTime)
                            : nil)
                }
            } else {
                commandBuffer.addCompletedHandler { _ in onPresented(nil) }
            }
            #endif
        }
        // `commandBuffer.present` presents as the buffer is scheduled: stamp that moment.
        if let onPresentCall {
            commandBuffer.addScheduledHandler { _ in onPresentCall(CACurrentMediaTime()) }
        }
        // Keep the bound sources alive until the GPU finishes sampling (see the callers).
        let onGPUTime = onGPUTime
        commandBuffer.addCompletedHandler { cb in
            _ = (keepAlive, resolved)
            Self.noteUnfinished(cb, "present")
            if let onGPUTime, cb.gpuEndTime > cb.gpuStartTime {
                onGPUTime(cb.gpuStartTime, cb.gpuEndTime)
            }
        }
        target.present(commandBuffer, presentAtMediaTime)
        commandBuffer.commit()
        return true
    }

    private static let unfinished = OSAllocatedUnfairLock(initialState: 0)

    /// Logs a command buffer the GPU did not finish: one it timed out on, lost to a restart, or
    /// refused after those. A restart fails every buffer in flight, so the first eight are
    /// named and then every 64th.
    static func noteUnfinished(_ cb: MTLCommandBuffer, _ what: String) {
        guard cb.status == .error else { return }
        let n = unfinished.withLock { count -> Int in
            count += 1
            return count
        }
        guard n <= 8 || n % 64 == 0 else { return }
        let error = cb.error as NSError?
        let line = "stage2: GPU did not finish a \(what) pass (\(n)): "
            + "\(error?.domain ?? "no error") code=\(error?.code ?? 0) \(error?.localizedDescription ?? "")"
        presenterLog.error("\(line, privacy: .public)")
        if presentDebug { print(line) }
    }

    /// Where one frame draws: a layer drawable, or the curved screen's.
    private struct PresentTarget {
        let texture: MTLTexture
        /// The layer's drawable, for its on-glass stamp; nil on the curve.
        let drawable: CAMetalDrawable?
        let present: (MTLCommandBuffer, CFTimeInterval?) -> Void
    }

    /// The drawable this frame draws into. The curve takes the frame's own size and range; it
    /// shows the whole picture whatever the view's layout. RENDER THREAD.
    private func presentTarget(provided: CAMetalDrawable?, decodedSize: CGSize) -> PresentTarget? {
        #if os(visionOS)
        if let curve {
            guard let frame = curve.next(size: decodedSize, hdr: hdrActive) else { return nil }
            return PresentTarget(texture: frame.view, drawable: nil) { commandBuffer, _ in
                commandBuffer.present(frame.drawable)
            }
        }
        #endif
        guard let drawable = provided ?? layer.nextDrawable() else { return nil }
        // An absolute link target is the fixed-grid path; without one, present when the GPU
        // finishes.
        return PresentTarget(texture: drawable.texture, drawable: drawable) { commandBuffer, at in
            if let at {
                commandBuffer.present(drawable, atTime: at)
            } else {
                commandBuffer.present(drawable)
            }
        }
    }

    /// Luma to bind for a draw into `target`, with the UV rects that sample it. The plane itself
    /// when the visible region is not larger than the target; otherwise that region Lanczos-scaled
    /// to the target's size, sampled over the unit square: a PQ picture's by `scalePQLuma`, whether
    /// it then passes through or tone-maps, an SDR one's by `lanczos`. The shader filters luma only
    /// while it resamples: a 1:1 plane on the pixel grid, or the Lanczos output, takes one tap.
    /// RENDER THREAD. Internal for tests.
    func lumaForTarget(
        _ luma: MTLTexture, csc: CscUniform, target: MTLTexture, commandBuffer: MTLCommandBuffer
    ) -> (MTLTexture, UvRects) {
        let visible = visibleLuma(
            size: CGSize(width: luma.width, height: luma.height), target: target)
        guard !visible.fits, let lanczos,
              let scaled = scratch(&scaledLuma, width: target.width, height: target.height)
        else { return (luma, visible.rects) }
        let origin = CGPoint(
            x: visible.src.minX * CGFloat(luma.width), y: visible.src.minY * CGFloat(luma.height))
        if hdrActive {
            guard scalePQLuma(
                luma, crop: CGRect(origin: origin, size: visible.crop), csc: csc, into: scaled,
                commandBuffer: commandBuffer)
            else { return (luma, visible.rects) }
        } else {
            // Scale + translate in destination pixels (MPSImageResampling.h): the visible region
            // fills the target exactly.
            let sx = Double(target.width) / Double(visible.crop.width)
            let sy = Double(target.height) / Double(visible.crop.height)
            var transform = MPSScaleTransform(
                scaleX: sx, scaleY: sy,
                translateX: -Double(origin.x) * sx, translateY: -Double(origin.y) * sy)
            withUnsafePointer(to: &transform) { lanczos.scaleTransform = $0 }
            lanczos.encode(
                commandBuffer: commandBuffer, sourceTexture: luma, destinationTexture: scaled)
        }
        return (
            scaled,
            UvRects(
                frame: visible.rects.frame, luma: SIMD4<Float>(0, 0, 1, 1),
                mode: SIMD4<Float>(0, 0, 0, 0)))
    }

    /// `texture`, remade when its size changes. r16Float holds a 10-bit code to within one step
    /// and light in nits to a tenth of a code, and is writable and filterable on every Apple GPU.
    private func scratch(_ texture: inout MTLTexture?, width: Int, height: Int) -> MTLTexture? {
        if texture?.width != width || texture?.height != height {
            let desc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .r16Float, width: width, height: height, mipmapped: false)
            desc.usage = [.shaderRead, .shaderWrite]
            desc.storageMode = .private
            texture = device.makeTexture(descriptor: desc)
        }
        return texture
    }

    /// Scale `crop` (texels) of a PQ luma plane to fill `target`, x then y, in light
    /// (`pf_pq_luma`). It lands on the pixels `lanczos` would fill. false when Metal gives no
    /// texture or encoder. RENDER THREAD.
    private func scalePQLuma(
        _ luma: MTLTexture, crop: CGRect, csc: CscUniform, into target: MTLTexture,
        commandBuffer: MTLCommandBuffer
    ) -> Bool {
        guard let pipelines = Self.pipelines,
              let nits = scratch(&lumaNits, width: target.width, height: luma.height),
              let encoder = commandBuffer.makeComputeCommandEncoder()
        else { return false }
        let (gain, offset) = Self.neutralLuma(csc, eightBit: luma.pixelFormat == .r8Unorm)
        func pass(
            _ pipeline: MTLComputePipelineState, from source: MTLTexture, to out: MTLTexture,
            origin: CGFloat, step: CGFloat
        ) {
            var axis = LumaAxis(
                origin: Float(origin), step: Float(step), gain: gain, offset: offset)
            encoder.setComputePipelineState(pipeline)
            encoder.setTexture(source, index: 0)
            encoder.setTexture(out, index: 1)
            encoder.setBytes(&axis, length: MemoryLayout<LumaAxis>.stride, index: 0)
            // Whole groups, trimmed in the kernel: an A10X Apple TV has no partial ones.
            encoder.dispatchThreadgroups(
                MTLSize(width: (out.width + 7) / 8, height: (out.height + 7) / 8, depth: 1),
                threadsPerThreadgroup: MTLSize(width: 8, height: 8, depth: 1))
        }
        pass(pipelines.pqLumaX, from: luma, to: nits,
             origin: crop.minX, step: crop.width / CGFloat(target.width))
        pass(pipelines.pqLumaY, from: nits, to: target,
             origin: crop.minY, step: crop.height / CGFloat(target.height))
        encoder.endEncoding()
        return true
    }

    /// What turns a luma sample into the signal of a neutral colour: the rows with chroma at its
    /// centre, code 128 (512 at 10 bits, in the top bits of 16).
    private static func neutralLuma(
        _ csc: CscUniform, eightBit: Bool
    ) -> (gain: Float, offset: Float) {
        let centre: Float = eightBit ? 128.0 / 255.0 : 512.0 * 64.0 / 65535.0
        return (csc.r0.x, csc.r0.w + (csc.r0.y + csc.r0.z) * centre)
    }

    /// The visible part of a luma plane of `size` (the staged source rect) as the rects that
    /// sample it whole, its size in texels, and whether a `target`-sized drawable holds it
    /// without the Lanczos pass (not smaller than the crop). RENDER THREAD.
    private func visibleLuma(
        size: CGSize, target: MTLTexture
    ) -> (rects: UvRects, src: CGRect, crop: CGSize, fits: Bool) {
        stagingLock.lock()
        let src = sourceRect
        stagingLock.unlock()
        let frame = SIMD4<Float>(
            Float(src.minX), Float(src.minY), Float(src.width), Float(src.height))
        let cropW = src.width * size.width, cropH = src.height * size.height
        let onGrid = Self.lumaOnGrid(
            target: CGSize(width: target.width, height: target.height),
            crop: CGRect(
                x: src.minX * size.width, y: src.minY * size.height,
                width: cropW, height: cropH))
        let fits = CGFloat(target.width) >= cropW - 0.5 && CGFloat(target.height) >= cropH - 0.5
        let oneTap = onGrid || oneTapLuma
        return (
            UvRects(frame: frame, luma: frame, mode: SIMD4<Float>(oneTap ? 0 : 1, 0, 0, 0)),
            src, CGSize(width: cropW, height: cropH), fits)
    }

    /// Whether a frame whose luma is `lumaSize` reaches a `target`-sized drawable through the
    /// upscaler: one exists, the visible region grows on both axes, and the pass is within
    /// its budget (`oneTapLuma`). The curve scales in its own compositor. RENDER THREAD.
    private func upscales(lumaSize: CGSize, target: MTLTexture) -> Bool {
        #if canImport(MetalFX)
        guard upscaler != nil, !onCurve, !oneTapLuma else { return false }
        let crop = visibleLuma(size: lumaSize, target: target).crop
        return Self.grows(crop: crop, target: CGSize(width: target.width, height: target.height))
        #else
        return false
        #endif
    }

    /// A visible region of `crop` texels shown larger on both axes by a `target`-sized
    /// drawable. Internal for tests.
    static func grows(crop: CGSize, target: CGSize) -> Bool {
        target.width > crop.width.rounded() && target.height > crop.height.rounded()
    }

    /// The largest `supported` factor whose result a `target`-sized drawable does not shrink on
    /// either axis, for a visible region of `crop` texels. nil when none is. The half pixel is
    /// `visibleLuma`'s. Internal for tests.
    static func superResolutionFactor(crop: CGSize, target: CGSize, supported: [Float]) -> Float? {
        supported.filter {
            crop.width * CGFloat($0) <= target.width + 0.5
                && crop.height * CGFloat($0) <= target.height + 0.5
        }.max()
    }

    /// The started `SuperResolver.Session` for a frame of `size` in `format` that a
    /// `target`-sized drawable shows. nil draws the frame as decoded: not 8-bit 4:2:0, HDR, on
    /// the curve, past the pass budget, or no session (`SuperResolver.session`). RENDER THREAD.
    private func superResolution(format: OSType, size: CGSize, target: MTLTexture) -> AnyObject? {
        #if !targetEnvironment(simulator)
        guard #available(macOS 26, iOS 26, tvOS 26, visionOS 26, *),
              format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
              !hdrActive, !onCurve, !oneTapLuma, let resolver = superResolver as? SuperResolver
        else { return nil }
        return resolver.session(
            size: size, crop: visibleLuma(size: size, target: target).crop,
            target: CGSize(width: target.width, height: target.height))
        #else
        return nil
        #endif
    }

    /// `source` through super resolution, encoded into `commandBuffer`: the result's planes, in
    /// the format and colour of `source`. nil draws `source` itself. RENDER THREAD.
    private func superResolved(
        _ source: CVPixelBuffer, target: MTLTexture, commandBuffer: MTLCommandBuffer
    ) -> (luma: CVMetalTexture, chroma: CVMetalTexture)? {
        #if !targetEnvironment(simulator)
        guard #available(macOS 26, iOS 26, tvOS 26, visionOS 26, *),
              let resolver = superResolver as? SuperResolver,
              let session = superResolution(
                  format: CVPixelBufferGetPixelFormatType(source),
                  size: CGSize(
                      width: CVPixelBufferGetWidth(source), height: CVPixelBufferGetHeight(source)),
                  target: target) as? SuperResolver.Session,
              let result = resolver.encode(
                  source, with: session, commandBuffer: commandBuffer, period: refreshPeriod),
              let luma = Self.makeTexture(result, plane: 0, format: .r8Unorm, cache: textureCache),
              let chroma = Self.makeTexture(result, plane: 1, format: .rg8Unorm, cache: textureCache)
        else { return nil }
        return (luma, chroma)
        #else
        return nil
        #endif
    }

    /// The upscaler's input for a draw of `luma` into `drawable`, and the rects that draw the
    /// visible region into it at its own size. nil keeps the shader's scaling (`upscales`, or
    /// the device builds no scaler for this picture). RENDER THREAD.
    private func upscaleTarget(
        luma: MTLTexture, drawable: MTLTexture
    ) -> (color: MTLTexture, rects: UvRects)? {
        #if canImport(MetalFX)
        let size = CGSize(width: luma.width, height: luma.height)
        guard upscales(lumaSize: size, target: drawable) else { return nil }
        let visible = visibleLuma(size: size, target: drawable)
        let input = (
            width: Int(visible.crop.width.rounded()), height: Int(visible.crop.height.rounded()))
        guard let color = upscaler?.colorTarget(
            input: input, output: (drawable.width, drawable.height),
            format: drawable.pixelFormat, linear: hdrActive && HdrMode.current == .linear)
        else { return nil }
        // One tap where the region sits on the input's grid, Catmull-Rom for a part-texel crop.
        let onGrid = Self.lumaOnGrid(
            target: CGSize(width: input.width, height: input.height),
            crop: CGRect(
                origin: CGPoint(
                    x: visible.src.minX * size.width, y: visible.src.minY * size.height),
                size: visible.crop))
        var rects = visible.rects
        rects.mode.x = onGrid ? 0 : 1
        return (color, rects)
        #else
        return nil
        #endif
    }

    /// A visible region (in luma texels) that lands 1:1 on a `target`-sized drawable: same size,
    /// whole-texel origin, so every pixel centre is a texel centre. Internal for tests.
    static func lumaOnGrid(target: CGSize, crop: CGRect) -> Bool {
        abs(target.width - crop.width) < 0.5 && abs(target.height - crop.height) < 0.5
            && abs(crop.minX - crop.minX.rounded()) < 0.01
            && abs(crop.minY - crop.minY.rounded()) < 0.01
    }

    /// Returns the CVMetalTexture (not just its MTLTexture) so the caller can keep it alive past the
    /// draw — the MTLTexture is only valid while its CVMetalTexture is retained.
    static func makeTexture(
        _ pixelBuffer: CVPixelBuffer, plane: Int, format: MTLPixelFormat, cache: CVMetalTextureCache
    ) -> CVMetalTexture? {
        let w = CVPixelBufferGetWidthOfPlane(pixelBuffer, plane)
        let h = CVPixelBufferGetHeightOfPlane(pixelBuffer, plane)
        var cvTexture: CVMetalTexture?
        let status = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, format, w, h, plane, &cvTexture)
        guard status == kCVReturnSuccess, let cvTexture,
              CVMetalTextureGetTexture(cvTexture) != nil
        else { return nil }
        return cvTexture
    }

    #if DEBUG
    private func logSizeIfChanged(decoded: CGSize, drawable: CGSize) {
        let sig = "\(Int(decoded.width))x\(Int(decoded.height))→\(Int(drawable.width))x\(Int(drawable.height))|hdr\(hdrActive ? 1 : 0)|sdr10\(tenBitSDRActive ? 1 : 0)"
        if sig != lastSizeSig {
            lastSizeSig = sig
            // Explicit verdict: is the shader presenting 1:1 (decoded == drawable) or resampling? The
            // scale ratio makes a residual match-window mismatch obvious. If this says 1:1 but the
            // picture is still soft, the resample is downstream of us (macOS compositor — a scaled
            // display mode, or a fractional-pixel window position), not the shader.
            let sx = decoded.width > 0 ? drawable.width / decoded.width : 0
            let sy = decoded.height > 0 ? drawable.height / decoded.height : 0
            let verdict = decoded == drawable
                ? "1:1 (no resample)"
                : String(
                    format: "RESAMPLE scale=%.4fx%.4f %@", sx, sy,
                    (sx < 1 || sy < 1) && lanczos != nil
                        ? "lanczos" : oneTapLuma ? "bilinear" : "catmull-rom")
            let msg =
                "stage2: decoded \(Int(decoded.width))x\(Int(decoded.height)) → drawable \(Int(drawable.width))x\(Int(drawable.height)) [\(verdict)] hdr=\(hdrActive) sdr10=\(tenBitSDRActive)"
            presenterLog.info("\(msg, privacy: .public)")
        }
    }
    #endif
}

/// `UvRects` in the shader, field for field: three `float4`, 48 bytes. `mode.x` is the shader's
/// `upscale`.
struct UvRects {
    var frame: SIMD4<Float>
    var luma: SIMD4<Float>
    var mode: SIMD4<Float>
}

/// `LumaAxis` in the shader: where the axis starts in the source, its texels per target pixel,
/// and `neutralLuma`.
private struct LumaAxis {
    var origin, step, gain, offset: Float
}

/// `Latch` in the shader, field for field: the vertex rects first, so one buffer serves both
/// stages, then the rows, the HDR target, the slot and the planes' resource IDs. The pads are
/// three plain ints so `luma` lands at 120 on both sides. A slot below zero skips.
private struct LatchUniform {
    var rects: UvRects
    var csc: CscUniform
    var target: HdrTargetUniform
    var slot: Int32
    var pad0: Int32 = 0, pad1: Int32 = 0, pad2: Int32 = 0
    var luma: MTLResourceID
    var chroma: MTLResourceID
    static let slotOffset = MemoryLayout<LatchUniform>.offset(of: \.slot)!
}

/// A decoded surface with its two planes as textures. Holding it keeps the surface's memory.
struct LatchedSurface {
    let surface: IOSurfaceRef
    let luma: MTLTexture, chroma: MTLTexture
}

/// A small cache that lets go by recency. Each `touch` is one call on its clock: an entry no
/// call has touched for `idle` calls leaves at the next `sweep`, and an insert past
/// `capacity` evicts the least recently touched. Not thread-safe. Internal for tests.
struct RecentCache<Key: Hashable, Value> {
    let capacity: Int
    let idle: UInt64
    private var clock: UInt64 = 0
    private var entries: [Key: (value: Value, touched: UInt64)] = [:]

    init(capacity: Int, idle: UInt64) {
        self.capacity = max(1, capacity)
        self.idle = idle
    }

    var count: Int { entries.count }

    /// Advances the clock and returns `key`'s entry, now the most recent.
    mutating func touch(_ key: Key) -> Value? {
        clock += 1
        guard let entry = entries[key] else { return nil }
        entries[key] = (entry.value, clock)
        return entry.value
    }

    /// Removes and returns every entry idle for longer than `idle` calls.
    mutating func sweep() -> [Value] {
        var gone: [Value] = []
        for (key, entry) in entries where clock - entry.touched > idle {
            gone.append(entry.value)
            entries[key] = nil
        }
        return gone
    }

    /// Stores `value` as the most recent and returns what it displaced: the entry `key` held,
    /// and the least recent one when the cache was full.
    mutating func insert(_ value: Value, for key: Key) -> [Value] {
        var gone: [Value] = []
        if let old = entries.removeValue(forKey: key) { gone.append(old.value) }
        if entries.count >= capacity,
           let oldest = entries.min(by: { $0.value.touched < $1.value.touched })?.key,
           let evicted = entries.removeValue(forKey: oldest) {
            gone.append(evicted.value)
        }
        entries[key] = (value, clock)
        return gone
    }

    mutating func removeAll() -> [Value] {
        defer { entries.removeAll() }
        return entries.values.map(\.value)
    }
}

/// The deadline path's pass, encoded at the vend and parked on the GPU behind the presenter's
/// event until `latch` names its frame or `skip` discards it. Render-thread confined; the
/// completed handler holds it, and so the drawable and the frame, until the GPU is done.
final class ParkedPass {
    let drawable: CAMetalDrawable
    fileprivate let value: UInt64
    fileprivate let uniform: MTLBuffer
    fileprivate let hdr: Bool, tenBit: Bool
    /// Written at the latch, read by the completed handler: the lock orders the two threads.
    fileprivate let lock = NSLock()
    fileprivate var keep: [Any] = []
    fileprivate var signalAt: CFTimeInterval = 0
    fileprivate var onGPU: (@Sendable (CFTimeInterval, CFTimeInterval) -> Void)?
    fileprivate var onPresent: (@Sendable (CFTimeInterval) -> Void)?
    /// Set by `latch`: the scheduled handler presents. A skip leaves it false.
    fileprivate var presents = false

    fileprivate init(
        drawable: CAMetalDrawable, value: UInt64, uniform: MTLBuffer, hdr: Bool, tenBit: Bool
    ) {
        self.drawable = drawable
        self.value = value
        self.uniform = uniform
        self.hdr = hdr
        self.tenBit = tenBit
    }
}

#endif

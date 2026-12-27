// The shader text the two VR renderers share: what a ray from an eye sees of the waiting room, the
// stream's frame and the card of text. `VrRenderer` draws it through the PS VR2's lens meshes,
// `VrSpaceRenderer` into the views of a headset whose system undoes its own lenses.
//
// Axes are OpenVR's tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS) || os(visionOS)
import Metal
import simd

/// `Eye` in `VrShader.types`, field for field: 256 bytes.
struct VrEyeUniform {
    var head: simd_float3x3
    var toFrame: simd_float3x3
    var toCard: simd_float3x3
    var tangents: SIMD4<Float>
    var origin: SIMD4<Float>
    var frame: SIMD4<Float>
    var room: SIMD4<Float>
    var card: SIMD4<Float>
    var shape: SIMD2<Float>
    var window: SIMD4<Float>
}

extension VrEyeUniform {
    /// Eye `side`, 0 left and 1 right, at `origin` with the head's `axes`, whose picture in the frame
    /// covers `tangents`. `room` is the floor point the waiting room is centred on, `white` the code of
    /// SDR white, `frameWidth` the width of the bound frame texture.
    init(side: Int, origin: SIMD3<Float>, axes: simd_float3x3, tangents: SIMD4<Float>, room: SIMD3<Float>,
         white: Float, frame: VrFrameDraw?, frameWidth: Int, card: VrCardDraw?) {
        let toCard = card?.place.toCard(eye: origin, axes: axes), shape = frame?.shape ?? VrShape.flat
        let shown = toCard == nil ? 0 : card?.weight ?? 0, over = card?.overGame ?? false
        self.init(
            head: axes, toFrame: frame?.toFrame ?? matrix_identity_float3x3,
            toCard: toCard ?? matrix_identity_float3x3, tangents: tangents,
            origin: SIMD4(origin, frame?.weight ?? 0),
            frame: SIMD4(Float(side) / 2, 0.5, 0.5 / Float(frameWidth), 0), room: SIMD4(room, white),
            card: SIMD4(over ? 0 : shown, over ? shown : 0, 0, 0),
            shape: shape, window: VrShape.window(tangents, shape))
    }
}

enum VrShader {
    /// The waiting room: a dim floor with a 1 m grid under a darker sky, a faint band of light at
    /// the horizon and a pool of light round the room's centre. Every colour stays under a fifth
    /// of SDR white: a bright full field glares in a headset. The colours are codes as they
    /// stand, whatever the display.
    static let types = """
    // `VrEyeUniform` in Swift.
    struct Eye {
        float3x3 head;     // eye axes into tracking axes
        float3x3 toFrame;  // eye axes into the axes the frame was drawn in
        float3x3 toCard;   // eye axes into the card's (`VrCardPlace.toCard`)
        float4 tangents;   // left, right, top, bottom with y down
        float4 origin;     // the eye in tracking space; w: the frame's weight
        float4 frame;      // the eye's left edge and width in the frame texture, half a texel
        float4 room;       // the floor point the room is centred on; w: the code of SDR white
        float4 card;       // the card's weight; x: under the frame, y: over it
        float2 shape;      // the frame's shape (`VrShape`)
        float4 window;     // the eye's picture on the curve (`VrShape.window`)
    };

    // Whether this pass draws the room screen.
    constant bool SCREEN [[function_constant(0)]];

    // `VrRoomScreenUniform` in Swift.
    struct RoomScreen {
        float3x3 toScreen; // eye axes into the screen's (`VrRoomScreenPlace.toScreen`)
        float4 look;       // its weight, the share the rest keeps, the scale of its codes and the frame's
    };

    constant float3 HORIZON = float3(0.16, 0.17, 0.19);
    constant float3 ZENITH = float3(0.05, 0.055, 0.07);
    constant float3 GLOW = float3(0.03, 0.03, 0.028);
    constant float3 FLOOR = float3(0.09, 0.09, 0.095);
    constant float3 POOL = float3(0.05, 0.047, 0.043);
    constant float3 LINES = float3(0.055, 0.06, 0.07);
    """

    /// What a ray sees. `Eye` says where the ray's eye is and what its frame covers.
    static let scene = """
    static float3 ray(float2 uv, float4 t) {
        return normalize(float3(mix(t.x, t.y, uv.x), -mix(t.z, t.w, uv.y), -1.0));
    }

    static float3 room(float3 o, float3 d, float3 centre) {
        float3 sky = mix(HORIZON, ZENITH, smoothstep(0.0, 0.5, d.y)) + GLOW * exp(-abs(d.y) * 30.0);
        if (d.y > -1e-4 || o.y <= centre.y) return sky;
        float t = (centre.y - o.y) / d.y;
        float2 p = (o + t * d).xz - centre.xz;
        // Lines 2 cm wide, softened over about two pixels at this distance, gone where they
        // would shimmer.
        float aa = t * 0.002;
        float2 cell = abs(fract(p + 0.5) - 0.5);
        float line = (1.0 - smoothstep(0.01, 0.01 + aa, min(cell.x, cell.y))) * saturate(1.0 - aa * 25.0);
        float3 floor = FLOOR + POOL * exp(-dot(p, p) / 8.0) + LINES * line;
        return mix(floor, sky, 1.0 - exp(-t * 0.08));
    }

    // `VrShape.squeeze`.
    static float2 squeeze(float2 x, float2 k) { return x / sqrt(1.0 + k * k * x * x); }

    // The frame's edge fades into the room over this share of the eye's width, about 20 panel
    // pixels: a hard edge flickers as the head turns. Taken in tangents, whatever the frame's shape.
    constant float EDGE = 0.01;

    // The frame along eye ray `d`, with its cover in alpha: 0 where the frame does not reach.
    static float4 framed(float3 d, texture2d<float> tex, constant Eye &e) {
        float3 f = e.toFrame * d;
        if (e.origin.w <= 0.0 || f.z > -1e-4) return 0.0;
        float2 tangent = float2(f.x, -f.y) / -f.z;
        float2 at = (tangent - e.tangents.xz) / (e.tangents.yw - e.tangents.xz);
        float2 inside = min(at, 1.0 - at);
        float cover = smoothstep(0.0, EDGE, min(inside.x, inside.y));
        if (cover <= 0.0) return 0.0;
        float2 uv = (squeeze(tangent, e.shape) - e.window.xy) / e.window.zw;
        // Clamped half a texel inside the eye, so the other eye never bleeds in at the seam.
        float x = clamp(e.frame.x + uv.x * e.frame.y, e.frame.x + e.frame.z, e.frame.x + e.frame.y - e.frame.z);
        constexpr sampler s(filter::linear, address::clamp_to_edge);
        return float4(tex.sample(s, float2(x, uv.y)).rgb, cover * e.origin.w);
    }

    // The card of text along eye ray `d` at `weight`, over what is behind it. Its texels are
    // premultiplied and clear outside the card, so nothing shows of the texture's own edge.
    static float3 carded(float3 behind, float3 d, texture2d<float> card, float weight, constant Eye &e) {
        if (weight <= 0.0) return behind;
        float3 p = e.toCard * d;
        if (p.z <= 0.0 || any(abs(p.xy) >= p.z)) return behind;
        constexpr sampler s(filter::linear, address::clamp_to_edge);
        float4 t = card.sample(s, 0.5 + 0.5 * float2(p.x, -p.y) / p.z) * weight;
        return behind * (1.0 - t.a) + t.rgb * e.room.w;
    }
    """

    /// The end of a function that draws the room screen `screen` as `r` says, with its cover in alpha.
    /// `p` is the ray in the screen's axes. It takes derivatives, so no branch may lead to that function.
    static let screenAtPoint = """
        float2 at = float2(p.x, -p.y) / p.z, dx = dfdx(at), dy = dfdy(at);
        // Its edge is two panel pixels wide: a hard one flickers as the head turns.
        float2 inside = (1.0 - abs(at)) / max(abs(dx) + abs(dy), 1e-6);
        float cover = saturate(min(inside.x, inside.y) * 0.5) * r.look.x;
        if (p.z <= 0.0 || cover <= 0.0) return 0.0;
        constexpr sampler s(filter::linear, mip_filter::linear, address::clamp_to_edge);
        float3 c = screen.sample(s, 0.5 + 0.5 * at, gradient2d(0.5 * dx, 0.5 * dy)).rgb;
        return float4(saturate(c * r.look.z), cover);
    """
}
#endif

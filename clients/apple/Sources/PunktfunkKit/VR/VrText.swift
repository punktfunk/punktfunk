// The text a VR stream shows in the headset, on a card: a dark plate with words that stands in the
// waiting room like a sign, 2 m away and a little below the eyes, while no picture comes. A notice of
// the host stands at the same place over the game's picture.
//
// The main thread draws the words with Core Text into a bitmap (`VrCardLayout`), which
// `VrCards` puts into a texture. The presenter's render thread places the card for each refresh
// (`VrCardRule`), and the shader draws it for each eye.
//
// Axes are the tracking axes: metres, +x right, +y up, -z forward.

#if os(macOS) || os(visionOS)
#if os(macOS)
import AppKit
#else
import UIKit
#endif
import CoreText
import simd

/// What the card says.
public struct VrWords: Sendable, Equatable {
    var headline: String?
    var body: String?
    /// The card covers the game's picture; else the picture covers the card.
    var overGame = false
}

/// The card's words laid out in its texture.
struct VrCardLayout {
    /// The texture's size. It covers `VrCardPlace.spanDeg`, a third finer than the panel shows it.
    static let width = 1024, height = 576
    /// The size of the letters as the wearer sees them. HTC asks for at least 1.15° for text in VR.
    static let bodyDeg: Float = 1.4, headlineDeg: Float = 1.9
    /// The widest line.
    static let lineDeg: Float = 32
    /// From the text to the card's edge.
    static let pad = CGSize(width: 48, height: 40)
    /// Codes as shares of SDR white, all grey: they need no conversion to a display's
    /// colours. Text over a bright field would glare in the dark room.
    static let ink: CGFloat = 0.8, ground: CGFloat = 0.08, edge: CGFloat = 0.22

    private let lines: [(line: CTLine, at: CGPoint)]
    /// The card, as large as its text and in the middle of the texture; the origin is the
    /// texture's lower left corner.
    let card: CGRect
    /// The text was too long and ends in "…".
    let cut: Bool

    init(_ words: VrWords) {
        BrandFont.registerIfNeeded()
        let text = NSMutableAttributedString()
        func add(_ s: String?, face: String, deg: Float, gap: CGFloat) {
            guard let s else { return }
            let style = NSMutableParagraphStyle()
            style.paragraphSpacing = gap
            if text.length > 0 { text.append(NSAttributedString(string: "\n")) }
            text.append(NSAttributedString(string: s, attributes: [
                .init(kCTFontAttributeName as String): CTFontCreateWithName(face as CFString, Self.pixels(deg), nil),
                .init(kCTForegroundColorAttributeName as String): Self.grey(Self.ink),
                .paragraphStyle: style,
            ]))
        }
        add(words.headline, face: "Geist-SemiBold", deg: Self.headlineDeg, gap: 14)
        add(words.body, face: "Geist-Regular", deg: Self.bodyDeg, gap: 0)
        // 2 texels stay clear round the largest card, so its edge fades into the room.
        let room = CGSize(width: Self.pixels(Self.lineDeg), height: CGFloat(Self.height) - 2 * Self.pad.height - 4)
        let setter = CTFramesetterCreateWithAttributedString(text)
        let frame = CTFramesetterCreateFrame(
            setter, CFRange(), CGPath(rect: CGRect(origin: .zero, size: room), transform: nil), nil)
        var set = CTFrameGetLines(frame) as! [CTLine]
        var origins = [CGPoint](repeating: .zero, count: set.count)
        CTFrameGetLineOrigins(frame, CFRange(), &origins)
        let shown = set.last.map(CTLineGetStringRange)
        let from = shown?.location ?? 0, end = from + (shown?.length ?? 0)
        cut = end < text.length
        if cut, from < text.length {
            let rest = text.attributedSubstring(from: NSRange(location: from, length: text.length - from))
            let dots = NSAttributedString(string: "…", attributes: rest.attributes(at: 0, effectiveRange: nil))
            let last = CTLineCreateTruncatedLine(
                CTLineCreateWithAttributedString(rest), room.width, .end, CTLineCreateWithAttributedString(dots))
            if let last { set[set.count - 1] = last }
        }
        var ascent: CGFloat = 0, descent: CGFloat = 0, wide: CGFloat = 0
        for (i, line) in set.enumerated() {
            var (a, d): (CGFloat, CGFloat) = (0, 0)
            let w = CTLineGetTypographicBounds(line, &a, &d, nil) - CTLineGetTrailingWhitespaceWidth(line)
            wide = max(wide, w)
            if i == 0 { ascent = a }
            descent = d
        }
        let top = (origins.first?.y ?? 0) + ascent, bottom = (origins.last?.y ?? 0) - descent
        let size = CGSize(width: ceil(wide + 2 * Self.pad.width), height: ceil(top - bottom + 2 * Self.pad.height))
        let card = CGRect(
            x: ((CGFloat(Self.width) - size.width) / 2).rounded(), y: ((CGFloat(Self.height) - size.height) / 2).rounded(),
            width: size.width, height: size.height)
        self.card = card
        lines = zip(set, origins).map {
            ($0, CGPoint(x: card.minX + Self.pad.width + $1.x, y: card.minY + Self.pad.height + $1.y - bottom))
        }
    }

    var lineCount: Int { lines.count }

    /// The card as rows of BGRA from the top, premultiplied, clear outside the card; in the codes
    /// above, whatever the panel. Hands them to `use`.
    func draw(_ use: (UnsafeRawPointer, _ bytesPerRow: Int) -> Void) {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB), let ctx = CGContext(
            data: nil, width: Self.width, height: Self.height, bitsPerComponent: 8, bytesPerRow: Self.width * 4,
            space: space, bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)
        else { return }
        ctx.setShouldSmoothFonts(false) // no colour fringes of a flat display
        let shape = CGPath(roundedRect: card.insetBy(dx: 1, dy: 1), cornerWidth: 28, cornerHeight: 28, transform: nil)
        ctx.addPath(shape)
        ctx.setFillColor(Self.grey(Self.ground))
        ctx.fillPath()
        ctx.addPath(shape)
        ctx.setStrokeColor(Self.grey(Self.edge))
        ctx.setLineWidth(2)
        ctx.strokePath()
        for (line, at) in lines {
            ctx.textPosition = at
            CTLineDraw(line, ctx)
        }
        if let data = ctx.data { use(data, ctx.bytesPerRow) }
    }

    /// The texels that span `deg` degrees in the middle of the card.
    static func pixels(_ deg: Float) -> CGFloat {
        CGFloat(tan(deg / 2 * .pi / 180) / tan(VrCardPlace.spanDeg / 2 * .pi / 180)) * CGFloat(width)
    }

    private static func grey(_ code: CGFloat) -> CGColor { CGColor(srgbRed: code, green: code, blue: code, alpha: 1) }
}

/// Where the card stands: straight ahead of the head it was placed for, whatever way that head
/// looked up or down, and turned to face it.
struct VrCardPlace: Equatable {
    static let distance: Float = 2
    /// Its middle lies this far below the eyes, so the horizon stays free.
    static let belowDeg: Float = 12
    /// The width the whole texture spans.
    static let spanDeg: Float = 36
    /// It moves once the head has turned or walked this far from it.
    static let asideDeg: Float = 40, walked: Float = 0.7
    /// Or once the eyes are this much higher or lower: standing up lifts them by 0.4 m, sitting up
    /// straight by under 0.15 m. A floor the core moves changes their height too.
    static let risen: Float = 0.3

    /// The head it was placed for, and the level direction to the card.
    let head: SIMD3<Float>
    let ahead: SIMD3<Float>

    /// Ahead of `view`. A head that looks straight up or down points nowhere: the card then keeps
    /// the direction of `last`.
    init(for view: VrView, last: VrCardPlace?) {
        head = view.position
        ahead = Self.heading(view) ?? last?.ahead ?? SIMD3(0, 0, -1)
    }

    var centre: SIMD3<Float> {
        let a = Self.belowDeg * .pi / 180
        return head + Self.distance * (cos(a) * ahead - SIMD3(0, sin(a), 0))
    }

    /// Whether the card is too far to the side of a head at `view`, or that head too far from
    /// where it stood. Looking up or down does not count.
    func isAway(from view: VrView) -> Bool {
        let way = view.position - head
        if simd_length(way) > Self.walked || abs(way.y) > Self.risen { return true }
        guard let heading = Self.heading(view) else { return false }
        let to = centre - view.position
        return simd_dot(simd_normalize(SIMD3(to.x, 0, to.z)), heading) < cos(Self.asideDeg * .pi / 180)
    }

    /// `toPlane` for the card's texture.
    func toCard(eye: SIMD3<Float>, axes: simd_float3x3) -> simd_float3x3? {
        let right = SIMD3(-ahead.z, 0, ahead.x)
        let up = simd_normalize(simd_cross(right, centre - head))
        let half = Self.distance * tan(Self.spanDeg / 2 * .pi / 180)
        return Self.toPlane(
            centre: centre, halfRight: half * right,
            halfUp: half * Float(VrCardLayout.height) / Float(VrCardLayout.width) * up, eye: eye, axes: axes)
    }

    /// Turns a ray from `eye`, in the axes `axes` turns into tracking axes, into a point of a
    /// rectangle: x right, y up, both over z, -1 to 1 from side to side. Nil from behind the
    /// rectangle or close to its plane.
    static func toPlane(centre: SIMD3<Float>, halfRight: SIMD3<Float>, halfUp: SIMD3<Float>,
                        eye: SIMD3<Float>, axes: simd_float3x3) -> simd_float3x3? {
        let m = simd_float3x3(halfRight, halfUp, centre - eye)
        // The determinant is the eye's distance from the plane times the rectangle's half sides.
        guard m.determinant < -0.01 else { return nil }
        return m.inverse * axes
    }

    /// The level direction a head looks in.
    static func heading(_ view: VrView) -> SIMD3<Float>? {
        let f = view.orientation.act(SIMD3<Float>(0, 0, -1)), level = SIMD3(f.x, 0, f.z)
        // Within 15° of straight up or down the direction turns with every small move.
        return simd_length(level) > sin(15 * .pi / 180) ? simd_normalize(level) : nil
    }
}

/// The card as one refresh draws it: the number `VrCards.write` gave it.
struct VrCardDraw: Equatable {
    let number: UInt64
    let place: VrCardPlace
    let weight: Float
    /// Whether it lies over the game's picture, not under it.
    var overGame = false
}

/// Which card a refresh draws, where, and how much of it: a change of words or of place fades
/// the card out and in again. Only the render thread uses it; it allocates nothing.
struct VrCardRule {
    /// How long the card must have been away before it moves, so a glance to the side moves nothing.
    static let awayS = 1.0
    static let fadeS = 0.15

    private var place: VrCardPlace?
    /// 0 while no card shows.
    private var shown: UInt64 = 0
    private var overGame = false
    private var weight: Float = 0
    private var generation: UInt64?
    private var awaySince: CFTimeInterval?
    private var last: CFTimeInterval?

    /// One refresh, seen at `time` by a head at `view` in tracking generation `generation`.
    /// `newest` is the card to show, 0 for none, and `overGame` whether it covers the game. A card on
    /// its way out stays on its side of the picture.
    mutating func refresh(_ newest: UInt64, overGame: Bool = false, view: VrView, generation: UInt64?,
                          at time: CFTimeInterval) -> VrCardDraw? {
        let step = Float(max(time - (last ?? time), 0) / Self.fadeS)
        last = time
        // The poses jump into other axes, so the card does too, with no fade.
        if generation != self.generation {
            self.generation = generation
            put(ahead: view)
        }
        if place?.isAway(from: view) == false { awaySince = nil } else { awaySince = awaySince ?? time }
        let moves = awaySince.map { time - $0 >= Self.awayS } ?? false
        if shown == newest, shown != 0, !moves {
            weight = min(weight + step, 1)
        } else {
            weight = max(weight - step, 0)
            if weight == 0 {
                if moves || shown == 0 { put(ahead: view) }
                (shown, self.overGame) = (newest, overGame)
            }
        }
        guard shown != 0, weight > 0, let place else { return nil }
        return VrCardDraw(number: shown, place: place, weight: weight, overGame: self.overGame)
    }

    private mutating func put(ahead view: VrView) {
        place = VrCardPlace(for: view, last: place)
        awaySince = nil
    }
}
#endif

// The statistics panel between the core and the screen: the decoder replays the core's own output,
// `clients/shared/stats-panel-vectors.json`, and the view keeps its size and its proportions.

import SwiftUI
import XCTest

@testable import PunktfunkKit

final class StatsPanelTests: XCTestCase {
    /// The encoded panels by name, as the core wrote them.
    private static func vectors() throws -> [String: String] {
        let cases = try XCTUnwrap(
            try SharedVector.load("stats-panel-vectors.json")["cases"] as? [[String: Any]])
        return try Dictionary(uniqueKeysWithValues: cases.map { row in
            let lines = try XCTUnwrap(row["lines"] as? [String])
            return (try XCTUnwrap(row["name"] as? String), lines.map { $0 + "\n" }.joined())
        })
    }

    private func panel(_ name: String) throws -> StatsPanel {
        try XCTUnwrap(StatsPanel.decode(try XCTUnwrap(Self.vectors()[name])), name)
    }

    private func grid(_ name: String) throws -> StatsPanel.Grid {
        guard case .grid(let grid) = try panel(name).layout else {
            throw XCTSkip("\(name) is no grid")
        }
        return grid
    }

    // MARK: - The decoder

    func testCompactIsAChip() throws {
        XCTAssertEqual(try panel("compact"), StatsPanel(
            layout: .chip(["player 2", "118 fps", "48.2 Mb/s", "decode 2.0 ms", "lost 2.5%", "TV"]),
            battery: .init(percent: 18, low: true),
            notes: [.init(role: .warn, text: "weak network")]))
    }

    /// The menu's head reads the bitrate and the whole way's latency out of Detailed Advanced.
    func testTheHeadlineOfTheDetailedAdvancedPanel() throws {
        let now = try panel("detailed-advanced").headline
        XCTAssertEqual(now.mbits, 48.2)
        XCTAssertEqual(now.latencyMs, 14.2)
        XCTAssertNil(try panel("compact").headline.mbits)
    }

    /// Every record lands under the one it belongs to, in every size and vocabulary.
    func testAGridHoldsWhatTheCoreWrote() throws {
        let normal = try grid("normal-standard")
        XCTAssertEqual(normal.player, "player 2")
        XCTAssertEqual(normal.mode, "2560×1440 · 120 Hz")
        XCTAssertEqual(normal.facts, ["HEVC 10-bit", "HDR", "native-vulkan"])
        XCTAssertEqual(normal.preset, "TV")
        XCTAssertEqual(
            normal.columns.map { $0.map { [$0.title, $0.note] } },
            [[["Frames", "fps"]], [["Latency", "ms · avg"]], [["Link", ""]]])
        XCTAssertTrue(normal.columns.joined().allSatisfy { $0.chart == nil })
        XCTAssertEqual(normal.columns[2][0].rows[0], .init("bitrate", "48.2", unit: "Mb/s"))
        XCTAssertEqual(normal.columns[2][0].rows[1], .init("lost", "2.5", unit: "%", role: .warn))

        let detailed = try grid("detailed-advanced")
        XCTAssertEqual(detailed.columns[0].map(\.title), ["Frames", "Host load"])
        XCTAssertEqual(detailed.columns[0][0].chart, .init(kind: .frames, top: 120, series: [
            .init(key: .received, points: [118, 118, 118]),
            .init(key: .presented, points: [nil, 117, 117]),
        ]))
        let latency = detailed.columns[1][0]
        XCTAssertEqual(latency.chart?.series.map(\.key), [.host, .network, .decode, .display])
        XCTAssertEqual(latency.rows.map(\.key), [nil, .host, .network, .decode, .display])
        XCTAssertEqual(latency.rows[1].pairs, [
            .init(label: "queue", value: "0.6"), .init(label: "encode", value: "1.8"),
            .init(label: "xfer", value: "0.2"), .init(label: "pace", value: "0.5"),
        ])
        XCTAssertNil(detailed.columns[2][1].chart)
        XCTAssertEqual(
            try panel("detailed-advanced").notes,
            [.init(role: .warn, text: "weak network"), .init(role: .muted, text: "present: mailbox")])
    }

    func testWhatThisBuildDoesNotKnowIsSkipped() throws {
        let panel = StatsPanel.decode(
            "grid\tlater\nmode\t1\nglow\t9\ncolumn\nsection\tA\tb\tlater\nchart\tstack\t12\tlater\n"
                + "series\thost_network\t1 2\nseries\tmoon\t3 4\n"
                + "row\t0\thost_network\thost+network\t2\tms\tlater\nrow\t9\tmoon\tm\t4\t\n"
                + "section\tB\t\nchart\tspiral\t3\nseries\tgpu\t1\ncolumn\ncolumn\n")
        guard case .grid(let grid) = panel?.layout else { return XCTFail("no grid") }
        let (a, b) = (grid.columns[0][0], grid.columns[0][1])
        XCTAssertEqual(a.chart?.series, [.init(key: .hostNetwork, points: [1, 2])])
        XCTAssertEqual(a.rows, [
            .init("host+network", "2", unit: "ms", key: .hostNetwork), .init("m", "4"),
        ])
        XCTAssertNil(b.chart)
        XCTAssertEqual(grid.columns[2], [])
    }

    func testABrokenTextIsNoPanel() throws {
        let whole = try XCTUnwrap(Self.vectors()["detailed-advanced"])
        let broken = [
            "", "\n", "pie\n", "grid\n", "grid\nmode\t1\ncolumn\n",
            whole.replacingOccurrences(of: "mode\t", with: "mode "),
            whole.replacingOccurrences(of: "battery\t18", with: "battery\tfull"),
            whole.replacingOccurrences(of: "battery\t18", with: "battery\t-100"),
            whole.replacingOccurrences(of: "battery\t18", with: "battery\t\(Int.max)"),
            whole.replacingOccurrences(of: "chart\tframes\t120", with: "chart\tframes"),
            whole.replacingOccurrences(of: "chart\tframes\t120", with: "chart\tframes\t0"),
            whole.replacingOccurrences(of: "row\t0", with: "row"),
        ]
        for text in broken { XCTAssertNil(StatsPanel.decode(text), text) }
        // Cut anywhere, it is a panel or none, never a crash.
        for end in whole.indices { _ = StatsPanel.decode(String(whole[..<end])) }
    }

    // MARK: - The view

    /// The drawn panel's size in `room`.
    @MainActor private func size(
        _ panel: StatsPanel, in room: CGSize = .init(width: 2000, height: 2000)
    ) -> CGSize {
        NSHostingController(rootView: StatsPanelView(panel, trailing: false, bottom: false))
            .sizeThatFits(in: room)
    }

    /// Never clipped and never wrapped: the last column keeps its place in the panel.
    @MainActor func testANarrowScreenShrinksThePanelWhole() throws {
        let detailed = try panel("detailed-advanced")
        let own = size(detailed)
        XCTAssertEqual(own.width, 590, accuracy: 1)
        let phone = size(detailed, in: .init(width: 365, height: 778))
        XCTAssertEqual(phone.width, 365, accuracy: 1)
        XCTAssertEqual(phone.height / phone.width, own.height / own.width, accuracy: 0.01)
        let low = size(detailed, in: .init(width: 2000, height: 200))
        XCTAssertEqual(low.height, 200, accuracy: 1)
    }

    /// What `panel` draws in `room`: each pixel's alpha, row by row from the top.
    @MainActor private func alpha(
        _ panel: StatsPanel, in room: ProposedViewSize
    ) throws -> (width: Int, height: Int, pixels: [UInt8]) {
        let renderer = ImageRenderer(
            content: StatsPanelView(panel, trailing: false, bottom: false))
        renderer.proposedSize = room
        let image = try XCTUnwrap(renderer.cgImage)
        let (w, h) = (image.width, image.height)
        var pixels = [UInt8](repeating: 0, count: w * h)
        let context = try XCTUnwrap(CGContext(
            data: &pixels, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
            space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.alphaOnly.rawValue))
        context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        return (w, h, pixels)
    }

    /// The drawing shrinks with the size: all four round corners are inside a narrow room, and the
    /// plate reaches each edge between them.
    @MainActor func testAShrunkPanelIsDrawnInsideItsRoom() throws {
        let (w, h, alpha) = try alpha(
            panel("detailed-advanced"), in: .init(width: 365, height: 778))
        XCTAssertEqual(Double(w), 365, accuracy: 1)
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            XCTAssertLessThan(alpha[y * w + x], 60, "corner \(x),\(y)")
        }
        for (x, y) in [(w / 2, 2), (w / 2, h - 3), (2, h / 2), (w - 3, h / 2)] {
            XCTAssertGreaterThan(alpha[y * w + x], 120, "edge \(x),\(y)")
        }
    }

    /// No row or chart reaches into the gaps between the columns, which are 150, 190 and 170 wide.
    @MainActor func testEveryColumnKeepsToItsWidth() throws {
        for name in ["detailed-standard", "detailed-advanced"] {
            let (w, _, alpha) = try alpha(panel(name), in: .unspecified)
            let plate = alpha[45 * w + 176]
            for x in Array(165...187) + Array(383...405) {
                let inked = (45..<270).filter { alpha[$0 * w + x] != plate }
                XCTAssertEqual(inked, [], "\(name) at \(x)")
            }
        }
    }

    /// A panel that grew with its numbers would twitch over the picture once a second.
    @MainActor func testANumberNeverResizesThePanel() throws {
        for name in ["normal-standard", "normal-advanced", "detailed-standard", "detailed-advanced"] {
            func with(_ number: String) throws -> StatsPanel {
                var panel = try panel(name), grid = try grid(name)
                for c in grid.columns.indices {
                    for s in grid.columns[c].indices {
                        for r in grid.columns[c][s].rows.indices {
                            grid.columns[c][s].rows[r].value = number
                        }
                    }
                }
                panel.layout = .grid(grid)
                return panel
            }
            XCTAssertEqual(size(try with("0.0")), size(try with("188.8")), name)
        }
    }

    /// A long sentence takes a second line and leaves the panel's width alone.
    @MainActor func testASentenceWrapsToThePanel() throws {
        var panel = try panel("normal-standard")
        let before = size(panel)
        panel.notes = [.init(role: .detail, text: String(repeating: "a long sentence ", count: 12))]
        let after = size(panel)
        XCTAssertEqual(after.width, before.width, accuracy: 0.5)
        XCTAssertGreaterThan(after.height, before.height + 15)
    }

    #if os(macOS)
    // MARK: - Pictures to look at

    /// Draws each panel of the vectors as a PNG into the folder `PF_STATS_DUMP` names.
    @MainActor func testRenderThePanelsOnRequest() throws {
        guard let folder = ProcessInfo.processInfo.environment["PF_STATS_DUMP"] else {
            throw XCTSkip("PF_STATS_DUMP names no folder")
        }
        BrandFont.registerIfNeeded()
        let face = CTFontCreateWithName("Geist-Medium" as CFString, 13, nil)
        let file = CTFontCopyAttribute(face, kCTFontURLAttribute) as? URL
        print("stats dump: \(CTFontCopyPostScriptName(face)) from \(file?.path ?? "nowhere")")
        for name in try Self.vectors().keys {
            try write(panel(name), to: "\(folder)/apple-\(name).png")
        }
        try write(
            panel("compact"), to: "\(folder)/apple-compact-bottom-trailing.png",
            trailing: true, bottom: true)
    }

    @MainActor private func write(
        _ panel: StatsPanel, to path: String, trailing: Bool = false, bottom: Bool = false
    ) throws {
        let renderer = ImageRenderer(
            content: StatsPanelView(panel, trailing: trailing, bottom: bottom)
                .padding(24).background(Color(white: 0.45)))
        renderer.scale = 2
        let image = NSBitmapImageRep(cgImage: try XCTUnwrap(renderer.cgImage))
        try image.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: path))
        XCTAssertFalse(try Data(contentsOf: URL(fileURLWithPath: path)).isEmpty, path)
    }
    #endif
}

// The statistics overlay as the core lays it out, for StatsPanelView to paint, and the decoder of
// the text it crosses the C ABI as. The comment of `hud::encode_panel` in the core is the format;
// StatsPanelTests replays the core's own output from clients/shared.

import Foundation

/// One size of the overlay. Every word and number is ready to draw.
public struct StatsPanel: Sendable, Equatable {
    /// Compact is one line of fields. Normal and Detailed are a grid.
    public enum Layout: Sendable, Equatable {
        case chip([String])
        case grid(Grid)
    }

    public var layout: Layout
    /// Set only while this device runs on its battery.
    public var battery: Battery?
    /// Whole sentences, such as a warning.
    public var notes: [PunktfunkConnection.HudLine]

    public init(
        layout: Layout, battery: Battery? = nil, notes: [PunktfunkConnection.HudLine] = []
    ) {
        self.layout = layout
        self.battery = battery
        self.notes = notes
    }

    public struct Battery: Sendable, Equatable {
        public var percent: Int
        public var low: Bool
    }

    /// `columns` are three, left to right: frames, latency, link. A column can be empty.
    public struct Grid: Sendable, Equatable {
        public var player: String?
        public var mode: String
        public var facts: [String]
        public var preset: String?
        public var columns: [[Section]]

        public init(
            player: String? = nil, mode: String, facts: [String], preset: String? = nil,
            columns: [[Section]]
        ) {
            self.player = player
            self.mode = mode
            self.facts = facts
            self.preset = preset
            self.columns = columns
        }
    }

    /// `note` follows the title: the unit its rows share, or what the figures are.
    public struct Section: Sendable, Equatable {
        public var title: String
        public var note: String
        public var chart: Chart?
        public var rows: [Row]

        public init(title: String, note: String = "", chart: Chart? = nil, rows: [Row]) {
            self.title = title
            self.note = note
            self.chart = chart
            self.rows = rows
        }
    }

    /// `key` is the series of the section's chart that this row names, `pairs` the figures under it.
    public struct Row: Sendable, Equatable {
        public var label: String
        public var value: String
        public var unit: String
        public var role: PunktfunkConnection.HudLine.Role
        public var key: Key?
        public var pairs: [Pair]

        public init(
            _ label: String, _ value: String, unit: String = "",
            role: PunktfunkConnection.HudLine.Role = .primary, key: Key? = nil, pairs: [Pair] = []
        ) {
            self.label = label
            self.value = value
            self.unit = unit
            self.role = role
            self.key = key
            self.pairs = pairs
        }
    }

    public struct Pair: Sendable, Equatable {
        public var label: String
        public var value: String
    }

    /// `top` is the value at the chart's upper edge. A stack's first series is the lowest.
    public struct Chart: Sendable, Equatable {
        public enum Kind: String, Sendable { case frames, stack, link, load }
        public var kind: Kind
        public var top: Double
        public var series: [Series]
    }

    /// One point a second, the newest last. `nil` = not measured in that second.
    public struct Series: Sendable, Equatable {
        public var key: Key
        public var points: [Double?]
    }

    public enum Key: String, Sendable {
        case received, presented, host, network, hostNetwork = "host_network", decode, display
        case bitrate, target, lost, gpu, cpu
    }

    /// The most points a chart draws, one a second.
    public static let span = 60

    /// The bitrate, Mbit/s, and the latency of the whole way, ms, in a Detailed panel of the
    /// Advanced words: there each stage's row names its series, and the whole's names none.
    /// Nil where the window measured none.
    public var headline: (mbits: Double?, latencyMs: Double?) {
        guard case .grid(let grid) = layout else { return (nil, nil) }
        let sections = grid.columns.joined()
        let rate = sections.lazy.flatMap(\.rows).first { $0.key == .bitrate }
        let whole = sections.first { $0.chart?.kind == .stack }?.rows.first { $0.key == nil }
        return (rate.flatMap { Double($0.value) }.flatMap { $0 > 0 ? $0 : nil },
                whole.flatMap { Double($0.value) })
    }
}

extension StatsPanel {
    /// The panel `text` holds. A record, a chart kind, a key and a field this build does not know
    /// are skipped. A text that breaks the format is no panel.
    static func decode(_ text: String) -> StatsPanel? { try? parse(text) }

    private struct Broken: Error {}

    /// One line: a tag, then its fields. A field can be empty.
    private struct Record {
        let fields: [Substring]
        init(_ line: Substring) {
            fields = line.split(separator: "\t", omittingEmptySubsequences: false)
        }

        var tag: Substring { fields[0] }

        func text(_ i: Int) throws -> String {
            guard i < fields.count else { throw Broken() }
            return String(fields[i])
        }

        func number<N: LosslessStringConvertible>(_ i: Int) throws -> N {
            guard let n = N(try text(i)) else { throw Broken() }
            return n
        }

        func role(_ i: Int) throws -> PunktfunkConnection.HudLine.Role {
            .init(rawValue: try number(i)) ?? .primary
        }
    }

    private static func parse(_ text: String) throws -> StatsPanel {
        let records = text.split(separator: "\n").map(Record.init)[...]
        func texts(_ tag: String) throws -> [String] {
            try records.filter { $0.tag == tag }.map { try $0.text(1) }
        }
        let layout: Layout
        switch records.first?.tag {
        case "chip": layout = .chip(try texts("field"))
        case "grid":
            let columns = try runs("column", in: records).map {
                try runs("section", in: $0).map(section)
            }
            guard let mode = try texts("mode").first, columns.count == 3 else { throw Broken() }
            layout = .grid(Grid(
                player: try texts("player").first, mode: mode, facts: try texts("fact"),
                preset: try texts("preset").first, columns: columns))
        default: throw Broken()
        }
        return StatsPanel(
            layout: layout,
            battery: try records.first { $0.tag == "battery" }.map {
                let percent: Int = try $0.number(1)
                guard 0...100 ~= percent else { throw Broken() }
                return Battery(percent: percent, low: try $0.text(2) == "1")
            },
            notes: try records.filter { $0.tag == "note" }.map {
                .init(role: try $0.role(1), text: try $0.text(2))
            })
    }

    /// Each `tag` record with the records up to the next one of its kind: what belongs to it.
    private static func runs(
        _ tag: String, in records: ArraySlice<Record>
    ) -> [ArraySlice<Record>] {
        let starts = records.indices.filter { records[$0].tag == tag }
        return zip(starts, starts.dropFirst() + [records.endIndex]).map { records[$0..<$1] }
    }

    private static func section(_ records: ArraySlice<Record>) throws -> Section {
        let head = records[records.startIndex]
        return Section(
            title: try head.text(1), note: try head.text(2),
            chart: try records.first { $0.tag == "chart" }.flatMap { try chart($0, in: records) },
            rows: try runs("row", in: records).map(row))
    }

    private static func chart(_ head: Record, in records: ArraySlice<Record>) throws -> Chart? {
        guard let kind = Chart.Kind(rawValue: try head.text(1)) else { return nil }
        let top: Double = try head.number(2)
        guard top > 0, top.isFinite else { throw Broken() }
        let series: [Series] = try records.filter { $0.tag == "series" }.compactMap {
            let points = try $0.text(2).split(separator: " ").map { Double($0) }
            return Key(rawValue: try $0.text(1)).map { Series(key: $0, points: points.suffix(span)) }
        }
        return Chart(kind: kind, top: top, series: series)
    }

    private static func row(_ records: ArraySlice<Record>) throws -> Row {
        let head = records[records.startIndex]
        return Row(
            try head.text(3), try head.text(4), unit: try head.text(5), role: try head.role(1),
            key: Key(rawValue: try head.text(2)),
            pairs: try records.filter { $0.tag == "pair" }.map {
                Pair(label: try $0.text(1), value: try $0.text(2))
            })
    }
}

// The statistics over a stream: the core's `StatsPanel` laid out and painted. Compact is a capsule.
// Normal and Detailed are a plate with a head, three columns of sections and a foot of sentences.
// The core decides every word, number and chart.
//
// Sizes are points at scale 1, multiplied by `unit`. The columns have fixed least widths, so the
// panel grows with the text as one piece, and `ShrinkToFit` draws it smaller as one piece where the
// screen has less room.

import PunktfunkShared
import SwiftUI

public struct StatsPanelView: View {
    private typealias Role = PunktfunkConnection.HudLine.Role

    private let panel: StatsPanel
    private let trailing: Bool
    private let bottom: Bool
    private let scale: Double
    /// Follows the system's text size.
    @ScaledMetric(relativeTo: .caption) private var textSize: CGFloat = 1

    /// `scale` is the player's Statistics size. `trailing` and `bottom` say which screen edges the
    /// panel sits against: Compact's sentences go on the other side of the capsule.
    public init(_ panel: StatsPanel, trailing: Bool, bottom: Bool, scale: Double = 1) {
        self.panel = panel
        self.trailing = trailing
        self.bottom = bottom
        self.scale = scale
    }

    private var unit: CGFloat {
        #if os(tvOS)
        // A TV is 800 units high on every Punktfunk client, and 1080 points on tvOS.
        1080 / 800 * textSize * scale
        #else
        textSize * scale
        #endif
    }

    private var isChip: Bool { if case .chip = panel.layout { true } else { false } }

    public var body: some View {
        ShrinkToFit {
            VStack(alignment: trailing ? .trailing : .leading, spacing: 8 * unit) {
                if bottom { chipNotes }
                // One plate for every size, so a size change morphs it.
                Group {
                    switch panel.layout {
                    case .chip(let fields): chip(fields)
                    case .grid(let grid): self.grid(grid)
                    }
                }
                .modifier(Plate(radius: (isChip ? 17 : 14) * unit, edge: unit))
                if !bottom { chipNotes }
            }
        }
    }

    // MARK: - Compact

    private func chip(_ fields: [String]) -> some View {
        HStack(spacing: 6 * unit) {
            ForEach(Array(fields.enumerated()), id: \.offset) { i, field in
                if i > 0 { line("·", Ink.third) }
                line(field, Ink.text)
            }
            if let battery = panel.battery {
                batteryFigure(battery).padding(.leading, 4 * unit)
            }
        }
        .font(font(14, .medium))
        .frame(height: 34 * unit)
        .padding(.horizontal, 14 * unit)
    }

    @ViewBuilder private var chipNotes: some View {
        if isChip, !panel.notes.isEmpty {
            OwnWidth(most: 344 * unit) { sentences }
                .padding(.vertical, 8 * unit)
                .padding(.horizontal, 12 * unit)
                .modifier(Plate(radius: 14 * unit, edge: unit))
        }
    }

    // MARK: - Normal and Detailed

    private func grid(_ grid: StatsPanel.Grid) -> some View {
        let detailed = grid.columns.joined().contains { $0.chart != nil }
        // Frames, latency, link. A longer language widens a column.
        let least: [CGFloat] = detailed ? [150, 190, 170] : [85, 99, 114]
        return VStack(alignment: .leading, spacing: 8 * unit) {
            head(grid)
            rule
            HStack(alignment: .top, spacing: 28 * unit) {
                ForEach(Array(zip(grid.columns, least).enumerated()), id: \.offset) { _, column in
                    OwnWidth(least: column.1 * unit) {
                        VStack(alignment: .leading, spacing: 10 * unit) {
                            ForEach(Array(column.0.enumerated()), id: \.offset) { _, section in
                                self.section(section, detailed: detailed)
                            }
                        }
                    }
                }
            }
            if !panel.notes.isEmpty {
                rule
                // Wraps to the columns' width and never widens the plate.
                sentences.frame(idealWidth: 0, maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(12 * unit)
    }

    /// A hairline from one edge of the plate to the other.
    private var rule: some View {
        Rectangle().fill(.white.opacity(0.12)).frame(height: unit).padding(.horizontal, -12 * unit)
    }

    /// What the stream is, then the preset and the battery at the right end.
    private func head(_ grid: StatsPanel.Grid) -> some View {
        HStack(spacing: 0) {
            line([grid.player, grid.mode].compactMap { $0 }.joined(separator: " · "), Ink.text)
            line(grid.facts.map { " · \($0)" }.joined(), Ink.second)
            if grid.preset != nil || panel.battery != nil {
                Spacer(minLength: 28 * unit)
                HStack(spacing: 12 * unit) {
                    if let preset = grid.preset { line(preset, Ink.third).font(font(12)) }
                    if let battery = panel.battery { batteryFigure(battery) }
                }
            }
        }
        .font(font(13, .medium))
        .frame(height: 18 * unit)
    }

    /// A caption, the chart in Detailed, and the rows. In Detailed a row spans the column and the
    /// rows are the chart's legend. In Normal the numbers stand beside their labels.
    private func section(_ section: StatsPanel.Section, detailed: Bool) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 0) {
                line(section.title, Ink.third).font(font(12, .semibold))
                if !section.note.isEmpty { line(" · \(section.note)", Ink.third) }
            }
            .frame(height: 18 * unit)
            if let chart = section.chart {
                Canvas { ctx, size in StatsChart(chart: chart, unit: unit, size: size).draw(&ctx) }
                    .frame(height: 34 * unit)
                    .clipped()
                    .padding(.top, 3 * unit)
                    .padding(.bottom, 5 * unit)
                    .accessibilityHidden(true)
            }
            ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                self.row(row, in: section, detailed: detailed)
                if !row.pairs.isEmpty { pairs(row.pairs) }
            }
        }
        .font(font(12))
    }

    private func row(
        _ row: StatsPanel.Row, in section: StatsPanel.Section, detailed: Bool
    ) -> some View {
        HStack(spacing: 6 * unit) {
            if detailed {
                keyMark(row.key, in: section.chart)
                line(row.label, Ink.second)
                Spacer(minLength: 12 * unit)
            } else {
                cell(row.label, Ink.second, among: section.rows.map(\.label), .leading)
            }
            cell(
                row.value, row.role == .warn ? Ink.fault : Ink.text,
                among: section.rows.map { Self.roomy($0.value) }, .trailing
            )
            .font(font(13, .medium))
            if section.rows.contains(where: { !$0.unit.isEmpty }) {
                cell(row.unit, Ink.third, among: section.rows.map(\.unit), .leading)
            }
        }
        .frame(height: 18 * unit)
    }

    /// A text as wide as the widest of `column`, so the cells of every row line up.
    private func cell(
        _ text: String, _ ink: Color, among column: [String], _ alignment: Alignment
    ) -> some View {
        ZStack(alignment: alignment) {
            ForEach(Array(column.enumerated()), id: \.offset) { _, other in
                line(other, .clear).hidden()
            }
            line(text, ink)
        }
    }

    /// `value` with three figures before the point: the room its column keeps for a larger one, so
    /// a number that changes never resizes the panel.
    static func roomy(_ value: String) -> String {
        let whole = value.prefix { $0 != "." }.filter(\.isNumber).count
        return String(repeating: "0", count: max(0, 3 - whole)) + value
    }

    /// The figures that belong to the row above them, under its label. They wrap to the column's
    /// width and never widen it.
    private func pairs(_ pairs: [StatsPanel.Pair]) -> some View {
        WrapLayout(spacing: 12 * unit, lineSpacing: 0) {
            ForEach(Array(pairs.enumerated()), id: \.offset) { _, pair in
                HStack(spacing: 0) {
                    line(pair.label, Ink.third)
                    line(" \(pair.value)", Ink.second).font(font(12, .medium))
                }
                .frame(height: 17 * unit)
            }
        }
        .frame(idealWidth: 0, maxWidth: .infinity, alignment: .leading)
        .padding(.leading, 14 * unit)
        .padding(.bottom, 2 * unit)
    }

    /// The mark that joins a row to its series in `chart`. A row without one keeps the mark's room.
    private func keyMark(_ key: StatsPanel.Key?, in chart: StatsPanel.Chart?) -> some View {
        Group {
            if let key, let chart {
                if key == .target {
                    HStack(spacing: 2 * unit) {
                        ForEach(0..<2, id: \.self) { _ in
                            Rectangle().fill(.white.opacity(0.6)).frame(width: 3 * unit, height: unit)
                        }
                    }
                } else {
                    RoundedRectangle(cornerRadius: 2 * unit).fill(StatsChart.ink(key, in: chart))
                }
            } else {
                Color.clear
            }
        }
        .frame(width: 8 * unit, height: 8 * unit)
    }

    // MARK: - Parts

    private var sentences: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(panel.notes.enumerated()), id: \.offset) { _, note in
                // Geist's own line is 1.3 of its size: 15.6 of the 17 a line takes.
                Text(verbatim: note.text)
                    .foregroundStyle(note.role == .warn ? Ink.fault : Ink.second)
                    .lineSpacing(1.4 * unit)
                    .padding(.vertical, 0.7 * unit)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(font(12))
    }

    /// The charge as a cell of four bars beside its percent.
    private func batteryFigure(_ battery: StatsPanel.Battery) -> some View {
        let ink = battery.low ? Ink.lowBattery : Ink.second
        return HStack(spacing: 6 * unit) {
            Canvas { ctx, _ in
                ctx.scaleBy(x: unit, y: unit)
                ctx.translateBy(x: 0.6, y: 0.6)
                let cell = CGRect(x: 0, y: 0, width: 15.5, height: 9)
                ctx.stroke(Path(roundedRect: cell, cornerRadius: 2), with: .color(ink), lineWidth: 1.2)
                let nub = CGRect(x: 17, y: 2.5, width: 1.8, height: 4)
                ctx.fill(Path(roundedRect: nub, cornerRadius: 0.9), with: .color(ink))
                let bar = (cell.width - 3.2) / 4
                for i in 0..<min(4, (battery.percent + 24) / 25) {
                    let x = 2 + CGFloat(i) * bar
                    ctx.fill(
                        Path(CGRect(x: x, y: 1.6, width: bar - 0.8, height: 5.8)), with: .color(ink))
                }
            }
            .frame(width: 19.4 * unit, height: 10.2 * unit)
            line("\(battery.percent) %", ink)
        }
        .font(font(12))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: L10n.overlayBattery(value: "\(battery.percent)%")))
    }

    /// Text that keeps to one line.
    private func line(_ text: String, _ ink: Color) -> some View {
        Text(verbatim: text).foregroundStyle(ink).lineLimit(1).fixedSize()
    }

    /// Every figure is one width, so a number that changes moves nothing beside it.
    private func font(_ size: CGFloat, _ weight: BrandFont.Weight = .regular) -> Font {
        .geistFixed(size * unit, weight).monospacedDigit()
    }
}

/// Text by weight: a figure, a word, a caption or a unit. Red is a fault or a low battery.
private enum Ink {
    static let text = Color.white.opacity(0.92)
    static let second = Color.white.opacity(0.70)
    static let third = Color.white.opacity(0.55)
    static let fault = Color(red: 1, green: 147 / 255, blue: 138 / 255)
    static let lowBattery = Color(red: 237 / 255, green: 79 / 255, blue: 71 / 255)
}

/// What stands behind text over the picture. The edge keeps it readable on a bright one.
private struct Plate: ViewModifier {
    let radius: CGFloat
    let edge: CGFloat

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .background(.black.opacity(0.62), in: shape)
            .overlay(shape.strokeBorder(.white.opacity(0.22), lineWidth: edge))
    }
}

extension View {
    /// The panel's plate, for a small block beside the panel.
    public func statsPlate() -> some View { modifier(Plate(radius: 14, edge: 1)) }
}

/// The last minute of one section, the newest second at the right edge.
private struct StatsChart {
    let chart: StatsPanel.Chart
    let unit: CGFloat
    let size: CGSize

    /// A stack's bands from its foot up.
    private static let bands = [0.74, 0.52, 0.35, 0.22]

    /// The ink of a series: the figure that counts is strong and the one beside it dim.
    static func ink(_ key: StatsPanel.Key, in chart: StatsPanel.Chart) -> Color {
        if chart.kind == .stack {
            let band = chart.series.firstIndex { $0.key == key } ?? bands.count
            return .white.opacity(bands[min(band, bands.count - 1)])
        }
        return switch key {
        case .lost: Ink.fault
        case .received, .cpu, .target: .white.opacity(0.45)
        default: .white.opacity(0.9)
        }
    }

    private var foot: CGFloat { size.height - unit }

    func draw(_ ctx: inout GraphicsContext) {
        switch chart.kind {
        case .frames:
            area(.presented, ctx)
            line(.received, ctx)
            line(.presented, ctx)
        case .stack: stack(ctx)
        case .link:
            area(.bitrate, ctx)
            line(.target, ctx, StrokeStyle(lineWidth: unit, dash: [3 * unit, 3 * unit]))
            line(.bitrate, ctx)
            losses(ctx)
        case .load:
            line(.cpu, ctx)
            line(.gpu, ctx)
        }
        let base = CGRect(x: 0, y: foot, width: size.width, height: unit)
        ctx.fill(Path(base), with: .color(.white.opacity(0.16)))
    }

    private func points(_ key: StatsPanel.Key) -> [Double?] {
        chart.series.first { $0.key == key }?.points ?? []
    }

    /// Where second `i` of `count` stands with `value`.
    private func point(_ i: Int, of count: Int, _ value: Double) -> CGPoint {
        CGPoint(
            x: CGFloat(StatsPanel.span - count + i) * size.width / CGFloat(StatsPanel.span - 1),
            y: foot - min(max(value / chart.top, 0), 1) * (size.height - 3 * unit))
    }

    /// The runs of seconds that all have a figure. A second without one is a gap.
    private func runs(_ key: StatsPanel.Key) -> [[CGPoint]] {
        let points = points(key)
        return points.enumerated()
            .split { $0.element == nil }
            .map { $0.map { point($0.offset, of: points.count, $0.element ?? 0) } }
    }

    private func line(
        _ key: StatsPanel.Key, _ ctx: GraphicsContext, _ style: StrokeStyle? = nil
    ) {
        let style = style ?? StrokeStyle(lineWidth: 1.25 * unit, lineCap: .round, lineJoin: .round)
        for run in runs(key) {
            // From the first point to itself, so that a lone second is a dot.
            let path = Path { $0.addLines([run[0]] + run) }
            ctx.stroke(path, with: .color(Self.ink(key, in: chart)), style: style)
        }
    }

    private func area(_ key: StatsPanel.Key, _ ctx: GraphicsContext) {
        let fade = GraphicsContext.Shading.linearGradient(
            Gradient(colors: [.white.opacity(0.18), .white.opacity(0)]),
            startPoint: .zero, endPoint: CGPoint(x: 0, y: size.height))
        for run in runs(key) {
            let ground = [run[run.count - 1], run[0]].map { CGPoint(x: $0.x, y: size.height) }
            ctx.fill(Path { $0.addLines(run + ground) }, with: fade)
        }
    }

    /// Each series on top of the one before it, so the upper edge is their sum.
    private func stack(_ ctx: GraphicsContext) {
        var floor = [Double](repeating: 0, count: chart.series.first?.points.count ?? 0)
        for band in chart.series {
            let top = zip(floor, band.points).map { $0 + ($1 ?? 0) }
            let edges = [top, floor].map { edge in
                edge.enumerated().map { point($0.offset, of: edge.count, $0.element) }
            }
            let outline = Path { $0.addLines(edges[0] + edges[1].reversed()) }
            ctx.fill(outline, with: .color(Self.ink(band.key, in: chart)))
            floor = top
        }
    }

    /// A mark at the foot for each second that lost frames.
    private func losses(_ ctx: GraphicsContext) {
        let lost = points(.lost)
        let second = size.width / CGFloat(StatsPanel.span)
        for (i, n) in lost.enumerated() where (n ?? 0) > 0 {
            let x = CGFloat(StatsPanel.span - lost.count + i) * second
            let mark = CGRect(
                x: x - unit / 2, y: foot - 10 * unit, width: second + unit, height: 10 * unit)
            ctx.fill(Path(mark), with: .color(Ink.fault))
        }
    }
}

/// Its child at the child's own width, from `least` to `most`, whatever room is offered. What can
/// wrap inside, such as a sentence, then wraps to that width.
private struct OwnWidth: Layout {
    var least: CGFloat = 0
    var most: CGFloat = .infinity

    private func size(_ child: LayoutSubview) -> CGSize {
        let width = min(max(child.sizeThatFits(.unspecified).width, least), most)
        return CGSize(
            width: width, height: child.sizeThatFits(.init(width: width, height: nil)).height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews.first.map(size) ?? .zero
    }

    func placeSubviews(
        in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
    ) {
        guard let child = subviews.first else { return }
        child.place(at: bounds.origin, proposal: ProposedViewSize(size(child)))
    }
}

/// The content at its own size, or drawn smaller as one piece where there is less room for it.
private struct ShrinkToFit<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        Room {
            OwnWidth { content }.visualEffect { content, own in
                let room = own.bounds(of: .named(Self.space))?.width ?? own.size.width
                return content.scaleEffect(
                    own.size.width > 0 ? min(1, room / own.size.width) : 1, anchor: .topLeading)
            }
        }
        .coordinateSpace(.named(Self.space))
    }

    nonisolated private static var space: String { "stats-room" }

    /// As large as its child, or as much smaller in the child's proportions as the room is.
    private struct Room: Layout {
        func sizeThatFits(
            proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
        ) -> CGSize {
            guard let own = subviews.first?.sizeThatFits(.unspecified), own.width > 0, own.height > 0
            else { return .zero }
            let fit = min(
                1, (proposal.width ?? .infinity) / own.width,
                (proposal.height ?? .infinity) / own.height)
            return CGSize(width: own.width * fit, height: own.height * fit)
        }

        func placeSubviews(
            in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
        ) {
            subviews.first?.place(at: bounds.origin, proposal: .unspecified)
        }
    }
}

// Children in centred, balanced rows: the profile picker's tiles.

import SwiftUI

/// Children of one width in centred rows, as many across as fit. The rows are balanced: four
/// children where three fit sit two over two.
public struct BalancedRows: Layout {
    /// The gap between two children in a row.
    public var spacing: CGFloat
    /// The gap between two rows.
    public var rowSpacing: CGFloat
    /// The most children in a row. With no width proposed this is the row's length, so a
    /// container that sizes to its content gets rows and not one line.
    public var across: Int

    public init(spacing: CGFloat, rowSpacing: CGFloat, across: Int = .max) {
        self.spacing = spacing
        self.rowSpacing = rowSpacing
        self.across = across
    }

    /// How many of `count` children each row holds when `fit` fit across: the fewest rows that
    /// hold them all, filled evenly, the first rows taking what an even split leaves over.
    public static func split(_ count: Int, across fit: Int) -> [Int] {
        guard count > 0 else { return [] }
        let lines = (count + max(fit, 1) - 1) / max(fit, 1)
        return (0..<lines).map { count / lines + ($0 < count % lines ? 1 : 0) }
    }

    public func sizeThatFits(
        proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
    ) -> CGSize {
        let rows = rows(subviews, width: proposal.width ?? .infinity)
        return CGSize(
            width: rows.map(\.width).max() ?? 0,
            height: rows.map(\.height).reduce(0, +) + rowSpacing * CGFloat(max(rows.count - 1, 0)))
    }

    public func placeSubviews(
        in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
    ) {
        var y = bounds.minY
        for row in rows(subviews, width: bounds.width) {
            var x = bounds.midX - row.width / 2
            for (view, size) in zip(subviews[row.children], row.sizes) {
                view.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + rowSpacing
        }
    }

    private struct Row {
        let children: Range<Int>
        let sizes: [CGSize]
        let width: CGFloat
        let height: CGFloat
    }

    private func rows(_ subviews: Subviews, width: CGFloat) -> [Row] {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        guard let widest = sizes.map(\.width).max(), widest > 0 else { return [] }
        let room = width.isFinite ? Int((width + spacing) / (widest + spacing)) : sizes.count
        let fit = min(room, across)
        var start = 0
        return Self.split(sizes.count, across: fit).map { count in
            let row = Array(sizes[start..<start + count])
            defer { start += count }
            return Row(
                children: start..<start + count, sizes: row,
                width: row.map(\.width).reduce(0, +) + spacing * CGFloat(count - 1),
                height: row.map(\.height).max() ?? 0)
        }
    }
}

// The stats overlay's palette, shared by the stream's HUD and the VR window.

import SwiftUI

public extension PunktfunkConnection.HudLine.Role {
    /// Quiet: breakdowns recede, and only a warning is allowed to shout.
    var style: AnyShapeStyle {
        switch self {
        case .primary: AnyShapeStyle(.primary)
        case .detail: AnyShapeStyle(.secondary)
        case .muted: AnyShapeStyle(.tertiary)
        case .warn: AnyShapeStyle(.orange)
        }
    }
}

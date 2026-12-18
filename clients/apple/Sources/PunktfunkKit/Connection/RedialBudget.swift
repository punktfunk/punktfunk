// The core's redial budget for one stream (`punktfunk_redial_*`): the wait before dialing a lost
// session's host again. A redial that connects carries the budget on; a dial the player starts
// takes a new one. One caller at a time: the app's session on the main actor, or a VR stream on
// its serial queue.

import Foundation
import PunktfunkCore

public final class RedialBudget {
    private let handle: OpaquePointer = punktfunk_redial_new()

    public init() {}

    deinit { punktfunk_redial_free(handle) }

    /// The wait before the next dial after a lost link or a redial that did not connect; nil
    /// once the budget is spent: the connection is lost.
    public func next() -> Duration? {
        let ms = punktfunk_redial_next_ms(handle)
        return ms < 0 ? nil : .milliseconds(ms)
    }

    /// A redial connected and its stream is up. A minute of streaming fills the budget again.
    public func streamed() {
        punktfunk_redial_streamed(handle)
    }
}

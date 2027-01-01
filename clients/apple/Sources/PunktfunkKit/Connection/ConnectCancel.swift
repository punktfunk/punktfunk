import PunktfunkCore

/// Ends one connect from any thread: what the host's operator was asked is withdrawn, and the
/// connect fails. A connect that has returned keeps its connection.
public final class ConnectCancel: @unchecked Sendable {
    // Written once here; the calls that take it only read the pointer.
    let handle = punktfunk_connect_cancel_new()

    public init() {}

    public func cancel() {
        punktfunk_connect_cancel(handle)
    }

    deinit {
        punktfunk_connect_cancel_free(handle)
    }
}

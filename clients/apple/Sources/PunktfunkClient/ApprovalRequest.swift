import Foundation
import PunktfunkKit

/// A fresh `pair=required`/unknown host pending a trust decision: drives both the "request access
/// vs. pair with PIN" choice and the subsequent approval wait.
struct ApprovalRequest {
    let host: StoredHost
    /// What a request must be answered as: the host's advert's fingerprints, or its link's. A
    /// typed host has none, and is offered the PIN only.
    let pins: HostPins?
    /// Tells this request's answer from a later one's.
    var token = UUID()
    /// The dial itself raised this wait: the host parked a plain connect. It ends with that dial.
    var viaDial = false
    /// What the host's operator sees this device as. nil until the host asked, and until then
    /// the wait is a connect like any other.
    var deviceCode: String?
    /// A link's connect, run with the newly pinned host once pairing lands. Nil for every other
    /// way in: pairing alone never streams.
    var thenConnect: (@MainActor (StoredHost) -> Void)?
    /// Why a request for access came back to this choice: the host takes a PIN instead.
    var said: String?
}

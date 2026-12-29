// One side of a window (CONTEXT.md, *Side*): the session it plays and what its connect asks.
// The window keeps fullscreen, links and the menu bar; everything here is this side's alone.

import Combine
import PunktfunkKit
import SwiftUI

/// A side's session, ring, wake wait and connect prompts. A window holds it as a `@StateObject`,
/// so the session lives exactly as long as the side, and keys the side's view by `id`. Every
/// change of the model, the ring or the waker publishes here too: a view that observes the side
/// redraws when any of them does.
@MainActor
final class Side: ObservableObject, Identifiable {
    /// The side's identity, which its session's controllers are placed under.
    let id: UUID
    let model: SessionModel
    /// The quick-action ring (design/touch-client-overlay.md §2), one per session. iOS opens it
    /// with the two-finger twist or the exit disc, tvOS with a short Back on the remote, macOS
    /// with ⌃⌥⇧O or the Stream menu, an iPad keyboard with ⌃⌥⇧O; a pad opens it with `Select+A`
    /// on all three (§2.5, §2.6).
    let ring = RingState()
    /// Wakes a sleeping host and waits for it to come back online before connecting (drives the
    /// "Waking…" phase of the connect overlay). Available on every platform (`WakePolicy`).
    let waker = HostWaker()
    /// What this side's connect flow keeps between taps.
    let flowLife = ConnectFlow.Life()

    @Published var pairingTarget: StoredHost?
    /// A link's connect, waiting on the PIN pairing it detoured through (`pairingBinding`
    /// drops it when the pair screen closes).
    var pairThen: (@MainActor (StoredHost) -> Void)?
    /// A fresh `pair=required`/unknown host the user tapped: drives the choice between no-PIN
    /// delegated approval ("Request Access") and the SPAKE2 PIN ceremony.
    @Published var approvalChoice: ApprovalRequest?
    /// A delegated-approval connect is in flight (host parks it until the operator approves):
    /// drives the cancelable "Waiting for approval" prompt and the pin-as-paired on success.
    @Published var awaitingApproval: ApprovalRequest?
    /// The join through an invite this side asks about, dials or waits on.
    @Published var join: InviteJoin?
    /// The profile picker a connect waits on.
    @Published var profileAsk: ProfileAsk?
    /// The wait for a profile's seat to come up, before the dial.
    @Published var seatWait: SeatWait?
    /// The password prompt of a profile on a person's own account, before the dial.
    @Published var unlockAsk: UnlockAsk?
    @Published var takeOverAsk: TakeOverAsk?
    /// The console could not be built on this device (`ConsoleHomeView.onFailed`).
    @Published var consoleFailed = false
    /// The stats-OFF tier's touch-exit disc window (`StreamScene`), opened at each session start.
    /// Read on iOS and visionOS only.
    @Published var showTouchExit = false

    private var relays: [AnyCancellable] = []

    init() {
        let model = SessionModel()
        self.model = model
        id = model.side
        let changes = [model.objectWillChange, ring.objectWillChange, waker.objectWillChange]
        relays = changes.map { $0.sink { [weak self] _ in self?.objectWillChange.send() } }
    }

    /// `pairingTarget` for every pair screen: closing one drops a link's waiting connect, so a
    /// cancelled link never streams after a later pairing of the same host.
    var pairingBinding: Binding<StoredHost?> {
        Binding(
            get: { self.pairingTarget },
            set: {
                self.pairingTarget = $0
                if $0 == nil { self.pairThen = nil }
            })
    }

    /// Pairing ceremony succeeded — pin the host in `store`. Only a link's pairing goes on to
    /// stream; otherwise the next tap does. The guard backstops a stale ceremony surfacing after
    /// dismissal (PairSheet also self-discards those).
    func handlePaired(_ host: StoredHost, _ paired: PairedHost, store: HostStore) {
        guard pairingTarget?.id == host.id else { return }
        // The record that holds the pin now, which is another when this one folded.
        let kept = store.pin(host.id, fingerprint: paired.fingerprint, pqPin: paired.pqPin)
        guard let then = pairThen else { return }
        pairThen = nil
        var pinned = host
        (pinned.pinnedSHA256, pinned.pqPin) = (paired.fingerprint, paired.pqPin)
        then(kept ?? pinned)
    }
}

// PIN pairing sheet. The host shows the pairing PIN in its web console (port 47992 →
// Pairing; a headless host armed at startup also prints it to its terminal); the user
// types it here. The ceremony is SPAKE2, so a wrong PIN buys an
// attacker exactly one online guess — for the user a typo just means "try again" (the
// host rate-limits ceremonies: `PAIRING_COOLDOWN`). Success returns the host's now-VERIFIED
// fingerprint: the caller pins it, no manual comparison needed, and the host stores this
// client's identity in return.
//
// This is the TOUCH/desktop presentation (and tvOS's, where the focus engine drives the same
// fields). A controller can't reach a `Form`'s text fields on iOS/macOS, so the console pairs on
// its own screen instead — same ceremony, via the shared `PairCeremony`.

import Accessibility
import Foundation
import PunktfunkKit
import SwiftUI

struct PairSheet: View {
    @Environment(\.dismiss) private var dismiss
    let host: StoredHost
    /// Called with the verified host fingerprint and its ML-DSA-87 pin after a successful ceremony.
    let onPaired: (PairedHost) -> Void

    @State private var pin = ""
    // Same source the connect path knocks with (`DeviceName.current`), so a device the operator
    // approves from the console's pending list and one that pairs by PIN land under one name.
    @State private var clientName = DeviceName.current
    @StateObject private var ceremony = PairCeremony()

    private var busy: Bool { ceremony.busy }
    private var errorText: String? { ceremony.errorText }
    #if os(tvOS)
    private enum EditField: String, Identifiable {
        case pin, clientName
        var id: String { rawValue }
    }
    @State private var editing: EditField?
    #else
    @FocusState private var pinFocused: Bool
    /// A capture's seeded PIN keeps the keyboard up, as a typed one does.
    var shotFocus = false
    #endif

    var body: some View {
        #if os(tvOS)
        VStack(spacing: 24) {
            Text(L10n.pairIntroPinOnly)
                .font(.geist(22, relativeTo: .callout)) // TV-legible (system callout is ~25 there)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            TVFieldRow(
                label: String(localized: L10n.pairPin), value: pin,
                placeholder: String(localized: L10n.pairPinPlaceholder)
            ) { editing = .pin }
            TVFieldRow(
                label: String(localized: L10n.pairDeviceName), value: clientName,
                placeholder: "Apple TV"
            ) { editing = .clientName }
            if let errorText {
                Text(errorText)
                    .font(.geist(22, relativeTo: .callout))
                    .foregroundStyle(.red)
            }
            HStack(spacing: 32) {
                Button(L10n.commonCancel, role: .cancel) {
                    ceremony.abandon()
                    dismiss()
                }
                if busy {
                    ProgressView()
                }
                Button(L10n.pairAction) { runCeremony() }
                    .disabled(busy || pin.asciiDigits.isEmpty)
            }
            .padding(.top, 12)
        }
        .frame(maxWidth: 1000)
        .padding(60)
        .navigationTitle(L10n.pairTitle(host: host.displayName))
        .onDisappear { ceremony.abandon() }
        .fullScreenCover(item: $editing) { field in
            switch field {
            case .pin:
                TVTextEntry(
                    title: String(localized: L10n.pairPin), text: pin,
                    keyboardType: .numberPad
                ) {
                    pin = $0.asciiDigits
                    editing = nil
                }
            case .clientName:
                TVTextEntry(title: String(localized: L10n.pairDeviceName), text: clientName) {
                    clientName = $0
                    editing = nil
                }
            }
        }
        #else
        VStack(spacing: 0) {
            Form {
                Section {
                    TextField(
                        String(localized: L10n.pairPin), text: $pin,
                        prompt: Text(L10n.pairPinPlaceholder))
                        .font(.geist(16, relativeTo: .body))
                        #if os(iOS) || os(visionOS)
                        .keyboardType(.numberPad)
                        #endif
                        .focused($pinFocused)
                        .onAppear { pinFocused = pin.isEmpty || shotFocus }
                    TextField(
                        String(localized: L10n.pairDeviceName), text: $clientName,
                        prompt: Text(L10n.pairDeviceNamePlaceholder))
                        #if os(tvOS)
                        .labelsHidden() // prefilled → tvOS floats the label off-center
                        #endif
                } header: {
                    Label(L10n.pairTitle(host: host.displayName), systemImage: "lock.shield")
                        .foregroundStyle(.tint)
                } footer: {
                    Text(L10n.pairIntroPinOnly)
                        .font(.geist(12, relativeTo: .caption))
                        .foregroundStyle(.secondary)
                }
                if let errorText {
                    Section {
                        Text(errorText)
                            .font(.geist(16, relativeTo: .callout))
                            .foregroundStyle(.red)
                    }
                }
            }
            .formStyle(.grouped)
            #if os(macOS)
            // The grouped form's system text is oversized next to the app's Geist on the Mac;
            // iOS keeps the body size a touch target wants (as AddHostSheet does).
            .font(.geist(12, relativeTo: .callout))
            .controlSize(.small)
            #endif
            HStack {
                Button(L10n.commonCancel, role: .cancel) {
                    ceremony.abandon()
                    dismiss()
                }
                #if !os(tvOS)
                .keyboardShortcut(.cancelAction)
                #endif
                Spacer()
                if busy {
                    ProgressView()
                        .controlSize(.small)
                        .padding(.trailing, 8)
                }
                Button(L10n.pairAction) { runCeremony() }
                    .glassProminentButtonStyle()
                    #if !os(tvOS)
                    .keyboardShortcut(.defaultAction)
                    #endif
                    .disabled(busy || pin.asciiDigits.isEmpty)
            }
            #if os(iOS) || os(visionOS)
            .controlSize(.large)
            #endif
            .padding(16)
        }
        #if os(macOS)
        .frame(width: 400)
        .fixedSize(horizontal: false, vertical: true)
        #endif
        #if os(iOS) || os(visionOS)
        // Bottom sheet instead of a full-screen modal (Liquid Glass background on iOS 26).
        // .medium rests; .large is included so the sheet grows to keep the Pair/Cancel row
        // above the keyboard when the PIN field is focused. Hide the grabber while the ceremony
        // is in flight — dismissal is disabled then (interactiveDismissDisabled), so a drag
        // would only rubber-band; the always-enabled Cancel button is the exit.
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(busy ? .hidden : .visible)
        #endif
        .interactiveDismissDisabled(busy)
        // A refusal is felt and read aloud; clearing it for the next try is silent.
        .sensoryFeedback(.error, trigger: errorText) { _, new in new != nil }
        .onChange(of: errorText) { _, new in announce(new) }
        .onDisappear { ceremony.abandon() } // any other dismissal path
        #endif
    }

    /// VoiceOver reads the refusal as it shows. High priority: the focused field's own speech
    /// would cut a default one off.
    private func announce(_ error: String?) {
        guard let error else { return }
        var line = AttributedString(error)
        line.accessibilitySpeechAnnouncementPriority = .high
        AccessibilityNotification.Announcement(line).post()
    }

    private func runCeremony() {
        ceremony.run(
            host: host.address, port: host.port, pin: pin, clientName: clientName
        ) { paired in
            onPaired(paired)
            dismiss()
        }
    }
}

#if DEBUG
extension PairSheet {
    /// Screenshot-harness seed (`ShotScenes`). The untouched sheet shows an empty PIN field, a
    /// DISABLED "Pair", and — because the client name defaults to the device's own — whatever
    /// the capture simulator is called. Seeding both fields captures the ceremony as a user
    /// meets it, mid-entry, with a live primary button.
    ///
    /// An extension so `PairSheet` keeps its memberwise initialiser, and THIS file so it can reach
    /// the private state.
    init(
        host: StoredHost, shotPIN: String, shotClientName: String, shotFocus: Bool = false,
        onPaired: @escaping (PairedHost) -> Void
    ) {
        self.init(host: host, onPaired: onPaired)
        _pin = State(initialValue: shotPIN)
        _clientName = State(initialValue: shotClientName)
        #if !os(tvOS)
        self.shotFocus = shotFocus
        #endif
    }
}
#endif

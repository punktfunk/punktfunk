// Trust-on-first-use prompt: shown over the live-but-blurred stream when connecting to an
// unpinned host. The user compares the fingerprint of the certificate this connection is held to
// with the host's own, or drops this and runs the PIN pairing ceremony instead.
//
// Controller-drivable (A trust, B cancel, X pair instead) through `TrustControllerInput`: the
// card appears mid-connect with capture disabled (ContentView blurs the stream and stops
// forwarding), so nothing else reads the pad. A Siri Remote reaches the buttons through the
// focus engine.

import Foundation
import PunktfunkKit
import SwiftUI

struct TrustCardView: View {
    /// `HostPins.certificate`, never the name: an advert can state another host's name.
    let fingerprint: Data
    let onCancel: () -> Void
    let onTrust: () -> Void
    let onPairInstead: () -> Void

    #if os(iOS) || os(visionOS) || os(macOS) || os(tvOS)
    /// Observed so the legend appears the moment a pad wakes up mid-prompt — and so it stays
    /// absent for the mouse/touch users this card is otherwise for.
    @ObservedObject private var gamepads = GamepadManager.shared
    #endif

    var body: some View {
        // A phone on its side can be shorter than the card: it scrolls then, rather than
        // truncating the fingerprint.
        ViewThatFits(in: .vertical) {
            content
            ScrollView { content }
        }
        .padding(28)
        .frame(maxWidth: 440)
        // Floating trust card over the blurred stream — Liquid Glass on 26+, .regularMaterial
        // fallback below. The inner fingerprint box stays .quaternary (content, not glass).
        .glassBackground(RoundedRectangle(cornerRadius: 18, style: .continuous))
        #if os(iOS) || os(visionOS) || os(macOS) || os(tvOS)
        .background {
            TrustControllerInput(onTrust: onTrust, onCancel: onCancel, onPairInstead: onPairInstead)
        }
        #endif
        // Off a phone's edges in portrait.
        .padding(16)
        // The stream behind it is not reachable until the choice is made.
        .accessibilityAddTraits(.isModal)
    }

    private var content: some View {
        VStack(spacing: 14) {
            Image(systemName: "lock.shield")
                .font(.system(size: 36, weight: .light))
                .foregroundStyle(.tint)
            Text(L10n.trustTitle)
                .font(.geist(20, .semibold, relativeTo: .title3))
            Text(L10n.trustExplain)
                .font(.geist(16, relativeTo: .callout))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            Text(Self.format(fingerprint: fingerprint))
                .font(.system(.callout, design: .monospaced))
                // Every digit is the check: a narrow phone wraps the groups, never cuts or shrinks.
                .fixedSize(horizontal: false, vertical: true)
                #if !os(tvOS)
                .textSelection(.enabled)
                #endif
                .padding(10)
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            HStack(spacing: 12) {
                Button(L10n.commonCancel, role: .cancel, action: onCancel)
                    #if !os(tvOS)
                    .keyboardShortcut(.cancelAction)
                    #endif
                Button(L10n.trustAccept, action: onTrust)
                    // Opaque prominent, NOT glass: this card is itself a glass panel
                    // (`body`'s .glassBackground), and glass-on-glass loses contrast — a tinted
                    // bordered button reads cleanly over glass (HIG). The sheet primaries stay
                    // glass because the system manages the sheet's own glass layering.
                    .buttonStyle(.borderedProminent)
                    #if !os(tvOS)
                    .keyboardShortcut(.defaultAction)
                    #endif
            }
            #if os(iOS) || os(visionOS)
            .controlSize(.large)
            #endif
            // The verified alternative to eyeballing hex: drop this session and run the SPAKE2
            // PIN ceremony instead.
            Button(action: onPairInstead) {
                Text(L10n.pairUsePin)
                    #if os(iOS) || os(visionOS)
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                    #endif
            }
                #if os(macOS)
                .buttonStyle(.link)
                #else
                .buttonStyle(.borderless)
                #endif
                .font(.geist(16, relativeTo: .callout))
            #if os(iOS) || os(visionOS) || os(macOS) || os(tvOS)
            // Only with a pad attached: controller glyphs in front of a trackpad user would be
            // naming buttons they don't have.
            if gamepads.active != nil {
                GamepadHintBar(hints: [
                    .init(
                        glyph: buttonGlyph(\.buttonA, fallback: "a.circle"),
                        text: String(localized: L10n.trustAccept),
                        action: onTrust),
                    .init(
                        glyph: buttonGlyph(\.buttonX, fallback: "x.circle"),
                        text: String(localized: L10n.pairUsePin),
                        action: onPairInstead),
                    .init(
                        glyph: buttonGlyph(\.buttonB, fallback: "b.circle"),
                        text: String(localized: L10n.commonCancel),
                        action: onCancel),
                ])
                .padding(.top, 2)
            }
            #endif
        }
    }

    /// 64 hex chars → four groups per line, two lines — easy to compare by eye.
    private static func format(fingerprint: Data) -> String {
        let hex = fingerprint.hexLower
        let groups = stride(from: 0, to: hex.count, by: 8).map { i -> String in
            let start = hex.index(hex.startIndex, offsetBy: i)
            let end = hex.index(start, offsetBy: min(8, hex.count - i))
            return String(hex[start..<end])
        }
        return groups.chunks(of: 4).map { $0.joined(separator: " ") }.joined(separator: "\n")
    }
}

#if os(iOS) || os(visionOS) || os(macOS) || os(tvOS)
/// Controller binding for the trust prompt: A trusts, B cancels, X runs the PIN ceremony instead.
/// The same zero-size-backing-view shape as `ConnectOverlay`'s `ConnectControllerInput` — mounted
/// for exactly as long as the card is up, and `GamepadMenuInput`'s snapshot-on-start swallows
/// whatever button was still held when it appeared (the A press that started the connect is
/// usually still down).
///
/// Nothing else is polling the pad here: capture is off for the duration of the prompt, and the
/// home screens are unmounted behind the session view.
///
/// This covers an EXTENDED gamepad on every platform, tvOS included — the trust card stands
/// between a pad-only Apple TV user and every unknown host. A Siri Remote reaches these buttons
/// through the focus engine or not at all.
private struct TrustControllerInput: View {
    let onTrust: () -> Void
    let onCancel: () -> Void
    let onPairInstead: () -> Void
    @State private var input = GamepadMenuInput(manager: .shared)

    var body: some View {
        Color.clear
            .frame(width: 0, height: 0)
            .onAppear {
                input.onConfirm = onTrust
                input.onBack = onCancel
                input.onTertiary = onPairInstead
                input.start()
            }
            .onDisappear { input.stop() }
    }
}
#endif

private extension Array {
    func chunks(of size: Int) -> [[Element]] {
        stride(from: 0, to: count, by: size).map { Array(self[$0..<Swift.min($0 + size, count)]) }
    }
}

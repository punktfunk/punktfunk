// A pad session on screen (CONTEXT.md, *Pad session*): this device is a controller for a host, and
// the game shows on the host. The screen names the host, says how a controller leaves, and has
// Disconnect. A controller's presses belong to the game, so none of them works anything here.

import GameController
import PunktfunkKit
import PunktfunkShared
import SwiftUI

struct ControllerScreen: View {
    @ObservedObject var model: SessionModel
    @ObservedObject private var pads = GamepadManager.shared

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            #if os(iOS) || os(visionOS)
            if model.virtualPadShown, let pad = model.virtualPad {
                VirtualPadLayer(
                    config: padLayout, wire: pad, openRing: { _ in model.toggleVirtualPad() })
            } else {
                card
            }
            #else
            card
            #endif
        }
        // Dark over black, whatever the system look.
        .environment(\.colorScheme, .dark)
        #if os(iOS) || os(visionOS)
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        #endif
        .modifier(PadsStayTheGames())
    }

    private var card: some View {
        VStack(spacing: 14) {
            Image(systemName: "gamecontroller.fill")
                .font(.system(size: 34))
                .foregroundStyle(.white.opacity(0.9))
                .accessibilityHidden(true)
            Text(L10n.controllerConnected(host: model.activeHost?.displayName ?? ""))
                .font(.geist(19, .bold, relativeTo: .title3))
                .foregroundStyle(.white)
            Text(hint)
                .font(.geist(13, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.6))
            #if os(iOS) || os(visionOS)
            Button(L10n.ringPad, systemImage: "gamecontroller") { model.toggleVirtualPad() }
                .buttonStyle(.bordered)
                .padding(.top, 6)
            #endif
            Button(L10n.commonDisconnect) { model.disconnect() }
                .buttonStyle(.bordered)
        }
        .multilineTextAlignment(.center)
        .padding(28)
        .frame(maxWidth: 380)
        .glassBackground(RoundedRectangle(cornerRadius: 26, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 26, style: .continuous)
                .strokeBorder(.white.opacity(0.12), lineWidth: 1))
        .padding(40)
    }

    /// How a controller leaves; with none connected, that instead.
    private var hint: String {
        let connected = pads.board.controllers.contains { $0.pad != nil }
        return (connected ? model.padLeaveHint : nil) ?? String(localized: L10n.padNoneDetected)
    }

    #if os(iOS) || os(visionOS)
    /// The player's layout with its quick-actions button in place even where they hid it: here it
    /// takes the virtual controller down, and nothing else on the layer does.
    private var padLayout: PadConfig {
        var pad = OverlayConfig.parse(model.settings.overlayActions).pad
        pad.controls["ring"]?.hidden = false
        pad.controlsNarrow["ring"]?.hidden = false
        return pad
    }
    #endif
}

/// Asks the system to send every controller press to GameController alone, as the stream view
/// does, or visionOS turns a press into a pinch. On iPadOS a press can still reach UIKit. A Mac's
/// buttons hear no controller.
private struct PadsStayTheGames: ViewModifier {
    func body(content: Content) -> some View {
        #if os(iOS) || os(visionOS)
        if #available(iOS 18.0, *) {
            content.handlesGameControllerEvents(matching: .gamepad)
        } else {
            content
        }
        #else
        content
        #endif
    }
}

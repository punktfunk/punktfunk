// The question before a Mac's first VR stream: may games on the host know where the player looks.
// `VrLauncher.start` raises it on the window that starts the stream, as a sheet like the app's other
// questions before a connect. `VrGazeConsent` keeps the answer; the switch in settings changes it.

import PunktfunkKit
import SwiftUI

/// A VR stream that waits for the player's answer.
struct VrGazeAsk: Identifiable {
    let id = UUID()
    /// Starts the stream, whatever the answer was.
    let start: @MainActor () -> Void
}

/// Shows `ask` over a screen that can start VR. Elsewhere than on the Mac nothing sets it.
struct VrGazeQuestion: ViewModifier {
    @Binding var ask: VrGazeAsk?

    func body(content: Content) -> some View {
        #if os(macOS)
        content.sheet(item: $ask) { VrGazeQuestionView(ask: $0) }
        #else
        content
        #endif
    }
}

#if os(macOS)
/// No button is the Return default, so nobody agrees by accident. Escape is Don't share, and the
/// sheet closes no other way.
private struct VrGazeQuestionView: View {
    let ask: VrGazeAsk
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L10n.appleVrGazeTitle).font(.geist(16, .semibold, relativeTo: .headline))
            Text(L10n.appleVrGazeBody)
                .font(.geist(13, relativeTo: .body))
                .foregroundStyle(.secondary)
            HStack {
                Spacer()
                Button(L10n.appleVrGazeDontShare) { answer(false) }
                    .keyboardShortcut(.cancelAction)
                Button(L10n.appleVrGazeShare) { answer(true) }
            }
            .padding(.top, 4)
        }
        .padding(16)
        .frame(width: 400)
        .fixedSize(horizontal: false, vertical: true)
        .interactiveDismissDisabled()
    }

    private func answer(_ share: Bool) {
        VrGazeConsent.answer(share)
        dismiss()
        ask.start()
    }
}
#endif

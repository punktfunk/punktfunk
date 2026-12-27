// The sheet of a join through an invite: what joining means, asked before anything is sent; this
// device's code while the person who sent the invite decides; and why it led to no stream.

import PunktfunkKit
import SwiftUI

#if os(iOS) || os(macOS)
struct JoinSheet: View {
    let join: InviteJoin
    /// Join, or Try again.
    let onJoin: () -> Void
    let onCancel: () -> Void

    /// What Punktfunk's invite server keeps. Another server's operator answers for that one.
    private static let privacyPolicy = URL(string: "https://punktfunk.unom.io/legal/privacy")!

    #if os(macOS)
    /// What a copy came to, a moment between the buttons.
    @State private var doneLine: String?
    #endif

    /// This device's code, shown and sent as one and the same text.
    private var deviceCode: String? { ClientIdentityStore.waitingCode(byInvite: true) }

    var body: some View {
        VStack(spacing: 0) {
            // A phone on its side, or a large text size, scrolls; the buttons stay in place.
            ViewThatFits(in: .vertical) {
                content
                ScrollView { content }
            }
            .frame(maxHeight: .infinity)
            buttons
        }
        #if os(macOS)
        .frame(width: 400)
        .fixedSize(horizontal: false, vertical: true)
        #else
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(join.isDialing ? .hidden : .visible)
        #endif
        .interactiveDismissDisabled(join.isDialing)
    }

    private var content: some View {
        VStack(spacing: 14) {
            // The name is the sender's text: a plain string is drawn as it is, never as markup.
            Text(verbatim: L10n.joinTitle(host: join.host.displayName))
                .font(.geist(20, .semibold, relativeTo: .title3))
                .accessibilityAddTraits(.isHeader)
            switch join.step {
            case .ask: question
            case .joining: ProgressView().controlSize(.large).padding(.vertical, 12)
            case .waiting: code
            case .failed(let why, _):
                Text(verbatim: why)
                    .font(.geist(16, relativeTo: .callout))
                    .foregroundStyle(.secondary)
            }
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .padding(24)
        .frame(maxWidth: .infinity)
    }

    @ViewBuilder private var question: some View {
        Group {
            Text(L10n.joinApprovalHint)
            if let link = join.link {
                Text(verbatim: link.serverHint)
                if link.usesPunktfunkServer {
                    Link(String(localized: L10n.joinPrivacyPolicy), destination: Self.privacyPolicy)
                }
            }
        }
        .font(.geist(16, relativeTo: .callout))
        .foregroundStyle(.secondary)
    }

    @ViewBuilder private var code: some View {
        if let deviceCode {
            Text(verbatim: deviceCode)
                .font(.system(.title, design: .monospaced).weight(.semibold))
                // Every digit is the check: a narrow phone wraps the groups, never cuts them.
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
                .padding(12)
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        }
        Group {
            Text(L10n.joinSendCodeHint)
            Text(L10n.joinStartsItself)
        }
        .font(.geist(16, relativeTo: .callout))
        .foregroundStyle(.secondary)
        ProgressView()
    }

    private var buttons: some View {
        HStack {
            Button(L10n.commonCancel, role: .cancel, action: onCancel)
                .keyboardShortcut(.cancelAction)
            Spacer()
            switch join.step {
            case .ask: primary(L10n.joinAction, action: onJoin)
            case .waiting: if let deviceCode { send(deviceCode) }
            case .failed(_, retry: true): primary(L10n.commonRetry, action: onJoin)
            case .joining, .failed: EmptyView()
            }
        }
        #if os(iOS)
        .controlSize(.large)
        #endif
        .padding(16)
        #if os(macOS)
        .modifier(DoneLine(line: $doneLine, alignment: .center))
        #endif
    }

    /// Sends the code alone, for the chat the invite came through.
    private func send(_ code: String) -> some View {
        #if os(macOS)
        primary(L10n.joinCopyCode) {
            LinkClipboard.copy(code)
            doneLine = String(localized: L10n.joinCodeCopied)
        }
        #else
        ShareLink(item: code) { Label(L10n.joinShareCode, systemImage: "square.and.arrow.up") }
            .glassProminentButtonStyle()
        #endif
    }

    private func primary(
        _ title: LocalizedStringResource, action: @escaping () -> Void
    ) -> some View {
        Button(title, action: action)
            .glassProminentButtonStyle()
            .keyboardShortcut(.defaultAction)
    }
}
#endif

#if os(iOS)
/// The half minute or so that iOS grants an app that just left the screen: the join waits on while
/// the person sends the code from another app. After that iOS suspends it, and the return dials
/// again (`InviteJoin.returned`).
@MainActor
final class JoinHold {
    private var task = UIBackgroundTaskIdentifier.invalid

    func begin() {
        guard task == .invalid else { return }
        task = UIApplication.shared.beginBackgroundTask(withName: "join-wait") { [weak self] in
            self?.end()
        }
    }

    func end() {
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        task = .invalid
    }
}
#endif

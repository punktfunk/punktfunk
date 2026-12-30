// Send text: a field of this device's own over the stream. The system keyboard, its input methods
// and dictation compose there, and the host gets the finished text. The stream itself has no field
// to compose in, so typing straight into it can't take Chinese, Japanese or Korean.

import PunktfunkKit
import SwiftUI

extension SessionModel {
    /// Why text typed here can't go to the host now; nil while it can.
    var sendTextRefusal: String? {
        guard let conn = connection, phase == .streaming, conn.canSendKeyboard, conn.hostSupportsText
        else { return String(localized: L10n.ringHostNotOffered) }
        return nil
    }
}

#if os(iOS)
/// The bar while `model.typing`, above whatever keyboard is up. The draft outlives it.
struct SendTextBar: ViewModifier {
    @ObservedObject var model: SessionModel
    let shown: Bool
    @StateObject private var field = ComposeField()
    @State private var tookKeys = false

    func body(content: Content) -> some View {
        content.safeAreaInset(edge: .bottom, spacing: 0) {
            if shown, model.typing {
                VStack(spacing: 6) {
                    if let refusal = model.sendTextRefusal {
                        Text(verbatim: refusal)
                            .font(.footnote)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .glassBackground(Capsule())
                    }
                    bar
                }
                .onAppear(perform: takeKeys)
                .onDisappear(perform: returnKeys)
                // The host can stop taking text while the bar is up.
                .onReceive(NotificationCenter.default.publisher(for: .punktfunkCapsChanged)) { _ in
                    field.objectWillChange.send()
                }
            }
        }
    }

    /// Close, the field, and send. With nothing typed, send is the host's Enter key.
    private var bar: some View {
        HStack(spacing: 10) {
            Button { model.typing = false } label: { disc("xmark") }
                .accessibilityLabel(L10n.commonClose)
            Hosted(field: field)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 14)
                .frame(minHeight: 40)
                .glassBackground(Capsule())
            Button(action: field.confirm) { disc(field.isEmpty ? "return" : "arrow.up") }
                .accessibilityLabel(
                    field.isEmpty ? Text(verbatim: keyLegend("enter")) : Text(L10n.commonSend))
                .disabled(model.sendTextRefusal != nil)
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    private func disc(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.headline.weight(.semibold))
            .dynamicTypeSize(...DynamicTypeSize.large)
            .frame(width: 40, height: 40)
            .glassBackground(Circle(), interactive: true)
            .contentShape(Circle())
    }

    /// A hardware keyboard writes in the field while the bar is up, and on the host again after.
    private func takeKeys() {
        field.model = model
        tookKeys = model.mouseCaptured
        if tookKeys { capture(false) }
    }

    private func returnKeys() {
        if tookKeys { capture(true) }
    }

    private func capture(_ on: Bool) {
        if let conn = model.connection { streamSlot(.releaseInput, conn, capture: on) }
    }
}

/// UIKit's field: Return sends and the keyboard stays up, which SwiftUI's own can't do. It takes
/// the keyboard as soon as it is on screen.
private final class ComposeField: UITextField, UITextFieldDelegate, ObservableObject {
    weak var model: SessionModel?
    @Published private(set) var isEmpty = true
    /// The text on its way to the host. The next one waits for it.
    private var sending: Task<Void, Never>?

    convenience init() {
        self.init(frame: .zero)
        delegate = self
        addAction(UIAction { [unowned self] _ in isEmpty = !hasText }, for: .editingChanged)
        font = .preferredFont(forTextStyle: .body)
        adjustsFontForContentSizeCategory = true
        placeholder = String(localized: L10n.ringSendText)
        returnKeyType = .send
        // The text may be a command or a path: it goes out as typed.
        autocapitalizationType = .none
        autocorrectionType = .no
        smartQuotesType = .no
        smartDashesType = .no
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { becomeFirstResponder() }
    }

    func textFieldShouldReturn(_ field: UITextField) -> Bool {
        submit()
        return false
    }

    /// The keyboard's own hide key, or the stream taking the keyboard back.
    func textFieldDidEndEditing(_ field: UITextField) {
        if model?.typing == true { model?.typing = false }
    }

    /// The send button takes what an input method still composes as it stands.
    func confirm() {
        unmarkText()
        submit()
    }

    /// Sends the draft, or Enter without one. Text an input method still composes stays, and so
    /// does a draft the host can't take now.
    func submit() {
        guard markedTextRange == nil, let model, let conn = model.connection else { return }
        guard model.sendTextRefusal == nil else { return objectWillChange.send() } // shows why
        let draft = text ?? ""
        sending = Task { [sending] in
            await sending?.value
            guard model.connection === conn else { return }
            if draft.isEmpty {
                conn.press(0x0D) // VK_RETURN
            } else {
                await conn.write(draft)
            }
        }
        text = ""
        isEmpty = true
    }
}

private struct Hosted: UIViewRepresentable {
    let field: ComposeField
    func makeUIView(context: Context) -> ComposeField { field }
    func updateUIView(_ field: ComposeField, context: Context) {}
}

extension PunktfunkConnection {
    fileprivate func press(_ vk: UInt32) {
        send(.key(vk, down: true))
        send(.key(vk, down: false, tapRelease: true))
    }

    /// In portions: an older host takes events as datagrams, and a long burst of those loses some.
    fileprivate func write(_ text: String) async {
        for (n, scalar) in text.unicodeScalars.enumerated() {
            if n % 32 == 31 { try? await Task.sleep(for: .milliseconds(10)) }
            if scalar == "\t" { press(0x09) } else { send(.text(scalar)) } // the field keeps no newline
        }
    }
}
#endif

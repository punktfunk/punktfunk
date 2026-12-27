// Start in VR on a Vision Pro: opens the immersive space, streams a saved host into it, and brings the
// app's window back at the end. The session is `VisionVrSession`; the space is `VisionVrScene`.
//
// The app's window closes while the space is up: the system draws a window in front of the space, and one
// that is only made invisible keeps its bar and its place there. A new window opens before the space goes,
// in front of the wearer wherever they stand by then, so there is always one of the two.

#if os(visionOS)
import CompositorServices
import PunktfunkKit
import SwiftUI

private let launchLog = ClientLog(category: "vr")

@MainActor
final class VisionVrLauncher: ObservableObject {
    static let shared = VisionVrLauncher()

    /// What the scenes of the app can do, from `VisionVrScene`'s environment.
    struct Scenes {
        let openSpace: OpenImmersiveSpaceAction
        let dismissSpace: DismissImmersiveSpaceAction
        let openWindow: OpenWindowAction
        let dismissWindow: DismissWindowAction
    }

    /// Why the last stream ended, or did not start; nil when the wearer ended it.
    @Published var endMessage: String?
    private(set) var endTitle = L10n.appleLiveEnded
    /// A stream runs, starts or ends.
    private(set) var isLive = false
    var scenes: Scenes?
    private var hostName = ""
    private var dial: VisionVrSession.Dial?
    private var session: VisionVrSession?
    private var isActive = false
    /// The app's windows were closed for the stream, and none has come since.
    private var windowIsGone = false
    private let screen = DisplaySleepGuard()

    /// The offer is off until the maintainer turns it on. One stream at a time: a window that streams would
    /// stand in front of the space.
    var canStart: Bool {
        UserDefaults.standard.bool(forKey: DefaultsKey.visionVr) && !isLive && !SessionModel.isStreaming
            && SessionModel.controllerHost == nil
    }

    /// Dials with this device's identity and the host's pins, on the settings a normal connect with `preset`
    /// resolves; `VrDial.offer` says which of them a VR stream takes.
    func start(_ host: StoredHost, preset: PresetSelection) {
        guard canStart else { return }
        let settings = EffectiveSettings.resolve(host: host, selection: preset, catalog: PresetStore.shared.catalog)
        open(host.displayName) { headset, width, height, rate in
            // Blocking Keychain work on the first load; the dial runs off the main thread.
            let identity = (try? ClientIdentityStore.shared.load())?.identity
            return try VrDial.connect(
                host: host, settings: settings, headset: headset, width: width, height: height, refreshMilliHz: rate,
                identity: identity, pq: ClientIdentityStore.pqTrust(for: host))
        }
    }

    private func open(_ name: String, dial: @escaping VisionVrSession.Dial) {
        guard let scenes, !isLive else { return }
        (isLive, hostName, self.dial, endMessage) = (true, name, dial, nil)
        screen.acquire()
        Task {
            let answer = await scenes.openSpace(id: VisionVrScene.id)
            guard answer == .opened else {
                launchLog.warning("vr space not opened: \(answer)")
                return await ended(answer == .userCancelled ? .stopped : .spaceUnavailable)
            }
            // It may have ended by now, and then the window has to stay. Its layer may still be to come.
            guard session != nil || self.dial != nil else { return }
            windowIsGone = true
            scenes.dismissWindow(id: PunktfunkClientApp.mainSceneID)
        }
    }

    /// The space's layer is there.
    func run(in layer: LayerRenderer) {
        guard let dial else { return }
        self.dial = nil
        session = VisionVrSession(host: hostName, layer: layer, dial: dial, onEnd: { [weak self] in await self?.ended($0) })
        guard let session else {
            Task { await ended(.spaceUnavailable) }
            return
        }
        session.setActive(isActive)
        session.start()
    }

    /// Opens a window, waits until it shows, then dismisses the space. One that does not come within 3 s
    /// comes when the wearer opens the app again, and has the message then.
    private func ended(_ end: VrStreamEnd) async {
        (session, dial) = (nil, nil)
        if windowIsGone {
            scenes?.openWindow(id: PunktfunkClientApp.mainSceneID)
            for _ in 0..<30 where windowIsGone { try? await Task.sleep(for: .milliseconds(100)) }
            if windowIsGone { launchLog.warning("no window after a vr stream") }
        }
        await scenes?.dismissSpace()
        isLive = false
        screen.release()
        (endTitle, endMessage) = (end.alertTitle, end.message(host: hostName))
    }

    /// A window of the app came up. One that comes during a stream is the wearer's, who left the space for it.
    func windowCame() {
        guard windowIsGone else { return }
        windowIsGone = false
        session?.stop()
    }

    func recentred() { session?.recentred() }

    /// An alert of the system sends the app to the background and only pauses the space, so the stream stays.
    /// Another app takes the space away, which the session hears from its presenter.
    func appBecame(_ phase: ScenePhase) {
        isActive = phase == .active
        session?.setActive(isActive)
    }

    #if DEBUG
    private var hasPreviewed = false

    /// `PUNKTFUNK_VR_PREVIEW=<seconds>` opens the space right after launch and dials nothing: the waiting
    /// room and the card stay so long, then the stream ends as one to a host that can't be reached.
    func previewIfAsked() {
        guard !hasPreviewed, let asked = ProcessInfo.processInfo.environment["PUNKTFUNK_VR_PREVIEW"],
              let seconds = Double(asked), seconds > 0 else { return }
        hasPreviewed = true
        open("Preview") { _, _, _, _ in
            Thread.sleep(forTimeInterval: seconds)
            throw PunktfunkClientError.connectFailed
        }
    }
    #endif
}

/// The space a VR stream fills. Nothing opens it but `VisionVrLauncher`.
struct VisionVrScene: Scene {
    static let id = "vr"
    @Environment(\.openImmersiveSpace) private var openSpace
    @Environment(\.dismissImmersiveSpace) private var dismissSpace
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        ImmersiveSpace(id: Self.id) {
            CompositorLayer(configuration: VrSpaceConfiguration()) { VisionVrLauncher.shared.run(in: $0) }
                // Only once the origin has moved: the presenter takes an earlier call for another recentring.
                .onWorldRecenter { if $0 == .ended { VisionVrLauncher.shared.recentred() } }
        }
        .immersionStyle(selection: .constant(.full), in: .full)
        // The game draws the wearer's hands.
        .upperLimbVisibility(.hidden)
        .onChange(of: phase, initial: true) { _, phase in
            VisionVrLauncher.shared.scenes = .init(
                openSpace: openSpace, dismissSpace: dismissSpace, openWindow: openWindow, dismissWindow: dismissWindow)
            VisionVrLauncher.shared.appBecame(phase)
        }
    }
}

/// On the app's main window: tells the launcher that it is there, and says why the last VR stream ended.
struct VisionVrWindow: ViewModifier {
    @ObservedObject private var launcher = VisionVrLauncher.shared

    func body(content: Content) -> some View {
        content
            .onAppear {
                launcher.windowCame()
                #if DEBUG
                launcher.previewIfAsked()
                #endif
            }
            .alert(launcher.endTitle, isPresented: Binding(
                get: { launcher.endMessage != nil }, set: { if !$0 { launcher.endMessage = nil } })
            ) {
                Button(L10n.commonOk, role: .cancel) {}
            } message: {
                Text(launcher.endMessage ?? "")
            }
    }
}
#endif

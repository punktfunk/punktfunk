// Start in VR on a Vision Pro: streams a saved host into the immersive space, which is `VisionVrScene`. The
// order of the space, the window and the stream is `VisionVrRun`'s; the stream is `VisionVrSession`.

#if os(visionOS)
import CompositorServices
import PunktfunkKit
import SwiftUI

private let launchLog = ClientLog(category: "vr")

/// Publishes when a stream starts and ends, and nothing else: the home and a host's page observe it for their
/// offer.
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

    /// Why the last stream ended, or did not start.
    final class End: ObservableObject {
        /// Nil when the wearer ended it.
        @Published var message: String?
        fileprivate(set) var title = L10n.appleLiveEnded
    }

    let end = End()
    /// The stream that runs, starts or ends.
    @Published private var run: VisionVrRun<LayerRenderer>?
    var isLive: Bool { run != nil }
    var scenes: Scenes?
    private var isActive = false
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
        end.message = nil
        let run = VisionVrRun<LayerRenderer>(
            scenes: VisionVrScenes(
                openSpace: {
                    let answer = await scenes.openSpace(id: VisionVrScene.id)
                    if answer == .opened { return nil }
                    launchLog.warning("vr space not opened: \(answer)")
                    return answer == .userCancelled ? .stopped : .spaceUnavailable
                },
                dismissSpace: { await scenes.dismissSpace() },
                openWindow: { scenes.openWindow(id: PunktfunkClientApp.mainSceneID) },
                dismissWindow: { scenes.dismissWindow(id: PunktfunkClientApp.mainSceneID) },
                holdAwake: { [screen] in $0 ? screen.acquire() : screen.release() }),
            keepAwake: UserDefaults.standard.object(forKey: DefaultsKey.keepAwake) as? Bool ?? SettingDefault.keepAwake,
            isActive: isActive,
            makeStream: { layer, onEnd in VisionVrSession(host: name, layer: layer, dial: dial, onEnd: onEnd) },
            onOver: { [weak self] end in
                self?.run = nil
                self?.end.title = end.alertTitle
                self?.end.message = end.message(host: name)
            })
        self.run = run
        run.open()
    }

    func run(in layer: LayerRenderer) { run?.layerCame(layer) }
    func windowCame() { run?.windowCame() }
    func recentred() { run?.recentred() }

    func appBecame(_ phase: ScenePhase) {
        isActive = phase == .active
        run?.setActive(isActive)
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
        // A space the system brought back at launch would have no stream.
        .restorationBehavior(.disabled)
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
    @ObservedObject private var end = VisionVrLauncher.shared.end

    func body(content: Content) -> some View {
        content
            .onAppear {
                VisionVrLauncher.shared.windowCame()
                #if DEBUG
                VisionVrLauncher.shared.previewIfAsked()
                #endif
            }
            .alert(end.title, isPresented: Binding(get: { end.message != nil }, set: { if !$0 { end.message = nil } })) {
                Button(L10n.commonOk, role: .cancel) {}
            } message: {
                Text(end.message ?? "")
            }
    }
}
#endif

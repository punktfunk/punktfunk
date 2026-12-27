// The statistics over a stream, and beside them the Apple-only chrome: the capture hint, the mute and
// the Disconnect button. The core lays the panel out (`SessionModel.statsPanel`) and
// `StatsPanelView` paints it. `.off` never reaches this view (StreamScene and the curve's HUD
// attachment mount it only above `.off`).

import PunktfunkKit
import SwiftUI

struct StreamHUDView: View {
    @ObservedObject var model: SessionModel
    let connection: PunktfunkConnection
    var placement: HUDPlacement = .topTrailing
    let verbosity: StatsVerbosity
    /// The player's Statistics size on top of the system text size; 1 is the stock look.
    var scale: Double = 1
    /// What the screen's rounded corners and the camera take from each side of the picture.
    var safeArea = EdgeInsets()

    var body: some View {
        // The chrome stands on the side away from the screen's edge, at its own size: a panel that
        // shrinks to a narrow screen never takes a button's touch target with it.
        VStack(alignment: placement.isTrailing ? .trailing : .leading, spacing: 8) {
            if placement.isBottom { chrome }
            if let panel {
                StatsPanelView(
                    panel, trailing: placement.isTrailing, bottom: placement.isBottom, scale: scale)
            }
            if !placement.isBottom { chrome }
        }
        .padding(insets)
    }

    /// The core's panel. On tvOS its foot states a limited session's access: the floating chip the
    /// other platforms show would cover more of the picture on a TV.
    private var panel: StatsPanel? {
        #if os(tvOS)
        var panel = model.statsPanel
        if verbosity != .compact, model.notices.accessLimited {
            panel?.notes.insert(.init(role: .detail, text: accessLine), at: 0)
        }
        return panel
        #else
        return model.statsPanel
        #endif
    }

    /// tvOS has none: a focusable button would steal the controller's A press from the host, and
    /// `exitHintText` teaches how to leave. Compact shows the capsule alone.
    @ViewBuilder private var chrome: some View {
        #if !os(tvOS)
        if verbosity != .compact {
            VStack(alignment: placement.isTrailing ? .trailing : .leading, spacing: 6) {
                // Shown only until input is captured, and only where the session's live grants
                // allow a capture. How to release it is on the Stream menu.
                if !model.mouseCaptured, connection.canSendPointer || connection.canSendKeyboard {
                    Text(captureHint)
                        .font(.geist(11, relativeTo: .caption2))
                        .foregroundStyle(.white.opacity(0.7))
                }
                HStack(spacing: 12) {
                    // Absent, not greyed, when the session sends no microphone: a dead control
                    // reads as "there is a mic, and it is on".
                    if model.micAvailable {
                        Button(micButtonTitle) { model.toggleMicMute() }
                    }
                    Button(disconnectTitle) { model.disconnect() }
                }
                .font(.geist(12, relativeTo: .caption))
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .statsPlate()
            .environment(\.colorScheme, .dark) // reads over any frame, like the badges
        }
        #endif
    }

    #if os(tvOS)
    /// "access full control", then " · ends in 1 h 58 min" while the access is timed.
    private var accessLine: String {
        let level: LocalizedStringResource
        switch model.notices.accessLevel {
        case .fullControl: level = L10n.appleOverlayAccessFull
        case .controllerOnly: level = L10n.appleOverlayAccessController
        case .viewOnly: level = L10n.appleOverlayAccessView
        case .custom: level = L10n.appleOverlayAccessCustom
        }
        let remaining = model.notices.accessRemainingSecs
        guard remaining != 0 else { return String(localized: level) }
        return [String(localized: level),
                SessionModel.accessChipEnd(remaining)]
            .joined(separator: " \u{b7} ")
    }
    #elseif os(macOS)
    private var captureHint: String { String(localized: L10n.noticeCaptureClick) }
    /// The chords work while captured too, and from the Stream menu when the HUD is hidden.
    private var disconnectTitle: String { L10n.appleHudDisconnectKeys(keys: "⌃⌥⇧D") }
    private var micButtonTitle: String {
        model.micMuted
            ? L10n.appleHudUnmuteMicKeys(keys: "⌃⌥⇧A") : L10n.appleHudMuteMicKeys(keys: "⌃⌥⇧A")
    }
    #else
    /// Touch always plays directly; ⌘⎋ on a hardware keyboard captures it and the mouse.
    private var captureHint: String { L10n.appleCaptureKeys(keys: "⌘⎋") }
    private var disconnectTitle: String { String(localized: L10n.commonDisconnect) }
    private var micButtonTitle: String {
        String(localized: model.micMuted ? L10n.appleUnmuteMicrophone : L10n.appleMuteMicrophone)
    }
    #endif

    /// The gap to the screen's edge: clear of a TV's overscan, and of the camera and the rounded
    /// corners where they reach further in. Compact's capsule fits into a corner beside them.
    private var insets: EdgeInsets {
        #if os(iOS) || os(visionOS)
        let gap: CGFloat = 14
        #elseif os(tvOS)
        let gap: CGFloat = 24
        #else
        let gap: CGFloat = 10
        #endif
        let side = verbosity == .compact ? EdgeInsets() : safeArea
        return EdgeInsets(
            top: max(gap, safeArea.top), leading: max(gap, side.leading),
            bottom: max(gap, safeArea.bottom), trailing: max(gap, side.trailing))
    }
}

/// The bottom-centre badges over the stream: the transient hints, the access chip and the muted
/// microphone. One stack, so two badges never land on top of each other while they overlap.
/// Nothing mounts while `captureEnabled` is off (the trust prompt, a launch hold).
struct StreamBadgeStack: View {
    @ObservedObject var model: SessionModel
    let captureEnabled: Bool
    let statsVerbosity: StatsVerbosity
    /// The window shows more than this stream's side, whose own players show its held places.
    var split = false

    /// How every badge enters and leaves.
    private static let pop: AnyTransition = .opacity.combined(with: .scale(scale: 0.9))

    var body: some View {
        VStack(spacing: 8) {
            // How to leave, for a few seconds at stream start.
            if captureEnabled, model.notices.exitHint.isShown {
                ExitHintBadge(text: model.exitHintText).transition(Self.pop)
            }
            #if os(macOS)
            // macOS 26 stutters on an adaptive-sync panel; up until the player answers it.
            if captureEnabled, model.notices.vrrWarning {
                MacAskBadge(
                    text: String(localized: L10n.appleVrrWarning), answer: L10n.commonDismiss,
                    act: { model.dismissVrrWarning(forever: false) },
                    mute: { model.dismissVrrWarning(forever: true) }
                ).transition(Self.pop)
            }
            // The host's copied files can't be pasted until macOS allows it. Shown without the
            // capture too: it is the free pointer that presses the button.
            if let host = model.notices.filesOff.value {
                MacAskBadge(
                    text: L10n.appleFilesOff(host: host), answer: L10n.appleFilesOffOpen,
                    act: { model.openFilesSettings() }, mute: { model.muteFilesOff() }
                ).transition(Self.pop)
            }
            #endif
            // A forwarded pad has a gyro this session's virtual controller cannot carry. Shown
            // briefly at every stats tier, on every platform: the gyro otherwise just does
            // nothing, and the fix is a setting, so the hint has to name it.
            if captureEnabled, model.notices.motionUnreachable.isShown {
                MotionUnreachableBadge().transition(Self.pop)
            }
            // The SC2 passthrough's claim edge, the capture's only visible trace.
            if captureEnabled, model.notices.sc2Captured.isShown {
                Sc2CapturedBadge().transition(Self.pop)
            }
            // macOS refused the SC2's open; without this the double input has no explanation.
            if captureEnabled, model.notices.sc2Refused.isShown {
                AccessWarningBadge(
                    text: String(localized: L10n.appleSc2Refused),
                    icon: "exclamationmark.triangle"
                ).transition(Self.pop)
            }
            // The Touch (passthrough) model met a host that drops contacts; the fingers run the
            // trackpad engine instead, and this says so once.
            if captureEnabled, model.notices.touchFallback.isShown {
                TouchFallbackBadge().transition(Self.pop)
            }
            // The expiry warning (T−5 m / T−1 m, per-client access §7), every platform and tier:
            // a dead pad must read as ended access while it can still be fixed.
            if captureEnabled, let warning = model.notices.accessWarning.value {
                AccessWarningBadge(text: warning).transition(Self.pop)
            }
            // Each place held for this stream while its controller is away.
            if captureEnabled, !split {
                HeldNotes(side: model.side)
            }
            // The host's word on a launch that did not give the player their game.
            if captureEnabled, let notice = model.notices.launch.value {
                AccessWarningBadge(text: notice, icon: "exclamationmark.triangle")
                    .transition(Self.pop)
            }
            // A file send: how far it is while it runs, then how it ended.
            if let line = model.notices.sending ?? model.notices.fileSend.value {
                AccessWarningBadge(text: line, icon: "arrow.up.doc", tint: .white)
                    .transition(Self.pop)
            }
            // A shortcut armed a danger action: the dial's question, until the second press.
            if captureEnabled, let arm = model.notices.shortcutArm.value {
                AccessWarningBadge(text: arm.text, icon: "exclamationmark.triangle")
                    .transition(Self.pop)
            }
            #if !os(tvOS)
            // The access chip rides the stats tier for a LIMITED session only; a
            // full-and-permanent one never mounts it. tvOS states it in the stats overlay.
            if captureEnabled && statsVerbosity != .off && model.notices.accessLimited {
                AccessChipBadge(
                    label: model.notices.accessLevel.label, remainingSecs: model.notices.accessRemainingSecs)
                    .transition(Self.pop)
            }
            // For a moment after each mute or unmute, at every stats tier (see MicNoticeBadge).
            if captureEnabled, let muted = model.notices.micMute.value {
                MicNoticeBadge(muted: muted).transition(Self.pop)
            }
            #endif
        }
        .padding(.bottom, 24)
        // The badges' visibility drivers, the stats tier included (the access chip rides it). A
        // badge whose driver is missing here pops in unanimated.
        .animation(.easeOut(duration: 0.2), value: model.notices.micMute.value)
        .animation(.easeOut(duration: 0.2), value: model.notices.accessWarning.value)
        .animation(.easeOut(duration: 0.2), value: model.notices.launch.value)
        .animation(.easeOut(duration: 0.2), value: model.notices.shortcutArm.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.sending != nil)
        .animation(.easeOut(duration: 0.2), value: model.notices.fileSend.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.accessLimited)
        .animation(.easeOut(duration: 0.2), value: statsVerbosity)
        .animation(.easeOut(duration: 0.2), value: model.notices.motionUnreachable.value)
        .animation(.easeOut(duration: 0.2), value: model.notices.sc2Captured.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.sc2Refused.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.touchFallback.isShown)
        .animation(.easeOut(duration: 0.6), value: model.notices.exitHint.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.vrrWarning)
        .animation(.easeOut(duration: 0.2), value: model.notices.filesOff.isShown)
    }
}

/// Each place held for the stream on `side`: its tag, dimmed, and the time it still waits.
struct HeldNotes: View {
    let side: UUID
    @ObservedObject private var pads = GamepadManager.shared

    var body: some View {
        let held = SidesBridge.held(pads.held(on: side))
        VStack(spacing: 8) {
            ForEach(held, id: \.number) {
                HeldPill(tag: $0).transition(.opacity.combined(with: .scale(scale: 0.9)))
            }
        }
        .animation(.easeOut(duration: 0.2), value: held.map(\.number))
    }
}

#if os(macOS)
/// A notice whose fix is a setting of macOS, with two answers: `answer`, and one that keeps the
/// notice down for good.
struct MacAskBadge: View {
    let text: String
    let answer: LocalizedStringResource
    let act: () -> Void
    let mute: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.yellow)
            Text(text)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
            Button(answer, action: act)
                .font(.geist(12, relativeTo: .caption))
            Button(L10n.appleVrrDontWarn, action: mute)
                .font(.geist(12, relativeTo: .caption))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
    }
}
#endif

/// The exit hint: one line on how to leave, in the badges' glass language.
struct ExitHintBadge: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.geist(12, .medium, relativeTo: .caption))
            .foregroundStyle(.white.opacity(0.9))
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .glassBackground(Capsule())
            .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
    }
}

/// "This pad's gyro can't reach the game" — shown briefly when a forwarded controller with motion
/// meets a session whose virtual controller has no motion plane (an X-Box class pad has no gyro in
/// its HID contract, so every sample would be decoded and dropped).
///
/// Not a control: the fix is the Controller type setting, which is not
/// reachable mid-stream on every platform, and changing it applies from the next session anyway.
/// So this states the fact and names the setting, in the HUD's glass language, and gets out of the
/// way. Without it the gyro silently does nothing, which reads as a broken sensor.
///
/// Every platform: a DualSense on an Apple TV is an ordinary way to play, and it is exactly the
/// pad this can happen to.
struct MotionUnreachableBadge: View {
    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: "gyroscope")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.yellow)
            Text(L10n.noticeMotionUnreachable)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
        .accessibilityElement(children: .combine)
        .accessibilityLabel(L10n.appleMotionUnreachableA11y)
    }
}

/// The Steam Controller passthrough badge — the SC2 capture's claim edge made visible.
/// It is the capture's ONLY UI surface: the raw BLE device never enters GameController, so
/// the Controllers page cannot list it, and without this the pad's arrival is indistinguishable
/// from the setting being off. Transient like the motion hint it stacks with (shown on the
/// claim — stream start or a mid-session power-on — dropped early on release).
struct Sc2CapturedBadge: View {
    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: "gamecontroller.fill")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.green)
            Text(L10n.appleSc2PassingThrough)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
        .accessibilityElement(children: .combine)
        .accessibilityLabel(L10n.appleSc2PassingThroughA11y)
    }
}

#if !os(tvOS)
/// The session's access chip (per-client access §7) — "Controller only · ends in 1 h 58 min".
/// Rides over the stream for the life of a LIMITED session, at every stats tier but Off (see
/// `StreamBadgeStack`), in the badges' glass language: what this session may do (and for how
/// long) is not a statistic, and a guest whose keyboard does nothing deserves the why on
/// screen. Never mounted for full-and-permanent sessions.
/// (tvOS states the same fact as a stats-overlay line instead — a chip would fight the couch
/// UI's single-focus rule.)
struct AccessChipBadge: View {
    let label: String
    /// Seconds until access expires; `0` = permanent (the chip then shows the level alone).
    let remainingSecs: UInt32

    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: "lock.fill")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.white.opacity(0.75))
            Text(levelAndEnd(separator: " \u{b7} "))
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
        .accessibilityElement(children: .combine)
        .accessibilityLabel(L10n.appleAccessLevelA11y)
        .accessibilityValue(levelAndEnd(separator: ", "))
    }

    /// The level, then how long it lasts; the level alone while the access is permanent.
    private func levelAndEnd(separator: String) -> String {
        guard remainingSecs != 0 else { return label }
        return [label, SessionModel.accessChipEnd(remainingSecs)]
            .joined(separator: separator)
    }
}
#endif

/// The expiry-warning toast (per-client access §7): the host's T−5 m / T−1 m `AccessUpdate`
/// warnings, surfaced briefly in the badge stack — every platform, tvOS included (unlike the
/// chip, a warning is worth a moment of couch overlay; it is how "the pad just died" becomes
/// "the evening's access ended, ask for more").
struct AccessWarningBadge: View {
    let text: String
    var icon = "clock.badge.exclamationmark"
    /// Yellow warns. A line that only informs passes white.
    var tint: Color = .yellow

    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: icon)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(tint)
            Text(text)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
        .accessibilityElement(children: .combine)
        .accessibilityLabel(text)
    }
}

#if !os(tvOS)
/// The microphone notice: "Microphone muted" or "Microphone live", for a moment after the
/// switch, whichever surface made it. It rides over the stream INDEPENDENT of the stats overlay
/// (which the user may have cycled off), in the HUD's glass language, sized like the
/// `ExitHintBadge` it shares the bottom edge with.
///
/// Not a standing badge and not a control. The state stays readable where it is flipped: the
/// touch disc and the dial's slot both show it.
struct MicNoticeBadge: View {
    let muted: Bool

    private var text: LocalizedStringResource { muted ? L10n.noticeMicMuted : L10n.noticeMicLive }

    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: muted ? "mic.slash.fill" : "mic.fill")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(muted ? .red : .green)
            Text(text)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark) // reads over any frame, like the resize overlay
        .accessibilityElement(children: .combine)
        .accessibilityLabel(text)
    }
}
#endif

/// "This host doesn't accept touch" — the passthrough touch model met a host whose injector
/// drops contacts (no `HOST_CAP2_TOUCH`); the session runs the trackpad model instead. Same
/// slot and lifetime as the motion badge, for the same reason: the setting would otherwise be
/// silently ignored.
struct TouchFallbackBadge: View {
    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: "hand.tap")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.yellow)
            Text(L10n.noticeTouchUnsupported)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .glassBackground(Capsule())
        .environment(\.colorScheme, .dark)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(L10n.appleTouchUnsupportedA11y)
    }
}

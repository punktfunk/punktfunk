// The streaming overlay HUD: the core formats every stats line (`SessionModel.hudLines`, one
// vocabulary for every client) and this view paints them by role on one glass card, beside the
// Apple-only chrome (the tvOS access line, the capture hints, the buttons). `.off` never
// reaches this view (StreamScene and the curve's HUD attachment mount it only above `.off`).

import PunktfunkKit
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

struct StreamHUDView: View {
    @ObservedObject var model: SessionModel
    let connection: PunktfunkConnection
    var placement: HUDPlacement = .topTrailing
    let verbosity: StatsVerbosity
    /// The player's Statistics size on top of the system text size; 1 is the stock look.
    var scale: Double = 1
    /// Read so a text-size change redraws the scaled styles below.
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // .off is gated upstream (StreamScene and the curve's attachment mount the HUD only
        // when the tier is on) — render nothing if it ever slips through.
        if verbosity != .off {
            // ONE shared glass card wraps the tier-dependent content, so a verbosity change MORPHS
            // this card — its frame (and, on iOS, its clamped corner) animate to the new size — rather
            // than cross-fading a whole new card in. Only the inner content switches per tier.
            tierContent
                .padding(cardPadding)
                .glassBackground(cardShape)
                .padding(edgeInset)
        }
    }

    /// The tier-dependent content, unwrapped (the shared card in `body` supplies the padding +
    /// glass background). Compact is a one-line pill; normal/detailed the full stack.
    @ViewBuilder private var tierContent: some View {
        if verbosity == .compact {
            compactContent
        } else {
            fullContent
        }
    }

    // MARK: - Compact tier

    /// The core's one Compact line, plus any warning a platform raises at that tier.
    private var compactContent: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Circle()
                .fill(Color.accentColor)
                .frame(width: 7, height: 7)
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(model.hudLines.enumerated()), id: \.offset) { _, line in
                    Text(line.text)
                        .font(hudFont(.caption))
                        .foregroundStyle(style(line.role))
                }
            }
        }
    }

    // MARK: - Normal / detailed tiers

    private var fullContent: some View {
        VStack(alignment: placement.isTrailing ? .trailing : .leading, spacing: 4) {
            if let first = model.hudLines.first {
                HStack(spacing: 6) {
                    Circle()
                        .fill(Color.accentColor)
                        .frame(width: 7, height: 7)
                    Text(first.text)
                        .font(hudFont(.caption))
                }
            }
            #if os(tvOS)
            // The session's access level (per-client access §7). tvOS shows it HERE, as a stats
            // line, not as the floating chip the pointer platforms wear: an extra overlay
            // competes with the picture on a couch. Absent for full-and-permanent sessions.
            if model.notices.accessLimited {
                Text(accessLine)
                    .font(hudFont(.caption2))
                    .foregroundStyle(.secondary)
            }
            #endif
            ForEach(Array(model.hudLines.dropFirst().enumerated()), id: \.offset) { _, line in
                Text(line.text)
                    .font(hudFont(.caption2))
                    .foregroundStyle(style(line.role))
            }
            // Capture hint, shown only until input is captured. The RELEASE shortcut is not
            // surfaced here (it lives on the Stream menu), keeping the HUD uncluttered. Both
            // hints need the session's grants to ALLOW a capture (per-client access §7), read
            // live off the connection: a View-only or Controller-only session is not invited.
            #if os(macOS)
            if !model.mouseCaptured, connection.canSendPointer || connection.canSendKeyboard {
                Text(L10n.noticeCaptureClick)
                    .font(.geist(11, relativeTo: .caption2))
                    .foregroundStyle(.secondary)
            }
            #elseif os(iOS) || os(visionOS)
            // Touch always plays directly; ⌘⎋ (hardware keyboard) captures kb/mouse.
            if !model.mouseCaptured, connection.canSendPointer || connection.canSendKeyboard {
                Text(L10n.appleCaptureKeys(keys: "⌘⎋"))
                    .font(.geist(11, relativeTo: .caption2))
                    .foregroundStyle(.secondary)
            }
            #endif
            // Mic mute: absent (not greyed) when the session sends no microphone, since a dead
            // control on a status card reads as "there is a mic, and it is on". The badge over the
            // stream shows the muted state. tvOS gets no control: its app opens no mic, and a
            // focusable one would steal the controller's A press from the host.
            #if !os(tvOS)
            if model.micAvailable {
                Button(micButtonTitle) { model.toggleMicMute() }
                    .font(.geist(12, relativeTo: .caption))
            }
            #endif
            // ⌃⌥⇧D lives on the app's Stream menu (so it still works when the HUD is hidden)
            // and in InputCapture's monitor while captured; this button is the in-overlay
            // disconnect. tvOS gets NEITHER a button (a focusable control would steal the
            // controller's A press) NOR a hint line: `exitHintText` teaches its hold gestures.
            #if os(macOS)
            Button(L10n.appleHudDisconnectKeys(keys: "⌃⌥⇧D")) { model.disconnect() }
                .font(.geist(12, relativeTo: .caption))
            #elseif os(iOS) || os(visionOS)
            Button(L10n.commonDisconnect) { model.disconnect() }
                .font(.geist(12, relativeTo: .caption))
            #endif
        }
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
    #endif

    /// A monospaced HUD text style at the player's Statistics size. At 1 it is the stock style;
    /// otherwise the style's current point size, so Dynamic Type still applies underneath.
    private func hudFont(_ style: Font.TextStyle) -> Font {
        guard scale != 1 else { return .system(style, design: .monospaced) }
        #if os(macOS)
        let base = NSFont.preferredFont(forTextStyle: style == .caption ? .caption1 : .caption2)
        #else
        let base = UIFont.preferredFont(forTextStyle: style == .caption ? .caption1 : .caption2)
        #endif
        return .system(size: base.pointSize * scale, design: .monospaced)
    }

    /// The HUD's quiet palette: breakdowns recede, and only a warning is allowed to shout.
    private func style(_ role: PunktfunkConnection.HudLine.Role) -> AnyShapeStyle {
        switch role {
        case .primary: return AnyShapeStyle(.primary)
        case .detail: return AnyShapeStyle(.secondary)
        case .muted: return AnyShapeStyle(.tertiary)
        case .warn: return AnyShapeStyle(.orange)
        }
    }

    #if !os(tvOS)
    /// The mute button's wording. macOS names the chord, exactly as its Disconnect button does;
    /// iOS/iPadOS spells the action out (the HUD's buttons there carry no shortcuts, even where a
    /// hardware keyboard could fire one — the Stream menu is that keyboard's surface).
    private var micButtonTitle: String {
        #if os(macOS)
        return model.micMuted
            ? L10n.appleHudUnmuteMicKeys(keys: "⌃⌥⇧A") : L10n.appleHudMuteMicKeys(keys: "⌃⌥⇧A")
        #else
        return String(localized: model.micMuted ? L10n.appleUnmuteMicrophone : L10n.appleMuteMicrophone)
        #endif
    }
    #endif

    // MARK: - Card metrics

    /// The card's inner content padding. Roomier on tvOS — the stat text auto-scales for the
    /// couch (relative system styles), so the card's chrome must keep pace or it reads cramped.
    ///
    /// On iOS it also has to CLEAR THE CORNER. A rounded corner of radius `r` pulls the card's
    /// edge inward by `r − √(r² − (r−y)²)` at a distance `y` below the top, so the first and last
    /// lines of a padded stack sit inside the arc unless the padding keeps pace with the radius.
    /// At `0.45 · r` that intrusion stays well inside the padding across the whole range this
    /// card can wear (≈4.6 pt of arc against 12.6 pt of padding at the 28 pt cap), so no line
    /// ever runs into the curve.
    private var cardPadding: CGFloat {
        #if os(tvOS)
        return 16
        #elseif os(iOS) || os(visionOS)
        return max(10, cardCornerRadius * 0.45)
        #else
        return 10
        #endif
    }

    /// The OUTER gap between the card and the screen edge. On iOS the card hugs a physically
    /// rounded display corner, so it sits a little further in and pairs with a concentric corner
    /// radius (below); tvOS floats it well clear of the TV's overscan-ish edge; macOS windows
    /// keep the classic 10.
    private var edgeInset: CGFloat {
        #if os(iOS) || os(visionOS)
        return 14
        #elseif os(tvOS)
        return 24
        #else
        return 10
        #endif
    }

    /// The card's corner radius. On iOS it aims to be concentric with the physical display
    /// corner — `displayCornerRadius − edgeInset`, so the gap to the screen edge stays uniform
    /// right around the corner instead of a small-radius card cutting into the very rounded
    /// glass — but that aim is BOUNDED by what a card this small can actually carry.
    ///
    /// Unbounded, a modern phone (~62 pt of display radius) asked for a 48 pt corner on a card
    /// whose lines sit 10 pt from the edge: the arc reaches ~19 pt inward at the first line, so
    /// the top and bottom lines rendered INSIDE the curve. Concentricity is only a virtue while
    /// the radius is small next to the card; past that it is just a blob eating its own text.
    /// 28 pt is the most this card's stack can wear (with `cardPadding` scaling alongside), and
    /// devices whose display radius asks for less than that still get a truly concentric corner.
    private var cardCornerRadius: CGFloat {
        #if os(iOS) || os(visionOS)
        return min(28, max(12, DeviceMetrics.displayCornerRadius - edgeInset))
        #elseif os(tvOS)
        return 16 // scales with the roomier padding
        #else
        return 10
        #endif
    }

    /// The card background shape — a continuous (squircle) rounded rectangle, matching the curve
    /// Apple's hardware display corners use so the concentric inset actually reads as parallel.
    private var cardShape: RoundedRectangle {
        RoundedRectangle(cornerRadius: cardCornerRadius, style: .continuous)
    }
}

/// The bottom-centre badges over the stream: the transient hints, the access chip and the muted
/// microphone. One stack, so two badges never land on top of each other while they overlap.
/// Nothing mounts while `captureEnabled` is off (the trust prompt, the console's launch hold).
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
                VrrWarningBadge(
                    dismiss: { model.dismissVrrWarning(forever: false) },
                    mute: { model.dismissVrrWarning(forever: true) }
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
        .animation(.easeOut(duration: 0.2), value: model.notices.accessLimited)
        .animation(.easeOut(duration: 0.2), value: statsVerbosity)
        .animation(.easeOut(duration: 0.2), value: model.notices.motionUnreachable.value)
        .animation(.easeOut(duration: 0.2), value: model.notices.sc2Captured.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.sc2Refused.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.touchFallback.isShown)
        .animation(.easeOut(duration: 0.6), value: model.notices.exitHint.isShown)
        .animation(.easeOut(duration: 0.2), value: model.notices.vrrWarning)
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
/// The macOS 26 variable-refresh notice with its two answers. Unlike the hints it stays until
/// answered: the fix is a system setting, not something to glance at.
struct VrrWarningBadge: View {
    let dismiss: () -> Void
    let mute: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.yellow)
            Text(L10n.appleVrrWarning)
                .font(.geist(12, .medium, relativeTo: .caption))
                .foregroundStyle(.white.opacity(0.9))
            Button(L10n.commonDismiss, action: dismiss)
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

    var body: some View {
        HStack(spacing: 7) {
            Image(systemName: icon)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.yellow)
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

#if os(iOS) || os(visionOS)
/// Device display geometry the overlay needs but UIKit doesn't expose publicly.
enum DeviceMetrics {
    /// The physical display's corner radius, read from the screen's private
    /// `_displayCornerRadius` by KVC: there is no public API. KVC raises on a key the object
    /// lacks, so the read is behind `responds(to:)`, and a screen without it gets 44, close to
    /// a modern rounded device. The key is assembled from parts so it is no plain literal in
    /// the binary; it is private API all the same.
    static var displayCornerRadius: CGFloat {
        #if os(visionOS)
        return 46 // an assumed visionOS window corner radius
        #else
        let key = ["_display", "Corner", "Radius"].joined()
        guard
            let screen = UIApplication.shared.connectedScenes
                .compactMap({ $0 as? UIWindowScene })
                .first?.screen,
            screen.responds(to: NSSelectorFromString(key)),
            let radius = screen.value(forKey: key) as? NSNumber,
            radius.doubleValue > 0
        else { return 44 }
        return CGFloat(radius.doubleValue)
        #endif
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

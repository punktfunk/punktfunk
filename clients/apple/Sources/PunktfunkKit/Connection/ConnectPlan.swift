// What a tap on a host decides before its dial. `ConnectFlow` gathers the facts, calls these and
// performs the result. Pure, so `swift test` checks every row (`ConnectPlanTests`).

import Foundation

public enum ConnectPlan {
    /// The way a tap goes in.
    public enum Door: Equatable {
        /// Dial. `allowTofu`: an unpinned host whose trust prompt may pin it (rule 3a).
        /// `asksProfile`: the paired host is asked who is playing first.
        case dial(allowTofu: Bool, asksProfile: Bool)
        /// Request access or PIN pairing, never a silent connect (rule 3b). `resumes`: a link's
        /// connect runs again once the host is pinned.
        case approvalChoice(pins: HostPins?, resumes: Bool)
    }

    /// A pinned host dials on its stored fingerprint. An unpinned one may trust on first use when
    /// the caller's `allowTofu` says so, or, without one, when a live advert says `pair=optional`
    /// (`advertsTofu`). It also needs `pins`, an advert's or a link's: a dial without them would
    /// save the host under a fingerprint that no advert matches. Only a pinned host other than the
    /// demo, which has no management API, is asked for its profiles.
    public static func door(
        pinned: Bool, allowTofu: Bool?, advertsTofu: Bool, pins: HostPins?,
        fromLink: Bool, isDemo: Bool
    ) -> Door {
        if pinned { return .dial(allowTofu: false, asksProfile: !isDemo) }
        guard allowTofu ?? advertsTofu, pins != nil else {
            return .approvalChoice(pins: pins, resumes: fromLink)
        }
        return .dial(allowTofu: true, asksProfile: false)
    }

    /// What follows the host's profile list.
    public enum AfterProfiles: Equatable {
        /// No answer: dial `id`, named when it is the remembered pick.
        case dial(id: String?, name: String?)
        /// No picker: save `remember` as the host's pick, then settle `id`'s seat and dial.
        case settle(id: String?, remember: ProfilePick?)
        /// Show the picker. `saved` is the saved pick it still lists, which leads; `gone` the
        /// name of a remembered pick it dropped.
        case pick([ListedProfile], saved: String?, gone: String?)
    }

    /// `rows` is the list, nil for a box without profiles; `failed`: no answer in time. `link` is
    /// a link's `as=`, which wins for this connect. Only a remembered pick decides, as on the
    /// console: a pick saved without `remember` leads the picker instead. A failed answer dials
    /// the link's profile, else the remembered pick.
    public static func afterProfiles(
        rows: [ListedProfile]?, failed: Bool, saved: ProfilePick?, link: String?
    ) -> AfterProfiles {
        let remembered = saved?.remember == true ? saved : nil
        if failed {
            let id = link ?? remembered?.id
            return .dial(id: id, name: id == remembered?.id ? remembered?.displayName : nil)
        }
        let d = HostProfiles.pickerDecision(listed: rows, remembered: remembered, link: link)
        guard d.picker, let rows else {
            // The old seat's profile is the host's word for this device: it stays remembered.
            var keep = d.remember
            keep?.remember = true
            return .settle(id: d.send, remember: keep == remembered ? saved : keep)
        }
        return .pick(rows, saved: rows.first { $0.id == saved?.id }?.id, gone: d.gone)
    }

    /// The host the connect takeover names, nil while it is down: the dial in flight, what is asked
    /// of the host without one (`asking`: its profiles once past the grace, or access before its
    /// operator hears of it), or a lost session's redial between dials. The approval wait and a
    /// launch hold are takeovers of their own.
    public static func takeover(
        phase: SessionPhase, dialing: String?, asking: String?, redialing: String?,
        approvalWait: Bool, launchHold: Bool
    ) -> String? {
        if phase == .idle, let redialing { return redialing }
        guard !approvalWait, !launchHold else { return nil }
        switch phase {
        case .connecting: return dialing
        case .idle: return asking
        case .awaitingTrust, .streaming, .controlling: return nil
        }
    }

    /// One read of the list while a picked profile's seat comes up.
    public enum SeatStep: Equatable {
        /// The seat is up, or the list dropped the profile and the host refuses it: dial.
        case dial
        /// The seat can't play; the line says why.
        case refuse(String)
        /// Read again, with `detail` under the title.
        case keepWaiting(detail: String?)
        /// The read failed: read again, the sheet as it is.
        case retry
    }

    /// `rows` and `failed` as `afterProfiles` takes them; `id` is the profile being waited for.
    public static func seatStep(rows: [ListedProfile]?, failed: Bool, id: String) -> SeatStep {
        if failed { return .retry }
        switch rows?.first(where: { $0.id == id }).map(HostProfiles.seatGate) ?? .dial {
        case .dial: return .dial
        case .refuse(let line): return .refuse(line)
        case .wait(let line): return .keepWaiting(detail: line)
        case .wake: return .keepWaiting(detail: nil)
        }
    }
}

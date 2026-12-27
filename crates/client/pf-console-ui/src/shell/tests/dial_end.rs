//! How a dial's end routes: one row per end a host reports, and what the console then says,
//! asks the host, shows on top, and which takeover holds input (`fd88a139c`).

use super::profile_gate::listed;
use super::*;
use crate::core::seat::SEAT_POLL;
use crate::model::ProfilesAnswer;
use pf_client_core::connect::ConnectOutcome as O;
use pf_client_core::console::SessionPhase;
use pf_client_core::profiles::SeatState;
use punktfunk_core::reject::RejectReason;

/// Where a row ends.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    /// The toast, as its kind and its text.
    toast: Option<(&'static str, String)>,
    /// What the shell asked of the host after the end: `forget` a pick, `list` the profiles.
    asked: Vec<&'static str>,
    /// The profile a dial after the end names.
    dialed: Option<Option<String>>,
    /// The top screen, a prompt with its error line.
    top: String,
    takeover: Option<Takeover>,
    /// Why the launch hold gave up.
    hold: Option<String>,
}

fn seen(s: &mut Shell) -> Seen {
    let asked = (s.bus.drain().iter())
        .filter_map(|c| match c {
            ConsoleCmd::SetProfile { profile: None, .. } => Some("forget"),
            ConsoleCmd::FetchProfiles { .. } => Some("list"),
            _ => None,
        })
        .collect();
    let dialed = std::iter::from_fn(|| s.take_action()).find_map(|a| match a {
        OverlayAction::Launch { profile, .. } => Some(profile),
        _ => None,
    });
    let top = match s.stack.last() {
        Some(Screen::Unlock(u)) => format!("prompt: {}", u.error().unwrap_or("")),
        Some(Screen::Pair(p)) => match p.can_request() {
            true => format!("pair {}", p.host_name()),
            false => format!("pair {}: PIN alone", p.host_name()),
        },
        Some(Screen::Profiles(_)) => "picker".into(),
        Some(Screen::Library(_)) => "shelf".into(),
        _ => "home".into(),
    };
    let kind = |k| match k {
        ToastKind::Error => "error",
        ToastKind::Info => "info",
        ToastKind::Success => "success",
    };
    Seen {
        toast: (s.toast.as_ref()).map(|t| (kind(t.kind), t.text.clone())),
        asked,
        dialed,
        top,
        takeover: s.takeover(),
        hold: (s.connect.launching()).and_then(|l| l.failed.clone()),
    }
}

/// The end as a host reports it.
fn end(s: &mut Shell, o: O) {
    s.session_phase(SessionPhase::Ended(o));
}

/// A host refuses the seat wake the shell sent for Kid.
fn refuse_seat_wake(s: &mut Shell, answer: crate::model::SeatWake) {
    s.console.set_seat_wake("aa11", "kid", answer);
}

fn refused(msg: &str, reason: RejectReason) -> O {
    O::Refused {
        msg: msg.into(),
        reason,
    }
}

fn error(text: &str) -> Option<(&'static str, String)> {
    Some(("error", text.into()))
}

fn failed(msg: &str) -> Option<(&'static str, String)> {
    error(&format!("Couldn't connect \u{2014} {msg}"))
}

fn home() -> String {
    "home".into()
}

/// A dial with no profile check, out and with nothing left on the bus.
fn bare() -> Shell {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.start_connect(ConnectIntent::to_host(&hosts()[0], None));
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::Launch { .. })
    ));
    s.bus.drain();
    s
}

/// Kid with its seat in `state`, beside Ben.
fn seated(state: SeatState) -> ProfilesAnswer {
    super::profile_gate::seated(state, None)
}

/// A connect that asks, its card remembering Kid; the list answers `answer`.
fn asked(answer: ProfilesAnswer, prompts: bool) -> (Shell, ConsoleShared) {
    let (mut s, console, _bus, row) = super::unlock_gate::shell_for(Some("kid"), prompts);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", answer);
    s.sync();
    (s, console)
}

/// Dialed as Kid, the remembered pick the host lists.
fn picked(prompts: bool) -> (Shell, ConsoleShared) {
    let (mut s, console) = asked(listed(&[("own", "Ben"), ("kid", "Kid")]), prompts);
    assert_eq!(dialed(&mut s), Some(Some("kid".into())));
    s.bus.drain();
    (s, console)
}

fn dialed(s: &mut Shell) -> Option<Option<String>> {
    std::iter::from_fn(|| s.take_action()).find_map(|a| match a {
        OverlayAction::Launch { profile, .. } => Some(profile),
        _ => None,
    })
}

const GONE: &str = "That profile is no longer on this host. Pick another one.";

#[test]
fn a_dials_end_routes_by_its_kind() {
    let rows: Vec<(&str, Seen, Seen)> = vec![
        (
            "a clean end says nothing",
            {
                let mut s = bare();
                end(&mut s, O::Ended(None));
                seen(&mut s)
            },
            Seen {
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a cancelled dial says nothing",
            {
                let mut s = bare();
                end(&mut s, O::Cancelled);
                seen(&mut s)
            },
            Seen {
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "an end the host gave a reason for says it",
            {
                let mut s = bare();
                end(&mut s, O::Ended(Some("The host went to sleep.".into())));
                seen(&mut s)
            },
            Seen {
                toast: Some((
                    "info",
                    "Stream ended \u{2014} The host went to sleep.".into(),
                )),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a dial that failed says so",
            {
                let mut s = bare();
                end(&mut s, O::ConnectFailed("The host didn't answer.".into()));
                seen(&mut s)
            },
            Seen {
                toast: failed("The host didn't answer."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a join that failed says what to do and nothing else",
            {
                let mut s = bare();
                let msg = "Ask your friend for a new invite.".into();
                let why = punktfunk_core::error::InviteError::Ended;
                end(&mut s, O::JoinFailed { msg, why });
                seen(&mut s)
            },
            Seen {
                toast: error("Ask your friend for a new invite."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "an invited host is asked for no profiles before the dial",
            {
                let (mut s, _console, bus, row) = super::unlock_gate::shell_for(None, true);
                bus.drain();
                let invited = HostRow {
                    invite_ended: Some(false),
                    ..row
                };
                s.start_connect(ConnectIntent::to_host(&invited, None));
                seen(&mut s)
            },
            Seen {
                dialed: Some(None),
                top: home(),
                takeover: Some(Takeover::Connecting),
                ..Seen::default()
            },
        ),
        (
            "a refusal keeps the console's wrap: the two shells show it bare",
            {
                let mut s = bare();
                end(
                    &mut s,
                    refused("All seats are taken.", RejectReason::NoSeat),
                );
                seen(&mut s)
            },
            Seen {
                toast: failed("All seats are taken."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a changed identity says so and opens Pair with the PIN alone",
            {
                let mut s = bare();
                s.sync();
                end(
                    &mut s,
                    O::TrustRejected("The host's identity changed.".into()),
                );
                seen(&mut s)
            },
            Seen {
                toast: failed("The host's identity changed."),
                top: "pair Living Room PC: PIN alone".into(),
                ..Seen::default()
            },
        ),
        (
            "a changed identity of a host the rows don't list is a toast",
            {
                let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
                let link = ConnectIntent {
                    fp_hex: "ee55".into(),
                    ..ConnectIntent::to_host(&hosts()[0], None)
                };
                s.start_connect(link);
                assert_eq!(dialed(&mut s), Some(None));
                s.sync();
                s.bus.drain();
                end(
                    &mut s,
                    O::TrustRejected("The host's identity changed.".into()),
                );
                seen(&mut s)
            },
            Seen {
                toast: failed("The host's identity changed."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "462f73469: an unknown pick asks the list again before it forgets anything",
            {
                let (mut s, _console) = picked(false);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                seen(&mut s)
            },
            Seen {
                asked: vec!["list"],
                top: home(),
                takeover: Some(Takeover::Asking),
                ..Seen::default()
            },
        ),
        (
            "an unknown pick the host still lists dials once more and stays picked",
            {
                let (mut s, console) = picked(false);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
                s.sync();
                seen(&mut s)
            },
            Seen {
                asked: vec!["list"],
                dialed: Some(Some("kid".into())),
                top: home(),
                takeover: Some(Takeover::Connecting),
                ..Seen::default()
            },
        ),
        (
            "an unknown pick the host no longer lists is forgotten, and the list decides again",
            {
                let (mut s, console) = picked(false);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                console.set_profiles("aa11", listed(&[("own", "Ben"), ("new", "Ann")]));
                s.sync();
                seen(&mut s)
            },
            Seen {
                asked: vec!["list", "forget"],
                top: "picker".into(),
                ..Seen::default()
            },
        ),
        (
            "an unknown pick the list can't confirm is a toast, and stays picked",
            {
                let (mut s, console) = picked(false);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                console.set_profiles("aa11", ProfilesAnswer::Failed("offline".into()));
                s.sync();
                seen(&mut s)
            },
            Seen {
                toast: failed(GONE),
                asked: vec!["list"],
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "462f73469: the second dial's miss forgets the pick, says so, and asks no more",
            {
                let (mut s, console) = picked(false);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
                s.sync();
                assert_eq!(dialed(&mut s), Some(Some("kid".into())));
                s.bus.drain();
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                seen(&mut s)
            },
            Seen {
                toast: failed(GONE),
                asked: vec!["forget"],
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "an unknown pick after the stream is a toast",
            {
                let (mut s, _console) = picked(false);
                s.session_phase(SessionPhase::Streaming);
                end(&mut s, refused(GONE, RejectReason::ProfileUnknown));
                seen(&mut s)
            },
            Seen {
                toast: failed(GONE),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a locked profile reopens its prompt with the host's sentence",
            {
                let (mut s, console, _bus, row) = super::unlock_gate::shell_for(Some("kid"), true);
                super::unlock_gate::connect_locked(&mut s, &console, &row);
                super::unlock_gate::sign_in(&mut s, "wrong");
                assert_eq!(dialed(&mut s), Some(Some("kid".into())));
                finish_motion(&mut s);
                s.bus.drain();
                end(
                    &mut s,
                    refused("Wrong password.", RejectReason::ProfileLocked),
                );
                seen(&mut s)
            },
            Seen {
                top: "prompt: Wrong password.".into(),
                ..Seen::default()
            },
        ),
        (
            "a locked profile on a console that never prompts is a toast",
            {
                let (mut s, _console) = picked(false);
                end(
                    &mut s,
                    refused("Wrong password.", RejectReason::ProfileLocked),
                );
                seen(&mut s)
            },
            Seen {
                toast: failed("Wrong password."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a locked refusal of a dial that named no profile is a toast",
            {
                let mut s = bare();
                end(&mut s, refused("Locked.", RejectReason::ProfileLocked));
                seen(&mut s)
            },
            Seen {
                toast: failed("Locked."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "eea97870d: a woken host dials once, and its failed dial says so once",
            {
                let host = hosts().remove(0);
                let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
                console.set_wake(Some(WakeStatus {
                    req: Default::default(),
                    key: host.key.clone(),
                    name: host.name.clone(),
                    seconds: 12,
                    timed_out: false,
                    online: true,
                    then_connect: true,
                }));
                for _ in 0..5 {
                    s.sync();
                }
                let launches = std::iter::from_fn(|| s.take_action())
                    .filter(|a| matches!(a, OverlayAction::Launch { .. }))
                    .count();
                assert_eq!(launches, 1);
                end(&mut s, O::ConnectFailed("The host didn't answer.".into()));
                for _ in 0..3 {
                    s.sync();
                }
                seen(&mut s)
            },
            Seen {
                toast: failed("The host didn't answer."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a refused seat wake ends its wait with the host's refusal",
            {
                let (mut s, _console) = asked(seated(SeatState::Stopped), false);
                assert!(s.take_action().is_none());
                s.bus.drain();
                refuse_seat_wake(&mut s, crate::model::SeatWake::Refused);
                s.fake_clock = Some((10.0 + SEAT_POLL, 0.0));
                s.sync();
                seen(&mut s)
            },
            Seen {
                toast: error("This device isn't allowed to start another profile's desktop."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a failed seat wake ends its wait under the profile's name",
            {
                let (mut s, _console) = asked(seated(SeatState::Stopped), false);
                assert!(s.take_action().is_none());
                s.bus.drain();
                let failed = crate::model::SeatWake::Failed("the host didn't answer".into());
                refuse_seat_wake(&mut s, failed);
                s.sync();
                seen(&mut s)
            },
            Seen {
                toast: error("Couldn't get Kid's desktop ready \u{2014} the host didn't answer"),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a profile the list drops during its seat wait ends it, the pick kept",
            {
                let (mut s, console) = asked(seated(SeatState::Starting), false);
                assert!(s.take_action().is_none());
                s.bus.drain();
                console.set_profiles("aa11", listed(&[("own", "Ben")]));
                s.sync();
                seen(&mut s)
            },
            Seen {
                toast: error("Kid is no longer on this host."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a host that lists no profiles during a seat wait ends it, the pick kept",
            {
                let (mut s, console) = asked(seated(SeatState::Starting), false);
                assert!(s.take_action().is_none());
                s.bus.drain();
                console.set_profiles("aa11", ProfilesAnswer::NoProfiles);
                s.sync();
                seen(&mut s)
            },
            Seen {
                toast: error("Kid is no longer on this host."),
                top: home(),
                ..Seen::default()
            },
        ),
        (
            "a refused launch ends the hold with the host's sentence",
            {
                let mut s = super::launch_hold::on_shelf().0;
                s.start_connect(super::launch_hold::intent("steam:570"));
                s.session_phase(SessionPhase::Streaming);
                s.console
                    .set_launch_refused("Dota 2 is already running elsewhere.".into());
                s.sync();
                s.bus.drain();
                seen(&mut s)
            },
            Seen {
                dialed: Some(None),
                top: "shelf".into(),
                takeover: Some(Takeover::Launching),
                hold: Some("Dota 2 is already running elsewhere.".into()),
                ..Seen::default()
            },
        ),
        (
            "a refused launch the desktop reports ends the hold the same way",
            {
                let mut s = super::launch_hold::on_shelf().0;
                s.start_connect(super::launch_hold::intent("steam:570"));
                s.session_phase(SessionPhase::Streaming);
                let said = "Dota 2 is already running elsewhere.";
                s.session_phase(SessionPhase::LaunchRefused(said));
                s.sync();
                s.bus.drain();
                seen(&mut s)
            },
            Seen {
                dialed: Some(None),
                top: "shelf".into(),
                takeover: Some(Takeover::Launching),
                hold: Some("Dota 2 is already running elsewhere.".into()),
                ..Seen::default()
            },
        ),
    ];
    let wrong: Vec<String> = (rows.into_iter())
        .filter(|(_, got, want)| got != want)
        .map(|(name, got, want)| format!("{name}\n  got  {got:?}\n  want {want:?}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

//! A pad session's dial: this device becomes a controller for a host, with no picture.
//!
//! [`connect`] returns the session. Its caller hands it to
//! [`GamepadService::attach`](crate::gamepad::GamepadService::attach), which sends the
//! controllers and plays their rumble as it does for a stream, and drops it to leave.
//! [`PadSound::play`] plays a DualSense's haptics and speaker for as long as the session
//! lasts. [`HostSound::start`] also plays the host's own sound on this device, for a person who
//! asks. [`leave_bindings`] are the pad shortcuts that still mean something with no picture.

use crate::overlay_actions::SlotId;
use crate::session::{dial_message, spawn_audio, Join};
use crate::session_control::Command;
use crate::shortcuts::{self, Action, Binding, Client, Device};
use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::config::{GamepadPref, Mode};
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use punktfunk_core::reject::RejectReason;
use punktfunk_core::PunktfunkError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Takes SIGTERM and SIGINT from here on, and returns the flag they set. A session with no
/// window ends on that flag and closes its connection, so the host drops the controllers at
/// once and not when the link goes quiet. Windows ends a process without a signal, so there
/// the flag stays unset.
pub fn end_signals() -> Arc<AtomicBool> {
    static ENDING: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    let flag = ENDING.get_or_init(Arc::default).clone();
    #[cfg(unix)]
    {
        extern "C" fn note(_: libc::c_int) {
            if let Some(flag) = ENDING.get() {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let note = note as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: `note` reads a set `OnceLock` and stores to an atomic. Neither locks
            // nor allocates, so a signal handler may do both.
            unsafe { libc::signal(signal, note) };
        }
    }
    flag
}

/// What a controller plays itself in a pad session: a DualSense's haptics and its speaker.
/// The player's settings turn each on, as they do for a stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadSound {
    pub haptics: bool,
    pub speaker: bool,
}

impl PadSound {
    /// What `settings` turn on.
    pub fn of(settings: &crate::trust::Settings) -> PadSound {
        PadSound {
            haptics: settings.pad_haptics,
            speaker: crate::pad_audio::speaker_active(&settings.pad_speaker),
        }
    }

    fn any(self) -> bool {
        self.haptics || self.speaker
    }

    /// The capability the hello names. A host sends a controller's sound only toward it.
    fn client_caps(self) -> u8 {
        match self.any() {
            true => punktfunk_core::quic::CLIENT_CAP_PAD_AUDIO,
            false => 0,
        }
    }

    /// Plays the controller sound `client`'s host sends, until the returned value drops.
    pub fn play(self, client: &Arc<NativeClient>) -> Playing {
        let stop = Arc::new(AtomicBool::new(false));
        let renderer =
            || crate::pad_audio::spawn(client.clone(), stop.clone(), self.haptics, self.speaker);
        let thread = self.any().then(renderer).flatten();
        Playing { stop, thread }
    }
}

/// Sound of a pad session, playing. Dropping it stops the thread that plays and waits for it:
/// the thread holds the session, which closes once its last holder lets go.
pub struct Playing {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The host's sound on this device, for as long as this lives. The host's own speakers keep
/// playing.
pub struct HostSound {
    client: Arc<NativeClient>,
    playing: Option<Playing>,
}

impl HostSound {
    /// Asks `client`'s host for its sound and plays it on this device's speakers. `None` toward a
    /// host that takes no such ask ([`NativeClient::takes_audio_asks`]), or once the session is
    /// over.
    pub fn start(client: &Arc<NativeClient>) -> Option<HostSound> {
        // What came in after an earlier start stopped is old by now.
        while client.next_audio(Duration::ZERO).is_ok() {}
        client.request_audio(true).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = spawn_audio(client.clone(), stop.clone(), None, Arc::default());
        Some(HostSound {
            client: client.clone(),
            playing: Some(Playing { stop, thread }),
        })
    }
}

impl Drop for HostSound {
    fn drop(&mut self) {
        self.playing = None;
        let _ = self.client.request_audio(false);
    }
}

/// Whether the host's sound plays here after `command`, in a pad session whose host does or does
/// not take the ask for it. `Err` says why this session can't apply the command.
/// [`Command::Quit`] is the caller's.
pub fn sound_after(command: Command, takes_asks: bool) -> Result<bool, &'static str> {
    match command {
        Command::Mute(true) => Ok(false),
        Command::Mute(false) if takes_asks => Ok(true),
        Command::Mute(false) => Err("this host is too old to send a controller session its sound"),
        _ => Err("a controller session has no picture to set"),
    }
}

/// Where a pad session dials, and as whom.
pub struct PadDial {
    pub host: String,
    pub port: u16,
    /// The host's pinned fingerprint. A pad session never dials a host without one.
    pub pin: [u8; 32],
    /// [`crate::session::SessionParams::advert_pq`].
    pub advert_pq: Option<[u8; 32]>,
    pub identity: (String, String),
    /// The profile whose seat gets the controllers. `None` names none and the host picks.
    pub profile: Option<String>,
    /// The controller the host builds for a pad that names no kind of its own.
    pub gamepad: GamepadPref,
    /// The controller sound the hello asks the host for.
    pub sound: PadSound,
    /// Set for a host reached through an invite: the dial joins it and names no address.
    pub join: Option<Join>,
    pub unlock: Option<ProfileUnlock>,
    pub timeout: Duration,
}

impl PadDial {
    /// This dial once more, for a redial. The unlock goes with the first dial only.
    pub fn again(&mut self) -> PadDial {
        PadDial {
            host: self.host.clone(),
            identity: self.identity.clone(),
            profile: self.profile.clone(),
            join: self.join.clone(),
            unlock: self.unlock.take(),
            ..*self
        }
    }
}

/// Why no pad session started, as a stream's failed dial reports it.
#[derive(Debug)]
pub struct Failed {
    /// One sentence for the person.
    pub msg: String,
    /// The host's certificate did not match its pin.
    pub trust_rejected: bool,
    /// The host answered and turned the device away.
    pub refused: Option<RejectReason>,
}

/// Dial `dial` and return the pad session. Blocking: call it off the UI thread. `cancel` ends
/// a dial that has not landed, and `on_pending` runs once when the host asks its operator
/// about this device, with the code that operator sees. A host silent at its saved address is
/// dialed where it answers.
pub fn connect(
    mut dial: PadDial,
    cancel: Arc<AtomicBool>,
    on_pending: impl Fn(String) + Send + Sync + 'static,
) -> Result<Arc<NativeClient>, Failed> {
    let on_pending = Arc::new(on_pending);
    let (dialed, _) = crate::trust::dial_where_it_answers(
        Some(dial.pin).filter(|_| dial.join.is_none()),
        (dial.host.clone(), dial.port),
        &cancel,
        |e: &Failed| !e.trust_rejected && e.refused.is_none(),
        |(host, port), cancel| {
            let dial = PadDial {
                host: host.clone(),
                port: *port,
                ..dial.again()
            };
            connect_at(dial, cancel, on_pending.clone())
        },
    );
    dialed
}

/// One dial of [`connect`], at the address `dial` names.
fn connect_at(
    dial: PadDial,
    cancel: Arc<AtomicBool>,
    on_pending: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<Arc<NativeClient>, Failed> {
    // A join brings the host's ML-DSA-87 pin itself.
    let held = Some(dial.pin).filter(|_| dial.join.is_none());
    let pq = held.map(|name| crate::trust::pq_trust(&name, dial.advert_pq));
    // The host answers with this mode and builds nothing from it.
    let mode = Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    pq.transpose()
        .and_then(|pq| {
            let params = ConnectParams {
                pad_only: true,
                gamepad: dial.gamepad,
                client_caps: dial.sound.client_caps(),
                profile: dial.profile,
                name: Some(crate::trust::device_name()),
                pin: Some(dial.pin),
                identity: Some(dial.identity),
                pq,
                cancel: Some(cancel),
                unlock: dial.unlock,
                on_pending: Some(on_pending),
                on_pq_pin: held.map(crate::trust::pq_keep),
                ..ConnectParams::new(&dial.host, dial.port, mode, dial.timeout)
            };
            match &dial.join {
                Some(join) => join.connect(params),
                None => NativeClient::connect(params),
            }
        })
        .inspect(|c| {
            if let (Some(name), Some(pin)) = (held, c.pq_pin) {
                crate::trust::keep_pq_pin(&name, pin);
            }
        })
        .map(Arc::new)
        .map_err(|e| Failed {
            trust_rejected: matches!(e, PunktfunkError::Crypto),
            refused: match &e {
                PunktfunkError::Rejected(reason, _) => Some(*reason),
                _ => None,
            },
            msg: dial_message(e),
        })
}

/// The shortcuts a pad session reads: `blob`'s (the `shortcuts` setting), or the defaults
/// when `blob` binds nothing on a controller that leaves. A device with nothing but its
/// controllers must be able to leave.
fn resolved(blob: &str, game_mode: bool) -> shortcuts::Shortcuts {
    let of = |blob| shortcuts::resolve(blob, Client::Desktop, game_mode, "auto");
    let leaves = |s: &shortcuts::Shortcuts| s.leave_line(Device::Pad, Client::Desktop).is_some();
    Some(of(blob)).filter(leaves).unwrap_or_else(|| of(""))
}

/// The pad shortcuts that act in a pad session: the one that leaves, and the ones a pad
/// sends to its own wire. The rest stay the game's presses.
pub fn leave_bindings(blob: &str, game_mode: bool) -> Vec<Binding> {
    let acts = |b: &Binding| {
        let acts = matches!(
            &b.action,
            Action::Slot(SlotId::EndStream | SlotId::Guide | SlotId::Qam)
        );
        acts && b.trigger.device() == Device::Pad
    };
    let all = resolved(blob, game_mode).bindings;
    all.into_iter().filter(acts).collect()
}

/// How to leave a pad session from a controller, in one line: "Hold L1 + R1 + Start + Select
/// to leave".
pub fn leave_line(blob: &str, game_mode: bool) -> Option<String> {
    resolved(blob, game_mode).leave_line(Device::Pad, Client::Desktop)
}

/// Whether `action` leaves the pad session.
pub fn leaves(action: &Action) -> bool {
    *action == Action::Slot(SlotId::EndStream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pad session asks the host for a controller's sound only when the player has one on.
    #[test]
    fn the_hello_asks_for_controller_sound_only_when_one_is_on() {
        let sound = |haptics, speaker| PadSound { haptics, speaker };
        assert_eq!(PadSound::default().client_caps(), 0);
        for on in [sound(true, false), sound(false, true), sound(true, true)] {
            assert_eq!(on.client_caps(), punktfunk_core::quic::CLIENT_CAP_PAD_AUDIO);
        }
    }

    /// `mute` turns the host's sound off anywhere, and on only toward a host that sends it.
    #[test]
    fn a_controller_session_applies_mute_alone() {
        for takes in [true, false] {
            assert_eq!(sound_after(Command::Mute(true), takes), Ok(false));
            assert_eq!(sound_after(Command::Mute(false), takes).is_ok(), takes);
            assert!(sound_after(Command::Fullscreen(true), takes).is_err());
        }
    }

    /// The default shortcuts leave a pad session on the chord that ends a stream, and bind
    /// nothing that needs a picture.
    #[test]
    fn only_leaving_and_the_pads_own_buttons_stay_bound() {
        let bound = leave_bindings("", true);
        assert!(bound.iter().any(|b| leaves(&b.action)), "{bound:?}");
        for b in &bound {
            assert_ne!(b.action, Action::Ring);
            assert_ne!(b.action, Action::Slot(SlotId::Stats));
        }
    }

    /// Shortcuts with no way to leave from a controller fall back to the default one.
    #[test]
    fn a_controller_can_always_leave() {
        let none = r#"{"v":1,"bindings":[]}"#;
        assert!(leave_bindings(none, true).iter().any(|b| leaves(&b.action)));
        assert_eq!(leave_line(none, true), leave_line("", true));
        assert!(leave_line("", true).is_some());
    }
}

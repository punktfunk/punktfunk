//! Pad sessions over the host's real listener, on loopback.

use super::*;
#[cfg(target_os = "linux")]
use punktfunk_core::input::{
    gamepad::{BTN_A, BTN_B},
    InputEvent, InputKind,
};
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::hello::PadHello;
use punktfunk_core::quic::v2::{io as v2io, msg, registry};
use punktfunk_core::quic::{ClockEcho, ClockProbe, GRANT_GAMEPAD, GRANT_PRESET_VIEW_ONLY};

const PORT: u16 = 19829;
/// The port of the host the client core dials.
const CLIENT_PORT: u16 = 19830;
/// The port of the host a device asks for sound.
const SOUND_PORT: u16 = 19831;
/// The ports of the hosts that take a device's gamepad grant away: with a pad of its own, with a
/// player it shares, and with pads swapped meanwhile.
#[cfg(target_os = "linux")]
const GRANT_PORTS: [u16; 3] = [19832, 19833, 19835];

/// What a client from before the sound switch offers.
const WRITES: &[u32] = &[registry::FEATURE_PAD_WRITES];

/// A paired device's certificate, with `grants` on `np`.
fn device(np: &NativePairing, name: &str, grants: u32) -> (String, String) {
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let access = crate::native_pairing::Access {
        grants,
        expires_unix: None,
        until_disconnect: false,
    };
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access(name, &fp_hex, Some(access)).unwrap();
    (cert, key)
}

/// A `PadHello` that offers `features` on a fresh dial, and what the host answers before the
/// client's `Ready`.
pub(super) async fn pad_dial(
    port: u16,
    identity: &(String, String),
    features: &[u32],
) -> (RawDial, ServerHello) {
    let (conn, mut send, mut recv, media) = raw_dial(port, (&identity.0, &identity.1)).await;
    let offered = features
        .iter()
        .fold(FeatureSet::default(), |f, &b| f.with(b));
    v2io::send(&mut send, &PadHello(plain_hello(None, offered)))
        .await
        .expect("PadHello");
    let (ty, body) = recv.read_frame().await.expect("the host's answer");
    let answer = msg::decode::<ServerHello>(ty, &body).expect("ServerHello");
    ((conn, send, recv, media), answer)
}

/// `until`, polled, or a failed test after [`HANG`].
async fn eventually(what: &str, until: impl Fn() -> bool) {
    let polled = async {
        while !until() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(HANG, polled).await.expect(what);
}

/// A host streams to one device. A second device's pad hello is answered with the pad session
/// bit and the gamepad grant alone, its clock probe is echoed, and the stream runs on. The
/// same device's next pad hello ends its first. A device that may send no controller is
/// refused in words. Unpairing ends the pad session.
#[test]
fn a_pad_session_runs_beside_a_stream() {
    use crate::session_status::pads;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = access_store_path("pad");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let tv = device(&np, "Living Room TV", GRANT_ALL);
    let phone = device(&np, "Phone", GRANT_ALL);
    let phone_fp = hex::encode(endpoint::fingerprint_of_pem(&phone.0).unwrap());
    let viewer = device(&np, "Viewer", GRANT_PRESET_VIEW_ONLY);
    let host = up(PORT, spawn_access_host(PORT, 4, np.clone()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (stream, _send, _recv, _welcome, _media) = raw_session(PORT, (&tv.0, &tv.1)).await;

        let ((pad, mut send, mut recv, _media), answer) =
            tokio::time::timeout(HANG, pad_dial(PORT, &phone, WRITES))
                .await
                .expect("a pad hello waits for no slot");
        assert!(answer.features.has(registry::FEATURE_PAD_SESSION));
        assert!(answer.features.has(registry::FEATURE_PAD_WRITES));
        assert!(!answer.features.has(registry::FEATURE_PAD_SESSION_AUDIO));
        assert_eq!(answer.welcome.grants, GRANT_GAMEPAD);
        assert_eq!(answer.suite, None, "no media to seal");
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        v2io::send(&mut send, &ClockProbe { t1_ns: 7 })
            .await
            .expect("clock probe");
        let echo = async {
            loop {
                let (ty, body) = recv.read_frame().await.expect("the echo");
                if let Ok(echo) = msg::decode::<ClockEcho>(ty, &body) {
                    break echo;
                }
            }
        };
        let echo = tokio::time::timeout(HANG, echo).await.expect("an echo");
        assert_eq!(echo.t1_ns, 7);
        eventually("the pad session is listed", || pads::count() == 1).await;
        assert!(stream.close_reason().is_none(), "the stream runs on");

        // The phone's link drops and it dials again: the earlier session ends for the new one.
        let ((again, mut send, _recv, _media), _) =
            tokio::time::timeout(HANG, pad_dial(PORT, &phone, WRITES))
                .await
                .expect("the second pad hello is answered");
        assert_eq!(
            pads::count(),
            0,
            "the answer waits for the earlier pads to go"
        );
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        tokio::time::timeout(HANG, pad.closed())
            .await
            .expect("the earlier pad session is closed");
        eventually("one pad session is left", || pads::count() == 1).await;

        let (refused, mut send, _recv, _media) = raw_dial(PORT, (&viewer.0, &viewer.1)).await;
        v2io::send(
            &mut send,
            &PadHello(plain_hello(None, FeatureSet::default())),
        )
        .await
        .expect("PadHello");
        let code = tokio::time::timeout(HANG, closed_app_code(&refused))
            .await
            .expect("a device without the gamepad grant is refused");
        assert_eq!(
            code,
            punktfunk_core::reject::RejectReason::Denied.close_code()
        );
        let said = refusal_frame(&refused).await.expect("the refusal's words");
        assert_eq!(said.reason_id, "close_pad_not_allowed");

        assert_eq!(crate::session_status::stop_by_fingerprint(&phone_fp), 1);
        tokio::time::timeout(HANG, again.closed())
            .await
            .expect("unpairing ends the pad session");
        eventually("no pad session is left", || pads::count() == 0).await;
        assert!(stream.close_reason().is_none(), "the stream runs on");
        stream.close(QUIT_CODE.into(), b"");
    });
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// The client core asks for a pad session: it lands with the gamepad grant alone, a button it
/// presses reaches the host's input thread, and its leaving ends the session.
#[test]
fn the_client_core_runs_a_pad_session() {
    use crate::session_status::pads;
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::input::{gamepad::BTN_A, InputEvent, InputKind};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = access_store_path("pad-client");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let phone = device(&np, "Phone", GRANT_ALL);
    let host = up(CLIENT_PORT, spawn_access_host(CLIENT_PORT, 1, np.clone()));

    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(ConnectParams {
        pad_only: true,
        identity: Some(phone),
        ..ConnectParams::new("127.0.0.1", CLIENT_PORT, mode, HANG)
    })
    .expect("the pad session lands");
    assert_eq!(client.access_grants(), GRANT_GAMEPAD);
    assert!(wait_for(|| pads::count() == 1), "the pad session is listed");
    let id = pads::snapshot()[0].id;
    let controls = crate::session_status::controls(id).expect("its controls, by its id");
    let feed = std::sync::Mutex::new(controls.pads.subscribe());

    let press = |down: bool| {
        let event = InputEvent {
            kind: InputKind::GamepadButton,
            _pad: [0; 3],
            code: BTN_A,
            x: i32::from(down),
            y: 0,
            flags: 0,
        };
        client.send_input(&event).expect("a button");
    };
    // A press reaches the feed once somebody watches it. Press again until one does.
    let pressed = wait_for(|| {
        press(false);
        press(true);
        let mut feed = feed.lock().unwrap();
        std::iter::from_fn(|| feed.try_recv().ok()).any(|frame| frame.buttons & BTN_A != 0)
    });
    assert!(pressed, "the button reaches the host's input thread");

    drop(client);
    assert!(wait_for(|| pads::count() == 0), "leaving ends the session");
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A host in a process of its own whose devices all play the same fake game, for the tests that
/// take a device's gamepad grant away.
#[cfg(target_os = "linux")]
struct Room {
    port: u16,
    np: Arc<NativePairing>,
    host: std::thread::JoinHandle<Result<()>>,
}

#[cfg(target_os = "linux")]
impl Room {
    /// The room of `test` on `port`, which `devices` sessions end. `None` in the parent process.
    fn open(test: &str, port: u16, devices: u32) -> Option<Room> {
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), test) {
            return None;
        }
        crate::inject::fake_pads::BUZZING.store(true, std::sync::atomic::Ordering::SeqCst);
        let store = access_store_path(test);
        let np = Arc::new(NativePairing::load_with(Some(store), None, false).unwrap());
        let host = up(port, spawn_access_host(port, devices, np.clone()));
        Some(Room { port, np, host })
    }

    /// The device `name` joins. Each of its `pads` arrives as its kind, holding its button.
    fn joins(&self, name: &'static str, pads: &[(GamepadPref, u32)]) -> Guest {
        use punktfunk_core::client::{ConnectParams, NativeClient};
        let mode = punktfunk_core::Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let id = device(&self.np, name, GRANT_ALL);
        let fp = hex::encode(endpoint::fingerprint_of_pem(&id.0).unwrap());
        let client = NativeClient::connect(ConnectParams {
            pad_only: true,
            identity: Some(id),
            ..ConnectParams::new("127.0.0.1", self.port, mode, HANG)
        })
        .expect("the pad session lands");
        let guest = Guest { name, fp, client };
        for (pad, &(kind, button)) in (0..).zip(pads) {
            guest.plugs_in(pad, kind);
            guest.sends(InputKind::GamepadButton, button, 1, pad.into());
        }
        guest
    }

    /// The web console sets what `guest` may do, and its client has heard.
    fn grant(&self, guest: &Guest, grants: u32) {
        let access = crate::native_pairing::Access {
            grants,
            expires_unix: None,
            until_disconnect: false,
        };
        assert!(self.np.set_access(&guest.fp, access).unwrap());
        assert!(wait_for(|| guest.client.access_grants() == grants));
    }
}

/// One device of a [`Room`].
#[cfg(target_os = "linux")]
struct Guest {
    name: &'static str,
    fp: String,
    client: punktfunk_core::client::NativeClient,
}

#[cfg(target_os = "linux")]
impl Guest {
    /// Longer than the grace of a device and of its slot, and than a held level goes unrepeated.
    const QUIET: std::time::Duration = std::time::Duration::from_millis(600);

    fn sends(&self, kind: InputKind, code: u32, x: i32, flags: u32) {
        let event = InputEvent {
            kind,
            _pad: [0; 3],
            code,
            x,
            y: 0,
            flags,
        };
        self.client.send_input(&event).expect("an event");
    }

    fn plugs_in(&self, pad: u8, kind: GamepadPref) {
        let arrival = punktfunk_core::input::encode_gamepad_arrival(pad, 0);
        self.sends(InputKind::GamepadArrival, kind.to_u8().into(), 0, arrival);
    }

    fn controls(&self) -> crate::session_status::SessionControls {
        let all = crate::session_status::pads::snapshot();
        let one = (all.iter()).find(|s| s.client_name.as_deref() == Some(self.name));
        crate::session_status::controls(one.expect("a pad session").id).unwrap()
    }

    /// Its pads on the host's roster, each on its slot.
    fn pads(&self) -> Vec<(u8, GamepadPref, Option<u8>)> {
        let roster = self.controls().pads.roster();
        roster.iter().map(|p| (p.pad, p.kind, p.slot)).collect()
    }

    /// Whether its pad 0 rumbles as the game has it, from now on.
    fn buzzes(&self) -> bool {
        while self.client.next_rumble(std::time::Duration::ZERO).is_ok() {}
        self.client.next_rumble(HANG).expect("a rumble") == (0, 0x8000, 0x4000)
    }

    /// Forgets what the game wrote beside rumble so far.
    fn forgets_output(&self) {
        while self.client.next_hidout(std::time::Duration::ZERO).is_ok() {}
    }

    /// Whether a light bar colour comes within `wait` of the output before it.
    fn lights(&self, wait: std::time::Duration) -> bool {
        let next = || self.client.next_hidout(wait).ok();
        std::iter::from_fn(next).any(|h| matches!(h, punktfunk_core::quic::HidOutput::Led { .. }))
    }

    /// Waits until its pad 0 has been still for [`Self::QUIET`], after a stop.
    fn falls_silent(&self) {
        let (mut last, from) = (None, std::time::Instant::now());
        while let Ok(level) = self.client.next_rumble(Self::QUIET) {
            assert!(from.elapsed() < HANG, "{} still buzzes", self.name);
            last = Some(level);
        }
        assert_eq!(last, Some((0, 0, 0)), "the last word is a stop");
    }
}

/// The web console takes one device's gamepad grant away and gives it back. The device's pad
/// unplugs and falls silent though the game plays on, and another device's pad stays. The pad is
/// back as the type it said once, with no new word from the client.
#[cfg(target_os = "linux")]
#[test]
fn a_withdrawn_grant_unplugs_that_devices_pads_alone() {
    let test = "a_withdrawn_grant_unplugs_that_devices_pads_alone";
    let Some(room) = Room::open(test, GRANT_PORTS[0], 2) else {
        return;
    };
    let xbox = [(GamepadPref::XboxOne, BTN_A)];
    let (phone, tablet) = (room.joins("Phone", &xbox), room.joins("Tablet", &xbox));
    let has_pad = |guest: &Guest| {
        let pads = guest.pads();
        matches!(pads[..], [(0, GamepadPref::XboxOne, Some(_))])
    };
    for guest in [&phone, &tablet] {
        assert!(wait_for(|| has_pad(guest)) && guest.buzzes());
    }

    room.grant(&phone, GRANT_ALL & !GRANT_GAMEPAD);
    assert!(wait_for(|| phone.pads().is_empty()), "unplugged");
    phone.falls_silent();
    assert!(has_pad(&tablet) && tablet.buzzes());
    assert!(phone.pads().is_empty());

    room.grant(&phone, GRANT_ALL);
    assert!(wait_for(|| has_pad(&phone)), "back as it was");
    assert!(phone.buzzes());

    drop((phone, tablet));
    room.host.join().unwrap().unwrap();
}

/// A tablet shares the phone's player and holds a button there. A gamepad grant the tablet gets
/// back brings it the rumble and the light the game still holds. The phone's grant goes, and the
/// game keeps the same device with the tablet's button down: the phone lets go and falls silent,
/// and the tablet still rumbles. The device is the phone's again under a new grant, and unplugs
/// with the tablet without one.
#[cfg(target_os = "linux")]
#[test]
fn a_shared_player_outlives_its_leads_grant() {
    let test = "a_shared_player_outlives_its_leads_grant";
    let Some(room) = Room::open(test, GRANT_PORTS[1], 2) else {
        return;
    };
    let phone = room.joins("Phone", &[(GamepadPref::XboxOne, BTN_A)]);
    let slot = || phone.pads().first().and_then(|&(_, _, slot)| slot);
    assert!(wait_for(|| slot().is_some()));
    let slot = slot().unwrap();
    let tablet = room.joins("Tablet", &[(GamepadPref::XboxOne, BTN_B)]);
    let share = tablet.controls().shared_pad_slot;
    share.store(slot, std::sync::atomic::Ordering::SeqCst);
    let told = &crate::inject::fake_pads::TOLD;
    let holds = |buttons| wait_for(|| told.holds(slot, buttons));
    assert!(holds(BTN_A | BTN_B), "one player");
    assert!(phone.buzzes() && tablet.buzzes());
    let made = || told.made.load(std::sync::atomic::Ordering::SeqCst);
    let before = made();

    room.grant(&tablet, GRANT_ALL & !GRANT_GAMEPAD);
    assert!(holds(BTN_A), "the tablet lets go");
    assert!(wait_for(|| tablet.pads().is_empty()), "unplugged");
    tablet.falls_silent();
    tablet.forgets_output();
    room.grant(&tablet, GRANT_ALL);
    assert!(holds(BTN_A | BTN_B));
    assert!(
        tablet.buzzes() && tablet.lights(HANG),
        "what the game holds"
    );

    phone.forgets_output();
    room.grant(&phone, GRANT_PRESET_VIEW_ONLY);
    assert!(holds(BTN_B), "the phone lets go");
    phone.falls_silent();
    assert!(told.holds(slot, BTN_B), "the tablet holds on");
    assert!(!phone.lights(Guest::QUIET), "nor any light");
    assert!(tablet.buzzes(), "the tablet plays on");
    assert_eq!((made(), phone.pads()[0].2), (before, Some(slot)));

    room.grant(&phone, GRANT_ALL);
    assert!(holds(BTN_A | BTN_B));
    assert!(phone.buzzes() && phone.lights(HANG), "its own again");
    assert_eq!(made(), before, "one device all along");

    room.grant(&phone, GRANT_PRESET_VIEW_ONLY);
    assert!(holds(BTN_B));
    drop(tablet);
    assert!(wait_for(|| phone.pads().is_empty()), "with its last buddy");
    drop(phone);
    room.host.join().unwrap().unwrap();
}

/// While the gamepad grant is away one pad leaves and another is swapped for a different type.
/// The host builds and lists nothing until the grant is back, then only the pad that is there, as
/// the type it is.
#[cfg(target_os = "linux")]
#[test]
fn a_pad_swapped_without_the_grant_comes_back_as_the_new_one() {
    let test = "a_pad_swapped_without_the_grant_comes_back_as_the_new_one";
    let Some(room) = Room::open(test, GRANT_PORTS[2], 1) else {
        return;
    };
    let xbox = (GamepadPref::XboxOne, BTN_A);
    let phone = room.joins("Phone", &[xbox, xbox]);
    assert!(wait_for(|| phone.pads().len() == 2));

    room.grant(&phone, GRANT_ALL & !GRANT_GAMEPAD);
    assert!(wait_for(|| phone.pads().is_empty()), "unplugged");
    for pad in [0, 1] {
        phone.sends(InputKind::GamepadRemove, 0, 0, pad);
    }
    phone.plugs_in(1, GamepadPref::Xbox360);
    let listed = |for_ms| {
        let from = std::time::Instant::now();
        let mut seen = Vec::new();
        while from.elapsed() < std::time::Duration::from_millis(for_ms) {
            seen.extend(phone.pads().iter().map(|p| (p.0, p.1)));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        seen.dedup();
        seen
    };
    assert_eq!(listed(500), [], "no pad without the grant");

    room.grant(&phone, GRANT_ALL);
    assert!(wait_for(|| !phone.pads().is_empty()));
    assert_eq!(listed(500), [(1, GamepadPref::Xbox360)]);

    drop(phone);
    room.host.join().unwrap().unwrap();
}

/// A client that offers to ask for the host's sound is answered so, with stereo Opus at 48 kHz
/// in the welcome. Its ask is taken, nothing leaves a synthetic host for it, and the session
/// runs on. An ask on a session that did not offer it changes nothing.
#[test]
fn a_pad_session_takes_an_ask_for_sound() {
    use punktfunk_core::quic::v2::msg::AudioWanted;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = access_store_path("pad-sound");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let phone = device(&np, "Phone", GRANT_ALL);
    let lines = Lines::default();
    let logs = Some(lines.logger(tracing::Level::INFO));
    let identity = crate::identity::ephemeral().unwrap();
    let host = spawn_logged_host(SOUND_PORT, 2, np, test_profiles(), logs, None, identity);
    let host = up(SOUND_PORT, host);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        const SOUND: &[u32] = &[registry::FEATURE_PAD_SESSION_AUDIO];
        for (offered, taken) in [(WRITES, 0), (SOUND, 1)] {
            let ((conn, mut send, mut recv, _media), answer) =
                pad_dial(SOUND_PORT, &phone, offered).await;
            let answered = answer.features.has(registry::FEATURE_PAD_SESSION_AUDIO);
            assert_eq!(answered, taken == 1);
            let plane = crate::native::handshake::AudioPlane::from_welcome(&answer.welcome);
            assert_eq!(plane.codec, punktfunk_core::quic::AUDIO_CODEC_OPUS);
            assert_eq!(plane.capture_rate_hz(), 48_000);
            assert_eq!(answer.welcome.audio_channels, 2);
            v2io::send(&mut send, &Ready {}).await.expect("Ready");
            for wanted in [true, false] {
                let ask = AudioWanted { wanted };
                v2io::send(&mut send, &ask).await.expect("the ask");
                // The echo says the ask before it is read. Two polls later a thread would run.
                let probe = ClockProbe { t1_ns: 7 };
                v2io::send(&mut send, &probe).await.expect("clock probe");
                let echoed = async {
                    loop {
                        let (ty, body) = recv.read_frame().await.expect("the echo");
                        if msg::decode::<ClockEcho>(ty, &body).is_ok() {
                            break;
                        }
                    }
                };
                tokio::time::timeout(HANG, echoed).await.expect("an echo");
                let quiet = std::time::Duration::from_millis(150);
                let heard = tokio::time::timeout(quiet, conn.read_datagram()).await;
                assert!(heard.is_err(), "a synthetic host sends no sound");
                let said = lines.text();
                let line = format!("pad session: the host's sound wanted={wanted}");
                assert_eq!(said.matches(&line).count(), taken, "{said}");
            }
            assert!(conn.close_reason().is_none(), "the session runs on");
            conn.close(QUIT_CODE.into(), b"");
            eventually("the pad session is gone", || {
                crate::session_status::pads::count() == 0
            })
            .await;
        }
    });
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

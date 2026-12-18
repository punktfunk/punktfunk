//! VR sessions on the real session path: a host started with `PUNKTFUNK_VR=1` or without, the
//! stand-in VR driver (`tools/vr-fake-driver`) on its socket, and the core client or a raw
//! `ClientHello`. Each test runs its body in a child of this test binary, with a runtime dir of
//! its own: the host reads its switches once a process. The encoder is the test one in
//! `stream/vr.rs`, which writes each frame's number as its AU.

use super::*;
use crate::native::stream::vr::{driver_connected, listening, opened, AU_LEN};
use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::v2::hello::ServerHello;
use punktfunk_core::quic::v2::registry::FEATURE_VR;
use punktfunk_core::quic::v2::vr::{
    BodyPose, DynamicRange, Hand, HapticPulse, Pose, Tracking, VrAnswer, VrHeadset,
};

/// Set on a child only.
const CHILD: &str = "PF_VR_TEST_CHILD";

/// Both eyes side by side, at a rate a headset runs.
const MODE: punktfunk_core::Mode = punktfunk_core::Mode {
    width: 1600,
    height: 800,
    refresh_hz: 90,
    refresh_mhz: 0,
};

/// Run `test` in a child with the gate `on`, and return what it printed. `None` in the child,
/// which runs the body and logs to its standard error.
fn child(test: &str, on: bool) -> Option<String> {
    if std::env::var_os(CHILD).is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .try_init();
        return None;
    }
    let module = module_path!().split_once("::").expect("crate::module").1;
    // The host's VR socket is under the home directory: each child gets its own.
    let runtime = tempfile::tempdir().expect("a home and runtime dir");
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test binary"));
    child.args(["--exact", &format!("{module}::{test}"), "--nocapture"]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("PUNKTFUNK_") {
            child.env_remove(key);
        }
    }
    child
        .env(CHILD, "1")
        .env("HOME", runtime.path())
        .env("XDG_RUNTIME_DIR", runtime.path());
    if on {
        child.env("PUNKTFUNK_VR", "1");
    }
    let out = child.output().expect("run the child");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("1 passed"),
        "the child ran no test: {stdout}"
    );
    Some(stdout)
}

/// A synthetic host on `port` that serves `sessions` sessions, two at a time.
fn host(port: u16, sessions: u32) -> std::thread::JoinHandle<Result<()>> {
    let spawned = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port,
            source: Punktfunk1Source::Synthetic,
            // A VR session's stream ends at this cap; a synthetic one counts frames.
            seconds: 7 * 24 * 3600,
            frames: u32::MAX,
            max_sessions: sessions,
            max_concurrent: 2,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    up(port, spawned)
}

type Driver = std::thread::JoinHandle<vr_fake_driver::Report>;

/// The stand-in driver on the host's socket, once the host holds it, sending a haptic pulse
/// every `haptic_every` frames and numbering its frames from one past `frame_base`. Raising the
/// flag stops it; the report comes back either way.
fn driver(haptic_every: u64, frame_base: u64) -> (Arc<AtomicBool>, Driver) {
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut opts = vr_fake_driver::Options::new(path);
    (opts.haptic_every, opts.frame_base) = (haptic_every, frame_base);
    let stop = opts.stop.clone();
    let run = std::thread::spawn(move || vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1));
    assert!(wait_for(driver_connected), "the driver never connected");
    (stop, run)
}

/// The headset the client describes: 64 mm between the eyes.
fn headset() -> VrHeadset {
    VrHeadset {
        projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000, 120_000],
        peak_over_sdr_white: 1.0,
        gaze: false,
        controllers: [true, true],
    }
}

fn dial(port: u16, vr: Option<VrHeadset>) -> NativeClient {
    NativeClient::connect(ConnectParams {
        vr,
        ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
    })
    .expect("the client connects")
}

/// Read frames until `done` holds for one's number, at most 900 (ten seconds). Each frame is the
/// fake driver's, and its render pose is the one the driver reported for it, its target time on
/// the session clock.
fn trailed(client: &NativeClient, mut done: impl FnMut(u64) -> bool) {
    for _ in 0..900 {
        let f = client.next_frame(HANG).expect("vr frames arrive");
        assert_eq!(f.data.len(), AU_LEN, "the frame's trailer was taken off");
        let n = u64::from_le_bytes(f.data[..8].try_into().expect("8 bytes"));
        let t = client
            .render_pose(f.frame_index)
            .unwrap_or_else(|| panic!("frame {n} has no render pose"));
        let p = vr_fake_driver::fake_pose(n);
        assert_eq!(
            (t.position, t.orientation),
            (p.position, p.orientation),
            "frame {n}"
        );
        assert_eq!(t.range, DynamicRange::Sdr);
        let now = punktfunk_core::quic::wall_clock_ns();
        assert!(
            t.predicted_ns.abs_diff(now) < 2_000_000_000,
            "frame {n}: {}",
            t.predicted_ns
        );
        if done(n) {
            return;
        }
    }
    panic!("900 frames and none was the last one wanted");
}

/// What the host answers `hello`. The connection closes before `Ready`.
fn server_hello(port: u16, hello: ClientHello) -> ServerHello {
    answer(port, hello).expect("ServerHello")
}

/// [`server_hello`], or `None` when the host refuses the connect.
fn answer(port: u16, hello: ClientHello) -> Option<ServerHello> {
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::quic::v2::{io as v2io, msg, registry};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    rt.block_on(async {
        let (ep, _) = endpoint::client_shared(None, None, &[registry::ALPN], LOOPBACK, false);
        let (ep, _media) = ep.expect("client endpoint");
        let conn = ep
            .connect(format!("127.0.0.1:{port}").parse().unwrap(), "punktfunk")
            .expect("connect")
            .await
            .expect("QUIC handshake");
        let (mut send, recv) = conn.open_bi().await.expect("control stream");
        v2io::write_stream_type(&mut send, registry::STREAM_CONTROL)
            .await
            .expect("stream type");
        let mut recv = v2io::FrameReader::new(recv);
        v2io::send(&mut send, &hello).await.expect("ClientHello");
        loop {
            let (ty, body) = recv.read_frame().await.ok()?;
            if ty != msg::Pending::TYPE {
                return msg::decode::<ServerHello>(ty, &body).ok();
            }
        }
    })
}

/// A raw `ClientHello` with the VR bit when `bit`, and the headset when `described`.
fn vr_hello(bit: bool, described: bool) -> ClientHello {
    let features = punktfunk_core::quic::v2::features::FeatureSet::default();
    ClientHello {
        vr: described.then(headset),
        ..plain_hello(
            None,
            if bit {
                features.with(FEATURE_VR)
            } else {
                features
            },
        )
    }
}

fn plain(sh: &ServerHello) -> bool {
    sh.vr.is_none() && !sh.features.has(FEATURE_VR)
}

/// A VR session end to end: the hellos agree, every frame carries the driver's pose for it, a
/// client pose lands in the pose plane, a driver haptic reaches the client, a second client
/// asking for VR gets a plain session, the stream resumes on a driver that comes back, and the
/// session's end reaches that driver.
#[test]
fn a_vr_session_streams_the_drivers_frames_with_their_poses() {
    if child(
        "a_vr_session_streams_the_drivers_frames_with_their_poses",
        true,
    )
    .is_some()
    {
        return;
    }
    let host = host(19891, 2);
    let (stop_a, driver_a) = driver(5, 0);
    let client = dial(19891, Some(headset()));
    assert_eq!(client.vr(), VrAnswer::new(MODE.width / 2, MODE.height));
    trailed(&client, |n| n >= 30);

    let second = dial(19891, Some(headset()));
    assert_eq!(second.vr(), None, "a second VR ask while one is live");
    second.next_frame(HANG).expect("the second session streams");
    drop(second);

    let head = BodyPose {
        position: [0.25, 1.5, -0.5],
        orientation: [1.0, 0.0, 0.0, 0.0],
        tracking: Tracking::Tracked,
        ..Default::default()
    };
    for _ in 0..20 {
        let now = punktfunk_core::quic::wall_clock_ns() as i64;
        let pose = Pose {
            sample_ns: (now + client.clock_offset_now_ns()) as u64,
            head: Some(head),
            ..Default::default()
        };
        client.send_vr_pose(&pose).expect("a pose leaves");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let pulse = client
        .next_haptic_pulse(HANG)
        .expect("a driver haptic reaches the client");
    let want = HapticPulse {
        hand: Hand::Right,
        frequency_hz: 160.0,
        amplitude: 0.5,
        duration_s: 0.01,
    };
    assert_eq!(pulse, want);

    stop_a.store(true, Ordering::Relaxed);
    let report_a = driver_a.join().expect("driver A");
    assert_eq!(
        report_a.head.map(|h| h.position),
        Some(head.position),
        "the pose plane"
    );
    assert_eq!(report_a.sessions, 1);

    // The host sends nothing while it waits for a driver, so every frame after this is B's.
    while client
        .next_frame(std::time::Duration::from_millis(500))
        .is_ok()
    {}
    const B: u64 = 1_000_000;
    let (_stop_b, driver_b) = driver(0, B);
    trailed(&client, |n| {
        assert!(n > B, "frame {n} is driver A's");
        n >= B + 30
    });
    drop(client);
    host.join().unwrap().unwrap();
    let report_b = driver_b.join().expect("driver B");
    assert_eq!(
        (report_b.sessions, report_b.ends),
        (1, 1),
        "the session ended on driver B"
    );
}

/// A driver that leaves and does not come back ends the session within the wait.
#[test]
fn a_vr_session_ends_when_no_driver_returns() {
    if child("a_vr_session_ends_when_no_driver_returns", true).is_some() {
        return;
    }
    let host = host(19892, 1);
    let (stop, driver) = driver(0, 0);
    let client = dial(19892, Some(headset()));
    assert!(client.vr().is_some());
    trailed(&client, |n| n >= 10);
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
    let left = std::time::Instant::now();
    while client.next_frame(HANG).is_ok() {}
    assert!(
        left.elapsed() < std::time::Duration::from_secs(15),
        "{:?}",
        left.elapsed()
    );
    host.join().unwrap().unwrap();
}

/// A driver that connects and never draws leaves bring-up waiting for the first frame no
/// longer than the return window, and the session ends.
#[test]
fn a_vr_session_whose_driver_draws_nothing_ends() {
    if child("a_vr_session_whose_driver_draws_nothing_ends", true).is_some() {
        return;
    }
    use pf_vr::proto::{driver::DriverLink, msg::FormatModifier, XB24};
    let host = host(19898, 1);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let _link = DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).expect("connect");
    assert!(wait_for(driver_connected), "the driver never connected");
    let asked = std::time::Instant::now();
    let client = dial(19898, Some(headset()));
    assert!(client.vr().is_some());
    while client.next_frame(HANG).is_ok() {}
    drop(client);
    host.join().unwrap().unwrap();
    let took = asked.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

/// A host without the gate binds no driver socket, and answers a VR ask with a plain session and
/// no VR bit.
#[test]
fn a_vr_ask_gets_a_plain_session_without_the_gate() {
    if child("a_vr_ask_gets_a_plain_session_without_the_gate", false).is_some() {
        return;
    }
    let _host = host(19893, 0);
    assert!(plain(&server_hello(19893, vr_hello(true, true))));
    let client = dial(19893, Some(headset()));
    assert_eq!(client.vr(), None);
    client.next_frame(HANG).expect("the plain session streams");
    let path = pf_vr::VrServer::default_path().expect("a socket path");
    assert!(
        !path.exists() && !listening(),
        "a driver socket at {}",
        path.display()
    );
}

/// With the gate on and no driver, a VR ask gets a plain session.
#[test]
fn a_vr_ask_with_no_driver_gets_a_plain_session() {
    if child("a_vr_ask_with_no_driver_gets_a_plain_session", true).is_some() {
        return;
    }
    let _host = host(19894, 0);
    assert!(plain(&server_hello(19894, vr_hello(true, true))));
}

/// The host answers VR only to a client that sets the bit and describes its headset, on a
/// connect that is no probe, at a mode the encoder takes. A probe or a refused mode opens no
/// session on the driver.
#[test]
fn the_vr_answer_needs_the_bit_and_a_description() {
    if child("the_vr_answer_needs_the_bit_and_a_description", true).is_some() {
        return;
    }
    let _host = host(19895, 0);
    let _driver = driver(0, 0);
    assert!(
        plain(&server_hello(19895, vr_hello(true, false))),
        "the bit alone"
    );
    assert!(
        plain(&server_hello(19895, vr_hello(false, true))),
        "the headset alone"
    );
    let probe = ClientHello {
        probe_only: true,
        ..vr_hello(true, true)
    };
    assert!(plain(&server_hello(19895, probe)), "a probe");
    let mut wide = vr_hello(true, true);
    wide.hello.mode.width = 16_000;
    assert!(answer(19895, wide).is_none(), "a mode no encoder takes");
    assert_eq!(opened(), 0, "a session opened on the driver");
    let sh = server_hello(19895, vr_hello(true, true));
    assert_eq!(
        punktfunk_core::quic::v2::vr::in_force(&sh),
        VrAnswer::new(640, 720)
    );
    assert_eq!(opened(), 1);
}

/// A client whose connection dropped without a close reconnects at once with the same
/// identity: its old VR session stops, and the new connect gets the driver. The driver sees
/// the old session end before the new one starts: it holds one at a time.
#[test]
fn a_reconnect_takes_its_own_vr_session_back() {
    if child("a_reconnect_takes_its_own_vr_session_back", true).is_some() {
        return;
    }
    let host = host(19897, 2);
    let (stop, driver) = driver(0, 0);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19897, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = dial();
    assert!(first.vr().is_some());
    trailed(&first, |n| n >= 10);
    // The first connection stays open: to the host, its session is the client's zombie.
    let second = dial();
    assert_eq!(second.vr(), VrAnswer::new(MODE.width / 2, MODE.height));
    let mut frames = 0;
    trailed(&second, |_| {
        frames += 1;
        frames == 10
    });
    assert!(
        wait_for(|| first.end_reason() != punktfunk_core::client::PunktfunkEndReason::None),
        "the old session was stopped"
    );
    drop((first, second));
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    let report = driver.join().expect("the driver");
    assert_eq!((report.sessions, report.ends), (2, 2));
}

/// A client that asks for no VR gets the same `ServerHello` from a host with the gate on and a
/// driver connected as from a host without the gate, byte for byte but for the two values
/// every session draws anew.
#[test]
fn a_plain_client_gets_the_same_server_hello_with_the_gate_on() {
    const NAME: &str = "a_plain_client_gets_the_same_server_hello_with_the_gate_on";
    if std::env::var_os(CHILD).is_none() {
        let hello = |out: String| {
            let line = out.lines().find_map(|l| l.strip_prefix("SERVER_HELLO "));
            line.expect("the child printed its ServerHello").to_owned()
        };
        let on = hello(child(NAME, true).expect("the parent"));
        let off = hello(child(NAME, false).expect("the parent"));
        assert_eq!(on, off);
        return;
    }
    let _host = host(19896, 0);
    let _driver = HostKnobs::get().vr.then(|| driver(0, 0));
    let mut sh = server_hello(19896, plain_hello(None, Default::default()));
    (sh.session_id, sh.clock_origin_ns) = (Default::default(), 0);
    println!("SERVER_HELLO {}", hex::encode(sh.encode_v2()));
}

//! VR sessions on the real session path: a host started with `PUNKTFUNK_VR` on or off, the
//! stand-in VR driver (`tools/vr-fake-driver`) on its socket, and the core client or a raw
//! `ClientHello`. Each test runs its body in a child of this test binary, with a home, runtime
//! and config dir of its own: the host reads its switches once a process. The encoder is the
//! test one in `stream/vr.rs`, which writes each frame's number as its AU. SteamVR is the fake
//! in `stream/vr/steamvr.rs`: the owner's, running, unless a test sets another.

use super::*;
use crate::native::fake_desk;
use crate::native::stream::vr::{
    driver_connected, encoders_fail, fake_steamvr, listening, opened, started_host, with_steamvr,
    Fails, Steamvr, SteamvrFiles, SteamvrSetup, AGAIN_WITHIN, AIM_WITHIN, AU_LEN, END_WITHIN,
    HANDED_OVER, HDR_OPENS, KEEP_FOR, KILL_WITHIN, LEFT_WITHIN, QUIT_WITHIN, RETURN_WITHIN,
    SETUP_WITHIN, START_WITHIN, TERM_WITHIN,
};
use crate::vdisplay::OwnGamescope;
use pf_vr::proto::VERSION;
use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::v2::hello::ServerHello;
use punktfunk_core::quic::v2::registry::{FEATURE_VR, FEATURE_VR_OFFER, FEATURE_VR_RETIRED};
use punktfunk_core::quic::v2::vr::{
    BodyPose, Controller, DynamicRange, Eye, Eyes, Hand, HandOutput, Head, Moment, State, Tracking,
    VrAnswer, VrHeadset, FLAT,
};
use std::time::{Duration, Instant};
use vr_fake_driver::fake_shape;

/// Set on a child only.
pub(in crate::native) const CHILD: &str = "PF_VR_TEST_CHILD";

/// Both eyes side by side, at a rate a headset runs.
const MODE: punktfunk_core::Mode = punktfunk_core::Mode {
    width: 1600,
    height: 800,
    refresh_hz: 90,
    refresh_mhz: 0,
};

/// Run `test` in a child with the gate `on`, and return what it printed and logged. `None` in
/// the child, which runs the body and logs to its standard error.
fn child(test: &str, on: bool) -> Option<String> {
    child_with(test, on, |_, _| ())
}

/// [`child`], with `set_up` run on its command and its home before it starts. What `set_up`
/// returns lives until the child has exited.
fn child_with<T>(
    test: &str,
    on: bool,
    set_up: impl FnOnce(&mut std::process::Command, &std::path::Path) -> T,
) -> Option<String> {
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
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("XDG_CONFIG_HOME", runtime.path().join("xdg"))
        .env("XDG_CONFIG_DIRS", runtime.path().join("system"))
        .env_remove("XR_RUNTIME_JSON")
        .env("PUNKTFUNK_CONFIG_DIR", runtime.path().join("config"));
    child.env("PUNKTFUNK_VR", if on { "1" } else { "0" });
    let _held = set_up(&mut child, runtime.path());
    let out = bounded(child, test);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("1 passed"),
        "the child ran no test: {stdout}"
    );
    Some(format!("{stdout}{stderr}"))
}

/// `child`'s output once it exits, within [`CHILD_WITHIN`]; a child that hangs is killed and
/// fails `test` by name.
fn bounded(mut child: std::process::Command, test: &str) -> std::process::Output {
    use std::process::Stdio;
    let mut running = child
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the child");
    let pipe = |r: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            r.map(|mut r| r.read_to_end(&mut out));
            out
        })
    };
    let stdout = pipe(running.stdout.take().map(|r| Box::new(r) as _));
    let stderr = pipe(running.stderr.take().map(|r| Box::new(r) as _));
    let deadline = std::time::Instant::now() + CHILD_WITHIN;
    let status = loop {
        if let Some(status) = running.try_wait().expect("wait for the child") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = running.kill();
            let _ = running.wait();
            let err = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
            panic!("{test} hung for {CHILD_WITHIN:?}\n{err}");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    }
}

/// The longest one test's child runs.
const CHILD_WITHIN: std::time::Duration = std::time::Duration::from_secs(150);

/// A synthetic host on `port` that serves `sessions` sessions, two at a time. `serve` recovers a
/// dead host's takeover for a virtual display alone, so this one does it before it serves.
fn host(port: u16, sessions: u32) -> std::thread::JoinHandle<Result<()>> {
    let spawned = std::thread::spawn(move || {
        crate::vdisplay::reclaim_topology_journal();
        crate::vdisplay::restore_takeover_on_startup();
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
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut opts = vr_fake_driver::Options::new(path);
    (opts.haptic_every, opts.frame_base) = (haptic_every, frame_base);
    let stop = opts.stop.clone();
    (stop, drive(opts))
}

/// The fake driver with `opts`, connected to the host.
fn drive(opts: vr_fake_driver::Options) -> Driver {
    assert!(wait_for(listening), "the host never listened for a driver");
    let run = std::thread::spawn(move || vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1));
    assert!(wait_for(driver_connected), "the driver never connected");
    run
}

/// The stand-in for a driver of protocol `version`, another than the host's, once the host has
/// refused it. Raising the flag stops it.
fn refused_driver(version: u32) -> (Arc<AtomicBool>, Driver) {
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut opts = vr_fake_driver::Options::new(path);
    opts.version = version;
    let (stop, refusals) = (opts.stop.clone(), opts.refusals.clone());
    let run = std::thread::spawn(move || vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1));
    assert!(
        wait_for(|| refusals.load(Ordering::Relaxed) > 0),
        "the host never refused the driver"
    );
    (stop, run)
}

/// The headset the client describes: 64 mm between the eyes. The client reads every shape.
fn headset() -> VrHeadset {
    VrHeadset {
        projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000, 120_000],
        peak_over_sdr_white: 1.0,
        gaze: false,
        strongest_shape: [1.0; 2],
    }
}

/// Wait until no session holds the driver's slot, which a client that left frees a moment later.
fn vacated() {
    let free = || started_host().is_none_or(|h| h.held().is_none());
    assert!(wait_for(free), "a vr session still holds the driver");
}

/// A client with no identity takes over no session: while another one holds the driver, the host
/// refuses its ask for VR as busy. So that ask waits for the slot.
fn dial(port: u16, vr: Option<VrHeadset>) -> NativeClient {
    if vr.is_some() {
        vacated();
    }
    NativeClient::connect(ConnectParams {
        vr,
        ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
    })
    .expect("the client connects")
}

/// [`ranged`] on a stream that stays SDR.
fn trailed(client: &NativeClient, mut done: impl FnMut(u64) -> bool) {
    ranged(client, |n, hdr| {
        assert!(!hdr, "frame {n} is HDR");
        done(n)
    });
}

/// [`read`] with no look at the epochs.
fn ranged(client: &NativeClient, mut done: impl FnMut(u64, bool) -> bool) {
    read(client, |n, hdr, _| done(n, hdr));
}

/// Each epoch of the next `n` frames, and whether it is HDR.
fn epochs(client: &NativeClient, n: u32) -> Vec<(u8, bool)> {
    let (mut seen, mut left) = (Vec::new(), n);
    read(client, |_, hdr, epoch| {
        seen.push((epoch, hdr));
        left -= 1;
        left == 0
    });
    seen.dedup();
    seen
}

/// The [`epochs`] of a game that turns HDR, by `float`, after the client's first frame. A client
/// may skip a lone frame that a newer epoch follows at once.
fn turns_float(client: &NativeClient, float: &AtomicBool) -> Vec<(u8, bool)> {
    let mut seen = epochs(client, 1);
    float.store(true, Ordering::Relaxed);
    seen.extend(epochs(client, 120));
    seen.dedup();
    seen
}

/// Read frames until `done` holds for one's number, whether it is HDR and its epoch, at most 900
/// (ten seconds). Each frame is the fake driver's, its render pose is the one the driver reported
/// for it, and so is its shape, its target time is on the session clock, it is in the range its
/// epoch was told for, and an epoch starts with a keyframe. A client of a PyroWave stream takes the
/// newest frame its queue has, so that keyframe may be one the queue skipped just before the
/// epoch's first frame here.
fn read(client: &NativeClient, mut done: impl FnMut(u64, bool, u8) -> bool) {
    let (mut last, mut behind) = (None, 0);
    for _ in 0..900 {
        let f = client.next_frame(HANG).expect("vr frames arrive");
        assert_eq!(f.data.len(), AU_LEN, "the frame's trailer was taken off");
        let number = |at: usize| u64::from_le_bytes(f.data[at..at + 8].try_into().expect("8"));
        let (n, since_keyframe) = (number(0), number(8));
        let t = client
            .render_pose(f.frame_index)
            .unwrap_or_else(|| panic!("frame {n} has no render pose"));
        let p = vr_fake_driver::fake_pose(n);
        assert_eq!(
            (t.position, t.orientation),
            (p.position, p.orientation),
            "frame {n}"
        );
        let shape = fake_shape(n, headset().strongest_shape);
        assert_eq!(t.shape, shape, "frame {n}");
        let (hdr, format) = (t.range == DynamicRange::Pq, client.video_format());
        assert_eq!(
            (format.color.is_hdr(), format.bit_depth),
            (hdr, if hdr { 10 } else { 8 }),
            "frame {n}"
        );
        let now = punktfunk_core::quic::wall_clock_ns();
        assert!(
            t.predicted_ns.abs_diff(now) < 2_000_000_000,
            "frame {n}: {}",
            t.predicted_ns
        );
        let keyframe = f.flags & u32::from(punktfunk_core::packet::FLAG_SOF) != 0;
        assert_eq!(keyframe, since_keyframe == 0, "frame {n}");
        let new = last.replace(f.epoch).is_some_and(|last| last != f.epoch);
        let skipped = client.frames_behind() - behind;
        behind += skipped;
        assert!(
            !new || since_keyframe <= skipped,
            "frame {n} of epoch {} is {since_keyframe} after a keyframe, {skipped} skipped",
            f.epoch
        );
        if done(n, hdr, f.epoch) {
            return;
        }
    }
    panic!("900 frames and none was the last one wanted");
}

/// A client that shows HDR, in PyroWave: the one codec a host without a GPU gives ten bits.
/// `change` takes something of it away.
fn dial_hdr(port: u16, change: impl FnOnce(&mut ConnectParams)) -> NativeClient {
    use punktfunk_core::quic::{self, Codec, CodecPreference};
    let mut params = ConnectParams {
        vr: Some(VrHeadset {
            peak_over_sdr_white: 2.4,
            ..headset()
        }),
        video_caps: quic::VIDEO_CAP_10BIT | quic::VIDEO_CAP_HDR,
        video_codecs: quic::CODEC_PYROWAVE | quic::CODEC_HEVC,
        preferred_codec: CodecPreference::Known(Codec::PyroWave),
        rebuilds_decoder: true,
        ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
    };
    change(&mut params);
    NativeClient::connect(params).expect("the client connects")
}

/// The fake driver's options with an HDR game or another one, and the switch between them.
fn game(float: bool) -> (vr_fake_driver::Options, Arc<AtomicBool>) {
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let opts = vr_fake_driver::Options::new(path);
    let draws = opts.hdr_game.clone();
    draws.store(float, Ordering::Relaxed);
    (opts, draws)
}

/// Whether the stream is HDR once `n` more frames came, having changed at most once.
fn settles(client: &NativeClient, n: u32) -> bool {
    let seen = epochs(client, n);
    assert!(seen.len() <= 2, "{seen:?}");
    seen.last().expect("a frame").1
}

/// End `client`'s session and wait until the host let go of it, so the next client is not told
/// the host is busy.
fn leaves(client: NativeClient) {
    client.disconnect_quit();
    assert!(wait_for(
        || started_host().is_none_or(|h| h.held().is_none())
    ));
}

/// Send one state: `head`, and both controllers when `hands`.
fn show(client: &NativeClient, head: BodyPose, hands: bool) {
    let state = state(client, head, hands);
    client.send_vr_state(&state).expect("a state leaves");
}

/// A state of now: `head`, and both controllers when `hands`.
fn state(client: &NativeClient, head: BodyPose, hands: bool) -> State {
    let now = punktfunk_core::quic::wall_clock_ns() as i64;
    let now = (now + client.clock_offset_now_ns()) as u64;
    let controller = Controller {
        reported_ns: now,
        ..Default::default()
    };
    State {
        moment: Some(Moment {
            pose_ns: now,
            photon_latency_us: 0,
        }),
        head: Some(Head {
            pose: head,
            lens_distance_m: 0.0,
        }),
        controllers: [hands.then_some(controller); 2],
        ..Default::default()
    }
}

/// What a controller plays once `done` holds for it, within [`HANG`], while the client shows both
/// controllers.
fn played(client: &NativeClient, done: impl Fn(Hand, &HandOutput) -> bool) -> HandOutput {
    let deadline = Instant::now() + HANG;
    while Instant::now() < deadline {
        show(client, BodyPose::default(), true);
        if let Ok((hand, out)) = client.next_vr_output(Duration::from_millis(10)) {
            if done(hand, &out) {
                return out;
            }
        }
    }
    panic!("no such output");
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

/// How the host refuses a VR connect: the reason, and the message id of its words.
fn refused(port: u16) -> (punktfunk_core::reject::RejectReason, String) {
    let connect = NativeClient::connect(ConnectParams {
        vr: Some(headset()),
        ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
    });
    match connect {
        Err(punktfunk_core::PunktfunkError::Rejected(r, said)) => (r, said.reason_id),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("the host answered"),
    }
}

/// The message id of the words a session closed with, once it ended within [`HANG`].
fn ended_with(client: &NativeClient) -> String {
    let deadline = std::time::Instant::now() + HANG;
    while client.next_frame(HANG).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session did not end"
        );
    }
    assert!(
        wait_for(|| client.end_reject_words().is_some()),
        "the close carried no words"
    );
    client.end_reject_words().expect("words").reason_id.clone()
}

/// What the fake SteamVR saw: launches, `SIGTERM`s, and whether each driver that ended was
/// asked to quit.
fn seen(fake: &crate::native::stream::vr::FakeSteamvr) -> (u32, u32, Vec<bool>) {
    let st = fake.state.lock().unwrap();
    (
        st.launches,
        st.terms,
        st.reports.iter().map(|r| r.quit).collect(),
    )
}

/// Whether `pred` came true before `deadline`: a bound tighter than [`wait_for`]'s.
fn by(deadline: std::time::Instant, pred: impl Fn() -> bool) -> bool {
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    pred()
}

/// Half the keep window: a stop at once is down well before it, one that waited the window well
/// after.
const AT_ONCE: Duration = Duration::from_secs(KEEP_FOR.as_secs() / 2);

/// Three seconds: the least an assertion's deadline sits from the bound it tells apart.
const MARGIN: Duration = Duration::from_secs(3);

/// How long a VR session's stream loop may take to notice its driver has gone. The fake's
/// takes about 11 ms.
const NOTICE: Duration = Duration::from_secs(1);

/// When the fake's first signal went out; `None` before any.
fn first_signal(fake: &crate::native::stream::vr::FakeSteamvr) -> Option<Instant> {
    fake.state.lock().unwrap().signalled.first().map(|s| s.at)
}

/// Sleep until `at`.
fn until(at: Instant) {
    std::thread::sleep(at.saturating_duration_since(Instant::now()));
}

/// How many processes any signal named.
fn signalled(fake: &crate::native::stream::vr::FakeSteamvr) -> usize {
    fake.state.lock().unwrap().signalled.len()
}

/// A VR session end to end: the hellos agree, every frame carries the driver's pose for it, a
/// client pose lands in the pose plane, a driver haptic reaches the client, a second client
/// asking for VR is refused as busy, the stream resumes on a driver that comes back, and the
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

    let (reason, _) = refused(19891);
    assert_eq!(
        reason,
        punktfunk_core::reject::RejectReason::Busy,
        "a second VR ask while one is live"
    );

    // The first output may carry what is left of a pulse from before the controllers appeared.
    let output = played(&client, |_, out| out.remaining_us == 10_000);
    let want = HandOutput {
        pulse: output.pulse,
        frequency_hz: 160.0,
        amplitude: 0.5,
        remaining_us: 10_000,
        trigger_effect: [0; 11],
    };
    assert_eq!(output, want, "a driver haptic reaches the client");

    let head = BodyPose {
        position: [0.25, 1.5, -0.5],
        orientation: [1.0, 0.0, 0.0, 0.0],
        tracking: Tracking::Tracked,
        ..Default::default()
    };
    for _ in 0..20 {
        show(&client, head, true);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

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

/// An HDR game turns the stream HDR in one new epoch, and five seconds after the last frame that
/// says one runs, one more takes it back. The host logs each change once, with its gap. The
/// running encoder hands over at both.
#[test]
fn a_game_that_draws_in_float_is_streamed_in_hdr() {
    if let Some(out) = child("a_game_that_draws_in_float_is_streamed_in_hdr", true) {
        let told = |hdr| format!("vr stream range changed hdr={hdr} gap_ms=");
        let lines = [true, false].map(|hdr| out.matches(&told(hdr)).count());
        assert_eq!(lines, [1, 1], "{out}");
        return;
    }
    let host = host(19960, 1);
    let (opts, float) = game(false);
    let driver = drive(opts);
    let client = dial_hdr(19960, |_| {});
    assert!(!settles(&client, 30), "a game in 8 bits");
    float.store(true, Ordering::Relaxed);
    assert!(settles(&client, 60), "a float game");
    float.store(false, Ordering::Relaxed);
    let left = Instant::now();
    ranged(&client, |_, hdr| !hdr);
    let after = left.elapsed();
    let bound = Duration::from_millis(4_500)..Duration::from_secs(8);
    assert!(bound.contains(&after), "back in SDR after {after:?}");
    assert!(!settles(&client, 30), "the 8-bit game again");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(HDR_OPENS.load(Ordering::Relaxed), 1);
    assert_eq!(HANDED_OVER.load(Ordering::Relaxed), 2);
    assert_eq!(driver.join().expect("the driver").generations.len(), 3);
}

/// Where the running encoder hands nothing over, the stream turns HDR on an encoder opened anew.
#[test]
fn a_running_encoder_that_hands_nothing_over_is_replaced() {
    if child(
        "a_running_encoder_that_hands_nothing_over_is_replaced",
        true,
    )
    .is_some()
    {
        return;
    }
    let host = host(19969, 1);
    encoders_fail(|hdr| hdr.then_some(Fails::HandOver));
    let (opts, _) = game(true);
    let _driver = drive(opts);
    let client = dial_hdr(19969, |_| {});
    assert!(settles(&client, 60), "a float game");
    drop(client);
    host.join().unwrap().unwrap();
    let opened = [&HDR_OPENS, &HANDED_OVER].map(|n| n.load(Ordering::Relaxed));
    assert_eq!(opened, [1, 0]);
}

/// A client that can't show HDR or ten bits, one that follows no format epoch and a codec without
/// ten bits each keep SDR while the game draws in float, on the buffers the session started with.
#[test]
fn a_float_game_stays_sdr_where_hdr_can_not_go() {
    if child("a_float_game_stays_sdr_where_hdr_can_not_go", true).is_some() {
        return;
    }
    let host = host(19961, 5);
    let (opts, _) = game(true);
    let driver = drive(opts);
    let without: [fn(&mut ConnectParams); 5] = [
        |p| p.vr = Some(headset()),
        |p| p.video_caps &= !punktfunk_core::quic::VIDEO_CAP_HDR,
        |p| p.video_caps &= !punktfunk_core::quic::VIDEO_CAP_10BIT,
        |p| p.rebuilds_decoder = false,
        |p| p.video_codecs = punktfunk_core::quic::CODEC_HEVC,
    ];
    for (i, change) in without.into_iter().enumerate() {
        let client = dial_hdr(19961, change);
        assert_eq!(epochs(&client, 60), [(0, false)], "client {i}");
        leaves(client);
    }
    host.join().unwrap().unwrap();
    assert_eq!(HDR_OPENS.load(Ordering::Relaxed), 0);
    assert_eq!(driver.join().expect("the driver").generations.len(), 5);
}

/// An encoder that does not open in HDR, and a driver that takes no ten-bit buffers, leave the
/// stream in SDR with no new epoch. Neither is tried twice.
#[test]
fn a_change_to_hdr_that_fails_leaves_sdr() {
    if let Some(out) = child("a_change_to_hdr_that_fails_leaves_sdr", true) {
        assert_eq!(out.matches("vr stream keeps its range").count(), 2, "{out}");
        return;
    }
    let host = host(19962, 2);
    encoders_fail(|hdr| hdr.then_some(Fails::Open));
    let (opts, _) = game(true);
    let stop = opts.stop.clone();
    let driver = drive(opts);
    let client = dial_hdr(19962, |_| {});
    assert_eq!(epochs(&client, 120), [(0, false)], "no encoder");
    leaves(client);
    stop.store(true, Ordering::Relaxed);
    let lent = driver.join().expect("the driver").generations.len();
    assert_eq!((HDR_OPENS.load(Ordering::Relaxed), lent), (1, 3));

    assert!(wait_for(|| !driver_connected()), "the first driver left");
    let (mut opts, _) = game(true);
    opts.caps.retain(|c| c.fourcc == pf_vr::proto::XB24);
    let driver = drive(opts);
    let client = dial_hdr(19962, |_| {});
    assert_eq!(epochs(&client, 120), [(0, false)], "no buffers");
    drop(client);
    host.join().unwrap().unwrap();
    let lent = driver.join().expect("the driver").generations.len();
    assert_eq!((HDR_OPENS.load(Ordering::Relaxed), lent), (1, 1));
}

/// An HDR encoder that opens and then fails before its first AU takes the stream back to SDR in an
/// epoch of its own, where it goes on. HDR is not tried twice. The encoder before hands over to
/// the one that fails, which hands nothing on.
#[test]
fn an_hdr_encoder_that_sends_nothing_leaves_sdr() {
    if let Some(out) = child("an_hdr_encoder_that_sends_nothing_leaves_sdr", true) {
        let count = |line| out.matches(line).count();
        assert_eq!(count("vr stream keeps its range"), 4, "{out}");
        assert_eq!(count("encoder rebuilt in place"), 0, "{out}");
        return;
    }
    let host = host(19966, 4);
    let (opts, float) = game(false);
    let driver = drive(opts);
    for (i, fails) in [Fails::Submit, Fails::Refused, Fails::Poll, Fails::Silent]
        .into_iter()
        .enumerate()
    {
        encoders_fail(move |hdr| hdr.then_some(fails));
        float.store(false, Ordering::Relaxed);
        let client = dial_hdr(19966, |_| {});
        // Epoch 1 was the HDR encoder's, which sent nothing.
        let seen = turns_float(&client, &float);
        assert_eq!(seen, [(0, false), (2, false)], "{fails:?}");
        let opened = [&HDR_OPENS, &HANDED_OVER].map(|n| n.load(Ordering::Relaxed) as usize);
        assert_eq!(opened, [i + 1; 2], "{fails:?}");
        leaves(client);
    }
    host.join().unwrap().unwrap();
    let seen = driver.join().expect("the driver");
    assert_eq!((seen.sessions, seen.generations.len()), (4, 12));
}

/// A stream that turns SDR keeps HDR when the SDR encoder sends nothing.
#[test]
fn an_sdr_encoder_that_sends_nothing_leaves_hdr() {
    if child("an_sdr_encoder_that_sends_nothing_leaves_hdr", true).is_some() {
        return;
    }
    let host = host(19967, 1);
    let (opts, float) = game(true);
    let _driver = drive(opts);
    let mut opens = 0;
    encoders_fail(move |_| {
        opens += 1;
        (opens == 3).then_some(Fails::Submit)
    });
    let client = dial_hdr(19967, |_| {});
    assert!(settles(&client, 60), "a float game");
    float.store(false, Ordering::Relaxed);
    // Seven seconds: the change back is due after five.
    assert_eq!(epochs(&client, 630), [(1, true), (3, true)]);
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(HDR_OPENS.load(Ordering::Relaxed), 2);
}

/// On the way back an encoder that does not open is tried again within the resets of any failed
/// encoder. One that opens and fails spends them and ends the session, with no further change.
#[test]
fn a_way_back_that_fails_spends_the_resets() {
    if let Some(out) = child("a_way_back_that_fails_spends_the_resets", true) {
        let count = |line| out.matches(line).count();
        assert_eq!(count("vr stream can't go back yet"), 1, "{out}");
        // One in the first session, and all five of the second.
        assert_eq!(count("encoder rebuilt in place"), 6, "{out}");
        return;
    }
    let host = host(19968, 2);
    let (opts, float) = game(false);
    let _driver = drive(opts);
    let ways = [
        [None, Some(Fails::Submit), Some(Fails::Open), None],
        [None, Some(Fails::Submit), Some(Fails::Submit), None],
    ];
    for (i, way) in ways.into_iter().enumerate() {
        let opens = Arc::new(AtomicU32::new(0));
        let n = opens.clone();
        encoders_fail(move |_| way[n.fetch_add(1, Ordering::Relaxed) as usize]);
        float.store(false, Ordering::Relaxed);
        let client = dial_hdr(19968, |_| {});
        if i == 0 {
            assert_eq!(turns_float(&client, &float), [(0, false), (2, false)]);
        } else {
            float.store(true, Ordering::Relaxed);
            while client.next_frame(HANG).is_ok() {}
        }
        assert_eq!(opens.load(Ordering::Relaxed), 4 - i as u32);
        leaves(client);
    }
    let _ = host.join().unwrap();
}

/// A stream whose driver goes and comes back goes on in the range it had, and its new game
/// decides from there.
#[test]
fn a_returned_driver_goes_on_in_the_streams_range() {
    if child("a_returned_driver_goes_on_in_the_streams_range", true).is_some() {
        return;
    }
    let host = host(19963, 1);
    let (opts, _) = game(true);
    let stop = opts.stop.clone();
    let first = drive(opts);
    let client = dial_hdr(19963, |_| {});
    assert!(settles(&client, 60), "a float game");
    stop.store(true, Ordering::Relaxed);
    first.join().expect("the first driver");
    while client.next_frame(Duration::from_millis(500)).is_ok() {}
    let (mut opts, _) = game(false);
    opts.frame_base = 1_000_000;
    let _second = drive(opts);
    ranged(&client, |n, hdr| {
        assert!(n > 1_000_000 && hdr, "frame {n}");
        true
    });
    ranged(&client, |_, hdr| !hdr);
    assert!(!settles(&client, 30), "a game in 8 bits");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(HDR_OPENS.load(Ordering::Relaxed), 2);
}

/// A driver that leaves between an HDR game's first frame and the first one in HDR: the next
/// one starts in SDR, which the stream's plan still is, and the stream turns HDR from there.
#[test]
fn a_driver_lost_before_its_first_hdr_frame_is_replaced() {
    if child("a_driver_lost_before_its_first_hdr_frame_is_replaced", true).is_some() {
        return;
    }
    let host = host(19964, 1);
    let opens = Arc::new(std::sync::Mutex::new(Vec::new()));
    let opened = opens.clone();
    encoders_fail(move |hdr| {
        opened.lock().unwrap().push(hdr);
        None
    });
    let (mut opts, _) = game(true);
    // One frame, then nothing until the host took it: it lends HDR buffers, then opens an encoder.
    (opts.frames, opts.lingers) = (Some(1), true);
    let stop = opts.stop.clone();
    let first = drive(opts);
    let client = dial_hdr(19964, |_| {});
    assert!(wait_for(|| !opens.lock().unwrap().is_empty()), "no encoder");
    stop.store(true, Ordering::Relaxed);
    let lent = first.join().expect("the first driver").generations.len();
    assert_eq!(lent, 1, "it left before it read of the HDR buffers");
    let (mut opts, _) = game(true);
    opts.frame_base = 1_000_000;
    let _second = drive(opts);
    ranged(&client, |n, _| n > 1_000_000);
    assert!(settles(&client, 60), "a float game");
    drop(client);
    host.join().unwrap().unwrap();
    // The encoders take only frames in their range. The client may skip the second driver's one
    // SDR frame, whose epoch the HDR one follows at once.
    assert_eq!(*opens.lock().unwrap(), [false, false, true], "in HDR");
}

/// SteamVR that quits while the stream's HDR encoder fails is waited for, as one that quits at
/// any other time. The stream goes on in SDR.
#[test]
fn a_driver_lost_while_the_hdr_encoder_fails_is_replaced() {
    if child(
        "a_driver_lost_while_the_hdr_encoder_fails_is_replaced",
        true,
    )
    .is_some()
    {
        return;
    }
    let host = host(19965, 2);
    for fails in [Fails::Open, Fails::Submit] {
        let (opts, _) = game(true);
        let stop = opts.stop.clone();
        let gone = Arc::new(AtomicBool::new(false));
        let left = gone.clone();
        encoders_fail(move |hdr| {
            hdr.then(|| {
                stop.store(true, Ordering::Relaxed);
                left.store(wait_for(|| !driver_connected()), Ordering::Relaxed);
                fails
            })
        });
        let first = drive(opts);
        let client = dial_hdr(19965, |_| {});
        first.join().expect("the first driver");
        assert!(wait_for(|| gone.load(Ordering::Relaxed)), "the driver left");
        let (mut opts, _) = game(true);
        opts.frame_base = 1_000_000;
        let stop = opts.stop.clone();
        let second = drive(opts);
        trailed(&client, |n| n > 1_000_060);
        leaves(client);
        stop.store(true, Ordering::Relaxed);
        second.join().expect("the second driver");
        assert!(wait_for(|| !driver_connected()), "the second driver left");
    }
    host.join().unwrap().unwrap();
    assert_eq!(HDR_OPENS.load(Ordering::Relaxed), 2);
}

/// The owner's SteamVR, whose driver is the test's own. The host must not start another: a start
/// gives its session [`START_WITHIN`] in place of [`RETURN_WITHIN`].
fn owners_steamvr() -> Arc<crate::native::stream::vr::FakeSteamvr> {
    fake_steamvr(SteamvrSetup {
        owners: true,
        ..Default::default()
    })
}

/// A driver that leaves and does not come back ends the session, saying so. The host starts no
/// SteamVR beside the owner's.
#[test]
fn a_vr_session_ends_when_no_driver_returns() {
    if child("a_vr_session_ends_when_no_driver_returns", true).is_some() {
        return;
    }
    let fake = owners_steamvr();
    let host = host(19892, 1);
    let (stop, driver) = driver(0, 0);
    let client = dial(19892, Some(headset()));
    assert!(client.vr().is_some());
    trailed(&client, |n| n >= 10);
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
    host.join().unwrap().unwrap();
}

/// A rate that is not whole hertz reaches the driver and the client's own mode to the
/// millihertz, and a whole one stays whole. The driver is told the strongest shape the client's
/// hello names, and flat when it names none, as an older client's does.
#[test]
fn a_vr_session_keeps_the_headsets_exact_rate() {
    if child("a_vr_session_keeps_the_headsets_exact_rate", true).is_some() {
        return;
    }
    use pf_vr::proto::driver::{DriverLink, Event};
    use pf_vr::proto::{msg::FormatModifier, XB24};
    let host = host(19899, 3);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut link = DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).expect("connect");
    for (mhz, strongest_shape) in [(119_880, [1.0, 0.8]), (89_910, FLAT), (90_000, [0.5, 1.0])] {
        let mode = punktfunk_core::Mode::exact(MODE.width, MODE.height, mhz);
        let client = NativeClient::connect(ConnectParams {
            vr: Some(VrHeadset {
                strongest_shape,
                ..headset()
            }),
            ..ConnectParams::new("127.0.0.1", 19899, mode, HANG)
        })
        .expect("the client connects");
        assert_eq!(client.mode(), mode);
        let mut told = None;
        let deadline = Instant::now() + HANG;
        while told.is_none() && Instant::now() < deadline {
            for event in link.poll().expect("the driver's link") {
                if let Event::SessionStart(s) = event {
                    told = Some((s.refresh_mhz, s.strongest_shape));
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let want = Some((mhz, strongest_shape));
        assert_eq!(told, want, "what the driver is told");
        leaves(client);
    }
    host.join().unwrap().unwrap();
}

/// A cap stored for the client's device, large enough to leave the size alone: the driver and the
/// client's own mode get the same rate, and it is one the panel shows evenly. A plain session of
/// the same device gets the cap's own rate.
#[test]
fn a_capped_vr_session_runs_at_an_even_rate() {
    const NAME: &str = "a_capped_vr_session_runs_at_an_even_rate";
    if let Some(log) = child(NAME, true) {
        for line in [
            "vr rate under the cap cap_hz=90 granted_hz=89.910 even=true",
            "vr rate under the cap cap_hz=60 granted_hz=59.940 even=true",
            "vr rate under the cap cap_hz=20 granted_hz=20 even=false",
        ] {
            assert_eq!(log.matches(line).count(), 1, "{line}: {log}");
        }
        assert_eq!(log.matches("vr rate under the cap").count(), 3, "{log}");
        return;
    }
    use crate::vdisplay::policy;
    use pf_vr::proto::driver::{DriverLink, Event};
    use pf_vr::proto::{msg::FormatModifier, XB24};
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::Mode;
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let device = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    let host = host(19959, 5);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut link = DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).expect("connect");
    let asked = Mode::exact(MODE.width, MODE.height, 119_880);
    let dial = |cap: u32, vr: bool| {
        let mut overlay = policy::ClientOverlay::default();
        overlay.max_mode = Some(format!("5120x2160@{cap}"));
        let displays = policy::DisplayPolicy {
            clients: [(device.clone(), overlay)].into(),
            ..Default::default()
        };
        policy::prefs().set(displays).expect("the cap is stored");
        let client = NativeClient::connect(ConnectParams {
            vr: vr.then(|| VrHeadset {
                refresh_mhz: vec![119_880, 89_910],
                ..headset()
            }),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19959, asked, HANG)
        })
        .expect("the client connects");
        assert_eq!(client.vr().is_some(), vr);
        client
    };
    for (cap, mhz) in [(120, 119_880), (90, 89_910), (60, 59_940), (20, 20_000)] {
        let client = dial(cap, true);
        assert_eq!(client.mode(), asked.at_millihz(mhz), "a cap of {cap}");
        let mut told = None;
        let deadline = Instant::now() + HANG;
        while told.is_none() && Instant::now() < deadline {
            for event in link.poll().expect("the driver's link") {
                if let Event::SessionStart(s) = event {
                    told = Some(s.refresh_mhz);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(told, Some(mhz), "what the driver is told under {cap}");
        leaves(client);
    }
    let plain = dial(90, false);
    assert_eq!(plain.mode(), asked.at_millihz(90_000), "a plain session");
    leaves(plain);
    host.join().unwrap().unwrap();
}

/// A driver that connects and never draws leaves bring-up waiting for the first frame no
/// longer than the return window, and the session ends. The limit tells that window's 3 s from
/// the [`AIM_WITHIN`] of a start whose aim still runs.
#[test]
fn a_vr_session_whose_driver_draws_nothing_ends() {
    if child("a_vr_session_whose_driver_draws_nothing_ends", true).is_some() {
        return;
    }
    use pf_vr::proto::{driver::DriverLink, msg::FormatModifier, XB24};
    let fake = owners_steamvr();
    let host = host(19898, 1);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let _link = DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).expect("connect");
    assert!(wait_for(driver_connected), "the driver never connected");
    let client = dial(19898, Some(headset()));
    let answered = std::time::Instant::now();
    assert!(client.vr().is_some());
    while client.next_frame(HANG).is_ok() {}
    let took = answered.elapsed();
    assert!(took < RETURN_WITHIN + MARGIN, "{took:?}");
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
    drop(client);
    host.join().unwrap().unwrap();
}

/// A controller plays while no frame flows: the driver's pulse reaches the client from a session
/// whose driver never draws. A driver that leaves mid-pulse ends the pulse.
#[test]
fn a_pulse_needs_no_video_frame() {
    if let Some(log) = child("a_pulse_needs_no_video_frame", true) {
        for hand in ["Left", "Right"] {
            let line = format!("vr controller reports hand={hand}");
            assert!(log.contains(&line), "{log}");
        }
        return;
    }
    use pf_vr::proto::msg::{device, Haptic};
    use pf_vr::proto::{driver::DriverLink, msg::FormatModifier, XB24};
    let host = host(19925, 1);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut link = DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).expect("connect");
    assert!(wait_for(driver_connected), "the driver never connected");
    let client = dial(19925, Some(headset()));
    assert!(client.vr().is_some());
    played(&client, |_, out| out.amplitude == 0.0);
    link.haptic(Haptic {
        device: device::LEFT,
        frequency_hz: 80.0,
        amplitude: 1.0,
        duration_s: 9.0,
    })
    .expect("the pulse leaves the driver");
    let pulse = played(&client, |hand, out| {
        hand == Hand::Left && out.amplitude > 0.0
    });
    assert_eq!((pulse.frequency_hz, pulse.amplitude), (80.0, 1.0));
    assert!((1..=9_000_000).contains(&pulse.remaining_us), "{pulse:?}");
    drop(link);
    let stop = played(&client, |hand, _| hand == Hand::Left);
    assert_eq!((stop.amplitude, stop.remaining_us), (0.0, 0));
    assert!(client.next_frame(HANG).is_err(), "a driver drew nothing");
    drop(client);
    host.join().unwrap().unwrap();
}

/// The client's strongest shape reaches the driver and the host's log. Each frame reaches the
/// client with the shape the driver gave that frame, which differs from frame to frame. The driver
/// gives a client that names none flat frames alone.
#[test]
fn a_frames_shape_crosses_from_driver_to_client() {
    const NAME: &str = "a_frames_shape_crosses_from_driver_to_client";
    if let Some(log) = child(NAME, true) {
        for asked in ["[1.0, 0.8]", "[0.0, 0.0]"] {
            let line =
                format!("vr session opened eye_width=800 eye_height=800 strongest_shape={asked}");
            assert_eq!(log.matches(&line).count(), 1, "{line}: {log}");
        }
        return;
    }
    let served = host(20044, 2);
    let (stop, driver) = driver(0, 0);
    let asked = [[1.0, 0.8], FLAT];
    for strongest_shape in asked {
        let vr = VrHeadset {
            strongest_shape,
            ..headset()
        };
        let client = dial(20044, Some(vr));
        let mut shapes = Vec::new();
        for _ in 0..60 {
            let f = client.next_frame(HANG).expect("vr frames arrive");
            let n = u64::from_le_bytes(f.data[..8].try_into().expect("8"));
            let trailer = client.render_pose(f.frame_index).expect("a render pose");
            assert_eq!(trailer.shape, fake_shape(n, strongest_shape), "frame {n}");
            shapes.push(trailer.shape);
        }
        shapes.dedup();
        assert_eq!(shapes == [FLAT], strongest_shape == FLAT, "{shapes:?}");
        leaves(client);
    }
    stop.store(true, Ordering::SeqCst);
    let report = driver.join().expect("the driver");
    assert_eq!(report.strongest, asked);
    served.join().expect("the host").expect("it served");
}

/// The player's gaze reaches the driver while a VR game draws, with a time on the host's clock.
/// The game's frames ask the client for it. Once the game is gone the client keeps the gaze back,
/// and the next state takes the last one out of the plane.
#[test]
fn gaze_crosses_from_client_to_driver_and_wanted_comes_back() {
    let test = "gaze_crosses_from_client_to_driver_and_wanted_comes_back";
    if child(test, true).is_some() {
        return;
    }
    use pf_vr::proto::{monotonic_ns, pose::eye_valid, pose::present};
    let served = host(20043, 1);
    let (opts, _) = game(false);
    let (vr_pid, stop) = (opts.vr_pid.clone(), opts.stop.clone());
    let (plane, eyes) = (opts.present.clone(), opts.eyes.clone());
    let driver = drive(opts);
    let tracks_gaze = VrHeadset {
        gaze: true,
        ..headset()
    };
    let client = dial(20043, Some(tracks_gaze));
    let asks = |want: bool| {
        let deadline = Instant::now() + HANG;
        while Instant::now() < deadline {
            let frame = client.next_frame(Duration::from_millis(100));
            let trailer = frame.ok().and_then(|f| client.render_pose(f.frame_index));
            if trailer.is_some_and(|t| t.gaze_wanted == want) {
                return;
            }
        }
        panic!("no frame whose trailer says wanted: {want}");
    };
    let right = [0.6, 0.0, -0.8];
    let look = || {
        let state = state(&client, BodyPose::default(), false);
        let eye = Eye {
            gaze: Some(right),
            openness: Some(0.5),
        };
        let gaze = Eyes {
            eyes: [eye; 2],
            measured_ns: state.moment.expect("its moment").pose_ns,
        };
        let gaze = Some(gaze);
        client
            .send_vr_state(&State { gaze, ..state })
            .expect("a state leaves");
        plane.load(Ordering::Relaxed)
    };
    let stays_out = || {
        assert!(wait_for(|| look() == present::HEAD), "the head alone");
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            assert_eq!(look(), present::HEAD, "a gaze nobody asked for");
        }
    };
    asks(false);
    stays_out();

    vr_pid.store(883_031, Ordering::SeqCst);
    asks(true);
    let near = |ns: u64| ns.abs_diff(monotonic_ns()) < 500_000_000;
    assert!(
        wait_for(
            || look() == present::HEAD | present::EYES && near(eyes.lock().unwrap().measured_ns)
        ),
        "no gaze of now in the plane"
    );
    let seen = *eyes.lock().unwrap();
    assert!(seen
        .eyes
        .iter()
        .all(|e| e.gaze == right && e.openness == 0.5));
    let gazes = eye_valid::LEFT_GAZE | eye_valid::RIGHT_GAZE;
    let openness = eye_valid::LEFT_OPENNESS | eye_valid::RIGHT_OPENNESS;
    assert_eq!(seen.valid, gazes | openness);

    vr_pid.store(0, Ordering::SeqCst);
    asks(false);
    stays_out();
    leaves(client);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

/// Withdrawing the live gamepad grant silences the controllers, releases them in the plane and
/// sends no more output. Giving it back shows them again and lets the next pulse out. A client
/// falls silent by itself after 1 s, so this does not prove that the host sends a silence.
#[test]
fn a_withdrawn_gamepad_grant_silences_the_controllers() {
    if child("a_withdrawn_gamepad_grant_silences_the_controllers", true).is_some() {
        return;
    }
    use crate::session_status::{controls, snapshot};
    use pf_vr::proto::pose::present;
    let host = host(19926, 1);
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut opts = vr_fake_driver::Options::new(path);
    opts.haptic_every = 5;
    let plane = opts.present.clone();
    let _driver = drive(opts);
    let client = dial(19926, Some(headset()));
    // The host lists a session from its first frame on.
    trailed(&client, |n| n >= 5);
    let in_plane = |bodies: u32| {
        let seen = wait_for(|| {
            show(&client, BodyPose::default(), true);
            plane.load(Ordering::Relaxed) == bodies
        });
        assert!(seen, "{bodies:#b} never stood in the plane");
    };
    let all = present::HEAD | present::LEFT_CONTROLLER | present::RIGHT_CONTROLLER;
    in_plane(all);
    played(&client, |_, out| out.amplitude > 0.0);
    let live = &snapshot()[0];
    let session = controls(live.id).expect("the live session");
    session.set_grants(0);
    played(&client, |hand, out| {
        hand == Hand::Right && out.amplitude == 0.0
    });
    in_plane(present::HEAD);
    let quiet = Instant::now() + Duration::from_secs(1);
    while Instant::now() < quiet {
        show(&client, BodyPose::default(), true);
        if let Ok((_, out)) = client.next_vr_output(Duration::from_millis(10)) {
            assert_eq!(out.amplitude, 0.0, "a pulse without the grant");
        }
    }
    session.set_grants(live.grants);
    in_plane(all);
    played(&client, |hand, out| {
        hand == Hand::Right && out.amplitude > 0.0
    });
    drop(client);
    host.join().unwrap().unwrap();
}

/// A host with `PUNKTFUNK_VR` off binds no driver socket, and answers a VR ask with a plain
/// session and no VR bit.
#[test]
fn a_vr_ask_gets_a_plain_session_without_the_gate() {
    const NAME: &str = "a_vr_ask_gets_a_plain_session_without_the_gate";
    let off = |value| {
        let set_up = |child: &mut std::process::Command, _: &std::path::Path| {
            child.env("PUNKTFUNK_VR", value);
        };
        child_with(NAME, false, set_up).is_some()
    };
    if off("0") && off("off") {
        return;
    }
    let _host = host(19893, 0);
    assert!(plain(&server_hello(19893, vr_hello(true, true))));
    let client = dial(19893, Some(headset()));
    assert_eq!(client.vr(), None);
    assert!(
        !client.host_offers_vr(),
        "the host offers VR without the gate"
    );
    client.next_frame(HANG).expect("the plain session streams");
    let path = pf_vr::VrServer::default_path().expect("a socket path");
    assert!(
        !path.exists() && !listening(),
        "a driver socket at {}",
        path.display()
    );
}

/// `PUNKTFUNK_VR` set to nothing is on, as it is unset.
#[test]
fn an_empty_vr_switch_is_on() {
    let empty = |child: &mut std::process::Command, _: &std::path::Path| {
        child.env("PUNKTFUNK_VR", "");
    };
    if child_with("an_empty_vr_switch_is_on", false, empty).is_none() {
        assert!(HostKnobs::get().vr);
    }
}

/// With the owner's SteamVR up and no driver on the socket, a VR ask is answered, then ends once
/// the wait is over, saying the driver did not start. The host starts no SteamVR beside it.
#[test]
fn a_vr_ask_with_steamvr_up_and_no_driver_is_told_why() {
    if child("a_vr_ask_with_steamvr_up_and_no_driver_is_told_why", true).is_some() {
        return;
    }
    let fake = owners_steamvr();
    let host = host(19894, 1);
    let client = dial(19894, Some(headset()));
    assert!(client.vr().is_some());
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
    drop(client);
    host.join().unwrap().unwrap();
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
    let mut before = vr_hello(false, true);
    before.features = before.features.with(FEATURE_VR_RETIRED);
    assert!(
        plain(&server_hello(19895, before)),
        "the bit of the layouts before"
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
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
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

/// A client that asks for no VR and offers nothing gets the same `ServerHello` from a host with
/// the gate on and a driver connected as from a host without the gate, byte for byte but for the
/// two values every session draws anew. A client that offers to read the VR offer gets it from
/// the gate's host alone, and no other byte of its `ServerHello` differs.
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
    let offer = punktfunk_core::quic::v2::features::FeatureSet::default();
    let mut read = server_hello(19896, plain_hello(None, offer.with(FEATURE_VR_OFFER)));
    let vr = read.features.has(FEATURE_VR_OFFER);
    assert_eq!(vr, HostKnobs::get().vr, "the host says it serves VR");
    let mut sh = server_hello(19896, plain_hello(None, offer));
    assert!(
        !sh.features.has(FEATURE_VR_OFFER),
        "sent to a client that did not offer it"
    );
    (sh.session_id, sh.clock_origin_ns) = (Default::default(), 0);
    (read.session_id, read.clock_origin_ns) = (Default::default(), 0);
    read.features = sh.features;
    assert_eq!(
        read.encode_v2(),
        sh.encode_v2(),
        "the offer moved another byte"
    );
    println!("SERVER_HELLO {}", hex::encode(sh.encode_v2()));
}

/// What the log says of each start of SteamVR.
fn starts(log: &str) -> Vec<&str> {
    const START: &str = "starting steamvr through steam";
    let said = log.lines().filter_map(|line| line.split_once(START));
    said.map(|(_, fields)| fields.trim()).collect()
}

/// A VR ask with SteamVR down starts it through Steam once, streams its driver's frames, and
/// the user's stop has the driver quit SteamVR, which the host then does not signal. The log
/// says that SteamVR's launcher lacks its capability, and the session streams all the same.
#[test]
fn a_vr_ask_starts_steamvr_and_the_users_stop_quits_it() {
    if let Some(log) = child("a_vr_ask_starts_steamvr_and_the_users_stop_quits_it", true) {
        assert_eq!(
            starts(&log),
            ["again=false kept_display=false sys_nice=false"]
        );
        assert!(!log.contains(NO_SERVER), "{log}");
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19900, 1);
    let client = dial(19900, Some(headset()));
    assert!(client.vr().is_some());
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
    let quit = std::time::Instant::now();
    client.disconnect_quit();
    drop(client);
    assert!(by(quit + AT_ONCE, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// A SteamVR that does not quit when its driver is asked is ended by signal after the bound.
#[test]
fn a_steamvr_that_does_not_quit_is_ended() {
    if child("a_steamvr_that_does_not_quit_is_ended", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        ..Default::default()
    });
    let host = host(19901, 1);
    let client = dial(19901, Some(headset()));
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 1, vec![true]));
}

/// A session that drops without the user's stop leaves SteamVR up for its redial, which takes
/// it back with no second start. SteamVR stops once the keep window passes with no session.
#[test]
fn a_dropped_session_keeps_steamvr_for_its_redial() {
    if child("a_dropped_session_keeps_steamvr_for_its_redial", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19902, 2);
    let first = dial(19902, Some(headset()));
    trailed(&first, |n| n >= 10);
    drop(first);
    vacated();
    let left = Instant::now();
    std::thread::sleep(Duration::from_millis(500));
    assert!(fake.running(), "steamvr stopped while a redial may come");
    let again = dial(19902, Some(headset()));
    trailed(&again, |n| n >= 10);
    // Past the first session's keep window: its stop must see the redial's claim.
    until(left + KEEP_FOR + MARGIN);
    assert_eq!(
        seen(&fake),
        (1, 0, vec![]),
        "steamvr stopped under a session"
    );
    drop(again);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// A SteamVR that ran before the session is the owner's: the session's end neither asks its
/// driver to quit nor signals it.
#[test]
fn the_owners_steamvr_stays_up() {
    if child("the_owners_steamvr_stays_up", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        owners: true,
        ..Default::default()
    });
    let host = host(19903, 1);
    let (stop, driver) = driver(0, 0);
    let client = dial(19903, Some(headset()));
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    stop.store(true, Ordering::Relaxed);
    let report = driver.join().expect("the driver");
    assert!(!report.quit, "the owner's steamvr was asked to quit");
    assert_eq!(seen(&fake), (0, 0, vec![]));
}

/// A host whose SteamVR is missing refuses a VR ask with the reason, starts nothing, and does
/// not say it serves VR.
#[test]
fn a_host_without_steamvr_refuses_vr() {
    if child("a_host_without_steamvr_refuses_vr", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        installed: false,
        ..Default::default()
    });
    let _host = host(19904, 0);
    let (reason, id) = refused(19904);
    assert_eq!(reason, punktfunk_core::reject::RejectReason::SetupFailed);
    assert_eq!(id, "close_vr_not_installed");
    assert!(!offers_vr(19904));
    assert_eq!(seen(&fake).0, 0);
}

/// Whether a thread of this process has a name that starts with `name`.
fn thread_runs(name: &str) -> bool {
    let mut tasks = std::fs::read_dir("/proc/self/task").unwrap();
    tasks.any(|task| {
        let comm = std::fs::read_to_string(task.unwrap().path().join("comm"));
        comm.is_ok_and(|comm| comm.starts_with(name))
    })
}

/// No read of the disk runs, so the next connect begins one of its own.
fn no_read_runs() -> bool {
    wait_for(|| !thread_runs("pf-vr-refresh"))
}

/// With `PUNKTFUNK_VR` unset, a host whose SteamVR was removed leaves the same home behind as one
/// with VR turned off, keeps no VR thread and logs nothing of VR, though a client connected and
/// the driver is still listed.
#[test]
fn a_host_without_steamvr_does_nothing_for_vr() {
    const NAME: &str = "a_host_without_steamvr_does_nothing_for_vr";
    if std::env::var_os(CHILD).is_none() {
        let home = |on| {
            let out = child_with(NAME, on, |child, _| {
                // On is the variable unset here.
                if on {
                    child.env_remove("PUNKTFUNK_VR");
                }
            });
            let out = out.expect("the parent");
            let (_, log) = out.split_once("THE HOST STARTS").expect("the child's log");
            assert!(!log.contains("stream::vr"), "{log}");
            let line = out.lines().find_map(|l| l.strip_prefix("HOME "));
            line.expect("the child listed its home").to_owned()
        };
        assert_eq!(home(true), home(false));
        return;
    }
    let files = steamvr_files();
    assert!(files.register_driver().is_ok() && files.driver_registered());
    std::fs::write(in_home("package").join(LIBRARY), "newer").unwrap();
    std::fs::remove_dir_all(in_home(".local/share/Steam")).unwrap();
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(files),
        ..Default::default()
    });
    eprintln!("THE HOST STARTS");
    let _host = host(19987, 0);
    assert!(!offers_vr(19987));
    assert!(!listening() && seen(&fake).0 == 0);
    assert!(wait_for(|| !thread_runs("pf-vr")), "a vr thread stays");
    let copy = in_home(".local/share/punktfunk/steamvr/punktfunk").join(LIBRARY);
    assert_eq!(std::fs::read(copy).unwrap(), b"library", "renewed");
    println!("HOME {:?}", home_files());
}

/// Every path in the child's home, sorted.
fn home_files() -> Vec<std::path::PathBuf> {
    let home = in_home("");
    let (mut found, mut folders) = (Vec::new(), vec![home.clone()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.strip_prefix(&home).unwrap().to_owned());
            if path.is_dir() {
                folders.push(path);
            }
        }
    }
    found.sort();
    found
}

/// In a child: its home with SteamVR, which has no driver yet, and a package with one.
fn steamvr_files() -> SteamvrFiles {
    with_steamvr(SteamvrFiles::new(std::env::var_os("HOME")).expect("a home"))
}

/// The child's `name` file in its config folder.
fn in_config(name: &str) -> std::path::PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").expect("the child's config folder");
    std::path::Path::new(&config).join(name)
}

/// The child's paths file.
fn paths_file() -> std::path::PathBuf {
    in_config("openvr/openvrpaths.vrpath")
}

/// The child's `name` file in its home.
fn in_home(name: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var_os("HOME").expect("the child's home")).join(name)
}

const LIBRARY: &str = "bin/linux64/driver_punktfunk.so";

/// Turn the driver off in the child's SteamVR settings, as the user does among SteamVR's
/// add-ons, and return their file.
fn block_driver() -> std::path::PathBuf {
    let config = in_home(".local/share/Steam/config");
    std::fs::create_dir_all(&config).unwrap();
    let text = r#"{"driver_punktfunk":{"enable":false}}"#;
    let settings = config.join("steamvr.vrsettings");
    std::fs::write(&settings, text).unwrap();
    settings
}

/// A driver turned off while it runs serves on until SteamVR ends: a session whose source is lost
/// gets a new one, and a new ask streams. The next SteamVR does not load it, so the session then
/// ends with the reason, and an ask is refused with it and starts nothing.
#[test]
fn a_blocked_driver_says_so() {
    if let Some(out) = child("a_blocked_driver_says_so", true) {
        assert_eq!(out.matches("vr source lost: a new one runs").count(), 1);
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let _host = host(19997, 0);
    // The first encoder refuses the driver's buffers, which loses the source.
    let mut opens = 0;
    encoders_fail(move |_| {
        opens += 1;
        (opens == 1).then(|| {
            block_driver();
            Fails::Refused
        })
    });
    let client = dial(19997, Some(headset()));
    trailed(&client, |n| n >= 10);
    drop(client);
    let client = dial(19997, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.crash();
    assert_eq!(ended_with(&client), "close_vr_driver_blocked");
    drop(client);
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    let launches = seen(&fake).0;
    let asked = Instant::now();
    assert_eq!(refused(19997).1, "close_vr_driver_blocked");
    assert!(asked.elapsed() < RETURN_WITHIN, "{:?}", asked.elapsed());
    assert_eq!(seen(&fake).0, launches);
}

/// A SteamVR in safe mode refuses nothing while it is down: the host lifts the block on its driver
/// in SteamVR's settings, touching no other section, and the ask streams.
#[test]
fn a_safe_mode_block_is_lifted_and_the_ask_streams() {
    if child("a_safe_mode_block_is_lifted_and_the_ask_streams", true).is_some() {
        return;
    }
    let _fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let config = in_home(".local/share/Steam/config");
    std::fs::create_dir_all(&config).unwrap();
    let settings = config.join("steamvr.vrsettings");
    let written = |blocked: bool| {
        serde_json::json!({
            "steamvr": { "enableHomeApp": false },
            "driver_punktfunk": { "blocked_by_safe_mode": blocked },
        })
    };
    std::fs::write(&settings, written(true).to_string()).unwrap();
    let host = host(20050, 1);
    let client = dial(20050, Some(headset()));
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    let text = std::fs::read_to_string(&settings).unwrap();
    let now: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(now, written(false));
}

/// A session whose first launch comes up in safe mode gets a second one, and streams from it.
#[test]
fn a_session_whose_steamvr_comes_up_blocked_gets_a_second_launch() {
    if child(
        "a_session_whose_steamvr_comes_up_blocked_gets_a_second_launch",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        blocks: 1..2,
        ..Default::default()
    });
    let host = host(20052, 1);
    let client = dial(20052, Some(headset()));
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 2);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
}

/// A block that can't be lifted, as in read-only settings, holds no launch back. The session ends
/// with the block's refusal once the second SteamVR comes up without the driver too.
#[test]
fn a_block_that_cannot_be_lifted_ends_the_session_after_two_launches() {
    if let Some(log) = child(
        "a_block_that_cannot_be_lifted_ends_the_session_after_two_launches",
        true,
    ) {
        let line = "safe-mode block on the driver not lifted";
        assert_eq!(log.matches(line).count(), 2, "{log}");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let config = in_home(".local/share/Steam/config");
    std::fs::create_dir_all(&config).unwrap();
    let settings = config.join("steamvr.vrsettings");
    let text = r#"{"driver_punktfunk":{"blocked_by_safe_mode":true}}"#;
    std::fs::write(&settings, text).unwrap();
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o444)).unwrap();
    let _host = host(20053, 0);
    let client = dial(20053, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_driver_blocked");
    assert_eq!(seen(&fake).0, 2);
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), text);
}

/// A SteamVR that can't get the Punktfunk driver refuses a VR ask with the reason: the package
/// has none, or SteamVR's list of drivers is broken. Nothing is started.
#[test]
fn a_steamvr_without_the_driver_refuses_vr() {
    if child("a_steamvr_without_the_driver_refuses_vr", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let _host = host(19905, 0);
    assert!(offers_vr(19905));
    std::fs::create_dir_all(paths_file().parent().unwrap()).unwrap();
    std::fs::write(paths_file(), "{").unwrap();
    assert_eq!(refused(19905).1, "close_vr_driver_not_added");
    assert_eq!(std::fs::read(paths_file()).unwrap(), b"{");
    std::fs::remove_file(in_home("package").join(LIBRARY)).unwrap();
    assert!(no_read_runs() && !offers_vr(19905));
    assert_eq!(refused(19905).1, "close_vr_driver_missing");
    assert_eq!(seen(&fake).0, 0);
}

/// Whether the host on `port` says it serves VR, to a client that reads it.
fn offers_vr(port: u16) -> bool {
    let offer = punktfunk_core::quic::v2::features::FeatureSet::default().with(FEATURE_VR_OFFER);
    let sh = server_hello(port, plain_hello(None, offer));
    sh.features.has(FEATURE_VR_OFFER)
}

/// SteamVR that appears between two connects, as on a disk that is mounted late, is offered at the
/// very next one. So is no VR once it has gone again.
#[test]
fn a_steamvr_that_appears_is_offered_at_the_next_connect() {
    if child(
        "a_steamvr_that_appears_is_offered_at_the_next_connect",
        true,
    )
    .is_some()
    {
        return;
    }
    let (steam, away) = (in_home(".local/share/Steam"), in_home("away"));
    let files = steamvr_files();
    std::fs::rename(&steam, &away).unwrap();
    let _fake = fake_steamvr(SteamvrSetup {
        files: Some(files),
        ..Default::default()
    });
    let _host = host(20030, 0);
    for (from, to, there) in [(&away, &steam, true), (&steam, &away, false)] {
        assert_eq!(offers_vr(20030), !there);
        assert!(no_read_runs());
        std::fs::rename(from, to).unwrap();
        assert_eq!(offers_vr(20030), there);
    }
}

/// SteamVR that was away at the host's start, as on a disk mounted later, still holds the driver
/// of an older package. The first ask renews it before SteamVR starts. A later ask does not: a
/// package updated under the running host may hold a driver of another version.
#[test]
fn a_steamvr_that_appears_after_the_start_gets_the_packages_driver() {
    const NAME: &str = "a_steamvr_that_appears_after_the_start_gets_the_packages_driver";
    if child(NAME, true).is_some() {
        return;
    }
    let files = steamvr_files();
    assert_eq!(files.register_driver(), Ok(true));
    std::fs::write(in_home("package").join(LIBRARY), "newer").unwrap();
    let (steam, away) = (in_home(".local/share/Steam"), in_home("away"));
    std::fs::rename(&steam, &away).unwrap();
    let _fake = fake_steamvr(SteamvrSetup {
        files: Some(files),
        ..Default::default()
    });
    let _host = host(19937, 0);
    assert!(!offers_vr(19937) && no_read_runs());
    std::fs::rename(&away, &steam).unwrap();
    assert!(offers_vr(19937));
    let copy = in_home(".local/share/punktfunk/steamvr/punktfunk").join(LIBRARY);
    assert_eq!(std::fs::read(&copy).unwrap(), b"library");
    let client = dial(19937, Some(headset()));
    assert_eq!(std::fs::read(&copy).unwrap(), b"newer");
    trailed(&client, |n| n >= 10);
    drop(client);
    vacated();
    std::fs::write(in_home("package").join(LIBRARY), "newest").unwrap();
    let client = dial(19937, Some(headset()));
    trailed(&client, |n| n >= 10);
    assert_eq!(std::fs::read(&copy).unwrap(), b"newer");
}

/// A renewal that fails is tried again at the next ask, whether a file of the package could not be
/// copied or SteamVR's list of drivers could not be read. After one that worked, a later ask leaves
/// the copy alone.
#[test]
fn a_failed_renewal_is_tried_again_at_the_next_ask() {
    if let Some(out) = child("a_failed_renewal_is_tried_again_at_the_next_ask", true) {
        assert_eq!(out.matches("steamvr driver copy not renewed").count(), 2);
        assert_eq!(out.matches("steamvr driver copy renewed").count(), 1);
        return;
    }
    let files = steamvr_files();
    assert_eq!(files.register_driver(), Ok(true));
    let package = in_home("package");
    std::fs::write(package.join(LIBRARY), "newer").unwrap();
    // The longest name there is: the temporary file's is too long, so the copy fails before the
    // library, as on a full disk.
    let too_long = package.join("x".repeat(255));
    std::fs::write(&too_long, "").unwrap();
    let _fake = fake_steamvr(SteamvrSetup {
        files: Some(files),
        ..Default::default()
    });
    let _host = host(20029, 0);
    let copy = in_home(".local/share/punktfunk/steamvr/punktfunk").join(LIBRARY);
    let copied = || std::fs::read_to_string(&copy).unwrap();
    assert!(offers_vr(20029) && copied() == "library");
    std::fs::remove_file(&too_long).unwrap();
    let listed = std::fs::read(paths_file()).unwrap();
    std::fs::write(paths_file(), &listed[..listed.len() / 2]).unwrap();
    assert_eq!(refused(20029).1, "close_vr_driver_not_added");
    assert_eq!(copied(), "library");
    std::fs::write(paths_file(), &listed).unwrap();
    for package_has in ["newest", "newer still"] {
        let client = dial(20029, Some(headset()));
        trailed(&client, |n| n >= 10);
        assert_eq!(copied(), "newer");
        std::fs::write(package.join(LIBRARY), package_has).unwrap();
    }
}

/// SteamVR is on a mount that hangs as the host starts. The host says so once, serves without it and
/// offers no VR, and every connect finds the start's read under way. Once the mount answers, the
/// host listens for the driver, renews SteamVR's copy of it, and offers VR. The read of a later
/// connect renews nothing.
#[test]
fn a_disk_that_hangs_holds_no_start() {
    if let Some(log) = child("a_disk_that_hangs_holds_no_start", true) {
        assert_eq!(log.matches("steamvr check still running").count(), 1);
        return;
    }
    let files = steamvr_files();
    assert_eq!(files.register_driver(), Ok(true));
    let library = in_home("package").join(LIBRARY);
    std::fs::write(&library, "newer").unwrap();
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(files),
        ..Default::default()
    });
    fake.disk_hangs.store(true, Ordering::SeqCst);
    let _host = host(20028, 0);
    // The start holds its wait for longer than a dial does.
    assert!(wait_for(|| started_host().is_some()), "no vr host");
    assert!(!offers_vr(20028) && !offers_vr(20028));
    assert_eq!(fake.disk_reads.load(Ordering::SeqCst), 1);
    let copy = in_home(".local/share/punktfunk/steamvr/punktfunk").join(LIBRARY);
    let copied = || std::fs::read_to_string(&copy).unwrap();
    assert!(!listening() && copied() == "library");
    fake.disk_hangs.store(false, Ordering::SeqCst);
    assert!(wait_for(|| listening() && copied() == "newer") && no_read_runs());
    std::fs::write(&library, "newest").unwrap();
    assert!(offers_vr(20028));
    assert_eq!(fake.disk_reads.load(Ordering::SeqCst), 2);
    assert_eq!(copied(), "newer");
}

/// The host's start waits for a disk that answers: the advert and the first connect hear it.
#[test]
fn the_start_waits_for_a_disk_that_answers() {
    if child("the_start_waits_for_a_disk_that_answers", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    fake.disk_hangs.store(true, Ordering::SeqCst);
    let disk = std::thread::spawn({
        let fake = fake.clone();
        move || {
            assert!(wait_for(|| fake.disk_reads.load(Ordering::SeqCst) == 1));
            fake.disk_hangs.store(false, Ordering::SeqCst);
        }
    });
    let vr = crate::native::stream::vr::VrHost::start(true).expect("a vr host");
    assert!(vr.offer().load(Ordering::Relaxed));
    disk.join().unwrap();
}

/// A door's advert follows the seats' offer itself, and a host without VR follows no seat's.
#[test]
fn a_doors_advert_follows_the_seats_offer() {
    let seats = &crate::seats::VR_OFFER;
    assert!(Arc::ptr_eq(&advert_offer(true, None), seats));
    assert!(!Arc::ptr_eq(&advert_offer(false, None), seats));
}

/// What `/status` says of VR: yes once the host's read of the disk has found it, no before. The
/// question reads no disk itself: the door asks for the status every 10 s.
#[test]
fn the_status_says_what_the_host_offers() {
    if child("the_status_says_what_the_host_offers", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    fake.disk_hangs.store(true, Ordering::SeqCst);
    let _host = host(20034, 0);
    assert!(wait_for(|| started_host().is_some()), "no vr host");
    let vr = started_host().unwrap();
    assert!(Arc::ptr_eq(&advert_offer(false, Some(&vr)), &vr.offer()));
    drop(vr);
    assert!(!crate::native::offers_vr());
    fake.disk_hangs.store(false, Ordering::SeqCst);
    assert!(wait_for(crate::native::offers_vr));
    assert!(crate::native::offers_vr());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.disk_reads.load(Ordering::SeqCst), 1);
}

/// A driver socket that does not bind costs its ask VR, not the session. The next ask tries again.
#[test]
fn an_ask_without_a_socket_is_a_plain_session() {
    if let Some(out) = child("an_ask_without_a_socket_is_a_plain_session", true) {
        assert_eq!(out.matches("vr driver socket not bound").count(), 1);
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let _host = host(19938, 0);
    // A file where the socket's folder goes.
    std::fs::write(in_home(".local/state"), "").unwrap();
    let client = dial(19938, Some(headset()));
    assert_eq!(client.vr(), None);
    client.next_frame(HANG).expect("the plain session streams");
    assert!(!listening() && seen(&fake).0 == 0);
    drop(client);
    std::fs::remove_file(in_home(".local/state")).unwrap();
    let client = dial(19938, Some(headset()));
    trailed(&client, |n| n >= 10);
}

/// With `PUNKTFUNK_VR` unset, the first VR ask gives SteamVR the driver before the host starts it,
/// so that ask streams. Until then the host offers VR, and has no socket and wrote nothing but its
/// own config.
#[test]
fn the_first_ask_registers_the_driver_and_streams() {
    const NAME: &str = "the_first_ask_registers_the_driver_and_streams";
    let unset = |child: &mut std::process::Command, _: &std::path::Path| {
        child.env_remove("PUNKTFUNK_VR");
    };
    if child_with(NAME, true, unset).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let before = home_files();
    let host = host(19994, 2);
    assert!(wait_for(|| started_host().is_some()), "no vr host");
    assert!(offers_vr(19994));
    assert!(!listening() && seen(&fake).0 == 0);
    let wrote = |path: &std::path::PathBuf| !path.starts_with("config") && !before.contains(path);
    assert_eq!(home_files().into_iter().find(wrote), None);
    let client = dial(19994, Some(headset()));
    trailed(&client, |n| n >= 10);
    let listed = std::fs::read_to_string(paths_file()).expect("a paths file");
    assert!(listed.contains("/.local/share/punktfunk/steamvr/punktfunk\""));
    assert_eq!(seen(&fake).0, 1);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
}

/// The ask that registers the driver may meet a setup that stalls. The host starts SteamVR once
/// more, as for any stalled setup, and the ask streams with one entry in the paths file.
#[test]
fn the_ask_that_registers_the_driver_gets_the_second_launch() {
    if child(
        "the_ask_that_registers_the_driver_gets_the_second_launch",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        stalls: 1..2,
        ..Default::default()
    });
    let host = host(19999, 1);
    let client = dial(19999, Some(headset()));
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 2);
    let listed = std::fs::read_to_string(paths_file()).expect("a paths file");
    assert_eq!(listed.matches("steamvr/punktfunk\"").count(), 1);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
}

/// A driver turned off while SteamVR's setup stalls ends the session with that reason: a second
/// launch would not load it.
#[test]
fn a_driver_blocked_during_a_stalled_setup_gets_no_second_launch() {
    if child(
        "a_driver_blocked_during_a_stalled_setup_gets_no_second_launch",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        files: Some(steamvr_files()),
        stalls: 1..2,
        ..Default::default()
    });
    let _host = host(20000, 0);
    let client = dial(20000, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    block_driver();
    assert_eq!(ended_with(&client), "close_vr_driver_blocked");
    drop(client);
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake).0, 1);
}

/// A SteamVR that runs has read its drivers already: the ask that adds the driver is refused at
/// once and leaves that SteamVR alone. A driver the settings turn off is named first, as a
/// restart does not help it. One that runs already serves while its files are put back, and the
/// next host's start renews them.
#[test]
fn a_driver_added_beside_a_running_steamvr_refuses_at_once() {
    if child(
        "a_driver_added_beside_a_running_steamvr_refuses_at_once",
        true,
    )
    .is_some()
    {
        return;
    }
    let setup = SteamvrSetup {
        owners: true,
        files: Some(steamvr_files()),
        ..Default::default()
    };
    let fake = fake_steamvr(setup.clone());
    let first = host(19995, 3);
    assert_eq!(refused(19995).1, "close_vr_driver_silent");
    // Counted from when the driver is listed: writing it may wait for the disk.
    use std::os::unix::fs::MetadataExt as _;
    let listed = std::fs::metadata(paths_file()).unwrap();
    let listed = Duration::new(listed.ctime() as u64, listed.ctime_nsec() as u32);
    let since = (std::time::UNIX_EPOCH + listed)
        .elapsed()
        .unwrap_or_default();
    assert!(since < RETURN_WITHIN, "{since:?}");
    assert_eq!(seen(&fake), (0, 0, vec![]));
    let copy = in_home(".local/share/punktfunk/steamvr/punktfunk");
    std::fs::remove_dir_all(&copy).unwrap();
    let settings = block_driver();
    assert_eq!(refused(19995).1, "close_vr_driver_blocked");
    std::fs::remove_file(settings).unwrap();
    // The owner starts SteamVR again, which loads the driver now.
    let driver = driver(0, 0);
    std::fs::remove_dir_all(&copy).unwrap();
    let client = dial(19995, Some(headset()));
    trailed(&client, |n| n >= 10);
    let copied = copy.join(LIBRARY);
    assert!(copied.exists());
    std::fs::write(in_home("package").join(LIBRARY), "newer").unwrap();
    client.disconnect_quit();
    drop((client, driver));
    first.join().unwrap().unwrap();
    assert!(wait_for(|| !listening()), "the first host still listens");
    fake_steamvr(setup);
    let _second = host(19996, 0);
    assert!(wait_for(listening), "the host never listened for a driver");
    assert_eq!(std::fs::read(&copied).unwrap(), b"newer");
}

/// Every ask beside a SteamVR that has not read its new driver is refused at once, not only the
/// one that added it. Once the owner restarts SteamVR an ask waits for the driver, and streams,
/// though processes of the old SteamVR linger.
#[test]
fn a_steamvr_that_has_not_read_the_driver_refuses_every_ask() {
    if child(
        "a_steamvr_that_has_not_read_the_driver_refuses_every_ask",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        owners: true,
        files: Some(steamvr_files()),
        ..Default::default()
    });
    let host = host(19998, 4);
    for _ in 0..3 {
        let asked = Instant::now();
        assert_eq!(refused(19998).1, "close_vr_driver_silent");
        assert!(asked.elapsed() < RETURN_WITHIN, "{:?}", asked.elapsed());
    }
    fake.end_server();
    fake.owner_starts();
    let client = dial(19998, Some(headset()));
    let driver = driver(0, 0);
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop((client, driver));
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
}

/// The owner's headset active in SteamVR refuses a VR ask with the reason.
#[test]
fn the_owners_headset_in_use_refuses_vr() {
    if child("the_owners_headset_in_use_refuses_vr", true).is_some() {
        return;
    }
    let _host = host(19906, 0);
    assert!(wait_for(listening), "the host never listened for a driver");
    let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
    let mut opts = vr_fake_driver::Options::new(path);
    opts.other_headset = true;
    let stop = opts.stop.clone();
    let driver = std::thread::spawn(move || vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1));
    assert!(wait_for(driver_connected), "the driver never connected");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(refused(19906).1, "close_vr_headset_in_use");
    stop.store(true, Ordering::Relaxed);
    assert_eq!(driver.join().expect("the driver").sessions, 0);
}

/// The owner's SteamVR with a driver of another version refuses a VR ask with the reason and the
/// move that helps: a restart of SteamVR replaces an older driver, and only an update of
/// Punktfunk meets a newer one. Restarted with the host's driver, SteamVR serves the next ask.
#[test]
fn a_driver_of_another_version_refuses_vr() {
    if child("a_driver_of_another_version_refuses_vr", true).is_some() {
        return;
    }
    let fake = owners_steamvr();
    let _host = host(19969, 0);
    for (version, id) in [
        (VERSION - 1, "close_vr_driver_old"),
        (VERSION + 1, "close_vr_driver_mismatch"),
    ] {
        let (stop, other) = refused_driver(version);
        let (reason, said) = refused(19969);
        assert_eq!(reason, punktfunk_core::reject::RejectReason::SetupFailed);
        assert_eq!(said, id);
        stop.store(true, Ordering::Relaxed);
        other.join().expect("the other driver");
    }
    let _driver = driver(0, 0);
    trailed(&dial(19969, Some(headset())), |n| n >= 10);
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
}

/// A driver of another version that dials beside the session's own changes nothing. Once the
/// session's driver has gone, the session ends with the reason. The close carries the English
/// sentence, which a client without the message shows.
#[test]
fn a_session_left_with_a_driver_of_another_version_says_so() {
    if child(
        "a_session_left_with_a_driver_of_another_version_says_so",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = owners_steamvr();
    let host = host(19970, 1);
    let (stop, driver) = driver(0, 0);
    let client = dial(19970, Some(headset()));
    trailed(&client, |n| n >= 10);
    let _other = refused_driver(VERSION - 1);
    let mut more = 0;
    trailed(&client, |_| {
        more += 1;
        more == 10
    });
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
    assert_eq!(ended_with(&client), "close_vr_driver_old");
    let words = client.end_reject_words().expect("words");
    assert!(words.reason.contains("Restart SteamVR on the host"));
    assert_eq!(seen(&fake).0, 0, "a launch beside the owner's steamvr");
    host.join().unwrap().unwrap();
}

/// SteamVR that the host starts loads an older driver from disk: the session ends long before
/// the start's wait does. A restart of SteamVR loads the same driver, so the reason names
/// Punktfunk.
#[test]
fn a_start_with_an_older_driver_on_disk_says_so_at_once() {
    if child("a_start_with_an_older_driver_on_disk_says_so_at_once", true).is_some() {
        return;
    }
    let setup = SteamvrSetup::default();
    setup.driver_version.store(VERSION - 1, Ordering::Relaxed);
    let launched = a_start_fails(19971, setup, "close_vr_driver_mismatch");
    assert!(launched < START_WITHIN - MARGIN, "{launched:?}");
}

/// SteamVR that the host started with another version's driver is stopped once its session has
/// ended. An ask during that stop is answered, waits, and streams from the SteamVR the host
/// starts next, whose driver on disk is the host's again.
#[test]
fn an_ask_while_a_refused_steamvr_stops_gets_the_next_one() {
    if child(
        "an_ask_while_a_refused_steamvr_stops_gets_the_next_one",
        true,
    )
    .is_some()
    {
        return;
    }
    // Only `SIGKILL` ends it, which waits for the test.
    let fake = fake_steamvr(SteamvrSetup {
        stubborn: true,
        ..Default::default()
    });
    fake.kill_held.store(true, Ordering::SeqCst);
    let on_disk = &fake.setup.driver_version;
    on_disk.store(VERSION + 1, Ordering::Relaxed);
    let host = host(19973, 2);
    let first = dial(19973, Some(headset()));
    assert_eq!(ended_with(&first), "close_vr_driver_mismatch");
    drop(first);
    assert!(wait_for(|| signalled(&fake) > 0), "steamvr is kept");
    let again = dial(19973, Some(headset()));
    on_disk.store(VERSION, Ordering::Relaxed);
    assert_eq!(seen(&fake).0, 1, "a launch beside the old steamvr");
    fake.kill_held.store(false, Ordering::SeqCst);
    trailed(&again, |n| n >= 10);
    assert_eq!(seen(&fake).0, 2);
    again.disconnect_quit();
    drop(again);
    host.join().unwrap().unwrap();
}

/// Punktfunk was updated under a session: SteamVR ends, and the one the host starts again loads
/// the newer driver. The session ends with the reason.
#[test]
fn a_steamvr_started_again_with_a_newer_driver_says_so() {
    if child("a_steamvr_started_again_with_a_newer_driver_says_so", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19972, 1);
    let client = dial(19972, Some(headset()));
    trailed(&client, |n| n >= 10);
    let newer = VERSION + 1;
    fake.setup.driver_version.store(newer, Ordering::Relaxed);
    fake.crash();
    assert_eq!(ended_with(&client), "close_vr_driver_mismatch");
    assert_eq!(seen(&fake).0, 2);
    host.join().unwrap().unwrap();
}

/// In a child: a VR ask on `port` whose SteamVR start, under `setup`, brings up no driver that
/// draws. The session is answered, then ends with the words `id` within the start's wait,
/// counted from the launch as the host counts it. A SteamVR the host started is stopped after.
/// Returns how long after the launch the session ended.
fn a_start_fails(port: u16, setup: SteamvrSetup, id: &str) -> Duration {
    let fake = fake_steamvr(setup);
    let host = host(port, 1);
    let client = dial(port, Some(headset()));
    assert!(client.vr().is_some());
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    assert_eq!(ended_with(&client), id);
    let took = launched.elapsed();
    assert!(took < START_WITHIN + MARGIN);
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake).0, 1);
    took
}

#[test]
fn a_start_without_steam_says_so() {
    if child("a_start_without_steam_says_so", true).is_some() {
        return;
    }
    let setup = SteamvrSetup {
        steam: false,
        ..Default::default()
    };
    a_start_fails(19907, setup, "close_vr_steam_not_running");
}

#[test]
fn a_start_whose_driver_never_connects_says_so() {
    if child("a_start_whose_driver_never_connects_says_so", true).is_some() {
        return;
    }
    let setup = SteamvrSetup {
        draws: false,
        ..Default::default()
    };
    a_start_fails(19908, setup, "close_vr_driver_silent");
}

#[test]
fn a_start_onto_another_headset_says_so() {
    if child("a_start_onto_another_headset_says_so", true).is_some() {
        return;
    }
    let setup = SteamvrSetup {
        other_headset: true,
        ..Default::default()
    };
    a_start_fails(19909, setup, "close_vr_headset_in_use");
}

/// SteamVR that ends mid-session is started again once and the stream resumes on its driver.
/// The next end is the session's, with the reason.
#[test]
fn a_steamvr_that_ends_mid_session_is_started_again() {
    if child("a_steamvr_that_ends_mid_session_is_started_again", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19910, 1);
    let client = dial(19910, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.crash();
    assert!(
        wait_for(|| seen(&fake).0 == 2),
        "steamvr was not started again"
    );
    let mut frames = 0;
    trailed(&client, |_| {
        frames += 1;
        frames == 10
    });
    fake.crash();
    assert_eq!(ended_with(&client), "close_vr_stopped");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 2);
}

/// Under `mode_conflict: steal` a second client's VR ask ends the live VR session and takes
/// the driver.
#[test]
fn a_vr_ask_steals_the_live_vr_session_under_steal() {
    if child("a_vr_ask_steals_the_live_vr_session_under_steal", true).is_some() {
        return;
    }
    steal_mode();
    let host = host(19911, 2);
    let (stop, driver) = driver(0, 0);
    let as_new = || {
        let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert, key)),
            ..ConnectParams::new("127.0.0.1", 19911, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = as_new();
    trailed(&first, |n| n >= 10);
    let second = as_new();
    assert!(second.vr().is_some(), "the second ask got vr");
    assert!(
        wait_for(|| first.end_reason() != punktfunk_core::client::PunktfunkEndReason::None),
        "the live session was not stopped"
    );
    // A steal is no host error, though the eviction ended the source under the stream.
    let ended = first.end_reason();
    assert_eq!(ended, punktfunk_core::client::PunktfunkEndReason::HostEnded);
    let mut frames = 0;
    trailed(&second, |_| {
        frames += 1;
        frames == 10
    });
    drop((first, second));
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    assert_eq!(driver.join().expect("the driver").sessions, 2);
}

/// A session that drops leaves the SteamVR the host started up for its redial. That SteamVR
/// ends inside the window and the owner starts their own: the window's end signals no process.
#[test]
fn a_steamvr_the_owner_started_since_stays_up_after_the_keep() {
    if child(
        "a_steamvr_the_owner_started_since_stays_up_after_the_keep",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19912, 1);
    let client = dial(19912, Some(headset()));
    trailed(&client, |n| n >= 10);
    // The socket stays open past the host's run, so a quit sent to the owner's driver lands.
    let _socket = started_host();
    drop(client);
    host.join().unwrap().unwrap();
    fake.crash();
    fake.owner_starts();
    let (stop, owners) = driver(0, 0);
    assert!(
        wait_for(driver_connected),
        "the owner's driver never connected"
    );
    // Past the keep window and the quit's bound, after which a stop would signal.
    std::thread::sleep(KEEP_FOR + QUIT_WITHIN + MARGIN);
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
    assert_eq!(signalled(&fake), 0, "a process was signalled");
    // A driver asked to quit ends at once.
    let soon = std::time::Instant::now() + std::time::Duration::from_millis(500);
    by(soon, || owners.is_finished());
    stop.store(true, Ordering::Relaxed);
    let report = owners.join().expect("the owner's driver");
    assert!(!report.quit, "the owner's steamvr was asked to quit");
}

/// The same at the host's exit: a SteamVR the owner started after the host's own ended stays up.
#[test]
fn a_steamvr_the_owner_started_since_stays_up_at_the_hosts_exit() {
    if child(
        "a_steamvr_the_owner_started_since_stays_up_at_the_hosts_exit",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19913, 1);
    let client = dial(19913, Some(headset()));
    trailed(&client, |n| n >= 10);
    // The socket stays open past the host's run, so a quit sent to the owner's driver lands.
    let _socket = started_host();
    drop(client);
    host.join().unwrap().unwrap();
    fake.crash();
    fake.owner_starts();
    let (stop, owners) = driver(0, 0);
    assert!(
        wait_for(driver_connected),
        "the owner's driver never connected"
    );
    crate::native::stream::vr::stop_on_exit();
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
    assert_eq!(signalled(&fake), 0, "a process was signalled");
    // A driver asked to quit ends at once.
    let soon = std::time::Instant::now() + std::time::Duration::from_millis(500);
    by(soon, || owners.is_finished());
    stop.store(true, Ordering::Relaxed);
    let report = owners.join().expect("the owner's driver");
    assert!(!report.quit, "the owner's steamvr was asked to quit");
}

/// The host's exit ends a SteamVR it started that still runs.
#[test]
fn the_hosts_exit_ends_the_steamvr_it_started() {
    if child("the_hosts_exit_ends_the_steamvr_it_started", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19914, 1);
    let client = dial(19914, Some(headset()));
    trailed(&client, |n| n >= 10);
    drop(client);
    host.join().unwrap().unwrap();
    crate::native::stream::vr::stop_on_exit();
    assert!(!fake.running(), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// A VR session waits in bring-up while a stopping SteamVR takes its time to end. A reconnect
/// from the same client, or a steal under `mode_conflict: steal`, takes that session, which
/// streams from the SteamVR started once the stop has ended.
fn bring_up_is_taken(port: u16, steal: bool) {
    if steal {
        steal_mode();
    }
    // Deaf and stubborn: the stop runs the quit bound and the SIGTERM bound.
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        stubborn: true,
        ..Default::default()
    });
    let host = host(port, 3);
    let first = dial(port, Some(headset()));
    trailed(&first, |n| n >= 10);
    let quit = std::time::Instant::now();
    first.disconnect_quit();
    drop(first);
    // SIGTERM at the quit's bound; a stop after the keep window would send it that much later.
    let termed = by(quit + QUIT_WITHIN + MARGIN, || seen(&fake).1 == 1);
    assert!(termed, "the stop did not start at the user's quit");
    let identity = || punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let (cert, key) = identity();
    let connect = |id: (String, String)| {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some(id),
            ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
        })
    };
    let waiting = connect((cert.clone(), key.clone())).expect("the client connects");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let taker = connect(if steal { identity() } else { (cert, key) });
    let taker = taker.expect("the connect that takes the session in bring-up");
    assert!(taker.vr().is_some());
    // The stopped SteamVR's driver drew into this session too and can leave it one frame, which
    // the stream repeats. Ten different frames need the driver of the SteamVR started after it.
    let mut frames = std::collections::HashSet::new();
    trailed(&taker, |n| frames.insert(n) && frames.len() == 10);
    drop((waiting, taker));
    host.join().unwrap().unwrap();
    assert!(
        signalled(&fake) > 0,
        "the first stop ended without a signal"
    );
}

#[test]
fn a_reconnect_takes_its_session_back_in_bring_up() {
    if child("a_reconnect_takes_its_session_back_in_bring_up", true).is_some() {
        return;
    }
    bring_up_is_taken(19915, false);
}

#[test]
fn a_steal_takes_a_session_in_bring_up() {
    if child("a_steal_takes_a_session_in_bring_up", true).is_some() {
        return;
    }
    bring_up_is_taken(19916, true);
}

/// Sets this child's `mode_conflict` to steal.
fn steal_mode() {
    let config = std::path::PathBuf::from(std::env::var_os("PUNKTFUNK_CONFIG_DIR").unwrap());
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("display-settings.json"),
        r#"{"mode_conflict":"steal"}"#,
    )
    .unwrap();
}

/// A VR session waits before its bring-up, where nothing reads its stop, until the connect that
/// takes it has its own session. A reconnect from the same client, or a steal under
/// `mode_conflict: steal`, frees the driver's slot at once and streams.
fn taken_before_bring_up(port: u16, steal: bool) {
    if steal {
        steal_mode();
    }
    let _fake = fake_steamvr(SteamvrSetup::default());
    let host = host(port, 2);
    let identity = || punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let (cert, key) = identity();
    let fp = punktfunk_core::quic::endpoint::fingerprint_of_pem(&cert).unwrap();
    let connect = |id: (String, String)| {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some(id),
            ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
        })
    };
    let hold = |on: bool| *HELD_BEFORE_BRING_UP.lock().unwrap() = on.then_some(fp);
    hold(true);
    let held = connect((cert.clone(), key.clone())).expect("the client connects");
    let taker = connect(if steal { identity() } else { (cert, key) });
    hold(false);
    let taker = taker.expect("the connect that takes the session before its bring-up");
    trailed(&taker, |n| n >= 10);
    drop((held, taker));
    host.join().unwrap().unwrap();
}

#[test]
fn a_reconnect_takes_its_session_back_before_its_bring_up() {
    if child(
        "a_reconnect_takes_its_session_back_before_its_bring_up",
        true,
    )
    .is_some()
    {
        return;
    }
    taken_before_bring_up(19934, false);
}

#[test]
fn a_steal_takes_a_session_before_its_bring_up() {
    if child("a_steal_takes_a_session_before_its_bring_up", true).is_some() {
        return;
    }
    taken_before_bring_up(19935, true);
}

/// A redial that came and went inside the first session's keep window has a window of its own:
/// the first window's end leaves SteamVR up.
#[test]
fn a_redial_that_ended_keeps_steamvr_for_its_own_window() {
    if child("a_redial_that_ended_keeps_steamvr_for_its_own_window", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19917, 2);
    let first = dial(19917, Some(headset()));
    trailed(&first, |n| n >= 10);
    drop(first);
    vacated();
    let first_end = std::time::Instant::now();
    let again = dial(19917, Some(headset()));
    trailed(&again, |n| n >= 10);
    // The redial leaves late enough that a check can sit a margin past the first window's end
    // and a margin before the redial's.
    until(first_end + MARGIN * 2 + Duration::from_millis(500));
    drop(again);
    let again_end = Instant::now();
    let check = first_end + KEEP_FOR + MARGIN + Duration::from_millis(250);
    until(check);
    assert!(
        again_end.elapsed() < KEEP_FOR,
        "the test ran late: {:?}",
        again_end.elapsed()
    );
    assert!(fake.running(), "the first window's end stopped steamvr");
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// A launch that brings up no SteamVR leaves a run the host never saw. The owner then starts
/// SteamVR, and a session that comes and goes on it neither asks it to quit nor signals it.
#[test]
fn a_launch_that_never_ran_leaves_the_owners_steamvr_alone() {
    if child(
        "a_launch_that_never_ran_leaves_the_owners_steamvr_alone",
        true,
    )
    .is_some()
    {
        return;
    }
    // Steam swallows the launch.
    let fake = fake_steamvr(SteamvrSetup {
        steam: false,
        ..Default::default()
    });
    let host = host(19918, 2);
    let first = dial(19918, Some(headset()));
    assert_eq!(ended_with(&first), "close_vr_steam_not_running");
    drop(first);
    fake.owner_starts();
    let (stop, driver) = driver(0, 0);
    let client = dial(19918, Some(headset()));
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    // Past the bound a stop would wait before it signals.
    std::thread::sleep(QUIT_WITHIN + MARGIN);
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
    assert_eq!(signalled(&fake), 0, "a process was signalled");
    stop.store(true, Ordering::Relaxed);
    assert!(
        !driver.join().expect("the driver").quit,
        "the owner's steamvr was asked to quit"
    );
    assert_eq!(seen(&fake).0, 1);
}

/// A SteamVR that comes up late inside its session's bring-up is still the host's: the user's
/// stop has its driver quit it.
#[test]
fn a_slow_steamvr_start_is_still_the_hosts() {
    if child("a_slow_steamvr_start_is_still_the_hosts", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        slow: std::time::Duration::from_millis(1500),
        ..Default::default()
    });
    let host = host(19919, 1);
    let client = dial(19919, Some(headset()));
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// The user quits a session while a slow SteamVR start is under way. The SteamVR that comes up
/// inside the launch's window is still the host's, and the stop at the window's end quits it.
#[test]
fn a_quit_during_a_slow_start_stops_what_comes_up() {
    if child("a_quit_during_a_slow_start_stops_what_comes_up", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        slow: std::time::Duration::from_secs(2),
        ..Default::default()
    });
    let host = host(19920, 1);
    let asked = std::time::Instant::now();
    let client = dial(19920, Some(headset()));
    assert!(client.vr().is_some());
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    let deadline = asked + START_WITHIN + QUIT_WITHIN + MARGIN;
    assert!(by(deadline, || !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// A redial while a slow SteamVR start is under way starts nothing more, waits for that start,
/// and the user's stop then quits it.
#[test]
fn a_redial_during_a_slow_start_waits_for_it() {
    if child("a_redial_during_a_slow_start_waits_for_it", true).is_some() {
        return;
    }
    // Up a margin after the redial's own return window, and a margin inside the launch's.
    let fake = fake_steamvr(SteamvrSetup {
        slow: RETURN_WITHIN + MARGIN + Duration::from_millis(500),
        ..Default::default()
    });
    let host = host(19921, 2);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19921, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = dial();
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    drop(first);
    let again = dial();
    assert!(!fake.up(), "steamvr came up before the redial");
    trailed(&again, |n| n >= 10);
    let quit = std::time::Instant::now();
    again.disconnect_quit();
    drop(again);
    assert!(by(quit + AT_ONCE, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// SteamVR replaces its server mid-session, after the launch's window, while its other processes
/// stay. The new server is a sibling of theirs below the runtime wrapper: it descends from the
/// app's reaper, so the stop reaches it, and never the reaper. This SteamVR does not quit when
/// asked, so only a signal ends it.
#[test]
fn a_replaced_server_is_still_the_hosts() {
    if child("a_replaced_server_is_still_the_hosts", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        ..Default::default()
    });
    let host = host(19922, 1);
    let client = dial(19922, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    trailed(&client, |n| n >= 10);
    until(launched + START_WITHIN + MARGIN);
    fake.replace_server();
    let mut frames = 0;
    trailed(&client, |_| {
        frames += 1;
        frames == 10
    });
    let quit = std::time::Instant::now();
    client.disconnect_quit();
    drop(client);
    let deadline = quit + QUIT_WITHIN + MARGIN;
    assert!(by(deadline, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake), (1, 1, vec![true]));
    assert!(!fake.wrongly_signalled(), "the reaper was signalled");
}

/// SteamVR's server ends alone and its other processes linger: they are still the host's, and
/// the stop after the session ends them.
#[test]
fn processes_a_server_leaves_behind_are_stopped() {
    if child("processes_a_server_leaves_behind_are_stopped", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19923, 1);
    let client = dial(19923, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.end_server();
    assert!(fake.running(), "the other processes ended with the server");
    ended_with(&client);
    let ended = std::time::Instant::now();
    drop(client);
    // The keep window, the quit's bound, then SIGTERM.
    let deadline = ended + KEEP_FOR + QUIT_WITHIN + MARGIN;
    assert!(
        by(deadline, || !fake.running()),
        "the lingering processes still run"
    );
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
    assert_eq!(seen(&fake).1, 1);
}

/// SteamVR the host started crashes but for one helper, and after the launch's window the owner
/// starts SteamVR by hand. The stop at the keep window's end ends the helper only: the owner's
/// SteamVR descends from no process of the host's, and its driver is never asked to quit.
#[test]
fn the_owners_steamvr_beside_a_lingering_helper_stays_the_owners() {
    if child(
        "the_owners_steamvr_beside_a_lingering_helper_stays_the_owners",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19924, 1);
    let client = dial(19924, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    trailed(&client, |n| n >= 10);
    // The socket stays open past the host's run, so a quit sent to the owner's driver lands.
    let _socket = started_host();
    fake.crash_but_the_helper();
    // The helper still runs: the session waits out the launch's window, then ends.
    ended_with(&client);
    let ended = Instant::now();
    drop(client);
    until(launched + START_WITHIN + MARGIN);
    fake.owner_starts();
    let (stop, owners) = driver(0, 0);
    let termed = by(ended + KEEP_FOR + QUIT_WITHIN + MARGIN, || {
        seen(&fake).1 == 1
    });
    assert!(termed, "the helper was not ended");
    host.join().unwrap().unwrap();
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
    assert!(
        !fake.wrongly_signalled(),
        "the owner's steamvr or a reaper was signalled"
    );
    assert_eq!(signalled(&fake), 1, "more than the helper was signalled");
    // A driver asked to quit ends at once.
    by(Instant::now() + Duration::from_millis(500), || {
        owners.is_finished()
    });
    stop.store(true, Ordering::Relaxed);
    let report = owners.join().expect("the owner's driver");
    assert!(!report.quit, "the owner's steamvr was asked to quit");
    assert_eq!(seen(&fake).0, 1);
}

/// SteamVR's compositor starts inside the launch's window under Steam's launcher service, after
/// the run was first seen: it is the run's, and a SteamVR that does not quit is signalled with it.
#[test]
fn a_compositor_inside_the_window_is_the_hosts() {
    if child("a_compositor_inside_the_window_is_the_hosts", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        ..Default::default()
    });
    let host = host(19930, 1);
    let client = dial(19930, Some(headset()));
    trailed(&client, |n| n >= 10);
    let compositor = fake.compositor_starts();
    let quit = Instant::now();
    client.disconnect_quit();
    drop(client);
    let deadline = quit + QUIT_WITHIN + MARGIN;
    assert!(by(deadline, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    assert!(!fake.signals_to(compositor).is_empty());
}

/// A SteamVR process that starts after the launch's window, below no process of the run, is not
/// the run's: the stop signals the run and leaves it.
#[test]
fn a_process_after_the_window_is_not_the_hosts() {
    if child("a_process_after_the_window_is_not_the_hosts", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        ..Default::default()
    });
    let host = host(19931, 1);
    let client = dial(19931, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    trailed(&client, |n| n >= 10);
    until(launched + START_WITHIN + MARGIN);
    let late = fake.compositor_starts();
    let quit = Instant::now();
    client.disconnect_quit();
    drop(client);
    let termed = by(quit + QUIT_WITHIN + MARGIN, || seen(&fake).1 == 1);
    assert!(termed, "the run was not signalled");
    host.join().unwrap().unwrap();
    assert!(fake.signals_to(late).is_empty());
    assert!(fake.up(), "the late process ended");
}

/// In a child: the user quits while SteamVR is still starting, with no driver yet, and its
/// server starts `after` the quit, below its startup. The stop looks again before each signal,
/// so the server is the host's too.
fn a_late_server_is_stopped(
    port: u16,
    setup: SteamvrSetup,
    after: Duration,
) -> Arc<crate::native::stream::vr::FakeSteamvr> {
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        ..setup
    });
    let host = host(port, 1);
    let client = dial(port, Some(headset()));
    assert!(client.vr().is_some());
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let quit = Instant::now();
    client.disconnect_quit();
    drop(client);
    until(quit + after);
    fake.server_starts();
    let deadline = quit + QUIT_WITHIN + TERM_WITHIN * 2 + MARGIN;
    assert!(by(deadline, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    fake
}

/// The server starts inside the quit's bound: before `SIGTERM` the stop finds it and asks its
/// driver to quit, and no process is signalled.
#[test]
fn a_server_that_starts_after_the_quit_is_asked_to_quit() {
    if child("a_server_that_starts_after_the_quit_is_asked_to_quit", true).is_some() {
        return;
    }
    let fake = a_late_server_is_stopped(19925, SteamvrSetup::default(), MARGIN);
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// The server starts inside the `SIGTERM` bound of a SteamVR that outlives `SIGTERM`: before
/// `SIGKILL` the stop finds it, and kills it with the rest.
#[test]
fn a_server_that_starts_after_the_term_is_killed() {
    if child("a_server_that_starts_after_the_term_is_killed", true).is_some() {
        return;
    }
    let setup = SteamvrSetup {
        stubborn: true,
        ..Default::default()
    };
    let fake = a_late_server_is_stopped(19926, setup, QUIT_WITHIN + MARGIN);
    let st = fake.state.lock().unwrap();
    assert_eq!((st.terms, st.kills), (1, 1));
}

/// Quick redials each leave a stop waiting out its keep window. Each such wait stops looking once
/// a session claimed the run since, so a streaming session sees no looks.
#[test]
fn a_superseded_stop_stops_looking() {
    if child("a_superseded_stop_stops_looking", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19932, 4);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19932, MODE, HANG)
        })
        .expect("the client connects")
    };
    let mut client = dial();
    trailed(&client, |n| n >= 10);
    for _ in 0..3 {
        drop(client);
        client = dial();
        trailed(&client, |n| n >= 10);
    }
    // A margin past each wait's next look, inside every keep window.
    let quiet = Instant::now() + Duration::from_secs(1) + MARGIN;
    until(quiet);
    fake.looks.store(0, Ordering::Relaxed);
    until(quiet + MARGIN);
    assert_eq!(
        fake.looks.load(Ordering::Relaxed),
        0,
        "a superseded wait looked"
    );
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake).0, 1);
}

/// The owner's own launch is under way: Steam's reaper of the app runs, and no SteamVR process
/// yet. The host counts the reaper, starts nothing, and leaves the owner's launch alone.
#[test]
fn the_owners_launch_under_way_is_left_alone() {
    if child("the_owners_launch_under_way_is_left_alone", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    fake.owner_launch_under_way();
    let host = host(19933, 1);
    let client = dial(19933, Some(headset()));
    ended_with(&client);
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "steamvr was started");
    assert!(fake.owners_runs(), "the owner's launch was stopped");
    assert_eq!(signalled(&fake), 0, "a process was signalled");
}

/// A redial onto SteamVR the host started, seen but with no driver yet, waits for the launch's
/// window, not its own return window.
#[test]
fn a_redial_onto_a_starting_steamvr_waits_for_the_launchs_window() {
    if child(
        "a_redial_onto_a_starting_steamvr_waits_for_the_launchs_window",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        ..Default::default()
    });
    let host = host(19928, 2);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19928, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = dial();
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    assert!(wait_for(|| fake.up()), "steamvr did not come up");
    drop(first);
    let again = dial();
    until(Instant::now() + RETURN_WITHIN + MARGIN);
    fake.server_starts();
    trailed(&again, |n| n >= 10);
    let quit = Instant::now();
    again.disconnect_quit();
    drop(again);
    assert!(by(quit + AT_ONCE, || !fake.running()), "steamvr still runs");
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake), (1, 0, vec![true]));
}

/// The owner starts SteamVR while the host makes ready to start it, after its first scan: the
/// host reads again just before the launch, starts nothing, and leaves the owner's alone.
#[test]
fn the_owners_steamvr_started_at_the_ask_stays_the_owners() {
    if child(
        "the_owners_steamvr_started_at_the_ask_stays_the_owners",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        owner_at_scan: true,
        ..Default::default()
    });
    let host = host(19929, 1);
    let client = dial(19929, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "steamvr was started");
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
}

/// SteamVR the host started quits at the user's stop while its room setup hangs: the launch
/// client below Steam's reaper waits for room setup, outside the reaper's tree, and keeps the
/// reaper up. Once no SteamVR process is left, the stop hands the launch client `SIGTERM`, which
/// it passes on to room setup, and `SIGKILL` a beat later, without waiting out room setup's core
/// dump. Neither the reaper nor room setup is signalled, and a session that waited for the stop
/// starts SteamVR again.
#[test]
fn what_steamvr_leaves_below_its_reaper_is_ended() {
    if child("what_steamvr_leaves_below_its_reaper_is_ended", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19940, 2);
    let client = dial(19940, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    let quit = Instant::now();
    client.disconnect_quit();
    drop(client);
    // SteamVR quits at the stop's ask: the stop runs, and the next start waits for it.
    assert!(wait_for(|| !fake.up()), "steamvr did not quit");
    let again = dial(19940, Some(headset()));
    let bound = quit + LEFT_WITHIN + KILL_WITHIN + MARGIN;
    let started = by(bound, || seen(&fake).0 == 2);
    assert!(started, "steamvr was not started again");
    trailed(&again, |n| n >= 10);
    again.disconnect_quit();
    drop(again);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    let st = fake.state.lock().unwrap();
    assert_eq!((st.terms, st.kills), (1, 1));
    drop(st);
    let sent = fake.signals_to(launch_client);
    assert_eq!(sent, [false, true], "the launch client's signals");
    assert!(
        !fake.wrongly_signalled(),
        "a reaper or room setup was signalled"
    );
    assert!(!fake.room_setup_runs(), "room setup got no SIGTERM");
}

/// What SteamVR leaves below its reaper is ended by the user's stop itself, with no session
/// after it: the launch client gets `SIGTERM`, which it hands room setup, then `SIGKILL`. The
/// host's exit waits for that stop.
#[test]
fn the_stop_ends_what_steamvr_leaves_with_no_session_after() {
    if child(
        "the_stop_ends_what_steamvr_leaves_with_no_session_after",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19948, 1);
    let client = dial(19948, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    crate::native::stream::vr::stop_on_exit();
    let sent = fake.signals_to(launch_client);
    assert_eq!(sent, [false, true], "the launch client's signals");
    // Room setup ends once its core dump is written, after the SIGTERM it was handed.
    assert!(wait_for(|| !fake.running()), "room setup got no SIGTERM");
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
}

/// SteamVR does not quit at the user's stop, and its room setup, started meanwhile, hangs and
/// starts SteamVR's monitor again outside the reaper's tree once the stop's `SIGTERM` has ended
/// the server. That monitor is the run's by the launch's window: the stop looks again before
/// each signal, ends it, then what is left below the reaper, and the next session starts
/// SteamVR again.
#[test]
fn a_monitor_started_during_the_stop_is_ended_too() {
    if child("a_monitor_started_during_the_stop_is_ended_too", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        monitor_restarts: true,
        ..Default::default()
    });
    let host = host(19941, 2);
    let client = dial(19941, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.room_setup_starts(None);
    client.disconnect_quit();
    drop(client);
    let again = dial(19941, Some(headset()));
    // SteamVR ignores the quit: the stop's first signal is its SIGTERM, once the quit's bound
    // is over. From there only LEFT_WITHIN runs out, for the launch client to hand its SIGTERM on.
    assert!(wait_for(|| first_signal(&fake).is_some()), "no SIGTERM");
    let termed = first_signal(&fake).expect("a signal");
    let bound = termed + LEFT_WITHIN + KILL_WITHIN + MARGIN;
    let started = by(bound, || seen(&fake).0 == 2);
    assert!(started, "steamvr was not started again");
    trailed(&again, |n| n >= 10);
    again.disconnect_quit();
    drop(again);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert!(
        !fake.wrongly_signalled(),
        "a reaper or room setup was signalled"
    );
}

/// SteamVR the owner ran has ended but for a room setup that never ends: its launch client keeps
/// Steam's reaper of the app up, and Steam starts no SteamVR while it does. A VR ask starts
/// nothing, and once its wait is over it is told that SteamVR did not start the driver. Nothing
/// of the owner's is signalled.
#[test]
fn an_ask_onto_the_owners_lone_reaper_says_so() {
    if child("an_ask_onto_the_owners_lone_reaper_says_so", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    fake.owners_reaper_is_stuck();
    let host = host(19942, 1);
    let client = dial(19942, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "steamvr was started");
    assert_eq!(signalled(&fake), 0, "a process was signalled");
    assert!(fake.owners_runs(), "the owner's reaper ended");
}

/// A SteamVR process of the host's run outlives `SIGKILL`, as one stuck in the kernel does. The
/// reaper is not alone, so the stop leaves what runs below it, the launch client among them.
#[test]
fn a_steamvr_process_that_outlives_sigkill_keeps_the_rest_below_the_reaper() {
    if child(
        "a_steamvr_process_that_outlives_sigkill_keeps_the_rest_below_the_reaper",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        deaf: true,
        unkillable: true,
        ..Default::default()
    });
    let host = host(19943, 1);
    let client = dial(19943, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(Some(HANG));
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    // SteamVR ignores the quit: the stop's first signal is its SIGTERM, once the quit's bound
    // is over. The helper outlives it, and gets SIGKILL once TERM_WITHIN has run out.
    assert!(wait_for(|| first_signal(&fake).is_some()), "no SIGTERM");
    let termed = first_signal(&fake).expect("a signal");
    let killed = || fake.state.lock().unwrap().kills > 0;
    assert!(by(termed + TERM_WITHIN + MARGIN, killed), "no SIGKILL");
    // The stop ends END_WITHIN after its quit's bound, which is over by `termed`.
    until(termed + END_WITHIN + MARGIN);
    assert_eq!(fake.state.lock().unwrap().terms, 1);
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
    let named = !fake.signals_to(launch_client).is_empty();
    assert!(!named, "the launch client was signalled");
}

/// SteamVR the host started ends mid-session while its room setup hangs: the reaper lingers on
/// the launch client. The session's start ends what is left below the reaper without waiting out
/// room setup, and starts SteamVR again.
#[test]
fn a_steamvr_that_ends_leaving_its_reaper_is_started_again() {
    if child(
        "a_steamvr_that_ends_leaving_its_reaper_is_started_again",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19944, 1);
    let client = dial(19944, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    let ended = Instant::now();
    fake.steamvr_ends();
    // The stream loop notices the lost driver, and its start clears the run at once.
    let termed = || {
        let st = fake.state.lock().unwrap();
        let first = st.signalled.iter().find(|s| s.to == launch_client);
        first.map(|s| s.at)
    };
    assert!(
        by(ended + NOTICE + MARGIN, || termed().is_some()),
        "no SIGTERM"
    );
    let bound = ended + NOTICE + LEFT_WITHIN + KILL_WITHIN + MARGIN;
    let started = by(bound, || seen(&fake).0 == 2);
    assert!(started, "steamvr was not started again");
    let mut frames = 0;
    trailed(&client, |_| {
        frames += 1;
        frames == 10
    });
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    let st = fake.state.lock().unwrap();
    assert_eq!((st.terms, st.kills), (1, 1));
    drop(st);
    let sent = fake.signals_to(launch_client);
    assert_eq!(sent, [false, true], "the launch client's signals");
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
}

/// The host exits while a session's start clears what SteamVR left below its reaper, which
/// outlives `SIGKILL`. The exit waits for the cleanup, which holds the run's lock, then stops
/// the run the cleanup kept: within the cleanup's bound and a stop's.
#[test]
fn the_hosts_exit_behind_a_starts_cleanup_ends_in_bound() {
    if child("the_hosts_exit_behind_a_starts_cleanup_ends_in_bound", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        unkillable: true,
        ..Default::default()
    });
    let host = host(19950, 1);
    let client = dial(19950, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    fake.steamvr_ends();
    // Half way through the cleanup: the launch client has had its SIGKILL.
    let killed = || fake.signals_to(launch_client).contains(&true);
    assert!(
        wait_for(killed),
        "the session's start did not clear the run"
    );
    let exit = Instant::now();
    crate::native::stream::vr::stop_on_exit();
    let took = exit.elapsed();
    let bound = LEFT_WITHIN + KILL_WITHIN + QUIT_WITHIN + END_WITHIN + MARGIN;
    assert!(took < bound, "the exit took {took:?}");
    let terms = fake
        .signals_to(launch_client)
        .iter()
        .filter(|k| !**k)
        .count();
    assert_eq!(terms, 2, "the exit's stop did not signal the launch client");
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    drop(client);
    host.join().unwrap().unwrap();
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
}

/// A session stops while its start clears what SteamVR left below its reaper: the cleanup ends
/// the run, and nothing is started. The cleanup's `SIGKILL` is held until the host has had
/// [`MARGIN`] to see the session's stop.
#[test]
fn a_session_stopped_during_the_cleanup_starts_nothing() {
    if child("a_session_stopped_during_the_cleanup_starts_nothing", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    fake.kill_held.store(true, Ordering::SeqCst);
    let host = host(19951, 1);
    let client = dial(19951, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    fake.steamvr_ends();
    let cleared = || !fake.signals_to(launch_client).is_empty();
    assert!(
        wait_for(cleared),
        "the session's start did not clear the run"
    );
    client.disconnect_quit();
    drop(client);
    std::thread::sleep(MARGIN);
    fake.kill_held.store(false, Ordering::SeqCst);
    host.join().unwrap().unwrap();
    assert_eq!(fake.signals_to(launch_client), [false, true]);
    // Room setup ends once its core dump is written, after the SIGTERM it was handed.
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
}

/// SteamVR comes back while a session's start clears what it left below its reaper: the launch
/// client starts it again at its `SIGTERM`, inside the launch's window. The cleanup stops there,
/// and the session streams from that SteamVR's driver. Nothing is launched again.
#[test]
fn a_steamvr_back_during_the_cleanup_is_streamed_from() {
    if child("a_steamvr_back_during_the_cleanup_is_streamed_from", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        term_relaunches: true,
        ..Default::default()
    });
    let host = host(19952, 1);
    let client = dial(19952, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    fake.steamvr_ends();
    let mut frames = 0;
    trailed(&client, |_| {
        frames += 1;
        frames == 10
    });
    let sent = fake.signals_to(launch_client);
    assert_eq!(sent, [false], "the launch client's signals");
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
}

/// What is left below the reaper outlives a start's cleanup. The run stays the host's, as after a
/// failed stop, and no process joins it by its launch's window from then on: the owner's SteamVR
/// started inside that window is not signalled by the exit's stop.
#[test]
fn a_run_kept_after_its_cleanup_takes_in_nothing_of_the_owners() {
    if child(
        "a_run_kept_after_its_cleanup_takes_in_nothing_of_the_owners",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        unkillable: true,
        ..Default::default()
    });
    let host = host(19954, 1);
    let client = dial(19954, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.room_setup_starts(None);
    fake.steamvr_ends();
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    drop(client);
    host.join().unwrap().unwrap();
    fake.owner_starts_inside_the_window();
    crate::native::stream::vr::stop_on_exit();
    let wrong = fake.wrongly_signalled();
    assert!(
        !wrong,
        "the owner's steamvr, a reaper or room setup was signalled"
    );
    assert!(fake.owners_runs(), "the owner's steamvr ended");
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
}

/// Once the host's exit has stopped SteamVR, a VR session's start launches nothing: a session in
/// bring-up has no stop flag the exit could raise.
#[test]
fn a_start_after_the_exits_stop_launches_nothing() {
    if child("a_start_after_the_exits_stop_launches_nothing", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup::default());
    let host = host(19953, 1);
    assert!(wait_for(listening), "the vr host did not start");
    crate::native::stream::vr::stop_on_exit();
    let client = dial(19953, Some(headset()));
    assert!(client.next_frame(HANG).is_err(), "the session streamed");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "steamvr was started");
}

/// The host's exit begins, as the host begins it, while a VR session's start scans for SteamVR a
/// last time before its launch: the start launches nothing. A session in bring-up has no stop
/// flag the exit could raise.
#[test]
fn a_start_met_by_the_exit_launches_nothing() {
    if child("a_start_met_by_the_exit_launches_nothing", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        exit_at_launch_scan: true,
        ..Default::default()
    });
    let host = host(19955, 1);
    let client = dial(19955, Some(headset()));
    assert!(client.next_frame(HANG).is_err(), "the session streamed");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 0, "steamvr was started");
}

/// What is left below the reaper outlives `SIGKILL`, so the run outlives its stop. The run stays
/// the host's: a session that waited for the stop ends it again, then says SteamVR did not start
/// the driver, and starts nothing.
#[test]
fn a_run_that_outlives_its_stop_stays_the_hosts() {
    if child("a_run_that_outlives_its_stop_stays_the_hosts", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        unkillable: true,
        ..Default::default()
    });
    let host = host(19945, 2);
    let client = dial(19945, Some(headset()));
    trailed(&client, |n| n >= 10);
    let (launch_client, _) = fake.room_setup_starts(None);
    client.disconnect_quit();
    drop(client);
    assert!(wait_for(|| !fake.up()), "steamvr did not quit");
    // The stop began before SteamVR quit and runs its full 15 s: the launch client outlives
    // every signal. The session's start waits STOP_WITHIN for it from after now, 18 s: 3 s for
    // the stop's last look and its end.
    let again = dial(19945, Some(headset()));
    assert_eq!(ended_with(&again), "close_vr_driver_silent");
    drop(again);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
    let wrong = fake.wrongly_signalled();
    assert!(!wrong, "a reaper or room setup was signalled");
    // The stop's SIGTERM and SIGKILLs, then the waiting session's.
    let sent = fake.signals_to(launch_client);
    let terms: Vec<usize> = (0..sent.len()).filter(|&i| !sent[i]).collect();
    assert_eq!(terms.len(), 2, "the launch client's signals: {sent:?}");
    assert!(
        sent[terms[1]..].contains(&true),
        "no SIGKILL after the second SIGTERM"
    );
}

/// A run that outlived its stop admits nothing more by its launch's window: a SteamVR the owner
/// starts inside that window stays the owner's. The next start clears the run and says SteamVR
/// did not start the driver, and neither it nor the host's exit signals the owner's SteamVR.
#[test]
fn a_run_kept_after_its_stop_takes_in_nothing_of_the_owners() {
    if child(
        "a_run_kept_after_its_stop_takes_in_nothing_of_the_owners",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        unkillable: true,
        ..Default::default()
    });
    let host = host(19949, 2);
    let client = dial(19949, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.room_setup_starts(None);
    client.disconnect_quit();
    drop(client);
    assert!(wait_for(|| !fake.up()), "steamvr did not quit");
    // The stop began before SteamVR quit, so its bound, QUIT_WITHIN and END_WITHIN from its
    // start, is over by then. The margin is for its last look and signal.
    until(Instant::now() + QUIT_WITHIN + END_WITHIN + MARGIN);
    fake.owner_starts_inside_the_window();
    let again = dial(19949, Some(headset()));
    assert_eq!(ended_with(&again), "close_vr_driver_silent");
    drop(again);
    host.join().unwrap().unwrap();
    crate::native::stream::vr::stop_on_exit();
    let wrong = fake.wrongly_signalled();
    assert!(
        !wrong,
        "the owner's steamvr, a reaper or room setup was signalled"
    );
    assert!(fake.owners_runs(), "the owner's steamvr ended");
    assert_eq!(seen(&fake).0, 1, "steamvr was started again");
}

/// A launch whose reaper runs before any SteamVR process is under way, not ended: a redial in
/// that time starts nothing and waits for it, and nothing is signalled. SteamVR comes up only
/// once the redial's start has looked at the run.
#[test]
fn a_redial_while_only_the_reaper_runs_waits_for_steamvr() {
    if child(
        "a_redial_while_only_the_reaper_runs_waits_for_steamvr",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        slow: HANG,
        reaper_first: true,
        server_waits: true,
        ..Default::default()
    });
    let host = host(19946, 2);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19946, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = dial();
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    drop(first);
    let again = dial();
    assert!(wait_for(|| opened() == 2), "the redial opened no session");
    // The first session's stop looks at most once more: a second look is the redial's.
    let looks = || fake.looks.load(Ordering::Relaxed);
    let before = looks();
    assert!(
        wait_for(|| looks() >= before + 2),
        "the redial did not look"
    );
    assert!(!fake.up(), "steamvr came up before the redial looked");
    fake.server_starts();
    trailed(&again, |n| n >= 10);
    again.disconnect_quit();
    drop(again);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
    assert_eq!(signalled(&fake), 0, "a process was signalled");
}

/// The user quits while a launch's reaper runs before any SteamVR process. The stop waits for
/// SteamVR to come up and has its driver quit it: nothing is signalled. SteamVR comes up only
/// once the stop has looked at the run.
#[test]
fn a_quit_while_only_the_reaper_runs_waits_for_steamvr() {
    if child("a_quit_while_only_the_reaper_runs_waits_for_steamvr", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        slow: HANG,
        reaper_first: true,
        server_waits: true,
        ..Default::default()
    });
    let host = host(19947, 1);
    let client = dial(19947, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    // No session is left: the next look is the stop's.
    let looks = || fake.looks.load(Ordering::Relaxed);
    let before = looks();
    assert!(wait_for(|| looks() > before), "the stop did not look");
    assert!(!fake.up(), "steamvr came up before the stop looked");
    fake.server_starts();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake), (1, 0, vec![true]));
    assert_eq!(signalled(&fake), 0, "a process was signalled");
}

/// The log line of a setup with no server ([`SETUP_WITHIN`]).
const NO_SERVER: &str = "steamvr's setup has not started its server";

/// SteamVR's setup hangs with a progress window open, which asks nothing: the host ends that run,
/// names what still ran, and starts SteamVR once more. The session streams from the second start.
/// No reaper is signalled.
#[test]
fn a_setup_that_stalls_is_followed_by_a_second_launch() {
    if let Some(log) = child("a_setup_that_stalls_is_followed_by_a_second_launch", true) {
        let line = "question=false again=false running=[\"vrsetup.sh\", \"zenity\"] sys_nice=false";
        assert_eq!(log.matches(NO_SERVER).count(), 1, "{log}");
        assert!(log.contains(line), "{log}");
        let again = [false, true].map(|a| format!("again={a} kept_display=false sys_nice=false"));
        assert_eq!(starts(&log), again);
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        stalls: 1..2,
        ..Default::default()
    });
    *fake.window.lock().unwrap() = Some("zenity --progress");
    let host = host(19976, 1);
    let client = dial(19976, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    trailed(&client, |n| n >= 10);
    assert!(
        launched.elapsed() > SETUP_WITHIN - MARGIN,
        "{:?}",
        launched.elapsed()
    );
    assert_eq!(seen(&fake).0, 2);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    // The first run's `SIGTERM`; the second quits when asked.
    assert_eq!(seen(&fake), (2, 1, vec![true]));
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

/// SteamVR's setup hangs at the second start too: the session ends with its reason and there is no
/// third launch. The run is ended with it, inside the keep window, so the next ask starts SteamVR
/// anew.
#[test]
fn a_setup_that_stalls_twice_says_so() {
    if child("a_setup_that_stalls_twice_says_so", true).is_some() {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        stalls: 1..3,
        ..Default::default()
    });
    let host = host(19977, 2);
    let client = dial(19977, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_setup_stuck");
    assert!(!fake.running(), "the stalled run still runs");
    assert_eq!(seen(&fake), (2, 2, vec![]));
    drop(client);
    let next = dial(19977, Some(headset()));
    trailed(&next, |n| n >= 10);
    assert_eq!(seen(&fake).0, 3);
    next.disconnect_quit();
    drop(next);
    host.join().unwrap().unwrap();
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

/// SteamVR's setup has a question open on the host's screen: the host leaves it alone for the
/// start's whole window, then the session ends and names the question. SteamVR ends with it,
/// without the keep window: the user starts it to answer.
#[test]
fn a_question_of_steamvrs_setup_is_left_open() {
    if let Some(log) = child("a_question_of_steamvrs_setup_is_left_open", true) {
        let line = "question=true again=false running=[\"vrsetup.sh\", \"pkexec\"]";
        assert_eq!(log.matches(NO_SERVER).count(), 1, "{log}");
        assert!(log.contains(line), "{log}");
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        ..Default::default()
    });
    *fake.window.lock().unwrap() = Some("pkexec setcap");
    let host = host(19978, 1);
    let client = dial(19978, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    assert_eq!(ended_with(&client), "close_vr_setup_question");
    let took = launched.elapsed();
    let ended = Instant::now();
    let window = START_WITHIN - MARGIN..START_WITHIN + MARGIN;
    assert!(window.contains(&took), "{took:?}");
    assert_eq!((seen(&fake).0, signalled(&fake)), (1, 0));
    drop(client);
    host.join().unwrap().unwrap();
    // The stop's wait for a driver to ask is over at QUIT_WITHIN.
    let gone = by(ended + KEEP_FOR + MARGIN, || !fake.running());
    assert!(gone, "steamvr was kept");
    assert_eq!(seen(&fake).0, 1);
}

/// The second setup has a question open: it is left alone as the first one's is, for the time a
/// second launch has, and the session names it.
#[test]
fn a_question_of_the_second_setup_is_left_open() {
    if let Some(log) = child("a_question_of_the_second_setup_is_left_open", true) {
        assert_eq!(log.matches(NO_SERVER).count(), 2, "{log}");
        assert!(log.contains("question=true again=true"), "{log}");
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        ..Default::default()
    });
    let host = host(19991, 1);
    let client = dial(19991, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 2), "no second launch");
    let again = Instant::now();
    *fake.window.lock().unwrap() = Some("zenity --question");
    assert_eq!(ended_with(&client), "close_vr_setup_question");
    let took = again.elapsed();
    let window = AGAIN_WITHIN - MARGIN..AGAIN_WITHIN + MARGIN;
    assert!(window.contains(&took), "{took:?}");
    // The first run's `SIGTERM`.
    assert_eq!(seen(&fake), (2, 1, vec![]));
    drop(client);
    host.join().unwrap().unwrap();
}

/// SteamVR ends mid-session, and the setup of the one the host starts then hangs: the session gets
/// its second launch too, and streams on.
#[test]
fn a_setup_that_stalls_mid_session_is_followed_by_a_second_launch() {
    if child(
        "a_setup_that_stalls_mid_session_is_followed_by_a_second_launch",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        stalls: 2..3,
        ..Default::default()
    });
    let host = host(19992, 1);
    let client = dial(19992, Some(headset()));
    trailed(&client, |n| n >= 10);
    fake.crash();
    let mut frames = 0;
    trailed(&client, |_| {
        frames += u32::from(seen(&fake).0 == 3);
        frames == 10
    });
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, 3);
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

/// SteamVR's server comes late, inside the time its setup has: nothing is ended or launched again,
/// also once that time is over.
#[test]
fn a_server_late_in_the_setups_time_is_waited_for() {
    if let Some(log) = child("a_server_late_in_the_setups_time_is_waited_for", true) {
        assert!(!log.contains(NO_SERVER), "{log}");
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        ..Default::default()
    });
    let host = host(19979, 1);
    let client = dial(19979, Some(headset()));
    assert!(wait_for(|| seen(&fake).0 == 1), "steamvr was not started");
    let launched = Instant::now();
    until(launched + SETUP_WITHIN / 2);
    fake.server_starts();
    trailed(&client, |_| launched.elapsed() > SETUP_WITHIN + MARGIN);
    assert_eq!(seen(&fake), (1, 0, vec![]));
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
}

/// The owner's own SteamVR runs with no server: the host neither ends it nor starts another beside
/// it.
#[test]
fn the_owners_steamvr_without_a_server_is_left_alone() {
    if child("the_owners_steamvr_without_a_server_is_left_alone", true).is_some() {
        return;
    }
    let fake = owners_steamvr();
    fake.end_server();
    let host = host(19980, 1);
    let client = dial(19980, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_driver_silent");
    drop(client);
    host.join().unwrap().unwrap();
    assert!(fake.owners_runs(), "the owner's steamvr was stopped");
    assert_eq!((seen(&fake).0, signalled(&fake)), (0, 0));
}

/// A stalled run outlives every signal: SteamVR is not started beside it, and the session ends
/// with the setup's reason.
#[test]
fn a_stalled_run_that_outlives_its_end_gets_no_second_launch() {
    if child(
        "a_stalled_run_that_outlives_its_end_gets_no_second_launch",
        true,
    )
    .is_some()
    {
        return;
    }
    let fake = fake_steamvr(SteamvrSetup {
        server_waits: true,
        unkillable: true,
        ..Default::default()
    });
    let host = host(19981, 1);
    let client = dial(19981, Some(headset()));
    assert_eq!(ended_with(&client), "close_vr_setup_stuck");
    assert_eq!(seen(&fake).0, 1);
    drop(client);
    host.join().unwrap().unwrap();
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

/// Where a start with a stalling setup stands when something happens to its session.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// The first launch's setup runs.
    First,
    /// The first launch's run is being ended: its `SIGKILL` waits for [`Stage::goes_on`].
    Ending,
    /// The second launch's setup runs.
    Second,
}

impl Stage {
    fn setup() -> SteamvrSetup {
        SteamvrSetup {
            server_waits: true,
            stubborn: true,
            ..Default::default()
        }
    }

    /// Wait for the stage.
    fn reached(self, fake: &crate::native::stream::vr::FakeSteamvr) {
        fake.kill_held
            .store(self == Stage::Ending, Ordering::SeqCst);
        let there = || match self {
            Stage::First => fake.up(),
            Stage::Ending => signalled(fake) > 0,
            Stage::Second => seen(fake).0 == 2 && fake.up(),
        };
        assert!(wait_for(there), "the start did not get there");
    }

    /// Let the first run's end go on, and return the launches there are by now.
    fn goes_on(self, fake: &crate::native::stream::vr::FakeSteamvr) -> u32 {
        fake.kill_held.store(false, Ordering::SeqCst);
        1 + u32::from(self == Stage::Second)
    }
}

/// In a child: the user quits at `stage`. SteamVR ends and is not launched after that.
fn a_quit_ends_the_start(port: u16, stage: Stage) {
    let fake = fake_steamvr(Stage::setup());
    let host = host(port, 1);
    let client = dial(port, Some(headset()));
    stage.reached(&fake);
    let stopped = started_host().and_then(|h| h.held()).expect("a session");
    client.disconnect_quit();
    drop(client);
    // The host has seen the quit when the run's end goes on.
    let saw = wait_for(|| stopped.load(Ordering::SeqCst));
    assert!(saw, "the host missed the quit");
    let launches = stage.goes_on(&fake);
    // The session is over once the host is, and only a session launches SteamVR.
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert_eq!(seen(&fake).0, launches, "steamvr was started again");
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

#[test]
fn a_quit_during_the_first_setup_starts_nothing() {
    if child("a_quit_during_the_first_setup_starts_nothing", true).is_none() {
        a_quit_ends_the_start(19982, Stage::First);
    }
}

#[test]
fn a_quit_while_a_stalled_run_is_ended_starts_nothing() {
    if child("a_quit_while_a_stalled_run_is_ended_starts_nothing", true).is_none() {
        a_quit_ends_the_start(19983, Stage::Ending);
    }
}

#[test]
fn a_quit_during_the_second_setup_starts_nothing() {
    if child("a_quit_during_the_second_setup_starts_nothing", true).is_none() {
        a_quit_ends_the_start(19984, Stage::Second);
    }
}

/// In a child: the host exits at `stage`, as it exits, with the session still in bring-up. The
/// exit returns with SteamVR ended, and the session launches it no more.
fn an_exit_ends_the_start(port: u16, stage: Stage) {
    let fake = fake_steamvr(Stage::setup());
    let host = host(port, 1);
    let client = dial(port, Some(headset()));
    stage.reached(&fake);
    crate::native::stream::vr::stop_launching();
    let launches = stage.goes_on(&fake);
    crate::native::stream::vr::stop_on_exit();
    assert!(!fake.running(), "steamvr still runs");
    assert!(client.next_frame(HANG).is_err(), "the session streamed");
    drop(client);
    host.join().unwrap().unwrap();
    assert_eq!(seen(&fake).0, launches, "steamvr was started again");
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

#[test]
fn an_exit_during_the_first_setup_starts_nothing() {
    if child("an_exit_during_the_first_setup_starts_nothing", true).is_none() {
        an_exit_ends_the_start(19985, Stage::First);
    }
}

#[test]
fn an_exit_while_a_stalled_run_is_ended_starts_nothing() {
    if child("an_exit_while_a_stalled_run_is_ended_starts_nothing", true).is_none() {
        an_exit_ends_the_start(19986, Stage::Ending);
    }
}

#[test]
fn an_exit_during_the_second_setup_starts_nothing() {
    if child("an_exit_during_the_second_setup_starts_nothing", true).is_none() {
        an_exit_ends_the_start(19987, Stage::Second);
    }
}

/// In a child: the client's connection drops at `stage` and it dials again. The redial joins the
/// start: the first setup's time runs on, SteamVR is launched twice in all, and the redial hears
/// that the setup is stuck.
fn a_redial_joins_the_start(port: u16, stage: Stage) {
    let fake = fake_steamvr(Stage::setup());
    let host = host(port, 2);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let dial = || {
        NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
        })
        .expect("the client connects")
    };
    let first = dial();
    stage.reached(&fake);
    let there = Instant::now();
    if stage == Stage::First {
        until(there + SETUP_WITHIN - MARGIN);
    }
    drop(first);
    let again = dial();
    assert_eq!(seen(&fake).0, 1 + u32::from(stage == Stage::Second));
    stage.goes_on(&fake);
    if stage == Stage::First {
        // The setup's time, then `SIGTERM` until `SIGKILL`. Had that time begun at the redial, the
        // launch would come 2.5 s after this bound.
        let bound = there + SETUP_WITHIN + TERM_WITHIN + MARGIN + MARGIN / 2;
        let relaunched = by(bound, || seen(&fake).0 == 2);
        assert!(relaunched, "the setup's time began anew");
    }
    assert_eq!(ended_with(&again), "close_vr_setup_stuck");
    assert_eq!(seen(&fake).0, 2);
    drop(again);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| !fake.running()), "steamvr still runs");
    assert!(!fake.wrongly_signalled(), "a reaper was signalled");
}

#[test]
fn a_redial_during_the_first_setup_joins_it() {
    if child("a_redial_during_the_first_setup_joins_it", true).is_none() {
        a_redial_joins_the_start(19988, Stage::First);
    }
}

#[test]
fn a_redial_while_a_stalled_run_is_ended_gets_the_second_launch() {
    if child(
        "a_redial_while_a_stalled_run_is_ended_gets_the_second_launch",
        true,
    )
    .is_none()
    {
        a_redial_joins_the_start(19989, Stage::Ending);
    }
}

#[test]
fn a_redial_during_the_second_setup_joins_it() {
    if child("a_redial_during_the_second_setup_joins_it", true).is_none() {
        a_redial_joins_the_start(19990, Stage::Second);
    }
}

/// SteamVR Home crashes in a loop: the client is told. Once Home is quiet the client has nothing
/// to show, and it is told again when Home crashes again. The stream goes on.
#[test]
fn a_crashing_steamvr_home_is_told_and_taken_back() {
    if let Some(log) = child("a_crashing_steamvr_home_is_told_and_taken_back", true) {
        for (line, times) in [
            ("steamvr home keeps crashing", 2),
            ("steamvr home no longer crashes", 1),
            ("message_id=launch_vr_home_crashing", 2),
            ("told the client how", 3),
        ] {
            assert_eq!(log.matches(line).count(), times, "{line}: {log}");
        }
        return;
    }
    let fake = owners_steamvr();
    let host = host(19974, 1);
    let (stop, driver) = driver(0, 0);
    let client = dial(19974, Some(headset()));
    let said = || {
        client
            .launch_outcome()
            .is_some_and(|o| o.notice().is_some())
    };
    for (loops, id) in [
        (true, "launch_vr_home_crashing"),
        (false, ""),
        (true, "launch_vr_home_crashing"),
    ] {
        fake.home_loops.store(loops, Ordering::SeqCst);
        trailed(&client, |_| said() == loops);
        let told = client.launch_outcome().expect("told");
        assert_eq!(told.message_id, id);
    }
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
    assert_eq!((seen(&fake), signalled(&fake)), ((0, 0, vec![]), 0));
}

/// A home whose native Steam has SteamVR, and that SteamVR's folder.
fn home_with_steamvr() -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().expect("a home");
    let steamapps = home.path().join(".local/share/Steam/steamapps");
    let steamvr = steamapps.join("common/SteamVR");
    crate::native::stream::vr::steamvr_in(&steamvr);
    std::fs::write(steamapps.join("appmanifest_250820.acf"), "").unwrap();
    (home, steamvr)
}

/// The host's OpenXR links are not there when it starts SteamVR, stand while the driver serves
/// the session, and are gone once the session is.
#[test]
fn the_openxr_links_stand_only_while_the_driver_serves() {
    if child("the_openxr_links_stand_only_while_the_driver_serves", true).is_some() {
        return;
    }
    let (home, steamvr) = home_with_steamvr();
    let fake = fake_steamvr(SteamvrSetup {
        home: Some(home.path().to_owned()),
        ..Default::default()
    });
    let host = host(20001, 1);
    let active = in_config("openxr/1/active_runtime.json");
    let client = dial(20001, Some(headset()));
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
    assert_eq!(fake.state.lock().unwrap().openxr, None, "at the launch");
    let own = steamvr.join("steamxr_linux64.json");
    assert_eq!(active.read_link().unwrap(), own);
    client.disconnect_quit();
    drop(client);
    host.join().unwrap().unwrap();
    assert!(wait_for(|| active.symlink_metadata().is_err()), "a link");
}

/// The host's exit takes the OpenXR links back while its session still streams.
#[test]
fn the_hosts_exit_takes_the_openxr_links_back() {
    if child("the_hosts_exit_takes_the_openxr_links_back", true).is_some() {
        return;
    }
    let (home, _steamvr) = home_with_steamvr();
    let _fake = fake_steamvr(SteamvrSetup {
        owners: true,
        home: Some(home.path().to_owned()),
        ..Default::default()
    });
    let host = host(20051, 1);
    let (stop, driver) = driver(0, 0);
    let active = in_config("openxr/1/active_runtime.json");
    let client = dial(20051, Some(headset()));
    trailed(&client, |n| n >= 10);
    assert!(active.symlink_metadata().is_ok(), "no link");
    crate::native::stream::vr::stop_launching();
    crate::native::stream::vr::stop_on_exit();
    assert!(active.symlink_metadata().is_err(), "a link stayed");
    leaves(client);
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
}

/// With no OpenXR runtime set, the host sets SteamVR's for the session and tells nothing. A
/// session that finds another one, or can't set SteamVR's, is told once, streams on, and leaves
/// the files alone.
#[test]
fn openxr_games_find_steamvr_or_the_client_is_told() {
    if let Some(log) = child("openxr_games_find_steamvr_or_the_client_is_told", true) {
        for (line, times) in [
            ("steamvr set as the account's openxr runtime", 2),
            ("openxr games may not use steamvr", 2),
            ("message_id=launch_vr_openxr_not_steamvr", 2),
            ("told the client how", 2),
        ] {
            assert_eq!(log.matches(line).count(), times, "{line}: {log}");
        }
        return;
    }
    let (home, steamvr) = home_with_steamvr();
    let fake = fake_steamvr(SteamvrSetup {
        owners: true,
        home: Some(home.path().to_owned()),
        ..Default::default()
    });
    let host = host(19993, 4);
    let (stop, driver) = driver(0, 0);
    let folder = in_config("openxr");
    let active = folder.join("1/active_runtime.json");
    let own = steamvr.join("steamxr_linux64.json");
    let streams = |told: Option<&str>| {
        let client = dial(19993, Some(headset()));
        let said = || client.launch_outcome().map(|o| o.message_id);
        trailed(&client, |n| n >= 10 && (told.is_none() || said().is_some()));
        assert_eq!(said().as_deref(), told);
        if told.is_none() {
            assert_eq!(active.read_link().unwrap(), own);
        }
        leaves(client);
        if told.is_none() {
            assert!(wait_for(|| active.symlink_metadata().is_err()), "a link");
        }
    };
    let not_steamvr = Some("launch_vr_openxr_not_steamvr");

    streams(None);
    streams(None);

    std::os::unix::fs::symlink("/gone/monado.json", &active).unwrap();
    streams(not_steamvr);
    assert_eq!(
        active.read_link().unwrap(),
        std::path::Path::new("/gone/monado.json")
    );

    std::fs::rename(&folder, home.path().join("aside")).unwrap();
    std::fs::write(&folder, "a file").unwrap();
    streams(not_steamvr);
    assert_eq!(std::fs::read(&folder).unwrap(), b"a file");
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
    assert_eq!((seen(&fake), signalled(&fake)), ((0, 0, vec![]), 0));
}

/// Without a crashing Home a session is told nothing. Its look for Home ends with it, while the
/// host serves on, and the next session has its own.
#[test]
fn a_session_without_a_crashing_home_is_told_nothing() {
    if let Some(log) = child("a_session_without_a_crashing_home_is_told_nothing", true) {
        for line in ["steamvr home keeps crashing", "told the client how"] {
            assert!(!log.contains(line), "{log}");
        }
        return;
    }
    let fake = owners_steamvr();
    let host = host(19975, 2);
    let (stop, driver) = driver(0, 0);
    let looks = || fake.home_looks.load(Ordering::SeqCst);
    let client = dial(19975, Some(headset()));
    trailed(&client, |_| looks() > 4);
    assert!(client.launch_outcome().is_none());
    leaves(client);
    std::thread::sleep(Duration::from_secs(1));
    let ended = looks();
    std::thread::sleep(MARGIN);
    assert_eq!(looks(), ended, "a look with no session");
    let client = dial(19975, Some(headset()));
    trailed(&client, |_| looks() > ended);
    leaves(client);
    host.join().unwrap().unwrap();
    stop.store(true, Ordering::Relaxed);
    driver.join().expect("the driver");
}

/// The libei socket of the gamescope [`game_mode`] stands in for.
const EI_SOCKET: &str = "gamescope-7-ei";

/// A box in Game Mode: its gamescope's libei socket listens, outside the child's process tree,
/// and an earlier host left the takeover `record`. `systemctl` does nothing and succeeds.
fn game_mode(
    child: &mut std::process::Command,
    home: &std::path::Path,
    record: &str,
) -> std::os::unix::net::UnixListener {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(home.join("punktfunk-session-takeover.json"), record).expect("the record");
    let bin = home.join("bin");
    std::fs::create_dir(&bin).expect("a bin dir");
    std::fs::write(bin.join("systemctl"), "#!/bin/sh\nexit 0\n").expect("a systemctl");
    std::fs::set_permissions(bin.join("systemctl"), PermissionsExt::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    child
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("PUNKTFUNK_SESSION_LAYOUT", "0");
    std::os::unix::net::UnixListener::bind(home.join(EI_SOCKET)).expect("a libei socket")
}

/// The [`game_mode`] whose `systemctl` holds a call that names `verb` until the test calls [`go`].
/// The call itself leaves the file `held` in the home. The host's own budget ends it after 10 s.
fn slow_game_mode(
    child: &mut std::process::Command,
    home: &std::path::Path,
    record: &str,
    verb: &str,
) -> std::os::unix::net::UnixListener {
    let socket = game_mode(child, home, record);
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *{verb}*) : > \"$HOME/held\"\n\
         i=0; while [ ! -e \"$HOME/go\" ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done;; \
         esac\nexit 0\n"
    );
    std::fs::write(home.join("bin/systemctl"), script).expect("a systemctl");
    socket
}

/// A file in the child's home.
fn at_home(name: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var_os("HOME").expect("the child's home")).join(name)
}

/// Let the call [`slow_game_mode`] holds return.
fn go() {
    std::fs::write(at_home("go"), "").expect("the file");
}

/// A takeover whose hand-back is one `systemctl` call.
const TAKEN: &str = r#"{"stopped_autologin":[],"steamos":false,"forced_screen_env":true}"#;

/// A takeover of the box's Game Mode, from a host that masked it.
const LEFT: &str =
    r#"{"stopped_autologin":["gamescope-session-plus@steam.service"],"steamos":false}"#;

/// [`LEFT`], with the host's own session still running.
const LEFT_RUNNING: &str = r#"{"stopped_autologin":["gamescope-session-plus@steam.service"],"steamos":false,"managed_session":true}"#;

/// The account's Steam, running until this drops: a process of that name, whose pid Steam's own
/// file names.
struct Steam(std::process::Child);

impl Drop for Steam {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn steam_runs() -> Steam {
    use std::os::unix::fs::PermissionsExt;
    let (steam, dir) = (at_home("steam"), at_home(".steam"));
    std::fs::write(&steam, "#!/bin/sh\nread -r _\n").expect("a steam");
    std::fs::set_permissions(&steam, PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(&dir).expect("steam's folder");
    let stdin = std::process::Stdio::piped();
    let child = std::process::Command::new(&steam).stdin(stdin).spawn();
    let steam = Steam(child.expect("steam"));
    std::fs::write(dir.join("steam.pid"), steam.0.id().to_string()).expect("the pid file");
    let home = at_home("");
    assert!(wait_for(|| crate::vdisplay::home_steam_pid(&home).is_some()));
    steam
}

/// The connects from here on find a session of `kind` live.
fn goes_live(kind: crate::vdisplay::ActiveKind) {
    *crate::compositor_route::tests::LIVE.lock().unwrap() = Some(kind);
}

/// The takeover the host holds, and whether its hand-back is planned.
fn hand_back_planned() -> Option<bool> {
    crate::vdisplay::held_managed_session().map(|held| held.restore_in.is_some())
}

/// The host has taken over the record of the last one, and plans to hand it back.
fn adopted() {
    assert!(wait_for(|| hand_back_planned() == Some(true)));
}

/// The socket the libei injector is pointed at.
fn ei_relay() -> Option<String> {
    let home = std::env::var("XDG_RUNTIME_DIR").expect("the child's runtime dir");
    let relay = std::fs::read_to_string(pf_paths::gamescope_ei_socket_file(Some(&home))).ok()?;
    relay.lines().next().map(str::to_owned)
}

/// A VR connect sends keys and mouse to the session that is live, by the backend a stream with a
/// display takes there. Only Game Mode's names a socket. With no session live the client still
/// gets VR, and input stays where it was.
#[test]
fn a_vr_connect_aims_input_at_the_live_session() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    use crate::vdisplay::ActiveKind::{self, *};
    const NAME: &str = "a_vr_connect_aims_input_at_the_live_session";
    if child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)).is_some() {
        return;
    }
    let _host = host(20010, 0);
    let _driver = driver(0, 0);
    let flat = || {
        let auto = punktfunk_core::config::CompositorPref::Auto;
        crate::compositor_route::resolve_compositor(auto, OwnGamescope::Never, false, true)
    };
    for (kind, want) in [
        (Gaming, Backend::GamescopeEi),
        (DesktopKde, Backend::KwinFakeInput),
        (DesktopGnome, Backend::Libei),
        (DesktopHyprland, Backend::WlrVirtual),
        (DesktopWlroots, Backend::WlrVirtual),
        (DesktopNiri, Backend::WlrVirtual),
        (DesktopMango, Backend::WlrVirtual),
        (DesktopUmbriel, Backend::WlrLayout),
        (ActiveKind::None, Backend::Libei),
    ] {
        goes_live(kind);
        let elsewhere = if kind == DesktopGnome {
            "kwin"
        } else {
            "libei"
        };
        set_backend_id(elsewhere);
        let epoch = crate::vdisplay::session_epoch();
        let client = dial(20010, Some(headset()));
        assert!(client.vr().is_some(), "{kind:?} answers vr");
        // Each desktop is another instance than the session before it.
        let desktop = !matches!(kind, Gaming | ActiveKind::None);
        let bumped = crate::vdisplay::session_epoch() != epoch;
        assert_eq!(bumped, desktop, "{kind:?}");
        assert!(pf_host_config::session::get().is_some(), "{kind:?} stored");
        assert_eq!(default_backend(), want, "{kind:?}");
        let relay = (kind == Gaming).then(|| EI_SOCKET.to_owned());
        assert_eq!(ei_relay(), relay, "{kind:?}");
        let _ = std::fs::remove_file(pf_paths::gamescope_ei_socket_file(
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        ));
        leaves(client);
        set_backend_id(elsewhere);
        assert_eq!(flat().is_ok(), kind != ActiveKind::None, "{kind:?}");
        assert_eq!(default_backend(), want, "{kind:?} with a display");
    }
}

/// A VR session keeps the Game Mode takeover it connects into: its connect cancels the planned
/// hand-back, and its end plans it again.
#[test]
fn a_vr_session_keeps_game_mode_until_it_ends() {
    const NAME: &str = "a_vr_session_keeps_game_mode_until_it_ends";
    if child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)).is_some() {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    let _host = host(20011, 0);
    let _driver = driver(0, 0);
    adopted();
    let client = dial(20011, Some(headset()));
    assert!(client.vr().is_some());
    assert_eq!(hand_back_planned(), Some(false), "while vr runs");
    trailed(&client, |n| n >= 10);
    client.disconnect_quit();
    drop(client);
    assert!(wait_for(|| hand_back_planned() == Some(true)));
}

/// Under a `PUNKTFUNK_COMPOSITOR` pin a VR connect leaves the input backend and the host's
/// session to the operator. It still keeps Game Mode and names its socket.
#[test]
fn a_pin_keeps_the_input_backend_of_a_vr_session() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    const NAME: &str = "a_pin_keeps_the_input_backend_of_a_vr_session";
    let pinned = |c: &mut std::process::Command, home: &std::path::Path| {
        c.env("PUNKTFUNK_COMPOSITOR", "kwin");
        game_mode(c, home, TAKEN)
    };
    if child_with(NAME, true, pinned).is_some() {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    let _host = host(20012, 0);
    let _driver = driver(0, 0);
    set_backend_id("libei");
    let client = dial(20012, Some(headset()));
    assert!(client.vr().is_some());
    assert_eq!(default_backend(), Backend::Libei);
    assert!(pf_host_config::session::get().is_none(), "session stored");
    assert_eq!(ei_relay().as_deref(), Some(EI_SOCKET));
    assert_eq!(hand_back_planned(), Some(false));
}

/// A box that left the takeover for its desktop gets it back at a VR connect, whose cancelled
/// hand-back would have given it: the host's Steam would hold SteamVR away from the desktop.
#[test]
fn a_vr_connect_on_a_desktop_releases_the_game_mode_left_behind() {
    const NAME: &str = "a_vr_connect_on_a_desktop_releases_the_game_mode_left_behind";
    if child_with(NAME, true, |c, home| game_mode(c, home, LEFT)).is_some() {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    let _host = host(20013, 0);
    let _driver = driver(0, 0);
    adopted();
    server_hello(20013, vr_hello(true, true));
    assert_eq!(hand_back_planned(), None, "nothing is held");
}

/// An aim that takes longer than the handshake may last does not cost the connect: the client
/// gets VR after the four seconds a connect waits for it, and its input once the aim is through.
/// That input goes to the session live then, not to the one the aim found first.
#[test]
fn a_slow_aim_does_not_cost_the_vr_connect() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    const NAME: &str = "a_slow_aim_does_not_cost_the_vr_connect";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, LEFT, "unmask")
    })
    .is_some()
    {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    let _host = host(20014, 0);
    let _driver = driver(0, 0);
    set_backend_id("libei");
    // The desktop changes once the aim has read the one before it.
    let changes = std::thread::spawn(|| {
        assert!(wait_for(|| at_home("held").exists()));
        goes_live(crate::vdisplay::ActiveKind::DesktopNiri);
    });
    let from = Instant::now();
    let client = dial(20014, Some(headset()));
    let waited = from.elapsed();
    assert!(client.vr().is_some());
    assert!((4..8).contains(&waited.as_secs()), "{waited:?}");
    changes.join().expect("the change");
    trailed(&client, |n| n >= 10);
    go();
    assert!(wait_for(|| default_backend() != Backend::Libei));
    assert_eq!(default_backend(), Backend::WlrVirtual);
}

/// A Game Mode session kept beside a live desktop holds the Steam that starts the VR game, so
/// input goes to its gamescope and to no other one's socket. With Steam elsewhere it goes to the
/// desktop. Neither the Steam nor the session is real here: a flag says Steam runs in it, and the
/// only gamescope runs outside it, so the host names no socket. Which process counts as that
/// Steam, and which socket is that session's, only a box shows.
#[test]
fn a_vr_connect_aims_input_at_the_kept_game_mode_steam_runs_in() {
    use crate::compositor_route::tests::STEAM_IN_MANAGED;
    use crate::inject::{default_backend, set_backend_id, Backend};
    const NAME: &str = "a_vr_connect_aims_input_at_the_kept_game_mode_steam_runs_in";
    if let Some(said) = child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)) {
        let looked = "no connectable gamescope EIS socket found";
        assert_eq!(said.matches(looked).count(), 1, "{said}");
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    let _host = host(20015, 0);
    let _driver = driver(0, 0);
    for (kept, want) in [
        (true, Backend::GamescopeEi),
        (false, Backend::KwinFakeInput),
    ] {
        STEAM_IN_MANAGED.store(kept, Ordering::SeqCst);
        set_backend_id("libei");
        let client = dial(20015, Some(headset()));
        assert!(client.vr().is_some());
        assert_eq!(default_backend(), want, "kept: {kept}");
        assert_eq!(ei_relay(), None, "kept: {kept}");
        leaves(client);
    }
}

/// On a seat's own host a VR connect takes the seat's KWin desktop, in Game Mode too: a VR
/// session starts no gamescope. Only one a stream left kept takes the input, once the seat's
/// Steam runs in it; a flag says so here. The connect reads nothing of the box: no hand-back is
/// cancelled, no session stored, no socket named.
#[test]
fn a_vr_connect_on_a_seat_aims_input_where_its_steam_runs() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    use crate::seats::session_switch::{in_game_mode, tests as seat_mode};
    const NAME: &str = "a_vr_connect_on_a_seat_aims_input_where_its_steam_runs";
    let seat = |c: &mut std::process::Command, home: &std::path::Path| {
        c.env("PUNKTFUNK_SEAT_SESSION", "1")
            .env("PUNKTFUNK_SEAT_ID", "0".repeat(32));
        game_mode(c, home, TAKEN)
    };
    if child_with(NAME, true, seat).is_some() {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    let _host = host(20016, 0);
    let _driver = driver(0, 0);
    for (game, kept, want) in [
        (false, false, Backend::KwinFakeInput),
        (true, false, Backend::KwinFakeInput),
        (true, true, Backend::GamescopeEi),
    ] {
        if game {
            seat_mode::play_game_mode();
        }
        assert_eq!(in_game_mode(), game);
        seat_mode::STEAM_IN_KEPT.store(kept, Ordering::Relaxed);
        set_backend_id("libei");
        let client = dial(20016, Some(headset()));
        assert!(client.vr().is_some());
        assert_eq!(default_backend(), want, "game mode: {game}, kept: {kept}");
        if !game {
            assert_eq!(hand_back_planned(), Some(true), "the box's");
        }
        leaves(client);
    }
    set_backend_id("libei");
    crate::compositor_route::aim_vr_input(|| true);
    assert_eq!(
        default_backend(),
        Backend::Libei,
        "a session that has ended"
    );
    assert!(pf_host_config::session::get().is_none(), "session stored");
    assert_eq!(ei_relay(), None);
}

/// A VR connect during a hand-back of Game Mode waits for its end, then reads the session it
/// leaves: here Game Mode runs before it, a desktop after.
#[test]
fn a_vr_connect_reads_the_session_a_running_hand_back_leaves() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    use crate::vdisplay::ActiveKind;
    const NAME: &str = "a_vr_connect_reads_the_session_a_running_hand_back_leaves";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_some()
    {
        return;
    }
    goes_live(ActiveKind::Gaming);
    let _host = host(20017, 0);
    let _driver = driver(0, 0);
    set_backend_id("libei");
    adopted();
    assert!(crate::vdisplay::release_managed_session(), "one is held");
    assert!(wait_for(|| at_home("held").exists()), "it runs");
    let client = std::thread::spawn(|| dial(20017, Some(headset())));
    // The session opens just before the aim. An aim that reads the box at once has done so
    // within the pause; without the pause this test passes on one.
    assert!(wait_for(|| opened() == 1));
    std::thread::sleep(Duration::from_millis(500));
    goes_live(ActiveKind::DesktopKde);
    go();
    let client = client.join().expect("the client");
    assert!(client.vr().is_some());
    assert!(wait_for(|| default_backend() == Backend::KwinFakeInput));
    assert_eq!(ei_relay(), None, "Game Mode's socket");
}

/// A rebuild follows the live session and leaves a Game Mode left behind to the next connect:
/// its stop would widen the stream's gap.
#[test]
fn a_rebuild_releases_no_game_mode_left_behind() {
    const NAME: &str = "a_rebuild_releases_no_game_mode_left_behind";
    if child_with(NAME, false, |c, home| game_mode(c, home, LEFT)).is_some() {
        return;
    }
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    crate::vdisplay::restore_takeover_on_startup();
    let resolve = |revive| {
        let auto = punktfunk_core::config::CompositorPref::Auto;
        crate::compositor_route::resolve_compositor(auto, OwnGamescope::Never, false, revive)
            .expect("a desktop")
    };
    resolve(false);
    assert_eq!(hand_back_planned(), Some(false), "still held");
    resolve(true);
    assert_eq!(hand_back_planned(), None, "nothing is held");
}

/// A VR connect whose aim is held at the release of a Game Mode left behind, on a host that has
/// to start SteamVR: the client and that SteamVR. The aim goes on at [`go`].
fn held_aim(port: u16) -> (NativeClient, Arc<crate::native::stream::vr::FakeSteamvr>) {
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    crate::inject::set_backend_id("libei");
    let fake = fake_steamvr(SteamvrSetup::default());
    let _host = host(port, 0);
    let client = dial(port, Some(headset()));
    assert!(client.vr().is_some());
    (client, fake)
}

/// SteamVR is started once a slow aim is through, not before, and the session streams.
#[test]
fn a_slow_aim_delays_the_steamvr_start() {
    const NAME: &str = "a_slow_aim_delays_the_steamvr_start";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, LEFT, "unmask")
    })
    .is_some()
    {
        return;
    }
    let (client, fake) = held_aim(20018);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(seen(&fake).0, 0, "launches while the aim runs");
    go();
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
}

/// A session stopped while its start waits for the aim ends within a slice of that wait, not at
/// the wait's end, and starts no SteamVR.
#[test]
fn a_stop_ends_the_wait_for_a_slow_aim() {
    const NAME: &str = "a_stop_ends_the_wait_for_a_slow_aim";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, LEFT, "unmask")
    })
    .is_some()
    {
        return;
    }
    let (client, fake) = held_aim(20019);
    let well_before_the_end = Instant::now() + AIM_WITHIN / 2;
    client.disconnect_quit();
    let ended = || started_host().is_some_and(|h| h.held().is_none());
    assert!(by(well_before_the_end, ended));
    go();
    std::thread::sleep(AIM_WITHIN);
    assert_eq!(seen(&fake).0, 0);
}

/// An aim that is through only after its session ended leaves the next session alone: its input
/// backend, the session the host stores and that session's instance.
#[test]
fn a_late_aim_leaves_the_next_session_alone() {
    use crate::compositor_route::tests::AIMS_ENDED;
    use crate::inject::{default_backend, set_backend_id, Backend};
    use crate::vdisplay::ActiveKind;
    const NAME: &str = "a_late_aim_leaves_the_next_session_alone";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, LEFT_RUNNING, "SIGKILL")
    })
    .is_some()
    {
        return;
    }
    goes_live(ActiveKind::DesktopKde);
    let _host = host(20023, 0);
    let _driver = driver(0, 0);
    set_backend_id("libei");
    adopted();
    let client = dial(20023, Some(headset()));
    assert!(client.vr().is_some());
    assert!(at_home("held").exists(), "the aim still runs");
    leaves(client);
    // The next session's connect, with a display, and what it stores.
    goes_live(ActiveKind::Gaming);
    let auto = punktfunk_core::config::CompositorPref::Auto;
    crate::compositor_route::resolve_compositor(auto, OwnGamescope::Never, false, true)
        .expect("game mode");
    assert_eq!(default_backend(), Backend::GamescopeEi);
    let mut env = (*pf_host_config::session::get().expect("stored")).clone();
    env.xdg_current_desktop = Some("the next session".into());
    pf_host_config::session::set(env, true);
    let epoch = crate::vdisplay::session_epoch();
    // Whatever the late aim reads, it is not what the next session set.
    goes_live(ActiveKind::DesktopGnome);
    go();
    let ended = || AIMS_ENDED.load(Ordering::SeqCst) == 1;
    assert!(wait_for(ended), "the late aim ends");
    assert_eq!(default_backend(), Backend::GamescopeEi);
    assert_eq!(crate::vdisplay::session_epoch(), epoch);
    let stored = pf_host_config::session::get().expect("stored");
    let desktop = stored.xdg_current_desktop.as_deref();
    assert_eq!(desktop, Some("the next session"));
}

/// An aim reads the stop before each of its steps, so one that comes between two of them ends it
/// there. A box with one GPU keeps no session GPU: the read of the session that step makes
/// stands for it.
#[test]
fn an_aim_writes_nothing_once_its_session_has_ended() {
    use crate::compositor_route::{aim_vr_input, resolve_compositor, tests::READS};
    use crate::inject::{default_backend, Backend};
    use crate::vdisplay::{session_epoch, ActiveKind};
    const NAME: &str = "an_aim_writes_nothing_once_its_session_has_ended";
    if child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)).is_some() {
        return;
    }
    let marked = || {
        let stored = pf_host_config::session::get().expect("stored");
        stored.xdg_current_desktop.as_deref() == Some("the next session")
    };
    // How many looks at the stop find the session running; then the reads of the live session,
    // and whether a new instance was noted, the session stored, its socket named and the input
    // backend set.
    for (runs, want) in [
        (0, (0, false, false, false, false)),
        (1, (0, false, false, false, false)),
        (2, (0, false, false, false, false)),
        (3, (1, false, false, false, false)),
        (4, (3, false, false, false, false)),
        (5, (3, true, false, false, false)),
        (6, (3, true, true, false, false)),
        (7, (3, true, true, true, false)),
        (8, (3, true, true, true, true)),
    ] {
        // The next session is on a desktop, so the Game Mode the aim finds is a new instance.
        goes_live(ActiveKind::DesktopKde);
        let auto = punktfunk_core::config::CompositorPref::Auto;
        resolve_compositor(auto, OwnGamescope::Never, false, true).expect("a desktop");
        assert_eq!(default_backend(), Backend::KwinFakeInput);
        let mut env = (*pf_host_config::session::get().expect("stored")).clone();
        env.xdg_current_desktop = Some("the next session".into());
        pf_host_config::session::set(env, true);
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let _ = std::fs::remove_file(pf_paths::gamescope_ei_socket_file(runtime.as_deref()));
        let (epoch, reads) = (session_epoch(), READS.load(Ordering::SeqCst));
        goes_live(ActiveKind::Gaming);
        let looks = std::cell::Cell::new(0);
        aim_vr_input(|| looks.replace(looks.get() + 1) >= runs);
        let did = (
            READS.load(Ordering::SeqCst) - reads,
            session_epoch() != epoch,
            !marked(),
            ei_relay().is_some(),
            default_backend() == Backend::GamescopeEi,
        );
        assert_eq!(did, want, "it runs for {runs} looks");
    }
}

/// How long an aim waits for a session after a hand-back.
const SESSION_WITHIN: Duration = Duration::from_secs(25);

/// Input goes to `want` well before the aim would give up on a session, for a hand-back that
/// ended after `from`.
fn aims_at(want: crate::inject::Backend, from: Instant) {
    assert!(wait_for(|| crate::inject::default_backend() == want));
    assert!(from.elapsed() < SESSION_WITHIN / 2, "{:?}", from.elapsed());
}

/// A VR connect during a hand-back of Game Mode, with no session live once that has ended: the
/// client, the SteamVR its host has to start, and a time just before that end. With `late` the
/// hand-back ends after the connect does.
fn after_hand_back(
    port: u16,
    late: bool,
) -> (
    NativeClient,
    Arc<crate::native::stream::vr::FakeSteamvr>,
    Instant,
) {
    crate::inject::set_backend_id("libei");
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    let fake = fake_steamvr(SteamvrSetup::default());
    let _host = host(port, 0);
    adopted();
    assert!(crate::vdisplay::release_managed_session(), "one is held");
    assert!(wait_for(|| at_home("held").exists()), "it runs");
    goes_live(crate::vdisplay::ActiveKind::None);
    let client = std::thread::spawn(move || dial(port, Some(headset())));
    assert!(wait_for(|| opened() == 1));
    let mut from = Instant::now();
    if !late {
        go();
    }
    let client = client.join().expect("the client");
    assert!(client.vr().is_some());
    if late {
        from = Instant::now();
        go();
    }
    (client, fake, from)
}

/// Nothing is started and no input is aimed over the next second, an eighth of the time a start
/// waits for the aim.
fn still_waits(fake: &crate::native::stream::vr::FakeSteamvr) {
    use crate::inject::{default_backend, Backend};
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(seen(fake).0, 0, "launches");
    assert_eq!(default_backend(), Backend::Libei, "input is aimed");
    assert_eq!(ei_relay(), None, "a socket is named");
}

/// The box's desktop comes up some time after the hand-back: input goes there, and SteamVR
/// starts there.
fn desktop_after_hand_back(port: u16, late: bool) {
    let (client, fake, from) = after_hand_back(port, late);
    still_waits(&fake);
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    aims_at(crate::inject::Backend::KwinFakeInput, from);
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
}

/// A connect during a hand-back whose session comes up later than a start waits for a driver,
/// but while it still waits for the aim: SteamVR starts there, not before.
#[test]
fn a_start_waits_for_an_aim_longer_than_for_a_driver() {
    const NAME: &str = "a_start_waits_for_an_aim_longer_than_for_a_driver";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_some()
    {
        return;
    }
    let (client, fake, from) = after_hand_back(20027, true);
    std::thread::sleep(RETURN_WITHIN);
    still_waits(&fake);
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    aims_at(crate::inject::Backend::KwinFakeInput, from);
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
}

/// A start waits [`AIM_WITHIN`] for the aim, then starts SteamVR without it: here no session
/// comes up after a hand-back, so the aim runs for [`SESSION_WITHIN`].
#[test]
fn a_start_goes_on_without_an_aim_that_takes_too_long() {
    const NAME: &str = "a_start_goes_on_without_an_aim_that_takes_too_long";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_some()
    {
        return;
    }
    let (client, fake, from) = after_hand_back(20020, true);
    still_waits(&fake);
    trailed(&client, |n| n >= 1);
    assert_eq!(seen(&fake).0, 1);
    assert!(from.elapsed() < SESSION_WITHIN, "{:?}", from.elapsed());
}

#[test]
fn a_vr_connect_waits_for_the_session_after_a_hand_back() {
    const NAME: &str = "a_vr_connect_waits_for_the_session_after_a_hand_back";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_none()
    {
        desktop_after_hand_back(20021, false);
    }
}

#[test]
fn a_vr_connect_waits_for_the_session_after_a_late_hand_back() {
    const NAME: &str = "a_vr_connect_waits_for_the_session_after_a_late_hand_back";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_none()
    {
        desktop_after_hand_back(20022, true);
    }
}

/// Game Mode comes up after a hand-back and its gamescope does not take input yet: its socket is
/// named, and SteamVR started, once it answers.
#[test]
fn after_a_hand_back_input_waits_for_game_modes_socket() {
    const NAME: &str = "after_a_hand_back_input_waits_for_game_modes_socket";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_some()
    {
        return;
    }
    let (socket, answers) = (at_home(EI_SOCKET), at_home("answers"));
    std::fs::rename(&socket, &answers).expect("the live socket");
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("a dead socket"));
    let _steam = steam_runs();
    let (client, fake, from) = after_hand_back(20024, false);
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    still_waits(&fake);
    std::fs::rename(&answers, &socket).expect("the live socket");
    aims_at(crate::inject::Backend::GamescopeEi, from);
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
    assert_eq!(ei_relay().as_deref(), Some(EI_SOCKET));
}

/// Game Mode comes up after a hand-back without its Steam: SteamVR is started once that runs. A
/// `steam` command sent before would become the client itself.
#[test]
fn after_a_hand_back_steamvr_waits_for_game_modes_steam() {
    const NAME: &str = "after_a_hand_back_steamvr_waits_for_game_modes_steam";
    if child_with(NAME, true, |c, home| {
        slow_game_mode(c, home, TAKEN, "unset-environment")
    })
    .is_some()
    {
        return;
    }
    let (client, fake, from) = after_hand_back(20025, false);
    goes_live(crate::vdisplay::ActiveKind::Gaming);
    still_waits(&fake);
    let _steam = steam_runs();
    aims_at(crate::inject::Backend::GamescopeEi, from);
    trailed(&client, |n| n >= 10);
    assert_eq!(seen(&fake).0, 1);
    assert_eq!(ei_relay().as_deref(), Some(EI_SOCKET));
}

/// A connect seconds after a hand-back ended finds the box as dark as one during it, and waits
/// the same.
#[test]
fn a_vr_connect_soon_after_a_hand_back_waits_too() {
    use crate::inject::{default_backend, set_backend_id, Backend};
    const NAME: &str = "a_vr_connect_soon_after_a_hand_back_waits_too";
    if child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)).is_some() {
        return;
    }
    set_backend_id("libei");
    goes_live(crate::vdisplay::ActiveKind::None);
    let _host = host(20026, 0);
    let _driver = driver(0, 0);
    adopted();
    let from = Instant::now();
    assert!(crate::vdisplay::release_managed_session(), "one is held");
    assert!(wait_for(|| hand_back_planned().is_none()), "it has ended");
    let client = dial(20026, Some(headset()));
    assert!(client.vr().is_some());
    assert_eq!(default_backend(), Backend::Libei);
    goes_live(crate::vdisplay::ActiveKind::DesktopKde);
    aims_at(Backend::KwinFakeInput, from);
}

/// With no session after a hand-back, an aim gives up once the hand-back's 25 s for one have
/// passed, and at once when its own session ends.
#[test]
fn an_aim_after_a_hand_back_waits_no_longer_than_that_allows() {
    use crate::compositor_route::aim_vr_input;
    const NAME: &str = "an_aim_after_a_hand_back_waits_no_longer_than_that_allows";
    if child_with(NAME, true, |c, home| game_mode(c, home, TAKEN)).is_some() {
        return;
    }
    crate::inject::set_backend_id("libei");
    goes_live(crate::vdisplay::ActiveKind::None);
    crate::vdisplay::restore_takeover_on_startup();
    let _worker = crate::vdisplay::start_restore_worker();
    let from = Instant::now();
    assert!(crate::vdisplay::release_managed_session(), "one is held");
    assert!(wait_for(|| hand_back_planned().is_none()), "it has ended");
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let aim = s.spawn(|| aim_vr_input(|| stop.load(Ordering::SeqCst)));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!aim.is_finished(), "it waits");
        stop.store(true, Ordering::SeqCst);
        aim.join().expect("the aim");
    });
    assert!(from.elapsed() < SESSION_WITHIN / 2, "{:?}", from.elapsed());
    aim_vr_input(|| false);
    assert!(from.elapsed() >= SESSION_WITHIN, "{:?}", from.elapsed());
    assert_eq!(
        crate::inject::default_backend(),
        crate::inject::Backend::Libei
    );
}

/// A client that asks for a room screen, at a higher rate than the headset's.
fn dial_room(port: u16) -> NativeClient {
    dial_room_as(port, GamepadPref::Auto)
}

/// [`dial_room`] from a player who set their controller type to `gamepad`.
fn dial_room_as(port: u16, gamepad: GamepadPref) -> NativeClient {
    use punktfunk_core::quic::v2::msg::Screen;
    let screen = |index, mode| Screen {
        index,
        mode,
        ..Default::default()
    };
    let room = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 120,
        refresh_mhz: 0,
    };
    NativeClient::connect(ConnectParams {
        vr: Some(headset()),
        gamepad,
        shows_screens: true,
        screens: vec![screen(0, MODE), screen(1, room)],
        ..ConnectParams::new("127.0.0.1", port, MODE, HANG)
    })
    .expect("the client connects")
}

/// Whether the host shows the room screen, as its layout tells the client.
fn shown(client: &NativeClient) -> bool {
    client.screen_layout().1.iter().any(|s| s.index == 1)
}

/// The VR stream runs until the room screen is there (`want`) or gone. How long that took.
fn turns(client: &NativeClient, want: bool) -> Duration {
    let from = Instant::now();
    while shown(client) != want {
        assert!(from.elapsed() < HANG, "the room screen never turned {want}");
        trailed(client, |_| true);
    }
    from.elapsed()
}

/// The VR stream runs for `time`, and the room screen is there (`want`) or gone throughout.
fn stays(client: &NativeClient, want: bool, time: Duration) {
    let from = Instant::now();
    trailed(client, |_| {
        assert_eq!(shown(client), want, "after {:?}", from.elapsed());
        from.elapsed() > time
    });
}

/// The owner's SteamVR, running, beside a desk that has a picture.
fn a_desk() -> Arc<crate::native::stream::vr::FakeSteamvr> {
    fake_desk::UP.store(true, Ordering::SeqCst);
    owners_steamvr()
}

/// The words of the next access unit of the desk ([`fake_desk`]'s encoder).
fn desk_words(client: &NativeClient) -> [u64; 5] {
    let unit = client.next_screen_frame(1, HANG).expect("the desk");
    let mut words = unit.data.chunks_exact(8);
    std::array::from_fn(|_| {
        let word = words.next().expect("five words");
        u64::from_le_bytes(word.try_into().expect("8 bytes"))
    })
}

/// The desk of a flat game streams beside the VR stream, picture after picture, at the headset's
/// rate and its share of the bitrate, from the game's start until it ends or a VR game draws. One
/// look that misses the game changes nothing. The end of the VR game brings the desk back after
/// ten seconds. Before the flat game nothing looks for a desk.
#[test]
fn a_flat_game_shows_on_the_room_screen_unless_a_vr_game_draws() {
    let test = "a_flat_game_shows_on_the_room_screen_unless_a_vr_game_draws";
    if child(test, true).is_some() {
        return;
    }
    let fake = a_desk();
    let served = host(19956, 1);
    let (opts, _) = game(false);
    let (vr_pid, stop) = (opts.vr_pid.clone(), opts.stop.clone());
    let driver = drive(opts);
    let client = dial_room(19956);
    assert!(client.screens_on());

    stays(&client, false, Duration::from_secs(3));
    assert_eq!(fake_desk::LOOKS.load(Ordering::SeqCst), 0);

    fake.game.store(true, Ordering::SeqCst);
    turns(&client, true);
    assert_eq!(fake_desk::CAPTURES.load(Ordering::SeqCst), 1);
    // Its encoder opens at the asked size's share and moves to that of the size it encodes.
    let whole = u64::from(client.current_bitrate_kbps()) * 1000;
    let (w, h) = fake_desk::SIZE;
    let first = loop {
        let [rate, words @ .., picture] = desk_words(&client);
        assert_eq!(words, [w.into(), h.into(), 90]);
        if (1..whole / 5).contains(&rate) {
            break picture;
        }
    };
    assert!(wait_for(|| desk_words(&client)[4] > first), "it moves");

    fake.game_misses.store(1, Ordering::SeqCst);
    stays(&client, true, Duration::from_secs(3));
    assert_eq!(
        fake.game_misses.load(Ordering::SeqCst),
        0,
        "one look missed"
    );

    vr_pid.store(883_031, Ordering::SeqCst);
    assert!(turns(&client, false) < Duration::from_secs(1), "at once");
    assert!(wait_for(|| fake_desk::CAPTURES.load(Ordering::SeqCst) == 0));
    stays(&client, false, Duration::from_secs(4));
    vr_pid.store(0, Ordering::SeqCst);
    stays(&client, false, Duration::from_secs(9));
    turns(&client, true);
    client.next_screen_frame(1, HANG).expect("the desk again");

    fake.game.store(false, Ordering::SeqCst);
    turns(&client, false);
    leaves(client);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

/// A flat game runs, and a client that asks for no room screen gets the VR stream alone: nothing
/// looks for a game or a desk.
#[test]
fn a_client_that_asks_for_no_room_screen_costs_no_look() {
    let test = "a_client_that_asks_for_no_room_screen_costs_no_look";
    if child(test, true).is_some() {
        return;
    }
    let fake = a_desk();
    fake.game.store(true, Ordering::SeqCst);
    let served = host(19957, 2);
    let (opts, _) = game(false);
    let stop = opts.stop.clone();
    let driver = drive(opts);
    for shows_screens in [false, true] {
        let client = NativeClient::connect(ConnectParams {
            vr: Some(headset()),
            shows_screens,
            ..ConnectParams::new("127.0.0.1", 19957, MODE, HANG)
        })
        .expect("the client connects");
        assert_eq!(client.screens_on(), shows_screens);
        stays(&client, false, Duration::from_secs(3));
        leaves(client);
    }
    assert_eq!(fake.game_looks.load(Ordering::SeqCst), 0);
    assert_eq!(fake_desk::LOOKS.load(Ordering::SeqCst), 0);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

/// A desk that goes, or that another session captures, takes the room screen with it and leaves
/// the VR stream alone. The desk's return brings the screen back. Each reason for no screen is
/// logged once, a desk whose capture fails again and again among them. A session that ends with
/// the screen up ends its capture too, and the next session gets a screen of its own.
#[test]
fn the_room_screen_follows_its_desk_and_ends_with_the_session() {
    let test = "the_room_screen_follows_its_desk_and_ends_with_the_session";
    if let Some(log) = child(test, true) {
        for told in [
            "room screen did not build",
            "no gamescope with steam in it",
            "another session captures it",
        ] {
            assert_eq!(log.matches(told).count(), 1, "{told}: {log}");
        }
        return;
    }
    fake_desk::FAILS.store(true, Ordering::SeqCst);
    let fake = a_desk();
    fake.game.store(true, Ordering::SeqCst);
    let served = host(19958, 2);
    let (opts, _) = game(false);
    let stop = opts.stop.clone();
    let driver = drive(opts);
    let client = dial_room(19958);
    let looked = |looks| {
        let from = Instant::now();
        while fake_desk::LOOKS.load(Ordering::SeqCst) < looks {
            assert!(from.elapsed() < HANG, "never look {looks}");
            trailed(&client, |_| true);
        }
        stays(&client, false, Duration::from_secs(1));
    };
    looked(2);
    fake_desk::UP.store(false, Ordering::SeqCst);
    looked(3);
    fake_desk::FAILS.store(false, Ordering::SeqCst);
    fake_desk::UP.store(true, Ordering::SeqCst);
    turns(&client, true);
    fake_desk::UP.store(false, Ordering::SeqCst);
    turns(&client, false);
    stays(&client, false, Duration::from_secs(1));
    fake_desk::UP.store(true, Ordering::SeqCst);
    turns(&client, true);
    fake_desk::TAKEN.store(true, Ordering::SeqCst);
    assert!(turns(&client, false) < Duration::from_secs(1), "at once");
    assert!(wait_for(|| fake_desk::CAPTURES.load(Ordering::SeqCst) == 0));
    stays(&client, false, Duration::from_secs(6));
    fake_desk::TAKEN.store(false, Ordering::SeqCst);
    turns(&client, true);
    leaves(client);
    assert!(wait_for(|| fake_desk::CAPTURES.load(Ordering::SeqCst) == 0));

    let client = dial_room(19958);
    turns(&client, true);
    leaves(client);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
    assert_eq!(fake_desk::CAPTURES.load(Ordering::SeqCst), 0);
}

/// A client with the room screen up whose player holds both controllers, and what SteamVR and the
/// flat game get of them.
struct Hands {
    client: NativeClient,
    session: crate::session_status::SessionControls,
    /// Each controller's edges, as the client counts them.
    edges: [punktfunk_core::quic::v2::vr::Edges; 2],
    /// Both controllers as SteamVR's driver reads them.
    steamvr: Arc<std::sync::Mutex<[pf_vr::proto::pose::Controller; 2]>>,
    feed: tokio::sync::broadcast::Receiver<crate::pad_feed::PadFrame>,
    /// The controllers' gamepad, once the host has one.
    pad: Option<crate::pad_feed::PadFrame>,
    /// What each controller plays.
    plays: [HandOutput; 2],
}

impl Hands {
    /// The controllers' wire pad.
    const PAD: u8 = 15;

    fn new(
        client: NativeClient,
        steamvr: Arc<std::sync::Mutex<[pf_vr::proto::pose::Controller; 2]>>,
    ) -> Hands {
        use crate::session_status::{controls, snapshot};
        turns(&client, true);
        let newest = snapshot().iter().map(|s| s.id).max();
        let session = controls(newest.expect("a session")).expect("the live session");
        let mut hands = Hands {
            client,
            edges: Default::default(),
            steamvr,
            feed: session.pads.subscribe(),
            session,
            pad: None,
            plays: Default::default(),
        };
        hands.step();
        hands
    }

    /// The client sends one state, a finger on each trigger. Then both sides are read.
    fn step(&mut self) {
        let now = punktfunk_core::quic::wall_clock_ns() as i64;
        let now = (now + self.client.clock_offset_now_ns()) as u64;
        let state = State {
            moment: Some(Moment {
                pose_ns: now,
                photon_latency_us: 0,
            }),
            controllers: self.edges.map(|edges| {
                Some(Controller {
                    edges,
                    touched: 1,
                    reported_ns: now,
                    ..Default::default()
                })
            }),
            ..Default::default()
        };
        self.client.send_vr_state(&state).expect("a state leaves");
        if let Ok((hand, out)) = self.client.next_vr_output(Duration::from_millis(10)) {
            self.plays[hand as usize] = out;
        }
        while let Ok(frame) = self.feed.try_recv() {
            if frame.pad == Self::PAD {
                self.pad = Some(frame);
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Hands) -> bool) {
        let from = Instant::now();
        while !done(self) {
            assert!(from.elapsed() < HANG, "never: {what}");
            self.step();
        }
    }

    /// Presses the right hand's cross button, or lets it go.
    fn edge(&mut self) {
        let count = &mut self.edges[1].0[pf_vr::proto::pose::button::LOWER];
        *count = count.wrapping_add(1);
    }

    /// Whether the cross button is down in the game, and in SteamVR.
    fn cross(&self) -> (bool, bool) {
        let a = punktfunk_core::input::gamepad::BTN_A;
        let game = self.pad.as_ref().is_some_and(|p| p.buttons & a != 0);
        let steamvr = self.steamvr.lock().unwrap()[1].edges;
        (game, steamvr.held(pf_vr::proto::pose::button::LOWER))
    }

    /// The controllers become the flat game's (`game`) or SteamVR's, and a press shows there and
    /// not on the other side.
    fn taps(&mut self, game: bool) {
        self.until("the route turns", |h| {
            (h.steamvr.lock().unwrap()[1].touched == 0) == game
        });
        self.edge();
        self.until("the press shows", |h| h.cross() == (game, !game));
        for _ in 0..10 {
            self.step();
            assert_eq!(self.cross(), (game, !game));
        }
        self.edge();
        self.until("the release shows", |h| h.cross() == (false, false));
    }

    /// The controller type the pair asked for.
    fn declared(&self) -> Option<&str> {
        self.pad.as_ref()?.declared.as_deref()
    }

    /// The player number the host gave wire pad `pad`.
    fn slot(&self, pad: u8) -> Option<u8> {
        let pads = self.session.pads.roster();
        pads.iter().find(|p| p.pad == pad).and_then(|p| p.slot)
    }
}

/// The controllers are the flat game's gamepad while the driver says that the dashboard is closed,
/// and SteamVR's in every other case. The gamepad lets go with the gamepad grant, and what was
/// held then does not come back with it. A VR game that draws takes the controllers, and the
/// gamepad stays for a while.
#[test]
fn a_flat_game_gets_the_controllers_as_a_gamepad() {
    let test = "a_flat_game_gets_the_controllers_as_a_gamepad";
    if let Some(log) = child(test, true) {
        for (told, times) in [
            ("vr controllers for the flat game", 2),
            ("vr controllers for steamvr", 2),
            ("gamepad asked for by the vr controllers", 1),
        ] {
            assert_eq!(log.matches(told).count(), times, "{told}: {log}");
        }
        return;
    }
    use pf_vr::proto::msg::dashboard::{CLOSED, OPEN, UNKNOWN};
    a_desk().game.store(true, Ordering::SeqCst);
    let served = host(20040, 1);
    let (opts, _) = game(false);
    let (dashboard, vr_pid) = (opts.dashboard.clone(), opts.vr_pid.clone());
    let (stop, steamvr) = (opts.stop.clone(), opts.controllers.clone());
    let driver = drive(opts);
    let mut hands = Hands::new(dial_room(20040), steamvr);
    for (code, game) in [
        (UNKNOWN, false),
        (CLOSED, true),
        (OPEN, false),
        (CLOSED, true),
    ] {
        dashboard.store(code, Ordering::SeqCst);
        hands.taps(game);
        assert_eq!(hands.pad.is_some(), code != UNKNOWN);
    }
    assert_eq!(hands.declared(), Some("dualsense"));

    hands.edge();
    hands.until("a press", |h| h.cross() == (true, false));
    let grants = hands.session.grants.load(Ordering::Relaxed);
    hands.session.set_grants(0);
    // The host's input thread unplugs the pad by itself, maybe before the reader took a state.
    hands.until("the pad lets go with no controller there", |h| {
        h.cross() == (false, false) && h.steamvr.lock().unwrap()[1].reported_ns == 0
    });
    hands.session.set_grants(grants);
    for _ in 0..20 {
        hands.step();
        assert_eq!(hands.cross(), (false, false), "still held");
    }
    hands.edge();
    hands.step();
    hands.taps(true);

    vr_pid.store(883_031, Ordering::SeqCst);
    hands.taps(false);
    assert!(hands.pad.as_ref().is_some_and(|p| p.present), "it stays");
    leaves(hands.client);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

/// What a flat game plays on the controllers' gamepad, both hands play as VR output, and no
/// ordinary gamepad of the client hears it: on a device of its own, which is the controller type
/// the player set, and on a player's slot it shares. SteamVR's dashboard silences it while it is
/// open. A driver that leaves takes the controllers from the game.
#[test]
fn what_a_flat_game_plays_on_the_gamepad_reaches_both_hands() {
    let test = "what_a_flat_game_plays_on_the_gamepad_reaches_both_hands";
    if child(test, true).is_some() {
        return;
    }
    use pf_vr::proto::msg::dashboard::{CLOSED, OPEN};
    use punktfunk_core::quic::HidOutput;
    a_desk().game.store(true, Ordering::SeqCst);
    let served = host(20041, 1);
    let (opts, _) = game(false);
    let (dashboard, stop) = (opts.dashboard.clone(), opts.stop.clone());
    let steamvr = opts.controllers.clone();
    dashboard.store(CLOSED, Ordering::SeqCst);
    let driver = drive(opts);
    crate::inject::fake_pads::BUZZING.store(true, Ordering::SeqCst);
    // An Xbox One pad needs no uhid on the host, so it is not built as another type.
    let client = dial_room_as(20041, GamepadPref::XboxOne);
    let mut hands = Hands::new(client, steamvr);
    let levels = |h: &Hands| h.plays.map(|out| (out.frequency_hz, out.amplitude));
    let level = |level: u16| f32::from(level) / f32::from(u16::MAX);

    hands.edge();
    let own = [(60.0, level(0x8000)), (90.0, level(0x4000))];
    hands.until("both hands play the device", |h| levels(h) == own);
    assert_eq!(hands.declared(), Some("xboxone"));

    // The test holds the player's slot and shares it, so it can write what a game would.
    let slot = crate::inject::pad_pool::global().claim(1, None);
    let slot = slot.expect("a free slot");
    hands.session.shared_pad_slot.store(slot, Ordering::Relaxed);
    hands.until("the pads share the slot", |h| {
        h.cross().0 && h.pad.as_ref().is_some_and(|p| p.slot == Some(slot))
    });
    let effect = [0x21, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    let hub = crate::inject::pad_buddy::global();
    hub.set_rumble(slot, (u16::MAX, u16::MAX, 0, 0));
    let resistance = HidOutput::Trigger {
        pad: slot,
        which: 1,
        effect: effect.to_vec(),
    };
    hub.set_output(slot, &resistance);
    let plays = move |h: &Hands| {
        levels(h) == [(60.0, 1.0), (90.0, 1.0)]
            && h.plays.map(|out| out.trigger_effect) == [[0; 11], effect]
    };
    let silent = |h: &Hands| {
        (h.plays.iter()).all(|out| out.amplitude == 0.0 && out.trigger_effect == [0; 11])
    };
    hands.until("both hands play", plays);
    dashboard.store(OPEN, Ordering::SeqCst);
    hands.until("silence under the dashboard", silent);
    dashboard.store(CLOSED, Ordering::SeqCst);
    hands.until("both hands play again", plays);
    let soon = Duration::from_millis(200);
    assert!(hands.client.next_rumble(soon).is_err());
    assert!(hands.client.next_hidout(soon).is_err());

    hands.edge();
    hands.step();
    hands.edge();
    hands.until("a press", |h| h.cross().0);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    hands.until("the driver takes the press with it", |h| !h.cross().0);
    leaves(hands.client);
    served.join().expect("the host").expect("it served");
}

/// The first press gives the controllers' gamepad its player number, so the player has number 1
/// with whichever gamepad they use first. A client with 16 gamepads of its own leaves no place for
/// the controllers', and SteamVR keeps them.
#[test]
fn the_gamepad_used_first_is_player_one() {
    let test = "the_gamepad_used_first_is_player_one";
    if child(test, true).is_some() {
        return;
    }
    use punktfunk_core::input::{gamepad::BTN_A, GamepadSnapshot};
    a_desk().game.store(true, Ordering::SeqCst);
    let served = host(20042, 2);
    let (opts, _) = game(false);
    let (stop, steamvr) = (opts.stop.clone(), opts.controllers.clone());
    let closed = pf_vr::proto::msg::dashboard::CLOSED;
    opts.dashboard.store(closed, Ordering::SeqCst);
    let driver = drive(opts);
    let arrival = InputEvent {
        kind: InputKind::GamepadArrival,
        _pad: [0; 3],
        code: GamepadPref::DualSense.to_u8().into(),
        x: 0,
        y: 0,
        flags: 0,
    };
    let press = GamepadSnapshot {
        seq: 1,
        buttons: BTN_A,
        ..Default::default()
    };
    for ordinary_first in [true, false] {
        let mut hands = Hands::new(dial_room(20042), steamvr.clone());
        for ordinary in [ordinary_first, !ordinary_first] {
            if ordinary {
                for ev in [arrival, press.to_event()] {
                    hands.client.send_input(&ev).expect("the pad's event");
                }
                hands.until("the ordinary pad", |h| h.slot(0).is_some());
            } else {
                hands.edge();
                hands.until("the pair", |h| h.slot(Hands::PAD).is_some());
            }
        }
        let first = hands.slot(0) < hands.slot(Hands::PAD);
        assert_eq!(first, ordinary_first);
        hands.edge();
        hands.until("the release", |h| h.cross() == (false, false));
        let sixteenth = InputEvent {
            flags: Hands::PAD.into(),
            ..arrival
        };
        hands.client.send_input(&sixteenth).expect("its arrival");
        hands.taps(false);
        leaves(hands.client);
    }
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

/// A game of Steam's that drew in VR shows no desk while its launch reaper lives, however long ago
/// it drew, and shows it until its first frame. A flat game beside it brings the desk, ten
/// seconds after the VR game's last frame. A game with the VR game's pids and another start is a
/// new one.
#[test]
fn a_game_that_drew_in_vr_never_shows_on_the_room_screen() {
    let test = "a_game_that_drew_in_vr_never_shows_on_the_room_screen";
    if child(test, true).is_some() {
        return;
    }
    let fake = a_desk();
    let served = host(19936, 1);
    let (opts, _) = game(false);
    let (vr_pid, stop) = (opts.vr_pid.clone(), opts.stop.clone());
    let driver = drive(opts);
    let client = dial_room(19936);
    let vr_game = |start| crate::procscan::ProcRef { pid: 50_000, start };
    let runs = |games: &[crate::procscan::ProcRef]| *fake.games.lock().unwrap() = games.to_vec();

    runs(&[vr_game(1)]);
    turns(&client, true);
    vr_pid.store(50_001, Ordering::SeqCst);
    turns(&client, false);
    // The second look from here on starts while the game draws.
    let looks = || fake.game_looks.load(Ordering::SeqCst);
    let seen = looks() + 2;
    trailed(&client, |_| looks() >= seen);
    vr_pid.store(0, Ordering::SeqCst);
    // Past the ten seconds, in two reads: one read ends after 900 frames.
    for _ in 0..2 {
        stays(&client, false, Duration::from_secs(6));
    }

    fake.game.store(true, Ordering::SeqCst);
    turns(&client, true);
    vr_pid.store(50_001, Ordering::SeqCst);
    turns(&client, false);
    vr_pid.store(0, Ordering::SeqCst);
    stays(&client, false, Duration::from_secs(8));
    assert!(turns(&client, true) < Duration::from_secs(6));

    fake.game.store(false, Ordering::SeqCst);
    turns(&client, false);
    runs(&[vr_game(2)]);
    turns(&client, true);
    runs(&[]);
    turns(&client, false);
    leaves(client);
    stop.store(true, Ordering::SeqCst);
    driver.join().expect("the driver");
    served.join().expect("the host").expect("it served");
}

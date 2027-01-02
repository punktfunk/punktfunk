use super::*;
use punktfunk_core::quic::v2::msg::V2Message;

mod admit;
mod first_message;
mod gate;
#[cfg(target_os = "linux")]
mod invite;
mod invite_seat;
#[cfg(target_os = "linux")]
mod negotiate;
mod pad;
// Windows restarts no seat host for a dial.
#[cfg(not(windows))]
mod seat_restart;
mod takeover;
#[cfg(target_os = "linux")]
mod vr;
#[cfg(target_os = "linux")]
pub(in crate::native) use vr::CHILD as VR_CHILD;

/// Where these tests dial: the family a client endpoint binds follows it.
const LOOPBACK: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

/// The room for a paste reads the sender's bytes over half a second, never over one frame.
#[test]
fn a_wire_rate_is_read_over_half_a_second() {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut wire = WireRate::new(start, 1_000);
    assert_eq!(wire.read(start + Duration::from_millis(100), 9_000), 0.0);
    assert_eq!(
        wire.read(start + Duration::from_secs(1), 501_000),
        500_000.0
    );
    assert_eq!(
        wire.read(start + Duration::from_millis(1200), 900_000),
        500_000.0
    );
    assert_eq!(
        wire.read(start + Duration::from_secs(2), 901_000),
        400_000.0
    );
}

/// A dial holds on the seat its unlock started until that seat runs with its host's pin, and
/// lets go once a seat it saw starting is down again.
#[test]
fn a_dial_holds_until_its_seat_runs_or_falls_back() {
    use pf_seats::RuntimeState::{Failed, Running, Starting, Stopped};
    let seat = |state: pf_seats::RuntimeState, pin: Option<&str>| -> pf_seats::Seat {
        serde_json::from_value(serde_json::json!({
            "id": "0123456789abcdef0123456789abcdef",
            "name": "Kid",
            "account": "pf_seat1",
            "display_slot": 12,
            "native_port": 9778,
            "mgmt_port": 47991,
            "runtime": { "state": state },
            "fingerprint": pin,
        }))
        .unwrap()
    };
    let pin = Some("5eed5eed00000000000000000000000000000000000000000000000000005eed");
    let mut moved = false;
    assert!(
        !start_settled(Some(&seat(Stopped, None)), false, &mut moved),
        "not yet started"
    );
    assert!(
        !start_settled(Some(&seat(Failed, None)), false, &mut moved),
        "an old failure"
    );
    assert!(!start_settled(
        Some(&seat(Starting, None)),
        false,
        &mut moved
    ));
    assert!(
        !start_settled(Some(&seat(Running, None)), false, &mut moved),
        "its pin isn't listed yet"
    );
    assert!(
        !start_settled(Some(&seat(Running, pin)), true, &mut moved),
        "an ML-DSA-87 dial waits for that pin"
    );
    let mut both = seat(Running, pin);
    both.pq_fingerprint = Some("cd".repeat(32));
    assert!(start_settled(Some(&both), true, &mut moved));
    assert!(start_settled(Some(&seat(Running, pin)), false, &mut moved));
    assert!(
        start_settled(Some(&seat(Failed, None)), false, &mut moved),
        "down again after it moved"
    );
    assert!(
        start_settled(None, false, &mut false),
        "a row the ledger dropped"
    );
}

/// Two sessions on one profile at once: `<id>` then `<id>-2`, and the id frees when its
/// session ends.
#[cfg(target_os = "linux")]
#[test]
fn a_second_session_on_a_profile_takes_an_id_of_its_own() {
    let base = isolation_id("5e1f00d1e2a7");
    assert_eq!(base, "5e1f00d1");
    let first = IsolationClaim::take(&base);
    let second = IsolationClaim::take(&base);
    assert_eq!(
        (first.0.as_str(), second.0.as_str()),
        ("5e1f00d1", "5e1f00d1-2")
    );
    drop(first);
    let again = IsolationClaim::take(&base);
    assert_eq!(again.0, "5e1f00d1", "a freed id is taken again");
}

/// A sink bounds the next session's rate only while a live display plays into it. A claim drops
/// the sink of a display the registry has no live entry for, and the next display makes its sink
/// at its own session's rate.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "starts sink and mic nodes on the box's PipeWire — run with --ignored"]
fn a_sink_bounds_the_next_session_only_while_its_display_runs() {
    let (iso, held) = session_isolation("feed0004", 48_000);
    let hold = iso.audio.clone().expect("an isolated session's nodes");
    let display = hold.display_starts();
    assert_eq!(held.audio.held_rate(), Some(48_000));
    let (claim, held_rate) = claim_isolation("feed0004c0de");
    assert_eq!((claim.0.as_str(), held_rate), ("feed0004", None));
    drop((claim, display));
    let (_, again) = session_isolation("feed0004", 96_000);
    assert!(
        Arc::ptr_eq(&held, &again),
        "a reconnect takes the nodes still held"
    );
    let display = hold.display_starts();
    assert_eq!(held.audio.held_rate(), Some(96_000));
    drop(display);
    assert_eq!(held.audio.held_rate(), None, "its display ended");
}

/// Two ids have a sink, a mic and a relay each, and an id's next session takes the nodes that
/// something still holds.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "starts mic nodes on the box's PipeWire — run with --ignored"]
fn an_isolation_id_keeps_its_nodes_while_they_are_held() {
    let ((a, held), (b, _)) = (
        session_isolation("feed0001", 48_000),
        session_isolation("feed0002", 48_000),
    );
    assert_ne!(a.audio, b.audio);
    assert_ne!(a.ei_relay, b.ei_relay);
    assert_ne!(a.mic_source, b.mic_source);
    assert_ne!(a.sink, b.sink);
    let (c, _) = session_isolation("feed0001", 48_000);
    assert_eq!(a.audio, c.audio, "a reconnect takes the nodes still held");
    drop((a, c, held));
    assert!(
        held_audio("feed0001").is_none(),
        "nothing held: the next session starts new ones"
    );
}

/// The accept loop's address-validation gate. A first contact is unvalidated; a Retry turns
/// it into a second, validated arrival, and the client completes anyway. Pins the quinn
/// behaviour the gate rests on — a release that validated first contact would leave the
/// branch dead, and one that refused a legal retry would drop every new client. The accept
/// runs as `serve`'s does, through `Turns::off_workers`: quinn's driver starts from a blocking
/// thread.
#[test]
fn an_unvalidated_first_contact_is_retried_then_accepted() {
    use punktfunk_core::quic::endpoint;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let mut arrivals = Vec::new();
            while let Some(incoming) = server.accept().await {
                let validated = incoming.remote_address_validated();
                arrivals.push(validated);
                // The same gate `serve` applies before it spends a task on a source.
                if !validated {
                    assert!(
                        incoming.retry().is_ok(),
                        "retry is legal whenever the source is unvalidated"
                    );
                    continue;
                }
                let conn = accept::Turns::default()
                    .off_workers(incoming)
                    .await
                    .expect("the accept ran")
                    .expect("host side of the retried handshake");
                // Hold the endpoint: dropping it would close the connection under the client.
                return (arrivals, server, conn);
            }
            panic!("endpoint closed before a validated arrival");
        });
        let client = endpoint::client_insecure().unwrap();
        let client_conn = client
            .connect(addr, "punktfunk")
            .unwrap()
            .await
            .expect("client completes across the Retry");
        let (arrivals, _server, _host_conn) = accept.await.unwrap();
        // An Initial the client retransmits before the Retry lands arrives unvalidated too,
        // so pin the shape rather than the count: every arrival we turned away was
        // unvalidated, and the one we accepted had proved its address.
        let (accepted, retried) = arrivals.split_last().expect("at least one arrival");
        assert!(
            accepted,
            "the accepted arrival is address-validated: {arrivals:?}"
        );
        assert!(
            !retried.is_empty() && retried.iter().all(|v| !v),
            "first contact is unvalidated and gets retried: {arrivals:?}"
        );
        drop(client_conn);
    });
}

/// A stand-in accept that reports the thread of each step, then waits for its answer.
struct Reporting {
    steps: tokio::sync::mpsc::UnboundedSender<std::thread::ThreadId>,
    answer: tokio::sync::oneshot::Receiver<u32>,
}

impl std::future::IntoFuture for Reporting {
    type Output = u32;
    type IntoFuture = futures_util::future::BoxFuture<'static, u32>;

    fn into_future(self) -> Self::IntoFuture {
        let _ = self.steps.send(std::thread::current().id());
        Box::pin(async move {
            // Before the first await, so only the first poll reports.
            let _ = self.steps.send(std::thread::current().id());
            self.answer.await.unwrap_or_default()
        })
    }
}

/// quinn's accept is `into_future` and a WebTransport accept is the first poll: both run on the
/// blocking pool, never on the thread that awaits. A later poll with the awaiting task's waker
/// finishes the accept.
#[tokio::test]
async fn the_accept_runs_off_the_awaiting_thread() {
    let (steps, mut ran_on) = tokio::sync::mpsc::unbounded_channel();
    let (answer, waiting) = tokio::sync::oneshot::channel();
    let accept = accept::Turns::default().off_workers(Reporting {
        steps,
        answer: waiting,
    });
    let here = std::thread::current().id();
    let check = async {
        for step in ["into_future", "the first poll"] {
            let on = ran_on.recv().await.expect("the step reports");
            assert_ne!(on, here, "{step} ran on the awaiting thread");
        }
        answer.send(7).unwrap();
    };
    let both = async { tokio::join!(accept, check) };
    let (out, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), both)
        .await
        .expect("the accept finishes");
    assert_eq!(out.unwrap(), 7);
}

/// A stand-in accept whose `into_future` reports its name, then holds its thread until `go`.
struct Holding {
    name: u8,
    started: tokio::sync::mpsc::UnboundedSender<u8>,
    go: Option<std::sync::mpsc::Receiver<()>>,
}

impl std::future::IntoFuture for Holding {
    type Output = u8;
    type IntoFuture = std::future::Ready<u8>;

    fn into_future(self) -> Self::IntoFuture {
        let _ = self.started.send(self.name);
        if let Some(go) = self.go {
            let _ = go.recv();
        }
        std::future::ready(self.name)
    }
}

/// A plane runs one accept at a time: the next starts only once the one ahead has run, though
/// each runs in a task of its own.
#[tokio::test]
async fn a_plane_runs_one_accept_at_a_time() {
    let turns = accept::Turns::default();
    let (started, mut names) = tokio::sync::mpsc::unbounded_channel();
    let (go, hold) = std::sync::mpsc::channel();
    let first = tokio::spawn(turns.off_workers(Holding {
        name: 1,
        started: started.clone(),
        go: Some(hold),
    }));
    assert_eq!(names.recv().await, Some(1));
    let second = tokio::spawn(turns.off_workers(Holding {
        name: 2,
        started,
        go: None,
    }));
    let early = tokio::time::timeout(std::time::Duration::from_millis(200), names.recv()).await;
    assert!(early.is_err(), "the second accept ran beside the first");
    go.send(()).unwrap();
    assert_eq!(names.recv().await, Some(2));
    assert_eq!(first.await.unwrap().unwrap(), 1);
    assert_eq!(second.await.unwrap().unwrap(), 2);
}

/// The pipeline raises a pin miss under two layers of `.context`, so the close
/// carries the user's sentence only if the downcast walks the whole chain.
/// Reads the error `resolve` really produces, not a stand-in.
#[test]
fn a_buried_pin_miss_still_reaches_the_client_in_words() {
    use anyhow::Context;
    let heads = [pf_vdisplay::monitors::PhysicalMonitor {
        connector: "HDMI-A-1".into(),
        description: String::new(),
        width: 1920,
        height: 1080,
        refresh_mhz: 60000,
        x: 0,
        y: 0,
        scale: 1.0,
        primary: true,
        enabled: true,
        extent: None,
        managed: false,
    }];
    let buried = pf_vdisplay::monitors::resolve(&heads, "HDMI-A-3")
        .map(|_| ())
        .context("create virtual output")
        .context("build the session pipeline")
        .unwrap_err();

    let worded = setup_failed_sentence(&buried).expect("a pin miss has words for the user");
    assert_eq!(worded.id, "close_monitor_missing");
    assert_eq!(worded.params, [("monitor".into(), "HDMI-A-3".into())]);
    let said = worded.text;
    assert!(
        said.contains("HDMI-A-3") && said.contains("HDMI-A-1"),
        "{said}"
    );
    assert!(
        said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX,
        "one close frame, uncut: {} bytes",
        said.len()
    );

    let asleep = anyhow::Error::new(pf_vdisplay::DisplayAsleep)
        .context("acquire virtual output for the session (retry-hold lease)");
    let said = setup_failed_sentence(&asleep)
        .expect("a dark display has words for the user")
        .text;
    assert!(said.starts_with("The host's screen is asleep"), "{said}");
    assert!(said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);

    // Anything else keeps the client's own wording rather than leaking a chain.
    let other = anyhow::anyhow!("open NVENC: device busy").context("build the session pipeline");
    assert_eq!(setup_failed_sentence(&other), None);

    // A GPU with no encoder is named, under whatever the retry loop wrapped it in.
    let bare = anyhow::anyhow!("open the VAAPI encoder")
        .context(NoEncoder)
        .context("pipeline build failed (out of retries) after 4 attempt(s)");
    let said = setup_failed_sentence(&bare).expect("a GPU with no encoder has words");
    assert_eq!(said.id, "close_gpu_no_encoder");
    assert!(said.text.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// COSMIC sends the player to the library while gamescope can stream it, and names gamescope
/// where it is missing.
#[cfg(target_os = "linux")]
#[test]
fn a_desktop_that_cannot_stream_reaches_the_client_in_words() {
    for (gamescope, id) in [
        (true, "close_desktop_unsupported"),
        (false, "close_desktop_unsupported_no_gamescope"),
    ] {
        let desktop = pf_vdisplay::UnsupportedDesktop::COSMIC;
        let refused = crate::compositor_route::DesktopCantStream { desktop, gamescope };
        let said = setup_failed_sentence(&anyhow::Error::new(refused).context("resolve"))
            .expect("the desktop has words for the user");
        assert_eq!(said.id, id);
        let message = pf_l10n::get(id).expect("the message exists");
        assert_eq!(said.text, message.format(&[("desktop", &"COSMIC")]));
        assert!(said.text.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
    }
}

/// Stock niri names biri to the player, whatever `.context` the pipeline wrapped it in.
#[cfg(target_os = "linux")]
#[test]
fn stock_niri_reaches_the_client_in_words() {
    use anyhow::Context;
    let buried = Err::<(), _>(pf_vdisplay::NoVirtualOutputs)
        .context("create virtual output")
        .context("build the session pipeline")
        .unwrap_err();

    let said = setup_failed_sentence(&buried)
        .expect("stock niri has words for the user")
        .text;
    assert!(said.contains("biri"), "{said}");
    assert!(said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// What keeps a gamescope from starting is named to the player, whatever the retry loop wrapped
/// it in.
#[cfg(target_os = "linux")]
#[test]
fn a_gamescope_that_cannot_start_reaches_the_client_in_words() {
    for (e, id) in [
        (
            anyhow::Error::new(pf_vdisplay::NoVulkanDriver),
            "close_gamescope_no_vulkan",
        ),
        (
            anyhow::Error::new(pf_vdisplay::GpuNeedsReset),
            "close_gamescope_gpu_reset",
        ),
        (
            anyhow::Error::new(pf_vdisplay::SteamStillRunning { pid: 7 }),
            "close_steam_still_running",
        ),
    ] {
        let buried = e
            .context("create virtual output")
            .context("pipeline build failed (permanent) after 1 attempt(s)");
        let said = setup_failed_sentence(&buried).expect("the error has words");
        assert_eq!(said.id, id);
        let message = pf_l10n::get(id).expect("the message exists");
        assert_eq!(said.text, message.format(&[]));
        assert!(said.text.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
    }
}

/// An Umbriel whose IPC this host can't parse tells the player what to update.
#[cfg(target_os = "linux")]
#[test]
fn an_umbriel_ipc_mismatch_reaches_the_client_in_words() {
    let buried = anyhow::Error::new(pf_vdisplay::UmbrielIpcMismatch)
        .context("create virtual output")
        .context("build the session pipeline");
    let said = setup_failed_sentence(&buried)
        .expect("a mismatch has words for the user")
        .text;
    assert!(said.contains("Update Punktfunk"), "{said}");
    assert!(said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// A joiner whose own stream beside the shared one got no frame is told what to change.
#[cfg(target_os = "linux")]
#[test]
fn a_shared_capture_in_another_format_reaches_the_client_in_words() {
    let buried = anyhow::anyhow!("no PipeWire frame within 10s (node 66)")
        .context(pf_capture::SharedCaptureTaken)
        .context("first frame")
        .context("build the session pipeline");
    let said = setup_failed_sentence(&buried)
        .expect("a taken shared capture has words for the user")
        .text;
    assert!(said.contains("same video codec"), "{said}");
    assert!(said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// A joiner of a stream that was opened for one device alone is told what to wait for, at once.
#[test]
fn a_stream_that_is_not_shared_reaches_the_client_in_words() {
    let buried = anyhow::Error::new(pf_capture::NotShared).context("capture virtual output");
    let chain = format!("{buried:#}");
    assert!(crate::encode_recovery::is_permanent_build_error(&chain));
    let said = setup_failed_sentence(&buried).expect("it has words for the user");
    assert_eq!(said.id, "close_join_not_shared");
    assert!(said.text.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// A node-less output that direct capture refused reaches the client in words.
#[cfg(target_os = "linux")]
#[test]
fn a_node_less_output_reaches_the_client_in_words() {
    let buried = anyhow::anyhow!("no ext_image_copy_capture_manager_v1")
        .context(pf_capture::NoPipeWireNode)
        .context("open the session capture")
        .context("build the session pipeline");
    let said = setup_failed_sentence(&buried)
        .expect("a node-less output has words for the user")
        .text;
    assert!(said.contains("GPU encoder"), "{said}");
    assert!(said.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

/// A Mac host without the Screen Recording grant tells the player who can fix it.
#[cfg(target_os = "macos")]
#[test]
fn a_missing_screen_recording_grant_reaches_the_client_in_words() {
    use anyhow::Context;
    let buried = Err::<(), _>(pf_capture::NoScreenRecording)
        .context("capture display 1")
        .context("build the session pipeline")
        .unwrap_err();
    let said = setup_failed_sentence(&buried).expect("a missing grant has words for the user");
    assert_eq!(said.id, "close_no_screen_recording");
    assert!(said.text.len() <= punktfunk_core::quic::REFUSED_REASON_MAX);
}

#[test]
fn live_mode_pack_roundtrips() {
    use crate::session_status::{pack_mode, unpack_mode};
    for (w, h, hz) in [(1280u32, 720u32, 60u32), (3840, 2160, 144), (320, 200, 24)] {
        assert_eq!(unpack_mode(pack_mode(w, h, hz)), (w, h, hz));
    }
}

#[test]
fn gamepad_wire_bits_are_pinned() {
    use punktfunk_core::input::gamepad as pf;
    // buttonFlags — low 16 bits, named from core.
    assert_eq!(pf::BTN_DPAD_UP, 0x0000_0001);
    assert_eq!(pf::BTN_DPAD_DOWN, 0x0000_0002);
    assert_eq!(pf::BTN_DPAD_LEFT, 0x0000_0004);
    assert_eq!(pf::BTN_DPAD_RIGHT, 0x0000_0008);
    assert_eq!(pf::BTN_START, 0x0000_0010);
    assert_eq!(pf::BTN_BACK, 0x0000_0020);
    assert_eq!(pf::BTN_LS_CLICK, 0x0000_0040);
    assert_eq!(pf::BTN_RS_CLICK, 0x0000_0080);
    assert_eq!(pf::BTN_LB, 0x0000_0100);
    assert_eq!(pf::BTN_RB, 0x0000_0200);
    assert_eq!(pf::BTN_GUIDE, 0x0000_0400);
    assert_eq!(pf::BTN_A, 0x0000_1000);
    assert_eq!(pf::BTN_B, 0x0000_2000);
    assert_eq!(pf::BTN_X, 0x0000_4000);
    assert_eq!(pf::BTN_Y, 0x0000_8000);
    // buttonFlags2 — paddles + DualSense/DS4 touchpad-click / Share.
    assert_eq!(pf::BTN_PADDLE1, 0x0001_0000);
    assert_eq!(pf::BTN_PADDLE2, 0x0002_0000);
    assert_eq!(pf::BTN_PADDLE3, 0x0004_0000);
    assert_eq!(pf::BTN_PADDLE4, 0x0008_0000);
    assert_eq!(pf::BTN_TOUCHPAD, 0x0010_0000);
    assert_eq!(pf::BTN_MISC1, 0x0020_0000);
    // Axis ids — dense, 0-based.
    assert_eq!(
        [
            pf::AXIS_LS_X,
            pf::AXIS_LS_Y,
            pf::AXIS_RS_X,
            pf::AXIS_RS_Y,
            pf::AXIS_LT,
            pf::AXIS_RT,
        ],
        [0, 1, 2, 3, 4, 5]
    );
}

/// Pull and byte-verify `count` synthetic frames through the C ABI connection.
unsafe fn pull_verified(conn: *mut punktfunk_ffi::PunktfunkConnection, count: u32) {
    use punktfunk_core::error::PunktfunkStatus;
    let mut got = 0u32;
    // SAFETY: `PunktfunkFrame` is `#[repr(C)]` POD; all-zero is valid (null `data`, `len == 0`).
    // Read only after `next_au` overwrites it on `Ok`.
    let mut frame = unsafe { std::mem::zeroed() };
    // A host that stops sending fails the test instead of holding it to the job's timeout.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while got < count {
        assert!(
            std::time::Instant::now() < deadline,
            "{got} of {count} frames before the deadline"
        );
        // SAFETY: `conn` is the live handle from `punktfunk_connect` (caller asserts non-null,
        // does not close until after return). `&mut frame` outlives this call. This thread is
        // the only video puller.
        match unsafe { punktfunk_ffi::punktfunk_connection_next_au(conn, &mut frame, 2000) } {
            PunktfunkStatus::Ok => {
                // SAFETY: on `Ok`, `frame.data`/`len` is the connection-owned AU, valid until the
                // next `next_au` on this handle. We read the whole slice before that next call.
                let data = unsafe { std::slice::from_raw_parts(frame.data, frame.len) };
                let idx = u32::from_le_bytes(data[0..4].try_into().unwrap());
                assert_eq!(
                    data,
                    &test_frame(idx, data.len())[..],
                    "frame {idx} content"
                );
                got += 1;
            }
            PunktfunkStatus::NoFrame => continue,
            other => panic!("next_au: {other:?} after {got} of {count} frames"),
        }
    }
}

/// In-process hosts share the process-global admission table. Concurrent tests would
/// `preempt_same_identity` each other. Poison-tolerant so a failing test does not cascade.
///
/// A session here also lands in the live registry, so every holder takes
/// [`crate::session_status::tests::REGISTRY`] first — that order, always.
static SESSION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The longest a test waits for something that must happen. It ends a hang, since libtest
/// has no timeout of its own, and never a wait that a host clock could end first.
const HANG: std::time::Duration = std::time::Duration::from_secs(60);

/// The ports whose host has bound its socket, and the wake for a test waiting on one.
static LISTENING: (std::sync::Mutex<Vec<u16>>, std::sync::Condvar) =
    (std::sync::Mutex::new(Vec::new()), std::sync::Condvar::new());

/// Held by [`serve`] from the bind to its return.
pub(super) struct Listening(u16);

impl Listening {
    pub(super) fn on(port: u16) -> Self {
        let mut bound = LISTENING.0.lock().unwrap_or_else(|p| p.into_inner());
        bound.push(port);
        LISTENING.1.notify_all();
        Listening(port)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let mut bound = LISTENING.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(i) = bound.iter().position(|p| *p == self.0) {
            bound.swap_remove(i);
        }
    }
}

/// `host` once it is bound on `port`, so a dial's first packet finds a socket. A host that
/// ended instead fails the test with its own error.
fn up(port: u16, host: std::thread::JoinHandle<Result<()>>) -> std::thread::JoinHandle<Result<()>> {
    let mut bound = LISTENING.0.lock().unwrap_or_else(|p| p.into_inner());
    while !bound.contains(&port) {
        if host.is_finished() {
            drop(bound);
            host.join().unwrap().unwrap();
            panic!("the host on {port} returned before it listened");
        }
        // A thread's end wakes nobody: look again every 20 ms.
        let step = std::time::Duration::from_millis(20);
        bound = LISTENING
            .1
            .wait_timeout(bound, step)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
    host
}

/// C ABI: TOFU connect → pull frames → send input → close. Three sequential sessions
/// against one host prove the persistent listener; a wrong pin is rejected.
#[test]
fn c_abi_connection_roundtrip() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::error::PunktfunkStatus;
    use punktfunk_ffi::{
        punktfunk_connect, punktfunk_connection_close, punktfunk_connection_mode,
        punktfunk_connection_send_input,
    };

    let host = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19777,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            // Until each client closes. A mode change discards what is queued at the old mode
            // and a puller that falls behind jumps to live, so no count is sure to cover the
            // 25 frames a session pulls.
            frames: u32::MAX,
            max_sessions: 3,
            max_concurrent: 1,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false, // tests must not advertise on the LAN
            ipv6: Ipv6::Off,
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Session 1: TOFU (no pin) — observe the host fingerprint.
    let addr = std::ffi::CString::new("127.0.0.1").unwrap();
    let mut observed = [0u8; 32];
    // SAFETY: `addr` is a live NUL-terminated host string; pin/cert/key are NULL (permitted);
    // `observed` is 32 writable bytes. All locals outlive the blocking connect.
    let conn = unsafe {
        punktfunk_connect(
            addr.as_ptr(),
            19777,
            1280,
            720,
            60,
            std::ptr::null(),
            observed.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            10_000,
        )
    };
    assert!(!conn.is_null(), "punktfunk_connect failed");
    assert_ne!(observed, [0u8; 32], "fingerprint not reported");

    let (mut w, mut h, mut hz) = (0u32, 0u32, 0u32);
    // SAFETY: `conn` is the live handle; `&mut w/h/hz` outlive this call.
    let st = unsafe { punktfunk_connection_mode(conn, &mut w, &mut h, &mut hz) };
    assert_eq!(st, PunktfunkStatus::Ok);
    assert_eq!((w, h, hz), (1280, 720, 60));

    // Mid-stream renegotiation: request a new mode; `punktfunk_connection_mode` reflects it.
    // SAFETY: `conn` is the live handle; remaining args are by-value. Handle outlives enqueue.
    let st = unsafe { punktfunk_ffi::punktfunk_connection_request_mode(conn, 1920, 1080, 144) };
    assert_eq!(st, PunktfunkStatus::Ok);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        // SAFETY: same as the earlier `punktfunk_connection_mode` call.
        let st = unsafe { punktfunk_connection_mode(conn, &mut w, &mut h, &mut hz) };
        assert_eq!(st, PunktfunkStatus::Ok);
        if (w, h, hz) == (1920, 1080, 144) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "mode switch not acked (still {w}x{h}@{hz})"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // SAFETY: `conn` is the open handle; this thread is the only video puller.
    unsafe { pull_verified(conn, 25) };

    let ev = punktfunk_core::input::InputEvent {
        kind: punktfunk_core::input::InputKind::MouseMove,
        _pad: [0; 3],
        code: 0,
        x: 1,
        y: 2,
        flags: 0,
    };
    // SAFETY: `conn` is live; `&ev` is a valid `InputEvent` for this enqueue.
    let st = unsafe { punktfunk_connection_send_input(conn, &ev) };
    assert_eq!(st, PunktfunkStatus::Ok);
    // SAFETY: `conn` is unused after this; `close` frees it once. Session 2 uses `conn2`.
    unsafe { punktfunk_connection_close(conn) };

    // Session 2 (same host process): pin the fingerprint.
    // SAFETY: as session 1 — `observed.as_ptr()` is the 32-byte pin; out/cert/key are NULL.
    let conn2 = unsafe {
        punktfunk_connect(
            addr.as_ptr(),
            19777,
            1280,
            720,
            60,
            observed.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            10_000,
        )
    };
    assert!(!conn2.is_null(), "pinned reconnect failed");
    // SAFETY: `conn2` is the live pinned handle; this thread is the only puller.
    unsafe { pull_verified(conn2, 25) };
    // SAFETY: `conn2` is unused after this; `close` frees it once.
    unsafe { punktfunk_connection_close(conn2) };

    // Session 3: a wrong pin must be rejected.
    let bad = [0xAAu8; 32];
    // SAFETY: `bad.as_ptr()` is the 32-byte pin; out/cert/key are NULL. Expected to return NULL.
    let conn3 = unsafe {
        punktfunk_connect(
            addr.as_ptr(),
            19777,
            1280,
            720,
            60,
            bad.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            10_000,
        )
    };
    assert!(conn3.is_null(), "wrong pin must fail the handshake");

    // TLS-failed handshake never yields a connection, so accept() is still waiting.
    // One more TOFU connect completes the host's third session.
    // SAFETY: same as session 1 — pin/out/cert/key all NULL.
    let conn4 = unsafe {
        punktfunk_connect(
            addr.as_ptr(),
            19777,
            1280,
            720,
            60,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            10_000,
        )
    };
    assert!(!conn4.is_null());
    // SAFETY: `conn4` is live; this thread is the only puller.
    unsafe { pull_verified(conn4, 25) };
    // SAFETY: `conn4` is unused after this; `close` frees it once.
    unsafe { punktfunk_connection_close(conn4) };

    host.join().unwrap().unwrap();
}

/// A `synthetic-abr` session publishes a registry row while it streams and retires it
/// when it ends. The row's id is the one the control task reads off the session's
/// counters before it asks the governor for a share, so a source that never registers
/// leaves a shared path undivided. The row names the preset this dial carried.
#[test]
fn a_synthetic_abr_session_registers_while_it_streams() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};

    let spawned = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19782,
            source: Punktfunk1Source::SyntheticAbr(SynthAbrShape {
                content: Content::Steady { fill_pct: 100 },
                recovery: std::time::Duration::ZERO,
                answer: KeyframeAnswer::Idr,
                idr_pct: DEFAULT_IDR_PCT,
                bringup: std::time::Duration::ZERO,
                serve_ramp: false,
            }),
            // Until the client leaves: the row is there for as long as the test looks.
            seconds: 0,
            frames: 0, // this source is timed, not counted
            max_sessions: 1,
            max_concurrent: 1,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    let host = up(19782, spawned);

    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(ConnectParams {
        preset: punktfunk_core::quic::SessionPreset::new("dock-1", "Docked"),
        ..ConnectParams::new("127.0.0.1", 19782, mode, HANG)
    })
    .expect("client connects to the synthetic-abr host");

    // The registry is process-global and the session_status tests register their own
    // rows in it; this mode is what tells ours apart from theirs.
    let ours = || {
        crate::session_status::snapshot()
            .into_iter()
            .find(|s| (s.width, s.height, s.fps) == (1280, 720, 60))
    };
    assert!(
        wait_for(|| ours().is_some()),
        "the synthetic-abr session never reached the registry"
    );
    let row = ours().expect("the row stays while the client does");
    assert_ne!(
        row.id, 0,
        "0 is the id the control task skips the governor on"
    );
    assert_eq!(row.plane, crate::events::Plane::Native);
    assert_eq!(row.preset_name.as_deref(), Some("Docked"));

    drop(client);
    host.join().unwrap().unwrap();
    assert!(
        ours().is_none(),
        "the guard retires the row on the stream's exit path"
    );
}

/// Set on the clipboard test's child only.
const CLIPBOARD_CHILD: &str = "PF_CLIPBOARD_TEST_CHILD";

/// Runs the test `name` of this module in a child of this test binary, with the clipboard on,
/// and passes on its verdict. True in that child, which runs the body. The operator policy is
/// process config, and no thread of this process may write the environment while others read it.
fn in_clipboard_child(name: &str) -> bool {
    in_child_with_clipboard(name, "1")
}

/// As [`in_clipboard_child`], with the host's clipboard setting at `setting`.
fn in_child_with_clipboard(name: &str, setting: &str) -> bool {
    if std::env::var_os(CLIPBOARD_CHILD).is_some() {
        return true;
    }
    let module = module_path!().split_once("::").expect("crate::module").1;
    let test = format!("{module}::{name}");
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test binary"));
    child.args(["--exact", &test, "--nocapture"]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("PUNKTFUNK_") {
            child.env_remove(key);
        }
    }
    let out = child
        .env(CLIPBOARD_CHILD, "1")
        .env("PUNKTFUNK_CLIPBOARD", setting)
        .output()
        .expect("run the child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("1 passed"),
        "the child ran no test: {stdout}"
    );
    false
}

/// Clipboard over a synthetic session: host advertises the cap, acks enable with
/// `BACKEND_UNAVAILABLE` (no compositor), declines a fetch. Live-backend paths are
/// not covered here. `design/clipboard-and-file-transfer.md`.
#[test]
fn clipboard_control_and_fetch_decline_over_session() {
    if !in_clipboard_child("clipboard_control_and_fetch_decline_over_session") {
        return;
    }
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::clipboard::ClipEventCore;
    use punktfunk_core::quic::{
        CLIP_FILE_INDEX_NONE, CLIP_FLAG_FILES, CLIP_POLICY_FILES, HOST_CAP_CLIPBOARD,
    };

    let host = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19781,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            frames: 600, // outlive the control exchange
            max_sessions: 1,
            max_concurrent: 1,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(500));

    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(ConnectParams::new(
        "127.0.0.1",
        19781,
        mode,
        std::time::Duration::from_secs(10),
    ))
    .expect("client connects to synthetic host");

    assert_ne!(
        client.host_caps() & HOST_CAP_CLIPBOARD,
        0,
        "an enabled host advertises HOST_CAP_CLIPBOARD"
    );

    // Bounded poll over the clipboard event plane.
    let poll = |pred: &dyn Fn(&ClipEventCore) -> bool| -> Option<ClipEventCore> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match client.next_clip(std::time::Duration::from_millis(200)) {
                Ok(ev) if pred(&ev) => return Some(ev),
                Ok(_) => {}
                Err(punktfunk_core::PunktfunkError::NoFrame) => {}
                Err(_) => break,
            }
        }
        None
    };

    // Enable (files): synthetic has no backend → BACKEND_UNAVAILABLE, policy still reports files.
    client.clip_control(true, CLIP_FLAG_FILES).unwrap();
    let state = poll(&|e| matches!(e, ClipEventCore::State { .. }))
        .expect("host replies with a ClipState ack");
    match state {
        ClipEventCore::State {
            enabled,
            policy,
            reason,
        } => {
            assert!(!enabled, "no backend for a synthetic session → not enabled");
            assert_eq!(
                reason,
                punktfunk_core::quic::CLIP_REASON_BACKEND_UNAVAILABLE,
                "the refusal reason is BACKEND_UNAVAILABLE"
            );
            assert_ne!(
                policy & CLIP_POLICY_FILES,
                0,
                "PUNKTFUNK_CLIPBOARD=1 permits files"
            );
        }
        _ => unreachable!(),
    }

    // Fetch: no backend → Error for that transfer id.
    let xfer = client
        .clip_fetch(1, "text/plain;charset=utf-8".into(), CLIP_FILE_INDEX_NONE)
        .unwrap();
    let err = poll(&|e| matches!(e, ClipEventCore::Error { id, .. } if *id == xfer))
        .expect("host declines the fetch (no backend) → Error event");
    assert!(matches!(err, ClipEventCore::Error { .. }));

    drop(client);
    host.join().unwrap().unwrap();
}

/// Spin up a host of `source` on `port` and dial it with `params`; the host joins on
/// drop of the returned client. The stream has no budget of its own: it runs until the
/// client leaves, so a test never races it.
fn synthetic_session(
    port: u16,
    source: Punktfunk1Source,
    params: impl FnOnce(punktfunk_core::client::ConnectParams) -> punktfunk_core::client::ConnectParams,
) -> (
    punktfunk_core::client::NativeClient,
    std::thread::JoinHandle<anyhow::Result<()>>,
) {
    use punktfunk_core::client::{ConnectParams, NativeClient};
    let spawned = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port,
            source,
            seconds: 0,
            frames: u32::MAX,
            max_sessions: 1,
            max_concurrent: 1,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    let host = up(port, spawned);
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(params(ConnectParams::new("127.0.0.1", port, mode, HANG)))
        .expect("client connects to synthetic host");
    (client, host)
}

/// Whether `pred` came true. It is polled: the client keeps these as plain fields.
fn wait_for(pred: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + HANG;
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// The last session's end of the caps lane, what its threads share, and its terms.
type Wired = (
    caps::CapsLane,
    wiring::SessionShared,
    Arc<handshake::SessionTerms>,
);
static WIRED: std::sync::Mutex<Option<Wired>> = std::sync::Mutex::new(None);

/// Every session leaves its lane here, for a test to stand in for a stream that moves.
pub(super) fn wired(
    lane: &caps::CapsLane,
    shared: &wiring::SessionShared,
    terms: &Arc<handshake::SessionTerms>,
) {
    let session = (lane.clone(), shared.clone(), terms.clone());
    *WIRED.lock().unwrap_or_else(|p| p.into_inner()) = Some(session);
}

fn take_wired() -> Wired {
    let mut wired = WIRED.lock().unwrap_or_else(|p| p.into_inner());
    wired.take().expect("the session is wired")
}

/// The `host_abr` setting for the sessions a test starts, whatever its default.
static HOST_ABR: AtomicBool = AtomicBool::new(false);

pub(super) fn host_abr() -> bool {
    HOST_ABR.load(Ordering::Relaxed)
}

/// `SetBitrate`s that reached a host whose rule decides.
pub(super) static RATE_ASKS: AtomicU32 = AtomicU32::new(0);

type Media = Box<dyn punktfunk_core::transport::Transport>;

/// The link the next sessions' media goes over, when a test wants a slow one.
static LINK: std::sync::Mutex<Option<Arc<Link>>> = std::sync::Mutex::new(None);

/// A link that carries `kbps` for all its sessions together and queues 100 ms, on its own thread.
/// What finds the queue full is lost on the way.
struct Link {
    kbps: u32,
    free_at: std::sync::Mutex<std::time::Instant>,
    queue: std::sync::mpsc::Sender<(std::time::Instant, Arc<Media>, Vec<u8>)>,
    /// The bytes each session put on the link, in the order the sessions began.
    sent: std::sync::Mutex<Vec<Arc<AtomicU64>>>,
    /// Packets that found the queue full.
    lost: AtomicU32,
}

impl Link {
    fn new(kbps: u32) -> Arc<Link> {
        let (queue, packets) =
            std::sync::mpsc::channel::<(std::time::Instant, Arc<Media>, Vec<u8>)>();
        std::thread::spawn(move || {
            for (due, media, packet) in packets {
                // Spun to the end: a late wake-up lets packets out faster than the link's rate.
                let ahead = due.saturating_duration_since(std::time::Instant::now());
                std::thread::sleep(ahead.saturating_sub(std::time::Duration::from_millis(2)));
                while std::time::Instant::now() < due {
                    std::hint::spin_loop();
                }
                let _ = media.send(&packet);
            }
        });
        Arc::new(Link {
            kbps,
            free_at: std::time::Instant::now().into(),
            queue,
            sent: Default::default(),
            lost: AtomicU32::new(0),
        })
    }
}

/// One session's end of a [`Link`].
struct OverLink(Arc<Link>, Arc<Media>, Arc<AtomicU64>);

impl punktfunk_core::transport::Transport for OverLink {
    fn send(&self, packet: &[u8]) -> std::io::Result<bool> {
        self.2.fetch_add(packet.len() as u64, Ordering::Relaxed);
        let now = std::time::Instant::now();
        let mut free_at = self.0.free_at.lock().unwrap();
        let from = now.max(*free_at);
        if from - now < std::time::Duration::from_millis(100) {
            let us = packet.len() as u64 * 8_000 / u64::from(self.0.kbps);
            *free_at = from + std::time::Duration::from_micros(us);
            let packet = (*free_at, self.1.clone(), packet.to_vec());
            let _ = self.0.queue.send(packet);
        } else {
            self.0.lost.fetch_add(1, Ordering::Relaxed);
        }
        Ok(true)
    }

    fn recv(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

/// The session's media over the test's link.
pub(super) fn over_the_link(media: Media) -> Media {
    match &*LINK.lock().unwrap_or_else(|p| p.into_inner()) {
        Some(link) => {
            let sent = Arc::new(AtomicU64::new(0));
            link.sent.lock().unwrap().push(sent.clone());
            Box::new(OverLink(link.clone(), Arc::new(media), sent))
        }
        None => media,
    }
}

/// The clipboard the next session shares, when a test scripts one.
static CLIPBOARD: std::sync::Mutex<Option<pf_clipboard::ClipCoord>> = std::sync::Mutex::new(None);

pub(super) fn scripted_clipboard() -> Option<pf_clipboard::ClipCoord> {
    CLIPBOARD.lock().unwrap_or_else(|p| p.into_inner()).take()
}

pub(crate) fn script_clipboard(coord: pf_clipboard::ClipCoord) {
    *CLIPBOARD.lock().unwrap_or_else(|p| p.into_inner()) = Some(coord);
}

const GAME_MODE: crate::vdisplay::Compositor = crate::vdisplay::Compositor::Gamescope;
const DESKTOP: crate::vdisplay::Compositor = crate::vdisplay::Compositor::Kwin;

/// A size the synthetic host takes on a compositor that resizes.
const RESIZED: punktfunk_core::Mode = punktfunk_core::Mode {
    width: 1920,
    height: 1080,
    refresh_hz: 60,
    refresh_mhz: 0,
};

/// A client that follows its session hears of each compositor once: the bits, the devices the
/// host builds, the resize gate and the cursor channel all move with it.
#[test]
fn a_following_client_hears_what_each_compositor_takes() {
    use caps::{tests::on, SINK_PEN};
    use punktfunk_core::quic::{HOST_CAP_CURSOR, HOST_CAP_PEN};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19796, Punktfunk1Source::Synthetic, |p| {
        punktfunk_core::client::ConnectParams {
            follows_caps: true,
            ..p
        }
    });
    let (lane, shared, _) = take_wired();
    let pen = || shared.sinks.load(Ordering::Relaxed) & SINK_PEN != 0;
    let draws = || shared.cursor_client_draws.load(Ordering::Relaxed);
    assert_eq!(client.caps_seq(), 0);

    lane.send(on(DESKTOP, true));
    assert!(wait_for(|| client.caps_seq() == 1), "the desktop is told");
    assert_eq!(client.resolved_compositor(), DESKTOP.as_pref());
    let bits = HOST_CAP_CURSOR | HOST_CAP_PEN;
    assert_eq!(client.host_caps() & bits, bits);
    assert!(pen());
    client.set_cursor_render(false).unwrap();
    assert!(wait_for(|| !draws()), "the cursor channel is open");

    lane.send(on(GAME_MODE, false));
    assert!(wait_for(|| client.caps_seq() == 2), "Game Mode is told");
    assert_eq!(client.resolved_compositor(), GAME_MODE.as_pref());
    assert_eq!(client.host_caps() & bits, 0);
    assert!(!pen());
    let before = client.mode();
    client.set_cursor_render(true).unwrap();
    client.request_mode(RESIZED).unwrap();
    assert!(
        wait_for(|| client.mode_refusals() == 1),
        "the game's output keeps its size"
    );
    assert_eq!(client.mode(), before);
    assert!(!draws(), "a late cursor mode changes nothing in Game Mode");

    lane.send(on(GAME_MODE, false));
    lane.send(on(DESKTOP, true));
    assert!(wait_for(
        || client.resolved_compositor() == DESKTOP.as_pref()
    ));
    assert_eq!(client.caps_seq(), 3, "a compositor told twice is no change");
    client.request_mode(RESIZED).unwrap();
    assert!(
        wait_for(|| client.mode() == RESIZED),
        "the desktop resizes: {:?}",
        client.mode()
    );
    drop(client);
    host.join().unwrap().unwrap();
}

/// A client that does not follow its session hears nothing and keeps its devices and its
/// cursor channel. The host still refuses the resize the new compositor cannot take.
#[test]
fn a_client_that_does_not_follow_hears_nothing() {
    use caps::tests::on;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19797, Punktfunk1Source::Synthetic, |p| p);
    let (lane, shared, _) = take_wired();
    let sinks = shared.sinks.load(Ordering::Relaxed);
    let (bits, compositor) = (client.host_caps(), client.resolved_compositor());
    for (refused, to) in [(1, on(GAME_MODE, false)), (1, on(DESKTOP, true))] {
        lane.send(to);
        // The control task reads its lanes in no fixed order: let it take the value first.
        std::thread::sleep(std::time::Duration::from_millis(200));
        client.request_mode(RESIZED).unwrap();
        let taken = to.compositor == Some(DESKTOP);
        assert!(wait_for(
            || client.mode_refusals() == refused && (client.mode() == RESIZED) == taken
        ));
        assert_eq!(client.caps_seq(), 0);
        assert_eq!(client.host_caps(), bits);
        assert_eq!(client.resolved_compositor(), compositor);
        assert_eq!(shared.sinks.load(Ordering::Relaxed), sinks);
    }
    client.set_cursor_render(false).unwrap();
    assert!(wait_for(|| !shared
        .cursor_client_draws
        .load(Ordering::Relaxed)));
    drop(client);
    host.join().unwrap().unwrap();
}

/// A device asks what is dragged on the host. With covers up and a drag over one, it hears
/// the number that names the files, and the end it names reaches the covers. A button
/// released with no end named takes the covers down, and a desktop with no covers answers
/// with no files. The covers are a test's: it reads the ends and says what they see.
#[cfg(target_os = "linux")]
#[test]
fn a_drag_ask_names_the_files_and_ends_as_the_device_says() {
    if !in_child_with_clipboard(
        "a_drag_ask_names_the_files_and_ends_as_the_device_says",
        "files",
    ) {
        return;
    }
    use pf_clipboard::dragout::{Covers, Seen};
    use punktfunk_core::files::FileEvent;
    use punktfunk_core::quic::{DRAG_BACK, DRAG_SEQ, DRAG_TAKEN};
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    static COVERS: std::sync::Mutex<Option<Covers>> = std::sync::Mutex::new(None);
    fn map() -> std::io::Result<Covers> {
        let covers = COVERS.lock().unwrap().take();
        covers.ok_or_else(|| std::io::ErrorKind::Unsupported.into())
    }
    // New covers for the next ask: the socket their ends arrive on, and what they see.
    let covers = || {
        let (end, ends) = UnixStream::pair().unwrap();
        ends.set_read_timeout(Some(HANG)).unwrap();
        let (tell, seen) = tokio::sync::mpsc::unbounded_channel();
        *COVERS.lock().unwrap() = Some(Covers::scripted(end, seen));
        (ends, tell)
    };
    let end_of = |mut ends: &UnixStream| {
        let mut end = [0xFFu8];
        ends.read_exact(&mut end).expect("the covers hear an end");
        end[0]
    };

    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    DESK_CLIPBOARD.store(true, Ordering::Relaxed);
    let grants = Arc::new(AtomicU32::new(GRANT_ALL));
    let plane = pf_clipboard::copies::Plane::new(grants, Arc::new(AtomicBool::new(false)), true);
    *CLIPBOARD.lock().unwrap() = Some(pf_clipboard::ClipCoord {
        drags: Some(pf_clipboard::Drags { plane, map }),
        ..pf_clipboard::ClipCoord::inert()
    });
    let (client, host) = synthetic_session(19799, Punktfunk1Source::Synthetic, |p| p);
    let answer = |ask: u32| loop {
        match client.next_file_event(HANG).expect("an answer") {
            FileEvent::Dragged { ask: a, seq, count } if a == ask => break (seq, count),
            _ => {}
        }
    };
    let release = punktfunk_core::input::InputEvent {
        kind: punktfunk_core::input::InputKind::MouseButtonUp,
        _pad: [0; 3],
        code: 1,
        x: 0,
        y: 0,
        flags: 0,
    };

    // A drag of one file. The button goes up with no end named: the drag goes back.
    let file = std::env::temp_dir().join(format!("pf-drag-{}.txt", std::process::id()));
    std::fs::write(&file, b"dragged").unwrap();
    let list = || format!("file://{}\r\n", file.display()).into_bytes();
    let (ends, tell) = covers();
    let ask = client.drag_ask(0, 1279, 360, 1280, 720).unwrap();
    tell.send(Seen::Mapped).unwrap();
    tell.send(Seen::Files(list())).unwrap();
    let (seq, count) = answer(ask);
    assert_ne!(seq & DRAG_SEQ, 0, "a drag's number is marked as one");
    assert_eq!(count, 1);
    client.send_input(&release).unwrap();
    assert_eq!(
        end_of(&ends),
        DRAG_BACK,
        "the host's drag gets its release back"
    );
    drop(tell);

    // The same drag asked about again keeps its number, and the device takes it. A release
    // travels behind an ask sent after it, so nothing below depends on where it lands.
    let (ends, tell) = covers();
    let ask = client.drag_ask(0, 1279, 360, 1280, 720).unwrap();
    tell.send(Seen::Mapped).unwrap();
    tell.send(Seen::Files(list())).unwrap();
    assert_eq!(answer(ask), (seq, 1));
    client.drag_end(ask, DRAG_TAKEN).unwrap();
    assert_eq!(end_of(&ends), DRAG_TAKEN);
    tell.send(Seen::Settled).unwrap();
    client.send_input(&release).unwrap();
    drop(tell);

    // A desktop that maps no covers.
    let ask = client.drag_ask(0, 1279, 360, 1280, 720).unwrap();
    assert_eq!(answer(ask), (0, 0));

    // A held button that drags nothing: no word from the covers, so no files.
    let (ends, tell) = covers();
    let ask = client.drag_ask(0, 1279, 360, 1280, 720).unwrap();
    tell.send(Seen::Mapped).unwrap();
    assert_eq!(answer(ask), (0, 0));
    assert_eq!(end_of(&ends), DRAG_BACK);
    drop(tell);

    let _ = std::fs::remove_file(&file);
    drop(client);
    host.join().unwrap().unwrap();
}

/// A clipboard that goes and comes while the client wants sync on: each time the client hears
/// what its ask resolves to, without asking again. Once it asked for off, it hears nothing.
#[test]
fn a_clipboard_that_comes_back_answers_the_standing_ask() {
    if !in_clipboard_child("a_clipboard_that_comes_back_answers_the_standing_ask") {
        return;
    }
    use pf_clipboard::{ClipCoord, ClipCoordCmd, ClipTarget};
    use punktfunk_core::clipboard::ClipEventCore;
    use punktfunk_core::quic::{CLIP_REASON_BACKEND_UNAVAILABLE, CLIP_REASON_OK};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (available, available_rx) = tokio::sync::watch::channel(false);
    let (cmd_tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
    let (_offers, offer_rx) = tokio::sync::mpsc::unbounded_channel();
    *CLIPBOARD.lock().unwrap() = Some(ClipCoord {
        available: available_rx,
        cmd_tx,
        offer_rx,
        drags: None,
    });
    let (client, host) = synthetic_session(19798, Punktfunk1Source::Synthetic, |p| p);
    let answer = |within| {
        let until = std::time::Instant::now() + within;
        while std::time::Instant::now() < until {
            let ev = client.next_clip(std::time::Duration::from_millis(50));
            if let Ok(ClipEventCore::State {
                enabled, reason, ..
            }) = ev
            {
                return Some((enabled, reason));
            }
        }
        None
    };
    client.clip_control(true, 0).unwrap();
    let none = Some((false, CLIP_REASON_BACKEND_UNAVAILABLE));
    assert_eq!(answer(HANG), none);
    available.send_replace(true);
    assert_eq!(answer(HANG), Some((true, CLIP_REASON_OK)));
    // What the device said of files goes first: the toggle shares the newest copy.
    assert!(matches!(
        cmds.try_recv(),
        Ok(ClipCoordCmd::WantsFiles(false))
    ));
    assert!(matches!(
        cmds.try_recv(),
        Ok(ClipCoordCmd::SetEnabled(true))
    ));
    available.send_replace(false);
    assert_eq!(answer(HANG), none);
    assert!(cmds.is_empty(), "the client's copy waits for the next one");

    let (lane, ..) = take_wired();
    lane.send(caps::tests::on(GAME_MODE, false));
    available.send_replace(true);
    assert_eq!(answer(HANG), Some((true, CLIP_REASON_OK)));
    let moved = |c: &ClipCoordCmd| matches!(c, ClipCoordCmd::Retarget(ClipTarget::Gamescope(_)));
    // The move, what the device said of files, and the toggle.
    assert!(wait_for(|| cmds.len() == 3));
    let cmds_now: Vec<_> = std::iter::from_fn(|| cmds.try_recv().ok()).collect();
    assert!(
        cmds_now.iter().any(moved),
        "the clipboard moved to Game Mode"
    );

    client.clip_control(false, 0).unwrap();
    assert_eq!(answer(HANG), Some((false, CLIP_REASON_OK)));
    available.send_replace(false);
    available.send_replace(true);
    let quiet = std::time::Duration::from_millis(500);
    assert_eq!(answer(quiet), None, "nothing was asked");
    drop(client);
    host.join().unwrap().unwrap();
}

/// The first `StreamConfig` carries the host's end of the path: the data socket's send
/// buffer at least, and the interface's kind and speed where the OS says.
#[test]
fn the_stream_config_carries_the_hosts_link_facts() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19783, Punktfunk1Source::Synthetic, |p| p);
    assert!(
        wait_for(|| client.host_link().sndbuf_kb > 0),
        "the data socket has a send buffer"
    );
    drop(client);
    host.join().unwrap().unwrap();
}

/// A client that rebuilds its decoder asks off its codec; the host answers with a new epoch and
/// the first frame of it carries the new codec. With nothing left to move to, the ask is refused
/// and the stream stays.
#[test]
fn a_codec_ask_moves_the_stream_to_another_codec_on_a_new_epoch() {
    use punktfunk_core::quic::{CODEC_H264, CODEC_HEVC};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19789, Punktfunk1Source::Synthetic, |p| {
        punktfunk_core::client::ConnectParams {
            video_codecs: CODEC_H264 | CODEC_HEVC,
            rebuilds_decoder: true,
            ..p
        }
    });
    let first = client.video_format().codec;
    client
        .request_codec_change(first.bit())
        .expect("format epochs are in force");
    let moved = (0..240)
        .find_map(|_| {
            client
                .next_frame(std::time::Duration::from_secs(2))
                .ok()
                .and_then(|f| f.new_format)
        })
        .expect("a frame in the new format");
    assert_ne!(moved.codec, first);
    assert_eq!(client.video_format(), moved);

    client.request_codec_change(moved.codec.bit()).unwrap();
    assert!(
        wait_for(|| client.codec_refused() == moved.codec.bit()),
        "no codec is left to move to"
    );
    assert_eq!(client.video_format(), moved);
    drop(client);
    host.join().unwrap().unwrap();
}

/// A mode switch the host refuses moves the client's refusal count and leaves the mode.
#[test]
fn a_refused_mode_switch_is_counted() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19792, Punktfunk1Source::Synthetic, |p| p);
    let before = client.mode();
    let odd = punktfunk_core::Mode {
        width: 1281,
        height: 721,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    client.request_mode(odd).unwrap();
    assert!(
        wait_for(|| client.mode_refusals() == 1),
        "an odd size is refused"
    );
    assert_eq!(client.mode(), before);
    drop(client);
    host.join().unwrap().unwrap();
}

/// A keyframe ask leaves as a feedback datagram and the host answers it: the synthetic
/// source's IDR is `DEFAULT_IDR_PCT` of an ordinary frame.
#[test]
fn a_keyframe_ask_rides_the_feedback_datagram() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let source = Punktfunk1Source::SyntheticAbr(SynthAbrShape {
        content: Content::Steady { fill_pct: 100 },
        recovery: std::time::Duration::ZERO,
        answer: KeyframeAnswer::Idr,
        idr_pct: DEFAULT_IDR_PCT,
        bringup: std::time::Duration::ZERO,
        serve_ramp: false,
    });
    let (client, host) =
        synthetic_session(19784, source, |p| punktfunk_core::client::ConnectParams {
            bitrate_kbps: 10_000,
            ..p
        });
    let next_len = || {
        client
            .next_frame(std::time::Duration::from_secs(2))
            .map(|f| f.data.len())
    };
    let mut sizes: Vec<usize> = (0..40).filter_map(|_| next_len().ok()).collect();
    sizes.sort_unstable();
    let ordinary = sizes[sizes.len() / 2];
    client.request_keyframe().unwrap();
    let answered = (0..120).any(|_| next_len().is_ok_and(|n| n > ordinary * 5));
    assert!(
        answered,
        "no IDR followed the ask (ordinary frame {ordinary} B)"
    );
    drop(client);
    host.join().unwrap().unwrap();
}

/// A timer still fires while a task that a timer woke waits for the disk.
#[test]
fn a_write_to_a_slow_disk_stops_no_timer() {
    use std::time::Duration;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (fired, fires) = std::sync::mpsc::channel();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fired.send(()).unwrap();
    });
    let while_it_waited = rt.block_on(rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut met = false;
        off_worker(&mut || met = fires.recv_timeout(Duration::from_secs(10)).is_ok());
        met
    }));
    assert!(while_it_waited.unwrap());
}

/// The software H.264 source drains both explicit keyframe requests and RFI asks (which fall
/// back to an IDR because OpenH264 has no RFI) and emits an IDR marked `FLAG_SOF`.
#[cfg(target_os = "linux")]
#[test]
fn software_stream_answers_keyframe_and_rfi_asks() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19824, Punktfunk1Source::Software, |p| {
        punktfunk_core::client::ConnectParams {
            // Small, so a busy machine still encodes more than 15 frames between two of the
            // client's own asks.
            mode: punktfunk_core::Mode {
                width: 320,
                height: 180,
                ..p.mode
            },
            video_codecs: punktfunk_core::quic::CODEC_H264,
            bitrate_kbps: 4_000,
            ..p
        }
    });
    let next_is_kf = || {
        client
            .next_frame(std::time::Duration::from_secs(2))
            .map(|f| f.flags & u32::from(punktfunk_core::packet::FLAG_SOF) != 0)
    };
    let wait_quiet = |want_opening: bool| {
        let mut saw_kf = !want_opening;
        let mut quiet = 0usize;
        for _ in 0..120 {
            if next_is_kf().unwrap() {
                saw_kf = true;
                quiet = 0;
            } else if saw_kf {
                quiet += 1;
                if quiet >= 15 {
                    return;
                }
            }
        }
        panic!("stream never settled into a quiet P-frame window (saw_kf={saw_kf}, quiet={quiet})");
    };
    wait_quiet(true);

    client.request_keyframe().unwrap();
    assert!(
        (0..30).any(|_| next_is_kf().unwrap_or(false)),
        "no IDR followed request_keyframe"
    );

    // Wait past the coalesce window and confirm quiet P-frames before issuing an RFI ask.
    wait_quiet(false);
    client.request_rfi(1, 2).unwrap();
    // The client asks for a keyframe itself about every 2 s, so only an early IDR answers the RFI.
    assert!(
        (0..8).any(|_| next_is_kf().unwrap_or(false)),
        "no IDR followed request_rfi within 8 frames"
    );

    drop(client);
    host.join().unwrap().unwrap();
}

/// The software source (`PUNKTFUNK_SOURCE=software`) offers H.264 alone even when the client
/// advertises AV1/HEVC/H.264, and stamps Unix-epoch timestamps rather than 0-based synthetic
/// frame counters.
#[cfg(target_os = "linux")]
#[test]
fn software_stream_negotiates_h264() {
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19825, Punktfunk1Source::Software, |p| {
        punktfunk_core::client::ConnectParams {
            mode: punktfunk_core::Mode {
                width: 640,
                height: 360,
                ..p.mode
            },
            video_codecs: punktfunk_core::quic::CODEC_AV1
                | punktfunk_core::quic::CODEC_HEVC
                | punktfunk_core::quic::CODEC_H264,
            ..p
        }
    });

    assert_eq!(client.welcome().codec, punktfunk_core::quic::Codec::H264);
    let first = client
        .next_frame(std::time::Duration::from_secs(2))
        .expect("opening frame");
    assert!(
        first.pts_ns > 1_000_000_000_000_000_000,
        "software stream must stamp Unix-epoch pts_ns, got {}",
        first.pts_ns
    );

    drop(client);
    host.join().unwrap().unwrap();
}

/// What [`decided_session`]'s link carries.
const LINK_KBPS: u32 = 12_000;

/// One session whose rate the host decides.
struct DecidedSession {
    client: punktfunk_core::client::NativeClient,
    host: std::thread::JoinHandle<anyhow::Result<()>>,
    shared: wiring::SessionShared,
    decided: Arc<abr::Decided>,
    sent: Arc<AtomicU64>,
}

impl DecidedSession {
    /// The client takes frames for `secs`, with a `look` after each. Returns the rate of its media
    /// on the link meanwhile, kbps.
    fn run(&self, secs: u64, mut look: impl FnMut()) -> u32 {
        let (start, before) = (std::time::Instant::now(), self.sent.load(Ordering::Relaxed));
        while start.elapsed() < std::time::Duration::from_secs(secs) {
            let _ = self
                .client
                .next_frame(std::time::Duration::from_millis(100));
            look();
        }
        let bytes = self.sent.load(Ordering::Relaxed) - before;
        (bytes * 8 / start.elapsed().as_millis() as u64) as u32
    }

    fn end(self) {
        drop(self.client);
        self.host.join().unwrap().unwrap();
    }
}

/// A session over `link`, from its first frame on. Its encoder puts out `fill_pct` of the rate it
/// is asked for.
fn decided_session(port: u16, fill_pct: u32, link: &Arc<Link>) -> DecidedSession {
    let decides = |link: Option<Arc<Link>>| {
        HOST_ABR.store(link.is_some(), Ordering::Relaxed);
        *LINK.lock().unwrap_or_else(|p| p.into_inner()) = link;
    };
    decides(Some(link.clone()));
    RATE_ASKS.store(0, Ordering::Relaxed);
    let source = Punktfunk1Source::SyntheticAbr(SynthAbrShape {
        content: Content::Steady { fill_pct },
        recovery: std::time::Duration::ZERO,
        answer: KeyframeAnswer::Idr,
        idr_pct: 200,
        bringup: std::time::Duration::from_millis(150),
        serve_ramp: false,
    });
    // A device of its own: one device's second session retires its first.
    let identity = Some(punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap());
    let (client, host) = synthetic_session(port, source, |p| {
        punktfunk_core::client::ConnectParams { identity, ..p }
    });
    let connected = std::time::Instant::now();
    assert!(wait_for(|| {
        let wait = std::time::Duration::from_millis(100);
        client.next_frame(wait).is_ok()
    }));
    println!("first frame after {:?}", connected.elapsed());
    decides(None);
    let shared = take_wired().1;
    let decided = shared.decided.clone().expect("the host decides");
    let sent = link.sent.lock().unwrap().last().unwrap().clone();
    DecidedSession {
        client,
        host,
        shared,
        decided,
        sent,
    }
}

/// More than half of what the rule leaves the video, which is seven tenths of the link, and at most
/// `share_pct` of the link. A frame may arrive later by the longest pause inside it before the rule
/// takes the link for full, so that part of an interval comes on top.
#[track_caller]
fn fills_the_link(s: &DecidedSession, kbps: u32, share_pct: u32) {
    let mut pauses_us = s.decided.pauses_us.lock().unwrap().clone();
    pauses_us.sort_unstable();
    let pause_pct = pauses_us[pauses_us.len() / 2] * 60 / 10_000;
    println!("settled at {kbps} of {LINK_KBPS} kbps, pauses are {pause_pct} % of an interval");
    assert!(kbps * 100 <= LINK_KBPS * (share_pct + pause_pct), "{kbps}");
    assert!(kbps * 20 > LINK_KBPS * 7, "{kbps}");
}

/// An encoder that puts out 30 % more than it is asked for still gives the link what the rule
/// decided, and the line names that rate.
#[test]
fn an_encoder_that_overshoots_leaves_the_link_its_share() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let s = decided_session(19826, 130, &Link::new(LINK_KBPS));
    s.run(3, || ());
    let wire = s.run(3, || ());
    let (ask, line) = (s.decided.ask_kbps(), s.decided.line().unwrap());
    println!("asked {ask:?}, line {line:?}");
    // An ask stands while it is within a tenth, which is up to 77 % of the link.
    fills_the_link(&s, wire, 77);
    assert!(ask.unwrap() * 11 < line.bitrate_kbps * 10);
    s.end();
}

/// A host that decides the rate, over a slow link: the rate settles under what the link carries
/// without one ask of the client's, and the client shows it. The user's own rate then stands
/// until the user chooses Automatic again.
#[test]
fn the_host_decides_the_rate_of_a_whole_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let s = decided_session(19824, 100, &Link::new(LINK_KBPS));
    let client = &s.client;
    let target = || s.decided.ask_kbps().unwrap_or(0);
    // The rates the host ran while the client took frames for `secs`.
    let rates = |secs: u64| {
        let mut rates = Vec::new();
        s.run(secs, || rates.push(target()));
        rates.sort_unstable();
        rates
    };
    s.run(3, || ());
    let settled = rates(3);
    fills_the_link(&s, settled[settled.len() / 2], 70);
    assert_eq!(RATE_ASKS.load(Ordering::Relaxed), 0);
    // The client shows the rule's rate, which may just have moved. The encoder can be asked for less.
    assert!(wait_for(|| {
        let _ = client.next_frame(std::time::Duration::from_millis(20));
        let line = s.decided.line().map(|l| l.bitrate_kbps);
        Some(client.current_bitrate_kbps()) == line
    }));

    client.set_bitrate(3_000).unwrap();
    assert!(wait_for(|| target() == 3_000));
    let fixed = rates(1);
    assert_eq!((fixed[0], fixed[fixed.len() - 1]), (3_000, 3_000));
    assert_eq!(s.shared.live_bitrate.load(Ordering::Relaxed), 3_000);
    client.set_bitrate(0).unwrap();
    assert!(wait_for(|| {
        let _ = client.next_frame(std::time::Duration::from_millis(20));
        target() > 3_300
    }));
    assert_eq!(RATE_ASKS.load(Ordering::Relaxed), 2);
    s.end();
}

/// A pause stops the video of a session, and the session goes on. Video starts again with a
/// keyframe after a second train, and so it does after pauses in quick succession. A client that
/// leaves in a pause ends the session.
#[test]
fn a_pause_stops_the_video_until_the_client_wants_it() {
    use punktfunk_core::packet::FLAG_SOF;
    use std::time::{Duration, Instant};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let s = decided_session(19835, 100, &Link::new(LINK_KBPS));
    s.run(2, || ());
    let media = || s.sent.load(Ordering::Relaxed);
    let stops = |s: &DecidedSession| {
        s.client.set_video_paused(true).unwrap();
        assert!(wait_for(|| {
            let before = media();
            std::thread::sleep(Duration::from_millis(300));
            media() == before
        }));
    };
    for quick in [false, true] {
        let train = s.decided.train_out().unwrap();
        for wanted in [true, false] {
            if quick {
                s.client.set_video_paused(wanted).unwrap();
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        stops(&s);
        let still = media();
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(media(), still, "the link carries no video");
        let wait = Duration::from_millis(50);
        assert!(s.client.next_frame(wait).is_err(), "none is left over");

        let again = Instant::now();
        s.client.set_video_paused(false).unwrap();
        let first = s.client.next_frame(HANG).unwrap();
        println!("quick {quick}: a picture after {:?}", again.elapsed());
        assert_ne!(first.flags & u32::from(FLAG_SOF), 0, "a delta frame first");
        assert!(s.decided.train_out().unwrap() > train, "a second train");
        assert!(s.decided.opened(), "the client reported it");
        s.run(1, || ());
    }
    stops(&s);
    s.end();
}

/// Two clients of one host: the pause of one leaves the other's video running, and a client whose
/// own controller asks for the rate starts again too.
#[test]
fn a_pause_is_the_clients_own() {
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use std::time::Duration;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let spawned = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19836,
            source: Punktfunk1Source::SyntheticAbr(SynthAbrShape {
                content: Content::Steady { fill_pct: 100 },
                recovery: Duration::ZERO,
                answer: KeyframeAnswer::Idr,
                idr_pct: 200,
                bringup: Duration::from_millis(50),
                serve_ramp: false,
            }),
            seconds: 0,
            frames: u32::MAX,
            max_sessions: 2,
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
    let host = up(19836, spawned);
    let dial = || {
        let identity = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
        let client = NativeClient::connect(ConnectParams {
            identity: Some(identity),
            ..ConnectParams::new("127.0.0.1", 19836, RESIZED, HANG)
        })
        .expect("client connects");
        client.next_frame(HANG).expect("it streams");
        client
    };
    let (a, b) = (dial(), dial());
    a.set_video_paused(true).unwrap();
    let moment = Duration::from_millis(300);
    assert!(wait_for(|| a.next_frame(moment).is_err()));
    for _ in 0..60 {
        b.next_frame(HANG)
            .expect("the other client's video goes on");
    }
    assert!(a.next_frame(moment).is_err(), "and this one's stays off");
    a.set_video_paused(false).unwrap();
    a.next_frame(HANG).expect("video starts again");
    drop((a, b));
    host.join().unwrap().unwrap();
}

/// A host that did not offer the pause ignores the message, even from a client that offered it.
#[test]
fn a_pause_that_was_not_agreed_is_ignored() {
    use punktfunk_core::quic::v2::features::FeatureSet;
    use punktfunk_core::quic::v2::msg::{V2Message, VideoPause};
    use punktfunk_core::quic::v2::{io as v2io, registry::FEATURE_VIDEO_PAUSE};
    use punktfunk_core::quic::{endpoint, ClockEcho};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = access_store_path("not-agreed");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Couch", &fp_hex, None).unwrap();
    let host = up(19836, spawn_access_host(19836, 1, np));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dial = raw_dial(19836, (cert.as_str(), key.as_str())).await;
        let offers = FeatureSet::default().with(FEATURE_VIDEO_PAUSE);
        let (conn, mut send, mut recv, _welcome, _media) = raw_hello(dial, offers).await;
        v2io::send(&mut send, &VideoPause { paused: true })
            .await
            .unwrap();
        // The control task reads in order, so its echo comes after the pause.
        v2io::send(&mut send, &ClockProbe { t1_ns: 1 })
            .await
            .unwrap();
        let echoed = async { while recv.read_frame().await.unwrap().0 != ClockEcho::TYPE {} };
        tokio::time::timeout(HANG, echoed).await.expect("an echo");
        conn.close(0u32.into(), b"done");
    });
    assert!(!take_wired().1.screens.pause.get().on);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// What a link two sessions share carries.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const SHARED_KBPS: u32 = 20_000;

/// Two sessions to one address on one link, once they had three seconds to settle. Together they
/// use 0.5 to 0.9 of the link and each gets a fifth of it, and neither says that its encoder sets
/// the rate. The rule shares out 0.7; an encoder's ask stands within a tenth of it and a frame is
/// whole packets, so the sum reads up to 0.8. How they split is for the rule's own scenarios.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn two_automatic_sessions_share_a_link() {
    use punktfunk_core::quic::RateReason as R;
    // The child has the default display settings: under this machine's own the second session may
    // end the first.
    let test = "two_automatic_sessions_share_a_link";
    if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), test) {
        return;
    }
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let link = Link::new(SHARED_KBPS);
    let a = decided_session(19827, 100, &link);
    let b = decided_session(19828, 100, &link);
    let encoder = [R::Encoder, R::EncoderSlow, R::FixedEncoder].map(|r| r as u8);
    let rate = |s: &DecidedSession| {
        s.run(3, || ());
        s.run(3, || {
            let line = s.decided.line().unwrap();
            assert!(!encoder.contains(&line.code), "{line:?}");
        })
    };
    let rates = std::thread::scope(|s| {
        let of_a = s.spawn(|| rate(&a));
        let of_b = rate(&b);
        [of_a.join().unwrap(), of_b]
    });
    let sum = rates[0] + rates[1];
    let lines = [a.decided.line(), b.decided.line()];
    println!("{rates:?}, together {sum} of {SHARED_KBPS} kbps, {lines:?}");
    assert!(
        (SHARED_KBPS / 2..=SHARED_KBPS * 9 / 10).contains(&sum),
        "{rates:?}"
    );
    assert!(rates.iter().all(|r| *r >= SHARED_KBPS / 5), "{rates:?}");
    a.end();
    b.end();
}

/// With the `host_abr` setting off the client keeps its own controller, though it can leave the
/// rate to a host.
#[test]
fn a_host_with_the_setting_off_decides_no_rate() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19825, Punktfunk1Source::Synthetic, |p| p);
    assert!(take_wired().1.decided.is_none());
    assert!(client.set_bitrate(3_000).is_err());
    drop(client);
    host.join().unwrap().unwrap();
}

/// A session's terms carry the encoder's own minimum QP, for its plan to take or leave.
#[test]
fn a_session_carries_the_encoders_minimum_qp() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19850, Punktfunk1Source::Synthetic, |p| p);
    assert_eq!(take_wired().2.min_qp, crate::encode::MinQp::Auto);
    drop(client);
    host.join().unwrap().unwrap();
}

/// A device that dials again while its first session still streams gets in, and the first
/// session is retired for it. How long the host waits for that release, and that it waits
/// no longer, is `handshake`'s `a_release_ends_the_wait_and_the_cap_ends_a_stuck_one`.
#[test]
fn a_reconnect_waits_for_the_release_not_a_timer() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    let spawned = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19793,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            // Until each client leaves: neither stream ends under the test.
            frames: u32::MAX,
            max_sessions: 2,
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
    let host = up(19793, spawned);
    let (cert, key) = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let dial = || {
        NativeClient::connect(ConnectParams {
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new("127.0.0.1", 19793, mode, HANG)
        })
        .expect("client connects")
    };
    let first = dial();
    first.next_frame(HANG).expect("the first session streams");
    let second = dial();
    second.next_frame(HANG).expect("the second session streams");
    assert!(
        wait_for(|| first.end_reason() != punktfunk_core::client::PunktfunkEndReason::None),
        "the first session was retired, not kept beside the second"
    );
    drop((first, second));
    host.join().unwrap().unwrap();
}

/// The drain ends once nothing more can leave: at once over a closed connection, and when the
/// client's own reconnect supersedes the session mid-drain. A stopped session whose client is
/// still there, as a steal's victim, drains in full.
#[tokio::test]
async fn a_drain_ends_once_nothing_can_leave() {
    use crate::vdisplay::admission::{register, supersede};
    let stop = Arc::new(AtomicBool::new(true));
    let started = std::time::Instant::now();
    drain(&stop, || true).await;
    assert!(started.elapsed() < DRAIN, "a closed connection");

    // A join reads any live row, so the row is registered under the registry's test lock.
    let _registry = crate::session_status::tests::REGISTRY.lock().await;
    let row = register(
        None,
        (1, 1, 3),
        stop.clone(),
        "d".into(),
        Default::default(),
        None,
    );
    let reconnect = {
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            supersede(&[stop]);
        })
    };
    let started = std::time::Instant::now();
    drain(&stop, || false).await;
    assert!(started.elapsed() < DRAIN, "a reconnect supersedes it");
    reconnect.await.unwrap();
    drop(row);

    let started = std::time::Instant::now();
    drain(&stop, || false).await;
    assert!(started.elapsed() >= DRAIN, "a live client keeps it");
}

/// A client streams over `punktfunk/2`: the handshake crosses the translated control stream,
/// the media arrives on the connection's own socket under exporter keys, and every frame is
/// the host's byte for byte. Each frame's `HostTiming` names it by the
/// session-clock pts it arrived with. Control round trips keep working.
#[test]
fn a_punktfunk_2_session_streams_end_to_end() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19791, Punktfunk1Source::Synthetic, |p| p);
    // Sixty frames, and fifty of the frames seen named by a `HostTiming`. Both are counted
    // as they come: a timing is a datagram and may be lost, or land after its frame.
    let (mut frames, mut timed) = (
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    );
    let mut named = 0;
    while frames.len() < 60 || named < 50 {
        assert!(
            frames.len() < 600,
            "HostTiming names its frames: {named} of {}",
            frames.len()
        );
        let f = client
            .next_frame(HANG)
            .expect("frames cross the v2 media path");
        let idx = u32::from_le_bytes(f.data[0..4].try_into().unwrap());
        assert_eq!(f.data, test_frame(idx, f.data.len()), "frame {idx}");
        frames.insert(f.pts_ns);
        while let Ok(t) = client.next_host_timing(std::time::Duration::ZERO) {
            timed.insert(t.pts_ns);
        }
        named = frames.intersection(&timed).count();
    }
    client.request_probe(5_000, 200).unwrap();
    assert!(
        wait_for(|| client.probe_result().done),
        "a control round trip crosses the translated stream"
    );
    drop(client);
    host.join().unwrap().unwrap();
}

/// A `Start` that asks for probes only gets a session that serves every probe in full,
/// back to back, and shows no video: nothing was built to show.
#[test]
fn a_probe_only_start_serves_probes_without_a_pipeline() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (client, host) = synthetic_session(19787, Punktfunk1Source::Synthetic, |p| {
        punktfunk_core::client::ConnectParams {
            probe_only: true,
            ..p
        }
    });
    assert!(client.probe_only());
    // Two long rounds back to back: a streaming session would clamp neither and
    // refuse the second for ten seconds.
    for _ in 0..2 {
        client.request_probe(20_000, 600).unwrap();
        assert!(wait_for(|| client.probe_result().done), "the round reports");
        let r = client.probe_result();
        assert!(r.wire_packets_sent > 0, "served, not declined");
        assert!(
            r.elapsed_ms >= 300,
            "served in full, not as a 50 ms step: {}",
            r.elapsed_ms
        );
    }
    assert!(matches!(
        client.next_frame(std::time::Duration::from_millis(500)),
        Err(punktfunk_core::PunktfunkError::NoFrame)
    ));
    drop(client);
    host.join().unwrap().unwrap();
}

/// The whole check over a probe-only session: the ramp proves a ceiling, the clean
/// round runs under it, both shaped legs run back to back, and the host's facts arrive.
#[test]
fn the_network_check_runs_its_legs_over_a_probe_only_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::health::{self, LegShape};
    let source = Punktfunk1Source::SyntheticAbr(SynthAbrShape {
        content: Content::Steady { fill_pct: 100 },
        recovery: std::time::Duration::ZERO,
        answer: KeyframeAnswer::Idr,
        idr_pct: DEFAULT_IDR_PCT,
        bringup: std::time::Duration::from_secs(2),
        serve_ramp: true,
    });
    let (client, host) =
        synthetic_session(19788, source, |p| punktfunk_core::client::ConnectParams {
            probe_only: true,
            ..p
        });
    let r = health::health_check(&client, |_| {}).expect("the check reports");
    assert!(r.speed.clean.is_some(), "a ramp host gets a clean round");
    assert_eq!(
        r.legs.iter().map(|l| l.shape).collect::<Vec<_>>(),
        vec![LegShape::FrameBursts, LegShape::Capped]
    );
    for leg in &r.legs {
        assert!(
            leg.outcome.done && leg.outcome.wire_packets_sent > 0,
            "{leg:?}"
        );
    }
    assert!(r.host.sndbuf_kb > 0, "the host's facts arrived");
    assert!(r.client.rcvbuf_kb > 0, "the client read its own grant");
    drop(client);
    host.join().unwrap().unwrap();
}

/// Toward a host without a ramp the speed test is the single blast, and says nothing
/// about loss: there is no clean round to say it with.
#[test]
fn a_host_without_a_ramp_keeps_the_single_burst() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::health;
    let (client, host) = synthetic_session(19785, Punktfunk1Source::Synthetic, |p| p);
    assert_eq!(
        client.host_caps2() & punktfunk_core::quic::HOST_CAP2_RAMP,
        0,
        "the plain synthetic source serves no ramp"
    );
    let r = health::speed_test(&client, |_| {}).expect("the blast reports");
    assert!(r.clean.is_none(), "no ramp, no clean round");
    assert!(!r.wall);
    let blast = r.blast.expect("the blast's own reading stands");
    assert!(blast.done && blast.wire_packets_sent > 0);
    assert_eq!(r.ceiling_kbps, blast.throughput_kbps);
    drop(client);
    host.join().unwrap().unwrap();
}

/// Toward a host that serves the ramp, the ceiling is what the ramp proved and the clean
/// round runs at `health::clean_rate_kbps` of it, with its own loss and jitter.
#[test]
fn the_clean_round_runs_under_the_ceiling_over_a_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::health;
    let source = Punktfunk1Source::SyntheticAbr(SynthAbrShape {
        content: Content::Steady { fill_pct: 100 },
        recovery: std::time::Duration::ZERO,
        answer: KeyframeAnswer::Idr,
        idr_pct: DEFAULT_IDR_PCT,
        bringup: std::time::Duration::from_secs(2),
        serve_ramp: true,
    });
    let (client, host) = synthetic_session(19786, source, |p| p);
    assert_ne!(
        client.host_caps2() & punktfunk_core::quic::HOST_CAP2_RAMP,
        0
    );
    let mut polls = 0u32;
    let r = health::speed_test(&client, |_| polls += 1).expect("the round reports");
    let clean = r.clean.expect("a ramp host gets a clean round");
    assert!(r.ceiling_kbps > 0, "the ramp proved a rate");
    assert_eq!(clean.rate_kbps, health::clean_rate_kbps(r.ceiling_kbps));
    // The figure itself is not asserted: a loopback ramp proves gigabits, and at that
    // rate this process's own receive buffer drops — the round measures the path it is
    // given.
    assert!(clean.outcome.done && clean.outcome.wire_packets_sent > 0);
    assert!(clean.outcome.recv_packets > 0);
    assert!(r.blast.is_none());
    assert!(polls > 0, "the round reported its progress");
    drop(client);
    host.join().unwrap().unwrap();
}

/// Unpaired knock is parked; approve while waiting admits the same connection, no reconnect.
#[test]
fn delegated_approval_admits_after_knock() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;

    let store = crate::test_support::scratch().join("pf-approval-test.json");
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let np_host = np.clone();
    let host = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(serve(
            Punktfunk1Options {
                port: 19779,
                source: Punktfunk1Source::Synthetic,
                seconds: 0,
                frames: 25,
                max_sessions: 1,
                max_concurrent: 1,
                require_pairing: true,
                allow_pairing: false,
                pairing_pin: None,
                paired_store: None,
                idle_timeout: None,
                mdns: false,
                ipv6: Ipv6::Off,
            },
            crate::session_slots::pool(1),
            47995,
            np_host,
            test_profiles(),
            StatsRecorder::new(
                std::env::temp_dir().join(format!("pf-approval-stats-{}", std::process::id())),
            ),
            crate::identity::ephemeral().unwrap(),
            None,
            None,
        ))
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let expected_fp = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    // Approve while the client is still parked.
    let np_approve = np.clone();
    let expect_fp = expected_fp.clone();
    let approver = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let pend = loop {
            if let Some(p) = np_approve
                .pending()
                .into_iter()
                .find(|p| p.fingerprint == expect_fp)
            {
                break p;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the knock must register while the client is parked"
            );
            std::thread::sleep(std::time::Duration::from_millis(40));
        };
        assert!(
            pend.name.starts_with("device "),
            "no Hello name → fingerprint-derived label, got {:?}",
            pend.name
        );
        // Past the client's own 2 s dial timeout.
        std::thread::sleep(std::time::Duration::from_millis(2500));
        np_approve
            .approve_pending(pend.id, Some("Approved Device"), None)
            .unwrap()
            .paired()
            .expect("pending id must approve");
    });

    // One connect that parks until approved, then streams. The client hears the host's
    // `Pending` and waits past its own 2 s dial timeout for the verdict. No Hello name: assert
    // the fingerprint-derived label. TOFU: approval, not a PIN, authorizes this client.
    let told = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let told_hook = told.clone();
    let client = NativeClient::connect(ConnectParams {
        identity: Some((cert, key)),
        on_pending: Some(std::sync::Arc::new(move |_| {
            told_hook.store(true, std::sync::atomic::Ordering::SeqCst)
        })),
        ..ConnectParams::new("127.0.0.1", 19779, mode, std::time::Duration::from_secs(2))
    })
    .expect("approved mid-park → session admitted with no reconnect");
    approver.join().unwrap();
    assert!(
        told.load(std::sync::atomic::Ordering::SeqCst),
        "the client heard the host's Pending"
    );
    assert_eq!(
        client.mgmt_port(),
        47995,
        "the Welcome names the management port"
    );
    assert!(
        np.is_paired(&expected_fp),
        "approval must pin the knocking fingerprint"
    );
    assert_eq!(np.list()[0].name, "Approved Device");
    // Hook filters match `client.connected` by name, so it must carry the approval rename.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let connected_name = loop {
        let found = crate::events::bus()
            .subscribe(0)
            .catch_up
            .into_iter()
            .find_map(|e| match e.kind {
                crate::events::EventKind::ClientConnected { client }
                    if client.fingerprint.as_deref() == Some(expected_fp.as_str()) =>
                {
                    Some(client.name)
                }
                _ => None,
            });
        if let Some(name) = found {
            break name;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "client.connected must fire for the approved device"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    assert_eq!(connected_name, "Approved Device");
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// An access request parks like a knock and shows the code of its ML-DSA-87 certificate, and
/// approval answers it without a session. The next request is answered at once. A record named by
/// a P-256 certificate keeps that name: its device shows that code when it asks again.
#[test]
fn access_request_pairs_without_a_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{NativeClient, PqPin, PqTrust};
    use punktfunk_core::quic::endpoint;

    let store = crate::test_support::scratch().join("pf-access-test.json");
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let np_host = np.clone();
    // A request names the host as its advert does, by both certificates.
    let identity = crate::identity::ephemeral().unwrap();
    let host_pin = endpoint::fingerprint_of_pem(&identity.cert_pem).unwrap();
    let host_pq = endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem).unwrap();
    let host = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(serve(
            Punktfunk1Options {
                port: 19795,
                source: Punktfunk1Source::Synthetic,
                seconds: 0,
                frames: 25,
                max_sessions: 3,
                max_concurrent: 1,
                require_pairing: true,
                allow_pairing: false,
                pairing_pin: None,
                paired_store: None,
                idle_timeout: None,
                mdns: false,
                ipv6: Ipv6::Off,
            },
            crate::session_slots::pool(1),
            0,
            np_host,
            test_profiles(),
            StatsRecorder::new(
                std::env::temp_dir().join(format!("pf-access-stats-{}", std::process::id())),
            ),
            identity,
            None,
            None,
        ))
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let device = || {
        let (p256, pq) = (
            endpoint::generate_identity().unwrap(),
            endpoint::generate_identity_mldsa87().unwrap(),
        );
        let fps = [&p256.0, &pq.0].map(|c| endpoint::fingerprint_of_pem(c).unwrap());
        (p256, pq, fps)
    };
    let access = |expires_unix| crate::native_pairing::Access {
        grants: GRANT_ALL,
        expires_unix,
        until_disconnect: false,
    };
    // Approves the device's request once it is parked under `listed`.
    let approved = |listed: String| {
        let np = np.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let pend = loop {
                let pending = np.pending();
                if let Some(p) = pending.into_iter().find(|p| p.fingerprint == listed) {
                    break p;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the request must park"
                );
                std::thread::sleep(std::time::Duration::from_millis(40));
            };
            assert_eq!(pend.name, "Access Deck");
            // Longer than the host waits between two `Pending`.
            std::thread::sleep(std::time::Duration::from_millis(500));
            np.approve_pending(pend.id, None, Some(access(None)))
                .unwrap()
                .paired()
                .expect("pending id must approve");
        })
    };
    let ask = |p256: &(String, String), pq: &(String, String)| {
        let shown = std::cell::RefCell::new(Vec::new());
        let trust = PqTrust {
            identity: pq.clone(),
            host_pin: Some(PqPin::Pending(host_pq)),
        };
        let paired = NativeClient::request_access(
            "127.0.0.1",
            19795,
            (&p256.0, &p256.1),
            Some(&trust),
            host_pin,
            "Access Deck",
            std::time::Duration::from_secs(15),
            None,
            Some(&|code| shown.borrow_mut().push(code)),
        );
        (paired, shown.into_inner())
    };
    let code = |fp| vec![punktfunk_core::fp::device_code(&fp)];

    let (p256, pq, [_, pq_fp]) = device();
    let expected_fp = hex::encode(pq_fp);
    let approver = approved(expected_fp.clone());
    let (granted, shown) = ask(&p256, &pq);
    let granted = granted.expect("approval answers the parked request");
    approver.join().unwrap();
    assert_eq!(shown, code(pq_fp));
    assert_eq!(granted.host, host_pin);
    assert_eq!(granted.pq, Some(PqPin::Confirmed(host_pq)));
    assert!(np.is_paired(&expected_fp), "approval pairs the device");

    let started = std::time::Instant::now();
    let (again, shown) = ask(&p256, &pq);
    assert_eq!(again.expect("an approved device is answered"), granted);
    assert!(shown.is_empty(), "nobody is asked twice");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));

    // A device that moved to ML-DSA-87 on an earlier version, and whose access ran out.
    let (p256, pq, [name, pq_fp]) = device();
    let name_hex = hex::encode(name);
    let ran_out = access(Some(crate::clock::unix_secs() - 3600));
    np.add_with_access("Access Deck", &name_hex, Some(ran_out))
        .unwrap();
    assert!(np.hold_pin(&name, &pq_fp));
    let approver = approved(name_hex);
    let (granted, shown) = ask(&p256, &pq);
    granted.expect("the approval is the re-grant");
    approver.join().unwrap();
    assert_eq!(shown, code(name));

    // A session started after the answer would connect a moment later: give it the time.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let connected = crate::events::bus()
        .subscribe(0)
        .catch_up
        .into_iter()
        .any(|e| match e.kind {
            crate::events::EventKind::ClientConnected { client } => {
                client.fingerprint.as_deref() == Some(expected_fp.as_str())
            }
            _ => false,
        });
    assert!(!connected, "an access request never starts a session");
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// Right PIN pairs; paired identity gets a session; anonymous does not.
#[test]
fn pairing_ceremony_and_gate() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;

    let store = crate::test_support::scratch().join("punktfunk-paired-test.json");
    let paired_store = Some(store.clone());
    let host = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port: 19778,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            frames: 25,
            max_sessions: 4,
            max_concurrent: 1,
            require_pairing: true,
            allow_pairing: false,
            pairing_pin: Some("4321".into()),
            paired_store,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let timeout = std::time::Duration::from_secs(10);
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let identity = (cert.as_str(), key.as_str());
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    // 1: anonymous session on a pairing-required host → rejected.
    assert!(
        NativeClient::connect(ConnectParams::new("127.0.0.1", 19778, mode, timeout)).is_err(),
        "anonymous session must be rejected"
    );

    // 2: correct PIN → paired. The one online attempt consumes the window (step 4).
    let host_fp = NativeClient::pair(
        "127.0.0.1",
        19778,
        identity,
        None,
        "4321",
        "test-client",
        timeout,
    )
    .expect("pairing with the right PIN")
    .host;
    assert!(store.exists());

    // 3: paired identity gets a session, pinned to the ceremony fingerprint.
    let client = NativeClient::connect(ConnectParams {
        pin: Some(host_fp),
        identity: Some((cert.clone(), key.clone())),
        ..ConnectParams::new("127.0.0.1", 19778, mode, timeout)
    })
    .expect("paired session");
    assert_eq!(client.host_fingerprint, host_fp);
    // Welcome reports a concrete backend. Do not pin which: `PUNKTFUNK_GAMEPAD` may be set.
    assert_ne!(client.resolved_gamepad, GamepadPref::Auto);
    drop(client);

    // 4: single-use PIN — a second attempt (even correct) is rejected.
    std::thread::sleep(PAIRING_COOLDOWN + std::time::Duration::from_millis(200));
    assert!(
        NativeClient::pair(
            "127.0.0.1",
            19778,
            identity,
            None,
            "4321",
            "too-late",
            timeout
        )
        .is_err(),
        "the PIN window must be single-use (one online guess)"
    );

    host.join().unwrap().unwrap();
}

/// A host holds no IPv6 socket until its operator turns IPv6 on: `::1` on its port stays free.
#[test]
fn a_host_listens_on_ipv4_alone_by_default() {
    if std::net::UdpSocket::bind("[::1]:0").is_err() {
        eprintln!("skipped: no IPv6 loopback on this machine");
        return;
    }
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = crate::test_support::scratch().join("punktfunk-paired-ipv4-only.json");
    let paired_store = Some(store.clone());
    let spawned = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port: 19850,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            frames: 0,
            max_sessions: 1, // the pairing that ends it
            max_concurrent: 1,
            require_pairing: true,
            allow_pairing: false,
            pairing_pin: Some("4321".into()),
            paired_store,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    let host = up(19850, spawned);
    assert!(
        std::net::UdpSocket::bind("[::1]:19850").is_ok(),
        "the host bound IPv6 without being asked"
    );
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    punktfunk_core::client::NativeClient::pair(
        "127.0.0.1",
        19850,
        (&cert, &key),
        None,
        "4321",
        "v4",
        HANG,
    )
    .expect("pairing over IPv4");
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A host with IPv6 on serves both families on its port: a client pairs and streams over
/// `::1`, which only the IPv6 socket's media reaches, then streams over `127.0.0.1`.
#[test]
fn one_host_pairs_and_streams_over_ipv6_and_ipv4() {
    if std::net::UdpSocket::bind("[::1]:0").is_err() {
        eprintln!("skipped: no IPv6 loopback on this machine");
        return;
    }
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};

    let store = crate::test_support::scratch().join("punktfunk-paired-ipv6.json");
    let paired_store = Some(store.clone());
    let spawned = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port: 19800,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            frames: u32::MAX, // until each client leaves
            max_sessions: 3,  // the pairing, then one session per family
            max_concurrent: 1,
            require_pairing: true,
            allow_pairing: false,
            pairing_pin: Some("4321".into()),
            paired_store,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Private,
        })
    });
    let host = up(19800, spawned);
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let host_fp = NativeClient::pair(
        "::1",
        19800,
        (&cert, &key),
        None,
        "4321",
        "ipv6-client",
        HANG,
    )
    .expect("pairing over IPv6")
    .host;
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    for addr in ["::1", "127.0.0.1"] {
        let client = NativeClient::connect(ConnectParams {
            pin: Some(host_fp),
            identity: Some((cert.clone(), key.clone())),
            ..ConnectParams::new(addr, 19800, mode, HANG)
        })
        .unwrap_or_else(|e| panic!("session over {addr}: {e:?}"));
        client
            .next_frame(HANG)
            .unwrap_or_else(|e| panic!("video over {addr}: {e:?}"));
    }
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A stranger trying a PIN every second holds only the strict clock: an attempt from the home
/// network is still answered. Both planes charge through [`PairingClocks`].
#[test]
fn strict_attempts_leave_the_local_pairing_clock_free() {
    use crate::native_pairing::KnockSource;
    let clocks = PairingClocks::default();
    assert!(clocks.charge(KnockSource::Wan));
    assert!(
        !clocks.charge(KnockSource::Wan),
        "strict attempts share a clock"
    );
    assert!(
        clocks.charge(KnockSource::Lan),
        "a local attempt runs on its own"
    );
    assert!(!clocks.charge(KnockSource::Lan));
}

/// Controller-only passes pads only; View-only passes nothing. Classify is pinned in core.
#[test]
fn input_admission_matrix() {
    use punktfunk_core::quic::{GRANT_PRESET_CONTROLLER_ONLY, GRANT_PRESET_VIEW_ONLY};
    let admitted = |mask: u32, kind: InputKind| mask & classify(kind).bit() != 0;

    for kind in [
        InputKind::GamepadButton,
        InputKind::GamepadAxis,
        InputKind::GamepadState,
        InputKind::GamepadRemove,
        InputKind::GamepadArrival,
    ] {
        assert!(admitted(GRANT_PRESET_CONTROLLER_ONLY, kind), "{kind:?}");
        assert!(!admitted(GRANT_PRESET_VIEW_ONLY, kind), "{kind:?}");
    }
    for kind in [
        InputKind::KeyDown,
        InputKind::KeyUp,
        InputKind::MouseMove,
        InputKind::MouseMoveAbs,
        InputKind::MouseScroll,
        InputKind::Scroll,
        InputKind::TouchDown,
    ] {
        assert!(!admitted(GRANT_PRESET_CONTROLLER_ONLY, kind), "{kind:?}");
        assert!(!admitted(GRANT_PRESET_VIEW_ONLY, kind), "{kind:?}");
    }
    assert!(admitted(GRANT_ALL, InputKind::KeyDown));
}

/// Pairing-required synthetic host sharing `np` so the test can edit the store live.
/// Generous `frames`; the typed close cuts the stream.
fn spawn_access_host(
    port: u16,
    max_sessions: u32,
    np: Arc<NativePairing>,
) -> std::thread::JoinHandle<Result<()>> {
    spawn_profile_host(port, max_sessions, np, test_profiles())
}

/// [`spawn_access_host`] over the given profile store.
fn spawn_profile_host(
    port: u16,
    max_sessions: u32,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
) -> std::thread::JoinHandle<Result<()>> {
    let identity = crate::identity::ephemeral().unwrap();
    spawn_logged_host(port, max_sessions, np, profiles, None, None, identity)
}

/// [`spawn_profile_host`] with the keys of `identity`, whose every thread logs to `logs`, when
/// given, and which lets in the devices approved through `invites`.
fn spawn_logged_host(
    port: u16,
    max_sessions: u32,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
    logs: Option<tracing::Dispatch>,
    invites: Option<Arc<crate::invites::Invites>>,
    identity: crate::identity::NativeIdentity,
) -> std::thread::JoinHandle<Result<()>> {
    std::thread::spawn(move || {
        let on_each = logs.clone();
        let _logs = logs.map(|d| tracing::dispatcher::set_default(&d));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .on_thread_start(move || {
                if let Some(d) = &on_each {
                    // The guard lives as long as the runtime's thread.
                    std::mem::forget(tracing::dispatcher::set_default(d));
                }
            })
            .build()
            .unwrap();
        rt.block_on(serve(
            Punktfunk1Options {
                port,
                source: Punktfunk1Source::Synthetic,
                seconds: 0,
                frames: u32::MAX, // until the typed close or the client's leaving ends it
                max_sessions,
                max_concurrent: 1,
                require_pairing: true,
                allow_pairing: false,
                pairing_pin: None,
                paired_store: None,
                idle_timeout: None,
                mdns: false,
                ipv6: Ipv6::Off,
            },
            crate::session_slots::pool(1),
            0,
            np,
            profiles,
            StatsRecorder::new(
                std::env::temp_dir().join(format!("pf-access-stats-{port}-{}", std::process::id())),
            ),
            identity,
            None,
            invites,
        ))
    })
}

/// What the threads of a [`spawn_logged_host`] log, as text.
#[derive(Clone, Default)]
struct Lines(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Lines {
    /// The logger that writes here what is at `level` or above.
    fn logger(&self, level: tracing::Level) -> tracing::Dispatch {
        let writer = self.clone();
        tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        )
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Paired-store temp path; the shared-`np` hosts persist through it.
fn access_store_path(tag: &str) -> std::path::PathBuf {
    crate::test_support::scratch().join(format!("pf-access-{tag}.json"))
}

/// A raw client's connection, its control stream open and nothing said on it yet. The media
/// handle keeps the client's socket open.
type RawDial = (
    quinn::Connection,
    quinn::SendStream,
    punktfunk_core::quic::v2::io::FrameReader<quinn::RecvStream>,
    punktfunk_core::transport::shared::ClientMedia,
);

/// [`raw_dial`] then [`raw_hello`].
async fn raw_session(
    port: u16,
    identity: (&str, &str),
) -> (
    quinn::Connection,
    quinn::SendStream,
    punktfunk_core::quic::v2::io::FrameReader<quinn::RecvStream>,
    Welcome,
    punktfunk_core::transport::shared::ClientMedia,
) {
    raw_hello(raw_dial(port, identity).await, Default::default()).await
}

/// The QUIC handshake alone, and the media handle that keeps the client's socket open.
async fn raw_connect(
    port: u16,
    identity: (&str, &str),
) -> (
    quinn::Connection,
    punktfunk_core::transport::shared::ClientMedia,
) {
    use punktfunk_core::quic::v2::registry;
    let (ep, _observed) =
        endpoint::client_shared(None, Some(identity), &[registry::ALPN], LOOPBACK, false);
    let (ep, media) = ep.expect("client endpoint");
    let conn = ep
        .connect(format!("127.0.0.1:{port}").parse().unwrap(), "punktfunk")
        .expect("connect")
        .await
        .expect("QUIC handshake");
    (conn, media)
}

/// [`raw_connect`] and the control stream, up to the `ClientHello`.
async fn raw_dial(port: u16, identity: (&str, &str)) -> RawDial {
    use punktfunk_core::quic::v2::{io as v2io, registry};
    let (conn, media) = raw_connect(port, identity).await;
    let (mut send, recv) = conn.open_bi().await.expect("control stream");
    v2io::write_stream_type(&mut send, registry::STREAM_CONTROL)
        .await
        .expect("stream type");
    (conn, send, v2io::FrameReader::new(recv), media)
}

/// `ClientHello` with `features` → `ServerHello` → `Ready`, returning streams so a test can read
/// `AccessUpdate`s and the exact close code.
async fn raw_hello(
    (conn, mut send, mut recv, media): RawDial,
    features: punktfunk_core::quic::v2::features::FeatureSet,
) -> (
    quinn::Connection,
    quinn::SendStream,
    punktfunk_core::quic::v2::io::FrameReader<quinn::RecvStream>,
    Welcome,
    punktfunk_core::transport::shared::ClientMedia,
) {
    use punktfunk_core::quic::v2::hello::{Ready, ServerHello};
    use punktfunk_core::quic::v2::{io as v2io, msg};
    v2io::send(&mut send, &plain_hello(None, features))
        .await
        .expect("ClientHello");
    let welcome = loop {
        let (ty, body) = recv.read_frame().await.expect("ServerHello read");
        if ty != msg::Pending::TYPE {
            break msg::decode::<ServerHello>(ty, &body)
                .expect("ServerHello")
                .welcome;
        }
    };
    v2io::send(&mut send, &Ready {}).await.expect("Ready");
    (conn, send, recv, welcome, media)
}

/// A 720p60 `ClientHello` asking for `profile`, with `features`. It decodes H.264: what a test
/// source is served as, and all that a host without a hardware encoder offers.
pub(super) fn plain_hello(
    profile: Option<&str>,
    features: punktfunk_core::quic::v2::features::FeatureSet,
) -> ClientHello {
    let hello = Hello {
        mode: punktfunk_core::Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        },
        compositor: CompositorPref::Auto,
        gamepad: GamepadPref::Auto,
        bitrate_kbps: 0,
        name: Some("access-test".into()),
        launch: None,
        video_caps: 0,
        audio_channels: 2,
        video_codecs: punktfunk_core::quic::CODEC_H264,
        preferred_codec: punktfunk_core::quic::CodecPreference::None,
        display_hdr: None,
        client_caps: 0,
        max_shard_payload: 0,
        audio_rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
        audio_bits: punktfunk_core::audio::pcm::BITS_16,
        audio_layout: 0,
        video_fit: 0,
        audio_bitstreams: 0,
    };
    ClientHello {
        rollover: None,
        vr: None,
        stamp_error_us: None,
        take_over: false,
        hello,
        client_label: None,
        abr_features: 0,
        preset: None,
        link: Default::default(),
        probe_only: false,
        pyrowave_bpp_x100: 0,
        slices: 0,
        resume: None,
        suites: Vec::new(),
        features,
        profile: profile.map(Into::into),
        access_only: false,
        screens: Vec::new(),
        view: None,
        screen_wish: None,
        display_mm: None,
        monitor_mm: None,
        platform: None,
    }
}

/// Application close code. Panics on a transport-level end — these tests expect a host close.
async fn closed_app_code(conn: &quinn::Connection) -> u32 {
    match conn.closed().await {
        quinn::ConnectionError::ApplicationClosed(ac) => {
            u32::try_from(u64::from(ac.error_code)).expect("close code fits u32")
        }
        other => panic!("expected an application close, got {other:?}"),
    }
}

/// A client from before `punktfunk/2` hears the wire-version code on its first dial. While the
/// host admits P-256 it pairs by PIN over `pkf1`, and hears that code on any other dial there.
#[test]
fn a_pkf1_client_pairs_and_is_told_to_update() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::{endpoint, pake, PairChallenge, PairProof, PairResult};

    let store = access_store_path("pkf1-pair");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.admit_p256(true);
    let pin = np.arm(std::time::Duration::from_secs(60));
    let host = up(19784, spawn_access_host(19784, 3, np.clone()));
    let (cert, key) = endpoint::generate_identity().unwrap();
    let client_fp = endpoint::fingerprint_of_pem(&cert).unwrap();
    let addr: std::net::SocketAddr = "127.0.0.1:19784".parse().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (ep, observed) = endpoint::client_pinned_offering(
            None,
            Some((cert.as_str(), key.as_str())),
            &[endpoint::QUIC_ALPN],
            LOOPBACK,
        );
        let ep = ep.expect("client endpoint");

        // The PIN ceremony in `punktfunk/1`'s framing, as such a client runs it.
        let conn = ep.connect(addr, "punktfunk").unwrap().await.unwrap();
        let host_fp = observed.lock().unwrap().expect("the host's certificate");
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let (spake, spake_a) = pake::start(true, &pin, &client_fp, &host_fp);
        let req = PairRequest {
            name: "older client".into(),
            spake_a,
            device_key: Vec::new(),
            rollover: None,
            device_sig: Vec::new(),
        };
        pkf1::write(&mut send, &req.encode_pkf1()).await.unwrap();
        let challenge = PairChallenge::decode_pkf1(&pkf1::read(&mut recv).await.unwrap()).unwrap();
        let confirms = spake.finish(&challenge.spake_b).unwrap();
        assert!(pake::verify(&confirms.host, &challenge.confirm));
        let proof = PairProof {
            confirm: confirms.client,
        };
        pkf1::write(&mut send, &proof.encode_pkf1()).await.unwrap();
        let result = PairResult::decode_pkf1(&pkf1::read(&mut recv).await.unwrap()).unwrap();
        assert!(result.ok, "the pairing completes");
        conn.close(0u32.into(), b"pair done");

        // Its session dial is told to update. A v1 Hello opens with `PKF1`.
        let conn = ep.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        pkf1::write(&mut send, b"PKF1\x01\x00\x00\x00")
            .await
            .unwrap();
        let code = tokio::time::timeout(std::time::Duration::from_secs(5), closed_app_code(&conn))
            .await
            .expect("the host closes the dial");
        assert_eq!(code, punktfunk_core::reject::WIRE_VERSION_CLOSE_CODE);

        np.admit_p256(false);
        let conn = ep.connect(addr, "punktfunk").unwrap().await.unwrap();
        let code = tokio::time::timeout(std::time::Duration::from_secs(5), closed_app_code(&conn))
            .await
            .expect("the host closes the dial before it reads anything");
        assert_eq!(code, punktfunk_core::reject::WIRE_VERSION_CLOSE_CODE);
    });
    assert!(
        std::fs::read_to_string(&store).is_ok_and(|s| s.contains("older client")),
        "the paired device is stored"
    );
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// Short expiry: Welcome advertises grants + remaining; deadline closes typed
/// (`ACCESS_EXPIRED_CLOSE_CODE`).
#[test]
fn access_expiry_advertises_and_closes_typed() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("expiry");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    let host = up(19782, spawn_access_host(19782, 1, np.clone()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // Granted once the connection is up, so the 4 s are the session's: only the hello
        // is left to cross before the pairing gate reads the grant. A hello that reaches the
        // gate after expiry is parked as an unpaired knock.
        let dial = raw_dial(19782, (cert.as_str(), key.as_str())).await;
        np.add_with_access(
            "Evening Guest",
            &fp_hex,
            Some(crate::native_pairing::Access {
                grants: GRANT_ALL,
                expires_unix: Some(crate::clock::unix_secs() + 4),
                until_disconnect: false,
            }),
        )
        .unwrap();
        let (conn, _send, _recv, welcome, _media) = raw_hello(dial, Default::default()).await;
        assert_eq!(welcome.grants, GRANT_ALL, "the Welcome advertises the mask");
        assert!(
            (1..=4).contains(&welcome.expires_in_secs),
            "a 4 s grant must advertise 1–4 remaining secs, got {}",
            welcome.expires_in_secs
        );
        let code = tokio::time::timeout(HANG, closed_app_code(&conn))
            .await
            .expect("the deadline task must close the session");
        assert_eq!(
            code,
            punktfunk_core::reject::ACCESS_EXPIRED_CLOSE_CODE,
            "expiry must close with the typed code"
        );
    });
    // The row survives expiry — only authorization ends.
    assert!(np.is_paired(&fp_hex));
    assert_eq!(np.effective(&fp_hex, crate::clock::unix_secs()), None);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// Mid-session grant edit → `AccessUpdate`; T−1 m warning fires; "expire now" typed-closes.
#[test]
fn access_edit_pushes_updates_and_expire_now_closes() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("edit");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add("Edited Device", &fp_hex).unwrap();
    let host = up(19783, spawn_access_host(19783, 1, np.clone()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (conn, _send, mut recv, welcome, _media) =
            raw_session(19783, (cert.as_str(), key.as_str())).await;
        assert_eq!(welcome.grants, GRANT_ALL);
        assert_eq!(welcome.expires_in_secs, 0, "permanent access advertises 0");
        assert_eq!(
            welcome.mgmt_port, 0,
            "a host with no management API names no port"
        );
        // The control task opens with the session's first config.
        let (ty, body) = tokio::time::timeout(HANG, recv.read_frame())
            .await
            .expect("the first StreamConfig owed")
            .expect("control stream open");
        punktfunk_core::quic::v2::msg::decode::<punktfunk_core::quic::v2::msg::StreamConfig>(
            ty, &body,
        )
        .expect("a StreamConfig");

        // Controller-only, 62 s out (inside T−5 m, outside T−1 m): one warning, ~2 s later.
        let now = crate::clock::unix_secs();
        np.set_access(
            &fp_hex,
            crate::native_pairing::Access {
                grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
                expires_unix: Some(now + 62),
                until_disconnect: false,
            },
        )
        .unwrap()
        .then_some(())
        .expect("the fingerprint is paired");

        // Update 1: the edit itself (new mask + remaining).
        let (ty, body) = tokio::time::timeout(HANG, recv.read_frame())
            .await
            .expect("edit AccessUpdate owed")
            .expect("control stream open");
        let u = punktfunk_core::quic::v2::msg::decode::<AccessUpdate>(ty, &body)
            .expect("an AccessUpdate");
        assert_eq!(u.grants, punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY);
        // The host stamped it between the edit and this read, on the clock both read.
        let left = now + 62 - crate::clock::unix_secs();
        assert!(
            (left..=62).contains(&i64::from(u.remaining_secs)),
            "remaining should track the fresh deadline, got {} of {left}..=62",
            u.remaining_secs
        );

        // Update 2: T−1 m warning, fired as the threshold is crossed live.
        let (ty, body) = tokio::time::timeout(HANG, recv.read_frame())
            .await
            .expect("T-1m warning owed")
            .expect("control stream open");
        let u = punktfunk_core::quic::v2::msg::decode::<AccessUpdate>(ty, &body)
            .expect("an AccessUpdate");
        assert!(
            u.remaining_secs <= 60,
            "the warning carries the crossed threshold, got {}",
            u.remaining_secs
        );

        // Expire now: deadline in the past → typed close, no phantom update.
        np.set_access(
            &fp_hex,
            crate::native_pairing::Access {
                grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
                expires_unix: Some(crate::clock::unix_secs() - 1),
                until_disconnect: false,
            },
        )
        .unwrap();
        let code = tokio::time::timeout(HANG, closed_app_code(&conn))
            .await
            .expect("expire-now must close the session");
        assert_eq!(code, punktfunk_core::reject::ACCESS_EXPIRED_CLOSE_CODE);
    });
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// Launch without the grant: typed `LAUNCH_NOT_PERMITTED_CLOSE_CODE` before handshake. Same
/// device without launch is admitted.
#[test]
fn launch_refused_without_grant_but_session_admitted() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("launch");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access(
        "Guest Pad",
        &fp_hex,
        Some(crate::native_pairing::Access {
            grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
            expires_unix: None,
            until_disconnect: false,
        }),
    )
    .unwrap();
    // max_sessions counts accepted connections; the refused launch connect is one too.
    let host = spawn_access_host(19784, 2, np.clone());
    std::thread::sleep(std::time::Duration::from_millis(500));
    let timeout = std::time::Duration::from_secs(10);
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    // 1: launch without LAUNCH → typed pre-handshake refusal (`NativeClient` has no Debug).
    let refused = NativeClient::connect(ConnectParams {
        launch: Some("steam:570".into()),
        name: Some("Guest Pad".into()),
        identity: Some((cert.clone(), key.clone())),
        ..ConnectParams::new("127.0.0.1", 19784, mode, timeout)
    });
    match refused {
        Ok(_) => panic!("a launch without the grant must be refused"),
        Err(punktfunk_core::PunktfunkError::Rejected(r, _)) => assert_eq!(
            r,
            punktfunk_core::reject::RejectReason::LaunchNotPermitted,
            "the refusal must carry the typed launch reason"
        ),
        Err(other) => panic!("expected a typed rejection, got {other:?}"),
    }

    // 2: same device without a launch is admitted.
    let client = NativeClient::connect(ConnectParams {
        name: Some("Guest Pad".into()),
        identity: Some((cert, key)),
        ..ConnectParams::new("127.0.0.1", 19784, mode, timeout)
    })
    .expect("controller-only session without a launch must be admitted");
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// The record named `name`, once the device showed its ML-DSA-87 certificate and the host
/// made that the record's pin. The connect that offered the pin shows the certificate on a
/// dial of its own, which may land after the connect returns.
fn moved_record(np: &NativePairing, name: &str) -> crate::native_pairing::PairedClient {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let record = np.list().into_iter().find(|c| c.fingerprint == name);
        match record {
            Some(c) if c.pin.is_some() => return c,
            _ => assert!(
                std::time::Instant::now() < deadline,
                "the device must move to its ML-DSA-87 certificate"
            ),
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The offer of the pin of `pq` that an app of 0.49 makes on its P-256 certificate `p256`.
fn rollover_offer(
    p256: &(String, String),
    pq: &(String, String),
) -> punktfunk_core::quic::v2::hello::RolloverOffer {
    let name = endpoint::fingerprint_of_pem(&p256.0).unwrap();
    let (cert, sig) = punktfunk_core::tls::sign_device_rollover((&pq.0, &pq.1), &name).unwrap();
    let pin = endpoint::fingerprint_of_pem(&pq.0).unwrap();
    punktfunk_core::quic::v2::hello::RolloverOffer { pin, cert, sig }
}

/// An access-only dial of an app of 0.49 as `id`, with `offer`: the pin of the host's
/// `Rollover`, on which the app hangs up, else the host's close code.
fn old_app_asks(
    port: u16,
    id: &(String, String),
    offer: Option<punktfunk_core::quic::v2::hello::RolloverOffer>,
) -> (Option<[u8; 32]>, u32) {
    use punktfunk_core::quic::v2::{io as v2io, msg, registry};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (conn, _media) = raw_connect(port, (&id.0, &id.1)).await;
        let mut hello = plain_hello(None, Default::default());
        hello.access_only = true;
        hello.rollover = offer;
        // A host that refuses the certificate closes before it reads: any step may meet that.
        let told = async {
            let (mut send, recv) = conn.open_bi().await.ok()?;
            let control = registry::STREAM_CONTROL;
            v2io::write_stream_type(&mut send, control).await.ok()?;
            v2io::send(&mut send, &hello).await.ok()?;
            let mut recv = v2io::FrameReader::new(recv);
            while let Ok(Ok((ty, body))) = tokio::time::timeout(HANG, recv.read_frame()).await {
                if ty == msg::Rollover::TYPE {
                    return Some(msg::decode::<msg::Rollover>(ty, &body).unwrap().pin);
                }
            }
            None
        };
        let Some(pin) = told.await else {
            return (None, closed_app_code(&conn).await);
        };
        conn.close(0u32.into(), b"moved");
        (Some(pin), 0)
    })
}

/// An app of 0.49 moves a paired device to its ML-DSA-87 certificate: its P-256 dial offers the
/// pin, the host answers with its own, and the next dial shows the host the certificate. From
/// then the P-256 certificate is told to update, and one that offers the pin the record moved to
/// is sent to ML-DSA-87. An app of 1.0.0 connects on the pin the older one saved, and the host
/// keeps its P-256 name.
#[test]
fn a_device_pin_rolls_over_to_ml_dsa_87() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient, PqPin, PqTrust};
    use punktfunk_core::reject::{RejectReason, ACCESS_GRANTED_CLOSE_CODE};
    const PORT: u16 = 19816;

    let store = access_store_path("rollover");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let p256 = endpoint::generate_identity().unwrap();
    let pq = endpoint::generate_identity_mldsa87().unwrap();
    let name = hex::encode(endpoint::fingerprint_of_pem(&p256.0).unwrap());
    let pq_fp = endpoint::fingerprint_of_pem(&pq.0).unwrap();
    np.add_with_access("Desk", &name, None).unwrap();
    np.admit_p256(true);
    let identity = crate::identity::ephemeral().unwrap();
    let host_name = endpoint::fingerprint_of_pem(&identity.cert_pem).unwrap();
    // Completed handshakes: 2 + 1 + 1 + 1 + 2 + 3. A connect that wants another certificate than
    // the host shows completes none.
    let host = spawn_logged_host(PORT, 10, np.clone(), test_profiles(), None, None, identity);
    let host = up(PORT, host);
    let offer = Some(rollover_offer(&p256, &pq));

    // 1: the offer is held and answered, and the certificate makes it the record's pin.
    let (told, _) = old_app_asks(PORT, &p256, offer.clone());
    let host_pq = told.expect("the host answers the offer");
    assert_ne!(host_pq, host_name);
    let shows = old_app_asks(PORT, &pq, None);
    assert_eq!(shows, (None, ACCESS_GRANTED_CLOSE_CODE));
    let record = moved_record(&np, &name);
    assert_eq!(record.pin, Some(hex::encode(pq_fp)));
    assert_eq!(record.next_pin, None);

    // 2: the P-256 certificate admits nothing now; a build that offers none is told to update.
    let update = RejectReason::WireVersionMismatch.close_code();
    assert_eq!(old_app_asks(PORT, &p256, None), (None, update));

    // One whose ML-DSA-87 key is not the one the record moved to pairs again.
    let other = endpoint::generate_identity_mldsa87().unwrap();
    let other = Some(rollover_offer(&p256, &other));
    let again = RejectReason::PairAgain.close_code();
    assert_eq!(old_app_asks(PORT, &p256, other), (None, again));

    // 3: a device that lost the host's pin offers its own again, and gets the host's.
    assert_eq!(
        old_app_asks(PORT, &p256, offer.clone()).0,
        Some(host_pq),
        "the offered pin heals the dial"
    );

    // 4: an app of 1.0.0 runs on the saved pin, whether a connect confirmed it or not. The host
    // keeps the name it was saved under.
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let dial = |host_pin: Option<PqPin>| {
        NativeClient::connect(ConnectParams {
            pin: Some(host_name),
            identity: Some(p256.clone()),
            pq: Some(PqTrust {
                identity: pq.clone(),
                host_pin,
            }),
            ..ConnectParams::new("127.0.0.1", PORT, mode, HANG)
        })
    };
    for (held, learned) in [
        (PqPin::Confirmed(host_pq), None),
        (PqPin::Pending(host_pq), Some(PqPin::Confirmed(host_pq))),
    ] {
        let client = dial(Some(held)).expect("the saved pin dials");
        assert_eq!(client.host_fingerprint, host_name);
        assert_eq!(client.pq_pin, learned);
        drop(client);
    }
    // Without a pin the host is one that moved on without this device.
    let refused = |held| match dial(held).map(|_| ()) {
        Err(punktfunk_core::PunktfunkError::Rejected(reason, _)) => reason,
        other => panic!("expected a typed refusal, got {other:?}"),
    };
    assert_eq!(refused(None), RejectReason::PairAgain);

    // 5: a host that started the record over no longer knows the ML-DSA-87 certificate. It sends
    // the older app back to P-256, which moves the device again. The newer one never shows that
    // certificate: with a pin this host confirmed before, it says to pair again.
    np.add_with_access("Desk", &name, None).unwrap();
    let reason = refused(Some(PqPin::Confirmed(host_pq)));
    assert_eq!(reason, RejectReason::PairAgain);
    let not_armed = RejectReason::PairingNotArmed.close_code();
    assert_eq!(old_app_asks(PORT, &pq, None), (None, not_armed));
    assert_eq!(old_app_asks(PORT, &p256, offer).0, Some(host_pq));
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// A device the host has never seen knocks from an app of 0.49, for a session or for access
/// alone, and offers its ML-DSA-87 pin. The approval admits that dial, whose answer names the
/// host's pin, and the device's next dial moves it to ML-DSA-87.
#[test]
fn an_approved_knock_leaves_the_device_on_ml_dsa_87() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::v2::hello::ServerHello;
    use punktfunk_core::quic::v2::{io as v2io, msg};
    use punktfunk_core::reject::ACCESS_GRANTED_CLOSE_CODE;
    const PORT: u16 = 19817;

    let store = access_store_path("knock-rollover");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.admit_p256(true);
    let identity = crate::identity::ephemeral().unwrap();
    let host_pq = endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem).unwrap();
    // Completed handshakes: each knock, and the dial that shows the certificate.
    let host = spawn_logged_host(PORT, 4, np.clone(), test_profiles(), None, None, identity);
    let host = up(PORT, host);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for access_only in [false, true] {
        let p256 = endpoint::generate_identity().unwrap();
        let pq = endpoint::generate_identity_mldsa87().unwrap();
        let name = hex::encode(endpoint::fingerprint_of_pem(&p256.0).unwrap());
        let told = rt.block_on(async {
            let (conn, mut send, mut recv, _media) = raw_dial(PORT, (&p256.0, &p256.1)).await;
            let mut hello = plain_hello(None, Default::default());
            hello.access_only = access_only;
            hello.rollover = Some(rollover_offer(&p256, &pq));
            v2io::send(&mut send, &hello).await.expect("ClientHello");
            let told = loop {
                let heard = tokio::time::timeout(HANG, recv.read_frame()).await;
                let (ty, body) = heard.expect("the host answers").expect("an open stream");
                match ty {
                    msg::Pending::TYPE => {
                        let listed = msg::decode::<msg::Pending>(ty, &body).unwrap().device;
                        assert_eq!(listed.map(hex::encode).as_ref(), Some(&name));
                        let parked = np.pending().into_iter().find(|p| p.fingerprint == name);
                        // The approval may cross with one more `Pending`.
                        if let Some(p) = parked {
                            let approved = np.approve_pending(p.id, Some("Desk"), None);
                            approved.unwrap().paired().expect("the knock approves");
                        }
                    }
                    msg::Rollover::TYPE => {
                        break msg::decode::<msg::Rollover>(ty, &body).unwrap().pin
                    }
                    _ => {
                        let answer = msg::decode::<ServerHello>(ty, &body).expect("an answer");
                        break answer.rollover.expect("the host answers the offer");
                    }
                }
            };
            conn.close(0u32.into(), b"done");
            told
        });
        assert_eq!(told, host_pq);
        let shows = old_app_asks(PORT, &pq, None);
        assert_eq!(shows, (None, ACCESS_GRANTED_CLOSE_CODE));
        let pin = endpoint::fingerprint_of_pem(&pq.0).unwrap();
        assert_eq!(moved_record(&np, &name).pin, Some(hex::encode(pin)));
    }
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// An approval that comes after the device left still holds the pin its knock offered, so the
/// host knows the device by its ML-DSA-87 certificate before any stream. An offer its key did not
/// sign is not held.
#[test]
fn an_approval_after_the_device_left_holds_the_offered_pin() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::quic::v2::{io as v2io, registry::MSG_PENDING};

    let store = access_store_path("late-approval");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.admit_p256(true);
    let host = up(19878, spawn_access_host(19878, 2, np.clone()));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for signed in [true, false] {
        let p256 = endpoint::generate_identity().unwrap();
        let pq = endpoint::generate_identity_mldsa87().unwrap();
        let name = endpoint::fingerprint_of_pem(&p256.0).unwrap();
        let pin = endpoint::fingerprint_of_pem(&pq.0).unwrap();
        let mut offer = rollover_offer(&p256, &pq);
        if !signed {
            offer.sig.clear();
        }
        rt.block_on(async {
            let (conn, mut send, mut recv, _media) =
                raw_dial(19878, (p256.0.as_str(), p256.1.as_str())).await;
            let mut hello = plain_hello(None, Default::default());
            hello.rollover = Some(offer);
            v2io::send(&mut send, &hello).await.expect("ClientHello");
            let heard = tokio::time::timeout(HANG, recv.read_frame()).await;
            assert_eq!(heard.unwrap().unwrap().0, MSG_PENDING);
            conn.close(0u32.into(), b"gave up");
        });
        let (name, pin) = (hex::encode(name), hex::encode(pin));
        let knock = np.pending().into_iter().find(|p| p.fingerprint == name);
        let approved = np.approve_pending(knock.expect("the knock stays listed").id, None, None);
        let record = approved.unwrap().paired().expect("the knock approves");
        assert_eq!(record.next_pin, signed.then(|| pin.clone()));
        let known_as = np.device_hex(&pin, None).unwrap();
        assert_eq!(known_as, if signed { name } else { pin });
    }
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// A PIN pairing of an app of 0.49 holds no offered pin: the result names the host's pin under
/// `prove`, never `rollover`. The device offers again, with proof, on a dial for access, which
/// moves it to its ML-DSA-87 certificate.
#[test]
fn a_pin_pairing_holds_no_offered_pin() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::v2::{io as v2io, msg::decode};
    use punktfunk_core::quic::{endpoint, pake, PairChallenge, PairProof, PairRequest, PairResult};

    let store = access_store_path("pair-holds-none");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.admit_p256(true);
    let host = up(19877, spawn_access_host(19877, 3, np.clone()));
    let pin = np.arm(std::time::Duration::from_secs(60));
    let p256 = endpoint::generate_identity().unwrap();
    let pq = endpoint::generate_identity_mldsa87().unwrap();
    let client_fp = endpoint::fingerprint_of_pem(&p256.0).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = rt.block_on(async {
        let (conn, mut send, mut recv, _media) =
            raw_dial(19877, (p256.0.as_str(), p256.1.as_str())).await;
        let host_fp = endpoint::peer_fingerprint(&conn).expect("the host's certificate");
        let (spake, spake_a) = pake::start(true, &pin, &client_fp, &host_fp);
        let req = PairRequest {
            name: "Deck".into(),
            spake_a,
            device_key: Vec::new(),
            rollover: Some(endpoint::fingerprint_of_pem(&pq.0).unwrap()),
            device_sig: Vec::new(),
        };
        v2io::send(&mut send, &req).await.unwrap();
        let (ty, body) = recv.read_frame().await.unwrap();
        let challenge = decode::<PairChallenge>(ty, &body).unwrap();
        let confirms = spake.finish(&challenge.spake_b).unwrap();
        let proof = PairProof {
            confirm: confirms.client,
        };
        v2io::send(&mut send, &proof).await.unwrap();
        let (ty, body) = recv.read_frame().await.unwrap();
        conn.close(0u32.into(), b"pair done");
        decode::<PairResult>(ty, &body).unwrap()
    });
    assert!(result.ok, "the right PIN pairs");
    assert_eq!(
        result.rollover, None,
        "an older client would confirm a pin nobody holds"
    );
    let host_pq = result
        .prove
        .expect("the device is asked to prove its offer");
    let record = np
        .list()
        .into_iter()
        .find(|c| c.fingerprint == hex::encode(client_fp));
    assert_eq!(
        record.expect("the ceremony files the device").next_pin,
        None
    );
    let offer = Some(rollover_offer(&p256, &pq));
    assert_eq!(old_app_asks(19877, &p256, offer).0, Some(host_pq));
    old_app_asks(19877, &pq, None);
    moved_record(&np, &hex::encode(client_fp));
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// An offered pin is held only with its key's signature naming the device that offers it. A
/// paired device can't squat another device's pin, bare or signed by a key of its own.
#[test]
fn an_unproven_offer_is_not_held() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::quic::v2::hello::RolloverOffer;
    use punktfunk_core::quic::v2::{io as v2io, msg::Rollover};

    let store = access_store_path("squat");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    np.admit_p256(true);
    let squatter = endpoint::generate_identity().unwrap();
    let name = endpoint::fingerprint_of_pem(&squatter.0).unwrap();
    np.add_with_access("Squatter", &hex::encode(name), None)
        .unwrap();
    let victim = endpoint::generate_identity_mldsa87().unwrap();
    let pin = endpoint::fingerprint_of_pem(&victim.0).unwrap();
    let own = endpoint::generate_identity_mldsa87().unwrap();
    let (cert, sig) = punktfunk_core::tls::sign_device_rollover((&own.0, &own.1), &name).unwrap();
    let offers = [
        RolloverOffer {
            pin,
            ..RolloverOffer::default()
        },
        RolloverOffer { pin, cert, sig },
    ];
    let host = up(19876, spawn_access_host(19876, 2, np.clone()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for offer in offers {
            let (conn, mut send, mut recv, _media) =
                raw_dial(19876, (squatter.0.as_str(), squatter.1.as_str())).await;
            let mut hello = plain_hello(None, Default::default());
            hello.access_only = true;
            hello.rollover = Some(offer);
            v2io::send(&mut send, &hello).await.expect("ClientHello");
            // A held offer is answered with `Rollover`; an access-only dial otherwise ends.
            while let Ok(Ok((ty, _))) = tokio::time::timeout(HANG, recv.read_frame()).await {
                assert_ne!(ty, Rollover::TYPE, "an unproven offer must not be held");
            }
            conn.close(0u32.into(), b"done");
        }
    });
    let record = np
        .list()
        .into_iter()
        .find(|c| c.fingerprint == hex::encode(name));
    assert_eq!(record.expect("the squatter stays paired").next_pin, None);
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// A PIN pairing runs on the ML-DSA-87 certificate alone: it names the record by that certificate
/// and the host by its P-256 one. Pairing again ends the same way.
#[test]
fn a_pin_pairing_names_the_device_by_its_ml_dsa_87_certificate() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient, PqPin, PqTrust};
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("pair-ml-dsa");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let p256 = endpoint::generate_identity().unwrap();
    let pq = endpoint::generate_identity_mldsa87().unwrap();
    let pq_fp = hex::encode(endpoint::fingerprint_of_pem(&pq.0).unwrap());
    let identity = crate::identity::ephemeral().unwrap();
    let host_name = endpoint::fingerprint_of_pem(&identity.cert_pem).unwrap();
    // Completed handshakes: two ceremonies, then one session.
    let host = spawn_logged_host(19862, 3, np.clone(), test_profiles(), None, None, identity);
    let host = up(19862, host);
    let timeout = std::time::Duration::from_secs(10);
    let pair = |pin: &str| {
        NativeClient::pair(
            "127.0.0.1",
            19862,
            (&p256.0, &p256.1),
            Some((&pq.0, &pq.1)),
            pin,
            "Deck",
            timeout,
        )
    };
    let named = |np: &NativePairing| {
        let records = np.list().into_iter();
        records.map(|c| (c.fingerprint, c.pin)).collect::<Vec<_>>()
    };

    let paired = pair(&np.arm(std::time::Duration::from_secs(60))).expect("the right PIN pairs");
    assert!(matches!(paired.pq, Some(PqPin::Confirmed(_))));
    assert_eq!(paired.host, host_name);
    assert_eq!(named(&np), [(pq_fp.clone(), None)]);

    std::thread::sleep(PAIRING_COOLDOWN + std::time::Duration::from_millis(200));
    let again = pair(&np.arm(std::time::Duration::from_secs(60))).expect("a re-pair pairs");
    assert_eq!(again, paired);
    assert_eq!(named(&np), [(pq_fp, None)]);

    // What the ceremony returned is what a connect dials with.
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(ConnectParams {
        pin: Some(paired.host),
        identity: Some(p256.clone()),
        pq: Some(PqTrust {
            identity: pq.clone(),
            host_pin: paired.pq,
        }),
        ..ConnectParams::new("127.0.0.1", 19862, mode, timeout)
    })
    .expect("the paired device streams on ML-DSA-87");
    assert_eq!(client.host_fingerprint, paired.host);
    assert_eq!(client.pq_pin, None);
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A P-256 client certificate is closed before anything is read, with the code every client
/// since v0.12.0 words as "update". The certificate the device moved to, on a host that still
/// admitted P-256, is admitted.
#[test]
fn a_refused_p256_client_certificate_is_told_to_update() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient, PqPin, PqTrust};
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::reject::RejectReason;

    let store = access_store_path("refuse-p256");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let p256 = endpoint::generate_identity().unwrap();
    let pq = endpoint::generate_identity_mldsa87().unwrap();
    let name = hex::encode(endpoint::fingerprint_of_pem(&p256.0).unwrap());
    np.add_with_access("Desk", &name, None).unwrap();
    np.admit_p256(true);
    // Completed handshakes: the P-256 dial and the one that shows the ML-DSA-87 certificate,
    // the refused dial, the ML-DSA-87 dial.
    let identity = crate::identity::ephemeral().unwrap();
    let host_name = endpoint::fingerprint_of_pem(&identity.cert_pem).unwrap();
    let host = spawn_logged_host(19823, 4, np.clone(), test_profiles(), None, None, identity);
    let host = up(19823, host);
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let dial = |pin: Option<[u8; 32]>, host_pin: Option<Option<PqPin>>| {
        NativeClient::connect(ConnectParams {
            pin,
            identity: Some(p256.clone()),
            pq: host_pin.map(|host_pin| PqTrust {
                identity: pq.clone(),
                host_pin,
            }),
            ..ConnectParams::new("127.0.0.1", 19823, mode, std::time::Duration::from_secs(10))
        })
    };

    // Before the switch a P-256 dial learns the host's ML-DSA-87 pin, and the device moves to it.
    let (told, _) = old_app_asks(19823, &p256, Some(rollover_offer(&p256, &pq)));
    let host_pq = told.expect("the host answers the offer");
    old_app_asks(19823, &pq, None);
    moved_record(&np, &name);

    np.admit_p256(false);
    match dial(Some(host_name), None) {
        Ok(_) => panic!("a P-256 client certificate must be refused"),
        Err(punktfunk_core::PunktfunkError::Rejected(r, _)) => {
            assert_eq!(r, RejectReason::WireVersionMismatch)
        }
        Err(other) => panic!("expected a typed refusal, got {other:?}"),
    }
    assert_eq!(crate::events::refusals(&name), 1, "the owner hears of it");
    let moved = dial(Some(host_name), Some(Some(PqPin::Confirmed(host_pq))))
        .expect("the ML-DSA-87 certificate is admitted");
    drop(moved);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A new device pairs by PIN on its ML-DSA-87 certificate alone and learns the host's name from
/// the result, a new device knocks on it and is approved, and both records are named by that
/// certificate. A record approved after its device left learns
/// the algorithm on the device's next connect. A device that never moved off P-256 is told
/// to pair again. An app of 0.49 that the host no longer knows is not parked: it would show the
/// code of its P-256 certificate. It dials that one next, and tells its user to pair again.
#[test]
fn a_new_device_pairs_on_ml_dsa_87() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient, PqPin, PqTrust};
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::reject::RejectReason;

    let store = access_store_path("pair-p256-refused");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let identities = || {
        let p256 = endpoint::generate_identity().unwrap();
        let pq = endpoint::generate_identity_mldsa87().unwrap();
        let pq_fp = endpoint::fingerprint_of_pem(&pq.0).unwrap();
        (p256, pq, hex::encode(pq_fp))
    };
    let record = |np: &NativePairing, name: &str| {
        let found = np.list().into_iter().find(|c| c.fingerprint == name);
        found.expect("the record is named by the ML-DSA-87 certificate")
    };
    // Completed handshakes: the ceremony, two sessions, the knock, and the older app's two dials.
    let host = spawn_access_host(19870, 6, np.clone());
    std::thread::sleep(std::time::Duration::from_millis(500));
    let timeout = std::time::Duration::from_secs(10);
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    let (p256, pq, deck) = identities();
    let pin = np.arm(std::time::Duration::from_secs(60));
    let paired = NativeClient::pair(
        "127.0.0.1",
        19870,
        (&p256.0, &p256.1),
        Some((&pq.0, &pq.1)),
        &pin,
        "Deck",
        timeout,
    )
    .expect("the ML-DSA-87 certificate pairs");
    let Some(PqPin::Confirmed(host_pq)) = paired.pq else {
        panic!("the pairing ends on the host's ML-DSA-87 pin: {paired:?}");
    };
    assert_ne!(
        paired.host, host_pq,
        "the result names the host by its P-256 certificate"
    );
    let rec = record(&np, &deck);
    assert_eq!(
        (rec.pin, rec.key_algorithm.as_deref()),
        (None, Some("mldsa87"))
    );
    let client = NativeClient::connect(ConnectParams {
        pin: Some(paired.host),
        identity: Some(p256),
        pq: Some(PqTrust {
            identity: pq,
            host_pin: paired.pq,
        }),
        ..ConnectParams::new("127.0.0.1", 19870, mode, timeout)
    })
    .expect("the paired device streams on ML-DSA-87");
    assert_eq!(client.host_fingerprint, paired.host);
    drop(client);

    let (p256, pq, phone) = identities();
    let (approving, knocked) = (np.clone(), phone.clone());
    let approver = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let pend = loop {
            let pending = approving.pending();
            if let Some(p) = pending.into_iter().find(|p| p.fingerprint == knocked) {
                break p;
            }
            assert!(std::time::Instant::now() < deadline, "the knock registers");
            std::thread::sleep(std::time::Duration::from_millis(40));
        };
        let approved = approving.approve_pending(pend.id, Some("Phone"), None);
        approved.unwrap().paired().expect("the knock approves");
    });
    let trust = PqTrust {
        identity: pq,
        host_pin: Some(PqPin::Pending(host_pq)),
    };
    NativeClient::request_access(
        "127.0.0.1",
        19870,
        (&p256.0, &p256.1),
        Some(&trust),
        paired.host,
        "Phone",
        timeout,
        None,
        None,
    )
    .expect("the ML-DSA-87 knock is approved");
    approver.join().unwrap();
    assert_eq!(
        record(&np, &phone).key_algorithm.as_deref(),
        Some("mldsa87")
    );

    let (p256, pq, late) = identities();
    np.add_with_access("Late", &late, None).unwrap();
    assert_eq!(record(&np, &late).key_algorithm, None);
    let client = NativeClient::connect(ConnectParams {
        pin: Some(paired.host),
        identity: Some(p256),
        pq: Some(PqTrust {
            identity: pq,
            host_pin: Some(PqPin::Confirmed(host_pq)),
        }),
        ..ConnectParams::new("127.0.0.1", 19870, mode, timeout)
    })
    .expect("a record named by the ML-DSA-87 certificate streams");
    drop(client);
    let noted = record(&np, &late).key_algorithm;
    assert_eq!(noted.as_deref(), Some("mldsa87"));

    let (p256, pq, _) = identities();
    let old = hex::encode(endpoint::fingerprint_of_pem(&p256.0).unwrap());
    np.add_with_access("Old", &old, None).unwrap();
    let stranded = NativeClient::connect(ConnectParams {
        pin: Some(paired.host),
        identity: Some(p256),
        pq: Some(PqTrust {
            identity: pq,
            host_pin: None,
        }),
        ..ConnectParams::new("127.0.0.1", 19870, mode, timeout)
    });
    match stranded {
        Err(punktfunk_core::PunktfunkError::Rejected(r, _)) => {
            assert_eq!(r, RejectReason::PairAgain)
        }
        other => panic!(
            "a device that never moved pairs again, got {:?}",
            other.err()
        ),
    }

    let (p256, pq, _) = identities();
    let not_armed = RejectReason::PairingNotArmed.close_code();
    assert_eq!(old_app_asks(19870, &pq, None), (None, not_armed));
    let update = RejectReason::WireVersionMismatch.close_code();
    let offer = Some(rollover_offer(&p256, &pq));
    assert_eq!(old_app_asks(19870, &p256, offer), (None, update));
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// The asked profile is echoed, no ask lands on the owner, and an unknown id is refused
/// before anything is built for it.
#[test]
fn a_profile_is_resolved_in_the_handshake() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("profiles");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Couch", &fp_hex, None).unwrap();
    let file = crate::test_support::scratch().join("pf-handshake-profiles.json");
    std::fs::write(
        &file,
        br#"{"version":1,"profiles":[
            {"id":"4f1c3a9b0e27","display_name":"Enrico","os_account":{"kind":"operator"}},
            {"id":"9a3f1c2b7e40","display_name":"Kid","os_account":{"kind":"seat"}}]}"#,
    )
    .unwrap();
    let profiles = Arc::new(crate::profiles::Profiles::load_with(
        Some(file.clone()),
        None,
    ));
    let host = spawn_profile_host(19794, 3, np, profiles);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let dial = |profile: Option<&str>| {
        NativeClient::connect(ConnectParams {
            name: Some("Couch".into()),
            identity: Some((cert.clone(), key.clone())),
            profile: profile.map(Into::into),
            ..ConnectParams::new(
                "127.0.0.1",
                19794,
                punktfunk_core::Mode {
                    width: 1280,
                    height: 720,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                },
                std::time::Duration::from_secs(10),
            )
        })
    };

    let kid = dial(Some("9a3f1c2b7e40")).expect("a known profile is admitted");
    assert_eq!(kid.profile(), Some("9a3f1c2b7e40"));
    drop(kid);
    let owner = dial(None).expect("no ask is admitted");
    assert_eq!(owner.profile(), Some("4f1c3a9b0e27"));
    drop(owner);
    match dial(Some("ffffffffffff")) {
        Ok(_) => panic!("an unknown profile must be refused"),
        Err(punktfunk_core::PunktfunkError::Rejected(r, _)) => {
            assert_eq!(r, punktfunk_core::reject::RejectReason::ProfileUnknown)
        }
        Err(other) => panic!("expected a typed rejection, got {other:?}"),
    }
    let _ = std::fs::remove_file(&store);
    let _ = std::fs::remove_file(&file);
    host.join().unwrap().unwrap();
}

/// A synthetic source has no monitors, so the `ServerHello` answers a wish with "no monitors
/// here", or "not allowed" to a device without the screen choice. No wish, no role.
#[test]
fn the_server_hello_answers_a_screen_wish() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;
    use punktfunk_core::quic::v2::hello::{RoleEcho, RoleReason, ScreenWish};

    let store = access_store_path("screen-wish");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Tablet", &fp_hex, None).unwrap();
    let host = spawn_access_host(19799, 3, np.clone());
    std::thread::sleep(std::time::Duration::from_millis(500));
    let role = |screen_wish| {
        let mode = punktfunk_core::Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let timeout = std::time::Duration::from_secs(10);
        let client = NativeClient::connect(ConnectParams {
            name: Some("Tablet".into()),
            identity: Some((cert.clone(), key.clone())),
            screen_wish,
            ..ConnectParams::new("127.0.0.1", 19799, mode, timeout)
        })
        .expect("admitted");
        client.role()
    };
    let echo = |reason| Some(RoleEcho { role: None, reason });

    assert_eq!(role(Some(ScreenWish::Second)), echo(RoleReason::NoMonitors));
    assert_eq!(role(None), None);
    let controller_only = crate::native_pairing::Access {
        grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
        expires_unix: None,
        until_disconnect: false,
    };
    assert!(np.set_access(&fp_hex, controller_only).unwrap());
    assert_eq!(role(Some(ScreenWish::Only)), echo(RoleReason::NotAllowed));
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A launch the host cannot resolve streams on, and the client learns why from the
/// control message.
#[test]
fn unknown_launch_reaches_the_client_as_a_refusal() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::{endpoint, LaunchOutcomeKind};

    let store = access_store_path("launch-outcome");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Launcher", &fp_hex, None).unwrap();
    let host = spawn_access_host(19786, 1, np);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let client = NativeClient::connect(ConnectParams {
        launch: Some("pf-test:no-such-title".into()),
        name: Some("Launcher".into()),
        identity: Some((cert, key)),
        ..ConnectParams::new(
            "127.0.0.1",
            19786,
            punktfunk_core::Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            std::time::Duration::from_secs(10),
        )
    })
    .expect("an unresolvable launch still admits the session");
    // A cold library scan decides the refusal; it can take seconds.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let outcome = loop {
        if let Some(o) = client.launch_outcome() {
            break o;
        }
        assert!(std::time::Instant::now() < deadline, "no launch outcome");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(outcome.kind, LaunchOutcomeKind::Refused);
    assert!(outcome
        .notice()
        .is_some_and(|n| n.starts_with("Couldn't start")));
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// Set on the refused-prep test's child only.
#[cfg(unix)]
const PREP_CHILD: &str = "PF_REFUSED_PREP_TEST_CHILD";

/// A title the session can't launch runs none of its prep: one the box hides, and one the
/// session's profile hides, are refused before a step runs. The library is the config dir,
/// process config, so the body runs in a child of this test binary with a config dir of its own.
#[cfg(unix)]
#[test]
fn a_refused_launch_runs_none_of_its_prep() {
    if std::env::var_os(PREP_CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let module = module_path!().split_once("::").expect("crate::module").1;
        let test = format!("{module}::a_refused_launch_runs_none_of_its_prep");
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("this test binary"));
        child.args(["--exact", &test, "--nocapture"]);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("PUNKTFUNK_") {
                child.env_remove(key);
            }
        }
        let out = child
            .env(PREP_CHILD, "1")
            .env("PUNKTFUNK_CONFIG_DIR", dir.path())
            .output()
            .expect("run the child");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stdout}{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "the child ran no test: {stdout}"
        );
        return;
    }
    use crate::library::{set_entry_hidden, Reach, View};
    let dir = pf_paths::config_dir();
    let marker = |title: &str| dir.join(format!("{title}.prep"));
    let add = |title: &str| {
        let touch = format!("touch {}", marker(title).display());
        let input = serde_json::json!({"title": title, "prep": [{"do": touch}]});
        let entry =
            crate::library::add_custom(serde_json::from_value(input).unwrap(), false).unwrap();
        format!("custom:{}", entry.id)
    };
    let (boxed, own, shown) = (add("boxed"), add("own"), add("shown"));
    const KID: &str = "a1b2c3d4e5f6";
    set_entry_hidden(&View::here(), &boxed, true).unwrap();
    set_entry_hidden(&View::of(KID, false, Reach::default()), &own, true).unwrap();
    let resolved = |id: &str, owner: bool| crate::profiles::Resolved {
        id: id.into(),
        display_name: id.into(),
        os_account: crate::profiles::OsAccount::Operator,
        home: Default::default(),
        via: crate::profiles::ResolveVia::Asked,
        owner,
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    for (id, profile) in [
        (&boxed, resolved("0f0f0f0f0f0f", true)),
        (&own, resolved(KID, false)),
    ] {
        assert!(!crate::library::prep_for(id).is_empty(), "{id} has prep");
        let mut hello = plain_hello(None, Default::default()).hello;
        hello.launch = Some(id.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (target, prep, _) = rt
            .block_on(super::launch::launch_title(
                &hello, false, &profile, None, &tx,
            ))
            .unwrap();
        assert!(target.is_none() && prep.is_empty(), "{id}");
        let refusal = rx.try_recv().expect("a refusal");
        assert_eq!(
            refusal.kind,
            punktfunk_core::quic::LaunchOutcomeKind::Refused
        );
    }
    assert!(!marker("boxed").exists() && !marker("own").exists());
    // The same step runs for a title nobody hides.
    let _prep = crate::hooks::run_prep(&crate::library::prep_for(&shown), &[]);
    assert!(marker("shown").exists());
}

/// Expired record knocks into pending; re-approval is the re-grant on the held connection.
#[test]
fn expired_record_knocks_into_pending_and_reapproval_regrants() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::endpoint;

    let store = access_store_path("regrant");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    // Still listed, no longer authorized.
    np.add_with_access(
        "Yesterday's Guest",
        &fp_hex,
        Some(crate::native_pairing::Access {
            grants: GRANT_ALL,
            expires_unix: Some(crate::clock::unix_secs() - 3600),
            until_disconnect: false,
        }),
    )
    .unwrap();
    assert!(np.is_paired(&fp_hex), "expired but still listed");
    assert_eq!(np.effective(&fp_hex, crate::clock::unix_secs()), None);

    let host = spawn_access_host(19785, 1, np.clone());
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Reconnect appears as pending; approve with fresh access while parked.
    let np_approve = np.clone();
    let fp_approve = fp_hex.clone();
    let approver = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let pend = loop {
            if let Some(p) = np_approve
                .pending()
                .into_iter()
                .find(|p| p.fingerprint == fp_approve)
            {
                break p;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "an expired record's reconnect must knock into the pending list"
            );
            std::thread::sleep(std::time::Duration::from_millis(40));
        };
        np_approve
            .approve_pending(
                pend.id,
                None,
                Some(crate::native_pairing::Access {
                    grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
                    expires_unix: Some(crate::clock::unix_secs() + 4 * 3600),
                    until_disconnect: false,
                }),
            )
            .unwrap()
            .paired()
            .expect("re-approval");
    });

    let client = NativeClient::connect(ConnectParams {
        name: Some("Yesterday's Guest".into()),
        identity: Some((cert, key)),
        ..ConnectParams::new(
            "127.0.0.1",
            19785,
            punktfunk_core::Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            std::time::Duration::from_secs(15),
        )
    })
    .expect("re-approved mid-park → session admitted with no reconnect");
    approver.join().unwrap();
    // Re-grant in force: controller-only.
    assert_eq!(
        np.effective(&fp_hex, crate::clock::unix_secs()),
        Some(punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY)
    );
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// A redirected "this session" guest keeps its grant while it plays on the seat. The hold
/// outlasts the dial and the picture bring-up, and ends when the guest has left, or never came,
/// or the seat has said nothing for too long, or a day after it began however the seat answers.
#[test]
fn a_redirected_guest_is_held_until_it_leaves_the_seat() {
    let s = std::time::Duration::from_secs;
    let over =
        |here, landed, waited, silent, held| hold_over(here, landed, s(waited), s(silent), s(held));
    let day = SEAT_HOLD_CAP.as_secs();
    assert!(!over(Some(false), false, 10, 0, 10), "still dialing in");
    assert!(!over(Some(true), true, 600, 0, 600), "playing");
    assert!(over(Some(false), true, 600, 0, 600), "left after playing");
    assert!(over(Some(false), false, 121, 0, 121), "never came");
    assert!(!over(None, true, 600, 5, 600), "a seat that blinked");
    assert!(over(None, true, 600, 61, 600), "a seat that hangs");
    assert!(
        !over(Some(true), true, 600, 0, day - 1),
        "playing for a day"
    );
    assert!(over(Some(true), true, 600, 0, day), "listed past a day");
    assert!(over(None, true, 600, 5, day), "a silent seat past a day");
}

/// The device whose next session fails at its launch, and that session's lifecycle once it did.
type Armed = Option<([u8; 32], Option<crate::lifecycle::Lifecycle>)>;
static FAIL_AT_LAUNCH: std::sync::Mutex<Armed> = std::sync::Mutex::new(None);

/// The session's injected failure: the armed device's session fails here, after its planes
/// started, as a dark display. Keyed by fingerprint, so no other test's session is touched.
pub(super) fn fail_at_launch(
    conn: &link::SessionLink,
    life: &crate::lifecycle::Lifecycle,
) -> Result<()> {
    let mut armed = FAIL_AT_LAUNCH.lock().unwrap_or_else(|p| p.into_inner());
    match armed.as_mut() {
        Some((fp, seen)) if conn.peer_fingerprint() == Some(*fp) => {
            *seen = Some(life.clone());
            Err(anyhow::Error::new(pf_vdisplay::DisplayAsleep).context("injected launch failure"))
        }
        _ => Ok(()),
    }
}

/// The device whose sessions wait before their bring-up while it is set.
static HELD_BEFORE_BRING_UP: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// The armed device's stream thread waits here, before its bring-up reads the session's stop,
/// until the test clears the device. Keyed by fingerprint, so no other test's session waits.
pub(super) fn held_before_bring_up(conn: &link::SessionLink) {
    let held = || {
        *HELD_BEFORE_BRING_UP
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    };
    while conn.peer_fingerprint().is_some_and(|fp| held() == Some(fp)) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A session that fails once its input thread and watchers run is torn down like any other:
/// ended as the host's error, its threads joined, and the client hears a typed setup failure
/// and the message that says why.
#[test]
fn a_session_that_fails_after_its_planes_start() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use crate::events::SessionEndReason;
    use crate::lifecycle::Phase;
    use punktfunk_core::quic::endpoint;

    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp = endpoint::fingerprint_of_pem(&cert).unwrap();
    *FAIL_AT_LAUNCH.lock().unwrap_or_else(|p| p.into_inner()) = Some((fp, None));
    let spawned = std::thread::spawn(|| {
        run_ephemeral(Punktfunk1Options {
            port: 19796,
            source: Punktfunk1Source::Synthetic,
            seconds: 0,
            frames: 600,
            max_sessions: 1,
            max_concurrent: 1,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    let host = up(19796, spawned);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (code, frame) = rt.block_on(async {
        let (conn, _send, _recv, _welcome, _media) =
            raw_session(19796, (cert.as_str(), key.as_str())).await;
        // The close follows the teardown, which may wait its whole join grace for a thread.
        let code = tokio::time::timeout(HANG, closed_app_code(&conn))
            .await
            .expect("the host closes the failed session");
        (code, refusal_frame(&conn).await)
    });
    host.join().unwrap().unwrap();
    let life = FAIL_AT_LAUNCH
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
        .and_then(|(_, life)| life)
        .expect("the session reached its launch");
    assert_eq!(code, punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE);
    let id = frame.map(|frame| frame.reason_id);
    assert_eq!(id.as_deref(), Some("close_display_asleep"));
    assert_eq!(life.reason(), Some(SessionEndReason::HostError));
    assert_eq!(life.phase(), Phase::Done, "the teardown joined its threads");
}

/// Makes a key proof from the host's profiles, the device's fingerprint and the host's.
type Signer = dyn FnOnce(&crate::profiles::Profiles, &str, &[u8; 32]) -> v2msg::ProfileUnlock;

/// What a [`Signer`] signs for: the host's profiles and the P-256 fingerprint that names the host.
type Signs<'a> = (&'a crate::profiles::Profiles, [u8; 32]);

/// What a raw client dialling a person's own account sends after its hello.
enum Sends {
    Unlock(v2msg::ProfileUnlock),
    /// The unlock made for the device's fingerprint, from what the test gives as [`Signs`].
    Signed(Box<Signer>),
    /// Announces an unlock, then sends another frame in its place.
    Garbled,
    Nothing,
    /// Another of these, after a hello that asks to take the profile over.
    TakingOver(Box<Sends>),
}

/// What it hears back: a redirect, the session starting here, the host's typed close with its
/// sentence and the message id of the `Refused` frame before it, or, from [`dial_until_held`],
/// a `Pending`.
#[derive(Debug, PartialEq)]
enum Heard {
    Redirect {
        addr: String,
        port: u16,
        pin: String,
    },
    Played,
    Closed(punktfunk_core::reject::RejectReason, String, Option<String>),
    Held,
}

/// One dial for `profile`, offering `features`, then `sends`; the `Pending`s it heard and how
/// the host ended it.
async fn dial_person(
    port: u16,
    identity: (&str, &str),
    profile: (&str, Option<Signs<'_>>),
    features: punktfunk_core::quic::v2::features::FeatureSet,
    sends: Sends,
) -> (usize, Heard) {
    dial_until(port, identity, profile, features, sends, false).await
}

/// [`dial_person`], ended by the client at the host's first `Pending`.
async fn dial_until_held(
    port: u16,
    identity: (&str, &str),
    profile: (&str, Option<Signs<'_>>),
    features: punktfunk_core::quic::v2::features::FeatureSet,
    sends: Sends,
) -> (usize, Heard) {
    dial_until(port, identity, profile, features, sends, true).await
}

async fn dial_until(
    port: u16,
    identity: (&str, &str),
    (profile, signs): (&str, Option<Signs<'_>>),
    features: punktfunk_core::quic::v2::features::FeatureSet,
    sends: Sends,
    held_ends: bool,
) -> (usize, Heard) {
    use punktfunk_core::quic::v2::{io as v2io, msg, registry};
    let (ep, _observed) =
        endpoint::client_shared(None, Some(identity), &[registry::ALPN], LOOPBACK, false);
    let (ep, _media) = ep.expect("client endpoint");
    // The client's close leaves only while its endpoint is polled, and this runtime stops
    // with the dial: without the wait the host streams to nobody until its idle timeout.
    let left = |conn: quinn::Connection, ep: quinn::Endpoint| async move {
        conn.close(0u32.into(), b"");
        ep.wait_idle().await;
    };
    let conn = ep
        .connect(format!("127.0.0.1:{port}").parse().unwrap(), "punktfunk")
        .expect("connect")
        .await
        .expect("QUIC handshake");
    let (mut send, recv) = conn.open_bi().await.expect("control stream");
    v2io::write_stream_type(&mut send, registry::STREAM_CONTROL)
        .await
        .unwrap();
    let mut recv = v2io::FrameReader::new(recv);
    let (take_over, sends) = match sends {
        Sends::TakingOver(sends) => (true, *sends),
        sends => (false, sends),
    };
    let features = match sends {
        Sends::Nothing => features,
        _ => features.with(registry::FEATURE_UNLOCK_FOLLOWS),
    };
    let hello = ClientHello {
        take_over,
        ..plain_hello(Some(profile), features)
    };
    v2io::send(&mut send, &hello).await.unwrap();
    match sends {
        Sends::Unlock(unlock) => v2io::write_frame(&mut send, &unlock.encode())
            .await
            .unwrap(),
        Sends::Signed(sign) => {
            let (profiles, host) = signs.expect("what the test signs for");
            let device = hex::encode(endpoint::fingerprint_of_pem(identity.0).unwrap());
            let unlock = sign(profiles, &device, &host);
            v2io::write_frame(&mut send, &unlock.encode())
                .await
                .unwrap()
        }
        Sends::Garbled => v2io::send(&mut send, &Ready {}).await.unwrap(),
        Sends::Nothing => {}
        Sends::TakingOver(_) => unreachable!("one ask to take over"),
    }
    let mut pendings = 0;
    while let Ok((ty, body)) = recv.read_frame().await {
        if ty == msg::Pending::TYPE {
            pendings += 1;
            if held_ends {
                left(conn, ep).await;
                return (pendings, Heard::Held);
            }
            continue;
        }
        if ty == registry::MSG_SERVER_HELLO {
            left(conn, ep).await;
            return (pendings, Heard::Played);
        }
        assert_eq!(
            ty,
            msg::Redirect::TYPE,
            "an admission answers no other frame"
        );
        let to = msg::decode::<msg::Redirect>(ty, &body).unwrap();
        left(conn, ep).await;
        let (addr, port, pin) = (to.addr, to.port, to.pin);
        return (pendings, Heard::Redirect { addr, port, pin });
    }
    let ac = match conn.closed().await {
        quinn::ConnectionError::ApplicationClosed(ac) => ac,
        other => panic!("the host closes the connect itself, and this was {other:?}"),
    };
    let code = u32::try_from(u64::from(ac.error_code)).unwrap();
    let reason = punktfunk_core::reject::RejectReason::from_close_code(code)
        .unwrap_or_else(|| panic!("close code {code:#x} is no typed refusal"));
    let sentence = String::from_utf8(ac.reason.to_vec()).unwrap();
    let id = refusal_frame(&conn).await.map(|frame| {
        let repeated = (frame.code, frame.reason.as_str());
        assert_eq!(
            repeated,
            (code, sentence.as_str()),
            "the frame repeats the close"
        );
        frame.reason_id
    });
    (pendings, Heard::Closed(reason, sentence, id))
}

/// The `Refused` frame a host sent on its refusal stream before closing `conn`, read after the
/// close without waiting, as a client reads it.
async fn refusal_frame(conn: &quinn::Connection) -> Option<punktfunk_core::quic::Refused> {
    use punktfunk_core::quic::v2::{io as v2io, msg, registry};
    let read = async {
        let mut uni = conn.accept_uni().await.ok()?;
        let ty = v2io::read_stream_type(&mut uni).await.ok()?;
        assert_eq!(
            ty,
            registry::STREAM_REFUSAL,
            "a host opens no other stream here"
        );
        let (ty, body) = v2io::read_one_frame(&mut uni).await.ok()?;
        Some(msg::decode::<punktfunk_core::quic::Refused>(ty, &body).unwrap())
    };
    tokio::time::timeout(std::time::Duration::ZERO, read)
        .await
        .ok()
        .flatten()
}

const PERSON_SEAT: &str = "7a11ce007a11ce007a11ce007a11ce00";
const WINDOWS_SEAT: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";
const MADE_SEAT: &str = "3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d3d";
const PERSON: &str = "7a11ce00e001";

/// The fake supervisor's ledger: a person's own Linux account, a Windows seat on an existing
/// account and a made seat, each running on its own port.
fn person_ledger() -> Vec<pf_seats::Seat> {
    let row = |id: &str, port: u16| {
        let mut seat = crate::native::unlock::fake::person(id, port);
        seat.kind = pf_seats::model::RowKind::made();
        seat
    };
    let mut windows = row(WINDOWS_SEAT, 9781);
    windows.kind = pf_seats::model::RowKind::windows_person("S-1-5-21-1-2-3-1001".into());
    vec![
        crate::native::unlock::fake::person(PERSON_SEAT, 9780),
        windows,
        row(MADE_SEAT, 9782),
    ]
}

/// A profile store with a profile on each of [`person_ledger`]'s rows.
fn person_profiles(tag: &str) -> Arc<crate::profiles::Profiles> {
    let file = crate::test_support::scratch().join(format!("pf-person-{tag}.json"));
    let profile = |id: &str, name: &str, seat: &str| {
        serde_json::json!({"id": id, "display_name": name,
            "os_account": {"kind": "seat", "seat": seat}})
    };
    let body = serde_json::json!({"version": 1, "profiles": [
        {"id": "4f1c3a9b0e27", "display_name": "Enrico", "os_account": {"kind": "operator"}},
        profile(PERSON, "Jane", PERSON_SEAT),
        profile("7a11ce00e002", "Sam", WINDOWS_SEAT),
        profile("7a11ce00e003", "Kid", MADE_SEAT),
    ]});
    std::fs::write(&file, body.to_string()).unwrap();
    Arc::new(crate::profiles::Profiles::load_with(Some(file), None))
}

fn password(secret: &str, stay: bool, enroll: Option<Vec<u8>>) -> v2msg::ProfileUnlock {
    let (alg, key) = match enroll {
        Some(key) => (v2msg::ENROLL_P256, key),
        None => (v2msg::ENROLL_NONE, Vec::new()),
    };
    let secret = v2msg::Zeroizing::new(secret.as_bytes().to_vec());
    v2msg::ProfileUnlock::new(v2msg::UNLOCK_PASSWORD, secret, stay, alg, key).unwrap()
}

/// A person's own Linux account opens only on the supervisor's word: each proof kind reaches it
/// from the device the QUIC handshake authenticated, under its pairing name, and only `unlocked`
/// is redirected, with `Pending` while a cold start runs. Each refusal reaches each client
/// generation as CONTRACT §5 says, and a supervisor that is down or hangs is a plain refusal.
/// The other rows are placed with nothing asked.
#[test]
fn a_person_s_own_account_opens_only_on_the_supervisor_s_word() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use crate::native::unlock::fake::{self, refused, Fake};
    use pf_seats::ipc::{ApiError, Command, CommandResult, ErrorCode, Proof};
    use punktfunk_core::quic::v2::features::FeatureSet;
    use punktfunk_core::quic::v2::registry::{FEATURE_PROFILES, FEATURE_PROFILE_UNLOCK};
    use punktfunk_core::reject::RejectReason::{ProfileLocked, SeatUnavailable};
    use std::time::Duration;
    type Answer = Result<CommandResult, ApiError>;
    const TAKES: &str = "a signed-in device that asks to take over";

    let new = FeatureSet::default()
        .with(FEATURE_PROFILES)
        .with(FEATURE_PROFILE_UNLOCK);
    let old = FeatureSet::default().with(FEATURE_PROFILES);
    let unlocked = |started| -> Answer {
        Ok(CommandResult::Unlocked {
            seat: fake::person(PERSON_SEAT, 9780),
            started,
        })
    };
    let to = |port| Heard::Redirect {
        addr: String::new(),
        port,
        pin: fake::SEAT_PIN.into(),
    };
    let closed = |reason, sentence: &str| Heard::Closed(reason, sentence.to_string(), None);
    let worded = |reason, id: &str, sentence: &str| {
        Heard::Closed(reason, sentence.to_string(), Some(id.to_string()))
    };
    let pw = |secret: &str| Sends::Unlock(password(secret, false, None));
    let p256 = [vec![4u8], vec![0x42; 64]].concat();
    let key_proof = {
        let secret = v2msg::Zeroizing::new(vec![0x30, 0x45, 0x01]);
        v2msg::ProfileUnlock::new(v2msg::UNLOCK_KEY_PROOF, secret, false, 0, Vec::new()).unwrap()
    };
    let needs = "This profile needs its account password.";
    let silent =
        "The host couldn't reach the service that opens this profile. Try again in a moment.";
    // (what, profile, features, sends, the supervisor's answer, its ms, what the client hears)
    let cases: Vec<(&str, &str, FeatureSet, Sends, Answer, u64, Heard)> = vec![
        (
            "a password on a cold start",
            PERSON,
            new,
            Sends::Unlock(password("hunter2 Bärbel", true, Some(p256.clone()))),
            unlocked(true),
            600,
            to(9780),
        ),
        (
            TAKES,
            PERSON,
            new,
            Sends::TakingOver(Box::new(Sends::Nothing)),
            unlocked(false),
            0,
            to(9780),
        ),
        (
            "a key proof",
            PERSON,
            new,
            Sends::Unlock(key_proof),
            unlocked(false),
            0,
            to(9780),
        ),
        (
            "a signed-in device",
            PERSON,
            new,
            Sends::Nothing,
            unlocked(false),
            0,
            to(9780),
        ),
        (
            "no proof",
            PERSON,
            new,
            Sends::Nothing,
            Err(refused("unlock_required", needs)),
            0,
            closed(ProfileLocked, ""),
        ),
        (
            "a wrong password",
            PERSON,
            new,
            pw("wrong"),
            Err(refused("credential_wrong", "That isn't jdoe's password.")),
            0,
            closed(ProfileLocked, "That isn't jdoe's password."),
        ),
        (
            "too many",
            PERSON,
            new,
            pw("wrong"),
            Err(refused("unlock_locked_out", "Try again in 15 minutes.")),
            0,
            closed(ProfileLocked, "Try again in 15 minutes."),
        ),
        (
            "a full device list",
            PERSON,
            new,
            pw("pw"),
            Err(ApiError::new(
                ErrorCode::Capacity,
                "Sign one out in the console.",
            )),
            0,
            closed(ProfileLocked, "Sign one out in the console."),
        ),
        (
            "an older client",
            PERSON,
            old,
            Sends::Nothing,
            Err(refused("unlock_required", needs)),
            0,
            worded(
                SeatUnavailable,
                "close_unlock_update_app",
                "This profile needs its account password, and this version of Punktfunk can't send it. Update Punktfunk on this device.",
            ),
        ),
        (
            "an older client at an unlocked desktop",
            PERSON,
            old,
            Sends::Nothing,
            Err(refused("account_at_desk", "jdoe is signed in.")),
            0,
            closed(SeatUnavailable, "jdoe is signed in."),
        ),
        (
            "an unlock announced and not sent",
            PERSON,
            new,
            Sends::Garbled,
            unlocked(false),
            0,
            worded(
                ProfileLocked,
                "close_unlock_unreadable",
                "Couldn't read the password this device sent. Try again.",
            ),
        ),
        (
            "a seat that didn't start",
            PERSON,
            new,
            pw("pw"),
            Err(refused(
                "seat_dirs",
                "create /var/lib/punktfunk-seats/x: denied",
            )),
            0,
            worded(
                SeatUnavailable,
                "close_unlock_not_started",
                "This profile's desktop didn't start. Try again in a moment.",
            ),
        ),
        (
            "a supervisor that is down",
            PERSON,
            new,
            pw("pw"),
            Err(ApiError::new(ErrorCode::Transport, "connect: No such file")),
            0,
            worded(SeatUnavailable, "close_unlock_silent", silent),
        ),
        (
            "a supervisor that hangs until the socket gives up",
            PERSON,
            new,
            pw("pw"),
            Err(ApiError::new(ErrorCode::Transport, "read: timed out")),
            1200,
            worded(SeatUnavailable, "close_unlock_silent", silent),
        ),
        (
            "a Windows seat",
            "7a11ce00e002",
            old,
            Sends::Nothing,
            unlocked(false),
            0,
            to(9781),
        ),
        (
            "a made seat, unlock and all",
            "7a11ce00e003",
            new,
            pw("pw"),
            unlocked(false),
            0,
            to(9782),
        ),
    ];

    // One device throughout: a redirect holds its seat for that device alone.
    let store = access_store_path("person");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Jane's phone", &fp, None).unwrap();
    let host = spawn_profile_host(19797, cases.len() as u32, np, person_profiles("cases"));
    std::thread::sleep(Duration::from_millis(500));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (what, profile, features, sends, answer, takes, heard) in cases {
        let kind = match &sends {
            Sends::Unlock(u) if u.kind == v2msg::UNLOCK_PASSWORD => "password",
            Sends::Unlock(_) => "key",
            _ => "none",
        };
        let garbled = matches!(sends, Sends::Garbled);
        let mut sup = Fake::new(person_ledger(), move |c| match c {
            Command::Unlock { .. } => answer.clone(),
            _ => Ok(CommandResult::Left),
        });
        sup.unlock_takes = Duration::from_millis(takes);
        let sup = Arc::new(sup);
        let _armed = fake::arm(&fp, sup.clone());
        let dialled = dial_person(19797, (&cert, &key), (profile, None), features, sends);
        let (pendings, got) = rt.block_on(dialled);
        assert_eq!(got, heard, "{what}");
        if takes > 0 {
            assert!(pendings >= 1, "{what}: Pending while the supervisor works");
        }
        let asked = sup.asked();
        let unlocks: Vec<_> = asked
            .iter()
            .filter(|c| matches!(c, Command::Unlock { .. }))
            .collect();
        if profile != PERSON || garbled {
            assert!(unlocks.is_empty(), "{what}: nothing asked");
            continue;
        }
        let [Command::Unlock {
            id,
            device,
            proof,
            take_over,
        }] = unlocks[..]
        else {
            panic!("{what}: one unlock asked, got {asked:?}");
        };
        assert_eq!(id.as_str(), PERSON_SEAT, "{what}");
        assert_eq!(*take_over, what == TAKES, "{what}");
        assert_eq!(device.fingerprint, fp, "{what}: the certificate's own");
        assert_eq!(device.name, "Jane's phone", "{what}: its pairing name");
        assert_eq!(proof.kind(), kind, "{what}");
        match proof {
            Proof::Password {
                password,
                stay_signed_in: true,
                enroll: Some(key),
            } => {
                assert_eq!(password.expose(), "hunter2 Bärbel");
                assert_eq!(key.public, hex::encode(&p256));
            }
            Proof::Key { signature } => assert_eq!(signature, "304501"),
            _ => {}
        }
    }
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);
}

/// A wrong password leaves no trace of itself in the host's log at any level, in its errors or
/// in what the client reads: only that an unlock was asked and how it ended.
#[test]
fn a_wrong_password_never_reaches_a_log_or_an_error() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use crate::native::unlock::fake::{self, refused, Fake};
    use punktfunk_core::quic::v2::features::FeatureSet;
    use punktfunk_core::quic::v2::registry::{FEATURE_PROFILES, FEATURE_PROFILE_UNLOCK};

    let lines = Lines::default();
    let logs = lines.logger(tracing::Level::TRACE);
    let secret = "Pf-n0t-H1s-pa55word";
    let store = access_store_path("person-logs");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Jane's phone", &fp, None).unwrap();
    let sup = Arc::new(Fake::new(person_ledger(), |_| {
        Err(refused("credential_wrong", "That isn't jdoe's password."))
    }));
    let _armed = fake::arm(&fp, sup.clone());
    let (profiles, logs) = (person_profiles("logs"), Some(logs));
    let identity = crate::identity::ephemeral().unwrap();
    let host = spawn_logged_host(19798, 1, np, profiles, logs, None, identity);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let features = FeatureSet::default()
        .with(FEATURE_PROFILES)
        .with(FEATURE_PROFILE_UNLOCK);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let unlock = Sends::Unlock(password(secret, false, None));
    let dialled = dial_person(19798, (&cert, &key), (PERSON, None), features, unlock);
    let (_, heard) = rt.block_on(dialled);
    host.join().unwrap().unwrap();
    let _ = std::fs::remove_file(&store);

    let said = lines.text();
    assert!(
        said.contains("profile unlock answered"),
        "the log was captured: {said}"
    );
    assert!(
        said.contains("credential_wrong"),
        "the outcome code is logged"
    );
    for trace in [said, format!("{heard:?}"), format!("{:?}", sup.asked())] {
        assert!(!trace.contains(secret), "{trace}");
        assert!(!trace.contains(&hex::encode(secret)), "{trace}");
    }
    assert_eq!(
        heard,
        Heard::Closed(
            punktfunk_core::reject::RejectReason::ProfileLocked,
            "That isn't jdoe's password.".into(),
            None
        )
    );
}

const OWNER_PROFILE: &str = "4f1c3a9b0e27";
const KID_PROFILE: &str = "c1d000000001";
/// A profile that shares the owner's desktop.
const SHARER_PROFILE: &str = "5a1e00000001";

/// A device's dial: the profile it names, the features it offers, what it sends after its hello.
type Dial<'a> = (
    &'a str,
    punktfunk_core::quic::v2::features::FeatureSet,
    Sends,
);

/// The features of a client that follows redirects, and with `prompts` also asks for an unlock.
fn offers(prompts: bool) -> punktfunk_core::quic::v2::features::FeatureSet {
    use punktfunk_core::quic::v2::registry::{FEATURE_PROFILES, FEATURE_PROFILE_UNLOCK};
    let features = punktfunk_core::quic::v2::features::FeatureSet::default().with(FEATURE_PROFILES);
    match prompts {
        true => features.with(FEATURE_PROFILE_UNLOCK),
        false => features,
    }
}

/// A box of its own on `port`: the owner on the box's own session, and [`KID_PROFILE`] on a made
/// seat on `port + 1000` that no other test's redirect holds. `locks`, given the device's
/// fingerprint, is the profile lock file, `null` for none. One paired device makes `dials` in
/// turn; what it hears each time, and where the lock file is.
fn dial_box(
    port: u16,
    locks: impl FnOnce(&str) -> serde_json::Value,
    dials: Vec<Dial<'_>>,
) -> (Vec<Heard>, std::path::PathBuf) {
    dial_host(port, false, locks, dials)
}

/// [`dial_box`], on the kid's seat host when `seat_host`: it reads the box's files read only, as
/// a Windows seat host reads the box's config dir.
fn dial_host(
    port: u16,
    seat_host: bool,
    locks: impl FnOnce(&str) -> serde_json::Value,
    dials: Vec<Dial<'_>>,
) -> (Vec<Heard>, std::path::PathBuf) {
    use crate::native::unlock::fake::{self, Fake};
    let dir = crate::test_support::scratch();
    let seat_id = format!("{port:032x}");
    let mut seat = fake::person(&seat_id, port + 1000);
    seat.kind = pf_seats::model::RowKind::made();
    let file = serde_json::json!({"version": 1, "profiles": [
        {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
        {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": seat_id}},
        {"id": SHARER_PROFILE, "display_name": "Guest", "os_account": {"kind": "operator"}},
    ]});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    let np = NativePairing::load_with(Some(dir.join("punktfunk1-paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Kid's tablet", &fp, None).unwrap();
    let lock_file = dir.join(pf_seats::profile_locks::FILE);
    let locks = locks(&fp);
    if !locks.is_null() {
        std::fs::write(&lock_file, locks.to_string()).unwrap();
    }
    let path = dir.join("profiles.json");
    let profiles = match seat_host {
        true => crate::profiles::Profiles::load_box(path, Some(seat_id)),
        false => crate::profiles::Profiles::load_with(Some(path), None),
    };
    let sup = Fake::new(vec![seat], |_| Ok(pf_seats::ipc::CommandResult::Left));
    let _armed = fake::arm(&fp, Arc::new(sup));
    let profiles = Arc::new(profiles);
    let identity = crate::identity::ephemeral().unwrap();
    let name = endpoint::fingerprint_of_pem(&identity.cert_pem).unwrap();
    let (sessions, theirs) = (dials.len() as u32, Arc::clone(&profiles));
    let spawned = spawn_logged_host(port, sessions, np, theirs, None, None, identity);
    let host = up(port, spawned);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let heard = dials
        .into_iter()
        .map(|(profile, features, sends)| {
            let asked = (profile, Some((&*profiles, name)));
            let dialled = dial_person(port, (&cert, &key), asked, features, sends);
            rt.block_on(dialled).1
        })
        .collect();
    host.join().unwrap().unwrap();
    (heard, lock_file)
}

/// The kid's seat as a redirect from `port` names it.
fn kid_seat(port: u16) -> Heard {
    Heard::Redirect {
        addr: String::new(),
        port: port + 1000,
        pin: crate::native::unlock::fake::SEAT_PIN.into(),
    }
}

/// An open profile opens with nothing asked of the device: the box's own session plays here and
/// a seat's profile goes to its seat.
#[test]
fn an_open_profile_opens_on_every_session_path() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dials = vec![
        (OWNER_PROFILE, offers(true), Sends::Nothing),
        (KID_PROFILE, offers(false), Sends::Nothing),
    ];
    let (heard, _) = dial_box(19801, |_| serde_json::Value::Null, dials);
    assert_eq!(heard, [Heard::Played, kid_seat(19801)]);
}

/// `fp` on a profile's list, signed in until signed out.
fn listed(fp: &str) -> serde_json::Value {
    serde_json::json!({"fingerprint": fp, "name": "Kid's tablet", "stay": true,
        "added_unix": 1, "last_unix": 1})
}

/// The refusal a device hears for a locked profile it is not on the list of.
fn not_allowed() -> Heard {
    Heard::Closed(
        punktfunk_core::reject::RejectReason::SeatUnavailable,
        "This device can't open this profile. Ask the host's owner to add it.".into(),
        Some("close_lock_not_allowed".into()),
    )
}

/// A locked profile opens for the devices on its list alone, on both session paths: the box's
/// own session, played here, and a seat's profile, refused before its redirect. A lock entry
/// that isn't locked is an open profile.
#[test]
fn a_locked_profile_opens_only_for_its_devices() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dials = || {
        vec![
            (OWNER_PROFILE, offers(true), Sends::Nothing),
            (KID_PROFILE, offers(false), Sends::Nothing),
        ]
    };
    let other = |_: &str| {
        let lock = serde_json::json!({"locked": true, "devices": [listed(&"ab".repeat(32))]});
        serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock, KID_PROFILE: lock}})
    };
    let (heard, _) = dial_box(19802, other, dials());
    assert_eq!(heard, [not_allowed(), not_allowed()]);

    let mine = |fp: &str| {
        let lock = serde_json::json!({"locked": true, "devices": [listed(fp)]});
        let open = serde_json::json!({"locked": false});
        serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock, KID_PROFILE: open}})
    };
    let (heard, _) = dial_box(19803, mine, dials());
    assert_eq!(heard, [Heard::Played, kid_seat(19803)]);
}

/// A profile that shares the owner's desktop opens with the owner's lock: a device off the
/// owner's list is refused, one on it goes on, and the owner's PIN puts a device on the owner's
/// list. A seat host's view is `profiles::locks`' test.
#[test]
fn a_profile_sharing_the_owner_s_desktop_opens_with_the_owner_s_lock() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let sharer = || vec![(SHARER_PROFILE, offers(true), Sends::Nothing)];
    let other = |_: &str| {
        let lock = serde_json::json!({"locked": true, "devices": [listed(&"ab".repeat(32))]});
        serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock}})
    };
    assert_eq!(dial_box(19809, other, sharer()).0, [not_allowed()]);
    let mine = |fp: &str| {
        let lock = serde_json::json!({"locked": true, "devices": [listed(fp)]});
        serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock}})
    };
    assert_eq!(dial_box(19811, mine, sharer()).0, [Heard::Played]);

    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let with_pin = |_: &str| {
        let lock = serde_json::json!({"locked": true, "pin": pin});
        serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock}})
    };
    let dials = vec![
        (
            SHARER_PROFILE,
            offers(true),
            Sends::Unlock(password("2468", true, None)),
        ),
        (OWNER_PROFILE, offers(true), Sends::Nothing),
    ];
    let (heard, lock_file) = dial_box(19812, with_pin, dials);
    assert_eq!(heard, [Heard::Played, Heard::Played]);
    let file = pf_seats::profile_locks::Locks::parse(&std::fs::read(lock_file).unwrap()).unwrap();
    assert_eq!(file.profiles.keys().collect::<Vec<_>>(), [OWNER_PROFILE]);
    assert_eq!(file.profiles[OWNER_PROFILE].list.entries().len(), 1);
}

/// A seat host reads the box's own lock file, as a Windows seat host reads the box's config dir:
/// a device not on the list is refused there and never asked for the PIN only the box takes; a
/// device on it goes on.
#[test]
fn a_seat_host_checks_the_box_s_lock_file() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let other = |_: &str| {
        let lock = serde_json::json!({"locked": true, "pin": pin,
            "devices": [listed(&"ab".repeat(32))]});
        serde_json::json!({"version": 1, "profiles": {KID_PROFILE: lock}})
    };
    let dials = vec![(KID_PROFILE, offers(true), Sends::Nothing)];
    let (heard, _) = dial_host(19805, true, other, dials);
    assert_eq!(heard, [not_allowed()]);

    let mine = |fp: &str| {
        let lock = serde_json::json!({"locked": true, "devices": [listed(fp)]});
        serde_json::json!({"version": 1, "profiles": {KID_PROFILE: lock}})
    };
    let dials = vec![(KID_PROFILE, offers(true), Sends::Nothing)];
    let (heard, _) = dial_host(19806, true, mine, dials);
    assert_eq!(heard, [kid_seat(19806)]);
}

/// A locked profile's PIN, sent as the hello's `ProfileUnlock`, opens it for a device off its
/// list. With none the client is sent to its prompt, or told to update when it has none; a key
/// proof from a device with no key is turned back to the prompt with the sentence that says so;
/// a wrong PIN is refused and the device waits before the next. A right one puts the device on
/// the list, so its next connect needs nothing.
#[test]
fn a_locked_profile_opens_with_its_pin() {
    use punktfunk_core::reject::RejectReason::{ProfileLocked, SeatUnavailable};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let locked = |_: &str| {
        let lock = serde_json::json!({"locked": true, "pin": pin});
        serde_json::json!({"version": 1, "profiles": {KID_PROFILE: lock}})
    };
    let key = {
        let secret = v2msg::Zeroizing::new(vec![0x30, 0x45, 0x01]);
        v2msg::ProfileUnlock::new(v2msg::UNLOCK_KEY_PROOF, secret, false, 0, Vec::new()).unwrap()
    };
    let pw = |pin: &str, stay| Sends::Unlock(password(pin, stay, None));
    let dials = vec![
        (KID_PROFILE, offers(true), Sends::Nothing),
        (KID_PROFILE, offers(false), Sends::Nothing),
        (KID_PROFILE, offers(true), Sends::Unlock(key)),
        (KID_PROFILE, offers(true), pw("1357", false)),
        (KID_PROFILE, offers(true), pw("2468", false)),
    ];
    let (heard, _) = dial_host(19807, false, locked, dials);
    let worded = |reason, id: &str, sentence: &str| {
        Heard::Closed(reason, sentence.to_string(), Some(id.to_string()))
    };
    assert_eq!(
        heard[..4],
        [
            Heard::Closed(ProfileLocked, String::new(), None),
            worded(
                SeatUnavailable,
                "close_lock_pin_update",
                "This profile needs a PIN, and this version of Punktfunk can't send one. Update Punktfunk on this device."
            ),
            worded(
                ProfileLocked,
                "close_lock_key_failed",
                "Couldn't confirm it's you on this device. Type this profile's PIN."
            ),
            worded(
                ProfileLocked,
                "close_lock_pin_wrong",
                "That isn't this profile's PIN."
            ),
        ]
    );
    let Heard::Closed(ProfileLocked, wait, Some(id)) = &heard[4] else {
        panic!("the device waits: {:?}", heard[4]);
    };
    assert!(
        wait.starts_with("Too many wrong PINs. Try again in "),
        "{wait}"
    );
    assert!(id.starts_with("close_lock_pin_wait_"), "{id}");

    let dials = vec![
        (KID_PROFILE, offers(true), pw("2468", true)),
        (KID_PROFILE, offers(true), Sends::Nothing),
    ];
    let (heard, lock_file) = dial_host(19808, false, locked, dials);
    assert_eq!(heard, [kid_seat(19808), kid_seat(19808)]);
    let file = pf_seats::profile_locks::Locks::parse(&std::fs::read(lock_file).unwrap()).unwrap();
    let entries = file.profiles[KID_PROFILE].list.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, pf_seats::ipc::DeviceKind::Stay);
    assert_eq!(entries[0].name, "Kid's tablet", "its pairing name");
}

/// A device whose PIN enrolled a key opens the profile with the key's proof once it left: a
/// signature over a fresh challenge for this profile, this device and the host it pinned. Then
/// it is present and needs nothing. A proof for another profile is turned back to the PIN
/// prompt with the sentence that says so; with no PIN to fall back on, the device is refused.
#[test]
fn a_locked_profile_opens_with_an_enrolled_key() {
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_ASN1_SIGNING};
    use punktfunk_core::reject::RejectReason::ProfileLocked;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let pair = Arc::new(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap());
    let public = hex::encode(pair.public_key().as_ref());
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let keyed = |pin: serde_json::Value| {
        let public = public.clone();
        move |fp: &str| {
            let device = serde_json::json!({"fingerprint": fp, "name": "Kid's tablet",
                "key": {"alg": "p256", "public": public}, "added_unix": 1, "last_unix": 1});
            let lock = serde_json::json!({"locked": true, "pin": pin, "devices": [device]});
            serde_json::json!({"version": 1, "profiles": {KID_PROFILE: lock}})
        }
    };
    let proof = |signed_for: &'static str| {
        let pair = Arc::clone(&pair);
        let sign = move |profiles: &crate::profiles::Profiles, device: &str, host: &[u8; 32]| {
            let locks = profiles.locks();
            let challenge = locks.challenge(KID_PROFILE, KID_PROFILE, device).unwrap();
            let d = pf_seats::unlock::fingerprint_bytes(device).unwrap();
            let m = v2msg::profile_unlock_signed_message(&challenge, signed_for, &d, host).unwrap();
            let signature = pair
                .sign(&SystemRandom::new(), &m)
                .unwrap()
                .as_ref()
                .to_vec();
            let secret = v2msg::Zeroizing::new(signature);
            v2msg::ProfileUnlock::new(v2msg::UNLOCK_KEY_PROOF, secret, false, 0, Vec::new())
                .unwrap()
        };
        Sends::Signed(Box::new(sign))
    };
    let dials = vec![
        (KID_PROFILE, offers(true), proof(KID_PROFILE)),
        (KID_PROFILE, offers(true), Sends::Nothing),
    ];
    let (heard, _) = dial_host(19813, false, keyed(pin.clone()), dials);
    assert_eq!(heard, [kid_seat(19813), kid_seat(19813)]);

    let failed = "Couldn't confirm it's you on this device. Type this profile's PIN.";
    let dials = vec![(KID_PROFILE, offers(true), proof("0123456789ab"))];
    let (heard, _) = dial_host(19814, false, keyed(pin), dials);
    let key_failed = Some("close_lock_key_failed".to_string());
    assert_eq!(
        heard,
        [Heard::Closed(ProfileLocked, failed.into(), key_failed)]
    );
    let dials = vec![(KID_PROFILE, offers(true), proof("0123456789ab"))];
    let (heard, _) = dial_host(19815, false, keyed(serde_json::Value::Null), dials);
    assert_eq!(heard, [not_allowed()]);
}

/// A session on a locked profile ends once its device is signed out, with the sentence that says
/// so.
#[test]
fn signing_a_device_out_ends_its_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = crate::test_support::scratch();
    let owner = serde_json::json!({"id": OWNER_PROFILE, "display_name": "Enrico",
        "os_account": {"kind": "operator"}});
    let file = serde_json::json!({"version": 1, "profiles": [owner]});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    let lock = serde_json::json!({"locked": true, "devices": [listed(&fp)]});
    let locks = serde_json::json!({"version": 1, "profiles": {OWNER_PROFILE: lock}});
    std::fs::write(dir.join(pf_seats::profile_locks::FILE), locks.to_string()).unwrap();
    let profiles = Arc::new(crate::profiles::Profiles::load_with(
        Some(dir.join("profiles.json")),
        None,
    ));
    let np = NativePairing::load_with(Some(dir.join("punktfunk1-paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    np.add_with_access("Kid's tablet", &fp, None).unwrap();
    let host = spawn_profile_host(19804, 1, np, profiles.clone());
    std::thread::sleep(std::time::Duration::from_millis(500));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (code, reason) = rt.block_on(async {
        let (conn, _send, _recv, _welcome, _media) = raw_session(19804, (&cert, &key)).await;
        let signed_out = profiles.locks().edit(OWNER_PROFILE, |lock, _| {
            lock.list.sign_out(None);
        });
        signed_out.unwrap();
        let closed = tokio::time::timeout(std::time::Duration::from_secs(10), conn.closed());
        match closed.await.expect("the host ends the session") {
            quinn::ConnectionError::ApplicationClosed(ac) => (
                u64::from(ac.error_code),
                String::from_utf8(ac.reason.to_vec()).unwrap(),
            ),
            other => panic!("expected the host's close, got {other:?}"),
        }
    });
    host.join().unwrap().unwrap();
    let unavailable = punktfunk_core::reject::RejectReason::SeatUnavailable.close_code();
    assert_eq!(code, u64::from(unavailable));
    assert_eq!(reason, "This device was signed out of this profile.");
}

/// A dial that announces an unlock starts a stopped made seat only as a wake would: for a device
/// whose unlock opened the profile's lock, or one holding the launch grant. Any other device is
/// told the seat is down, with nothing started and no `Pending`.
#[test]
fn a_dial_starts_a_stopped_seat_only_as_a_wake_would() {
    use crate::native::unlock::fake::{self, Fake};
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let port = 19821;
    let dir = crate::test_support::scratch();
    let (open_seat, locked_seat) = ("0a".repeat(16), "0b".repeat(16));
    let stopped = |id: &str| {
        let mut seat = fake::person(id, port + 1000);
        seat.kind = pf_seats::model::RowKind::made();
        seat.fingerprint = None;
        seat.runtime.state = pf_seats::RuntimeState::Stopped;
        seat
    };
    let seat = |id: &str, name: &str, on: &str| {
        serde_json::json!({"id": id, "display_name": name,
            "os_account": {"kind": "seat", "seat": on}})
    };
    let file = serde_json::json!({"version": 1, "profiles": [
        {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
        seat(KID_PROFILE, "Kid", &locked_seat),
        seat(SHARER_PROFILE, "Guest", &open_seat),
    ]});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let locks = serde_json::json!({"version": 1,
        "profiles": {KID_PROFILE: {"locked": true, "pin": pin}}});
    std::fs::write(dir.join(pf_seats::profile_locks::FILE), locks.to_string()).unwrap();
    let profiles = Arc::new(crate::profiles::Profiles::load_with(
        Some(dir.join("profiles.json")),
        None,
    ));
    let np = NativePairing::load_with(Some(dir.join("punktfunk1-paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    let pad = endpoint::generate_identity_mldsa87().unwrap();
    let couch = endpoint::generate_identity_mldsa87().unwrap();
    let fp =
        |(cert, _): &(String, String)| hex::encode(endpoint::fingerprint_of_pem(cert).unwrap());
    let controller_only = crate::native_pairing::Access {
        grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
        expires_unix: None,
        until_disconnect: false,
    };
    np.add_with_access("Pad", &fp(&pad), Some(controller_only))
        .unwrap();
    np.add_with_access("Couch", &fp(&couch), None).unwrap();
    let sup = Arc::new(Fake::new(
        vec![stopped(&open_seat), stopped(&locked_seat)],
        |_| Ok(pf_seats::ipc::CommandResult::Left),
    ));
    let _armed = [
        fake::arm(&fp(&pad), sup.clone()),
        fake::arm(&fp(&couch), sup),
    ];
    let host = spawn_profile_host(port, 3, np, profiles);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // A started seat holds the dial with `Pending`s until it runs.
    let dial = |(cert, key): &(String, String), profile, pin: &str| {
        let sends = Sends::Unlock(password(pin, false, None));
        let identity = (cert.as_str(), key.as_str());
        let dialled = dial_until_held(port, identity, (profile, None), offers(true), sends);
        let wait = std::time::Duration::from_secs(5);
        rt.block_on(async { tokio::time::timeout(wait, dialled).await })
            .expect("the host answers the dial")
    };

    let refused = dial(&pad, SHARER_PROFILE, "0000");
    let unavailable = punktfunk_core::reject::RejectReason::SeatUnavailable;
    assert!(
        matches!(refused, (0, Heard::Closed(r, ..)) if r == unavailable),
        "{refused:?}"
    );
    assert_eq!(
        dial(&pad, KID_PROFILE, "2468"),
        (1, Heard::Held),
        "its PIN opened the lock: the seat starts"
    );
    assert_eq!(
        dial(&couch, SHARER_PROFILE, "0000"),
        (1, Heard::Held),
        "the launch grant starts it"
    );
    // The last dial's close goes out on a turn of the runtime.
    rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(200)).await });
    host.join().unwrap().unwrap();
}

/// A client that stops reading its control stream is closed once a host write has waited out
/// the control task's bound, rather than leaving the host to queue for it.
#[test]
fn a_client_that_stops_reading_its_control_stream_is_closed() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use punktfunk_core::quic::{endpoint, v2::io as v2io};
    let store = access_store_path("unread");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Stalled", &fp_hex, None).unwrap();
    let host = spawn_access_host(19822, 1, np);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let code = rt.block_on(async {
        let (conn, mut send, _unread, _welcome, _media) =
            raw_session(19822, (cert.as_str(), key.as_str())).await;
        // Each probe makes the host write an echo this client never reads.
        let probe = ClockProbe { t1_ns: 1 };
        let flood = async {
            while v2io::send(&mut send, &probe).await.is_ok() {}
            std::future::pending::<()>().await
        };
        let closed = async {
            tokio::select! {
                code = closed_app_code(&conn) => code,
                () = flood => unreachable!(),
            }
        };
        let wait = std::time::Duration::from_secs(30);
        tokio::time::timeout(wait, closed)
            .await
            .expect("the host closes the session")
    });
    assert_eq!(code, 1, "the host's error close");
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// The host's load reaches a client that announced the feature, and core's client shows it. Any
/// other session holds no receiver, so it is sent no figure and starts no sampler.
#[test]
fn host_load_goes_only_to_a_client_that_announced_it() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    use crate::telemetry::host_load::receivers;
    use punktfunk_core::client::{ConnectParams, NativeClient};
    use punktfunk_core::quic::v2::msg::{decode, StreamConfig, V2Message};
    use punktfunk_core::quic::{endpoint, v2::registry::FEATURE_HOST_LOAD, HostLoad};

    let store = access_store_path("host-load");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access("Couch", &fp_hex, None).unwrap();
    let host = up(19823, spawn_access_host(19823, 3, np));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // The control task holds its receiver, if any, before it sends the first `StreamConfig`.
    let sessions = [
        (Default::default(), StreamConfig::TYPE, 0),
        (
            punktfunk_core::quic::v2::features::FeatureSet::default().with(FEATURE_HOST_LOAD),
            HostLoad::TYPE,
            1,
        ),
    ];
    for (features, until, held) in sessions {
        rt.block_on(async {
            let dial = raw_dial(19823, (cert.as_str(), key.as_str())).await;
            let (conn, _send, mut recv, _welcome, _media) = raw_hello(dial, features).await;
            let told = async {
                loop {
                    let (ty, body) = recv.read_frame().await.expect("a control frame");
                    if ty == until {
                        return body;
                    }
                }
            };
            let body = tokio::time::timeout(HANG, told).await.expect("the frame");
            assert_eq!(receivers(), held);
            if until == HostLoad::TYPE {
                let load = decode::<HostLoad>(until, &body).expect("HostLoad");
                assert!(
                    load.cpu_pct.is_some(),
                    "the box's CPU is measured: {load:?}"
                );
            }
            conn.close(0u32.into(), b"done");
        });
    }
    let mode = punktfunk_core::Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let client = NativeClient::connect(ConnectParams {
        identity: Some((cert, key)),
        ..ConnectParams::new("127.0.0.1", 19823, mode, HANG)
    })
    .expect("core's client connects");
    assert!(
        wait_for(|| client.hud_snapshot().host_load.cpu_pct.is_some()),
        "core's client never showed the box's CPU"
    );
    drop(client);
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}

/// What a characterisation row says of the behaviour it pins. A row that pins an accident gets
/// a variant of its own here until a decision settles it; none is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) enum Verdict {
    Wanted,
}

/// A door gives nothing back on a stop: it exits at once, with the stop's code. The test has
/// its own stop, so it never wakes the shutdown task of a host another test is serving.
#[tokio::test]
async fn a_door_exits_on_a_stop_with_its_code() {
    static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();
    static CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    let (tx, rx) = tokio::sync::oneshot::channel();
    exit_on_stop(&STOP, &CODE, move |code| {
        let _ = tx.send(code);
    });
    CODE.store(3, std::sync::atomic::Ordering::SeqCst);
    STOP.notify_one();
    let code = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
        .await
        .expect("the door heard the stop")
        .unwrap();
    assert_eq!(code, 3);
}

/// A request from the internet lists the device for a PIN and gets no wait. A LAN device parks.
#[test]
fn an_internet_request_is_listed_and_sent_to_its_pin() {
    use crate::native_pairing::{KnockSource, PinAttempt};
    let dir = tempfile::tempdir().unwrap();
    let np = NativePairing::load_with(Some(dir.path().join("paired.json")), None, false).unwrap();
    let ask = |fp: &str, ip: &str| {
        super::list_internet_request(&np, "Friend's Deck", fp, ip.parse().unwrap(), None)
    };
    assert_eq!(ask("aa11", "192.168.1.20"), None);
    assert!(np.pending().is_empty(), "the LAN wait lists it, not this");

    let said = ask("bb22", "203.0.113.7").expect("an internet device is answered");
    assert_eq!(said.id, "close_internet_listed");
    let listed = np.pending();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].source, KnockSource::Wan);

    // The PIN the console makes from that row is the one this device can use.
    np.arm_for(
        std::time::Duration::from_secs(60),
        Some("bb22".into()),
        None,
    );
    let attempt = |fp| np.pin_for_attempt(fp, KnockSource::Wan);
    assert!(matches!(attempt("bb22"), PinAttempt::Pin(_)));
    assert!(matches!(attempt("cc33"), PinAttempt::BoundToOther));
}

/// The device the operator approved through a friend invite gets its pairing record from the
/// ML-DSA-87 handshake, and comes back on that record alone. A device that only knocked waits
/// for the operator as any unpaired device does.
#[test]
fn an_approved_invite_knock_is_paired_by_its_ml_dsa_87_handshake() {
    use crate::invites::knock_tests::{ask, ask_at, asking};
    use crate::invites::tests::{displays, in_an_hour};
    use crate::invites::{Grant, Invites, LinkHost};
    use punktfunk_core::quic::v2::features::FeatureSet;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());

    let store = access_store_path("invite-knock");
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let label = LinkHost { pq: "", name: "PC" };
    let file = store.with_file_name("invites.json");
    // Nothing answers there: the test hands in the knocks itself.
    let server = || "127.0.0.1:9".to_string();
    let shown = displays();
    let invites = Invites::open(file, server, || None, label, np.clone(), shown);
    let invites = Arc::new(invites);
    let grant = Grant {
        grants: punktfunk_core::quic::GRANT_PRESET_VIEW_ONLY,
        secs: Some(3600),
        until_disconnect: false,
        with_invite: false,
        shares_screen: true,
    };
    let invite = invites.create(in_an_hour(), grant).unwrap();
    let identity = || {
        let id = endpoint::generate_identity_mldsa87().unwrap();
        let fp = endpoint::fingerprint_of_pem(&id.0).unwrap();
        (id, fp)
    };
    let ((friend, friend_fp), (stranger, stranger_fp)) = (identity(), identity());
    // Both knock through the invite, and the operator approves one.
    ask(&invites, &invite, friend_fp);
    let knock = asking(&invites, &invite).remove(0);
    assert!(invites.approve(&invite.id, &knock));
    let later = tokio::time::Instant::now();
    ask_at(&invites, &invite, (stranger_fp, 2), None, later);

    let (profiles, on) = (test_profiles(), Some(invites.clone()));
    let identity = crate::identity::ephemeral().unwrap();
    let host = spawn_logged_host(19818, 3, np.clone(), profiles, None, on, identity);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (conn, mut send, _recv, _media) = raw_dial(19818, (&stranger.0, &stranger.1)).await;
        let shows_code = punktfunk_core::quic::v2::registry::FEATURE_DEVICE_CODE;
        let hello = plain_hello(None, FeatureSet::default().with(shows_code));
        punktfunk_core::quic::v2::io::send(&mut send, &hello)
            .await
            .unwrap();
        let waits = || np.pending_contains(&hex::encode(stranger_fp));
        crate::invites::tests::eventually("the stranger knocks here too", waits).await;
        assert!(np.list().is_empty());
        conn.close(0u32.into(), b"");

        for dial in ["the approval", "the record alone"] {
            let id = (&*friend.0, &*friend.1);
            let (conn, _send, _recv, welcome, _media) = raw_session(19818, id).await;
            assert_eq!(welcome.grants, grant.grants, "{dial}");
            let [rec] = &np.list()[..] else {
                panic!("one record")
            };
            assert_eq!(rec.fingerprint, hex::encode(friend_fp));
            assert_eq!(rec.name, "Anna's phone");
            assert_eq!(rec.grants, Some(grant.grants));
            assert!(rec.expires_unix.is_some());
            assert_eq!(rec.pin, None);
            assert_eq!(rec.key_algorithm.as_deref(), Some("mldsa87"));
            // Kept under the name the session looks its display settings up by.
            assert!(shown.get().overlay_for(Some(&rec.fingerprint)).is_some());
            conn.close(0u32.into(), b"");
            invites.close(&invite.id).unwrap();
        }
    });
    host.join().unwrap().unwrap();
}

/// A session the host of a person's desk login let in. It lasts until this drops.
#[cfg(target_os = "linux")]
type AtDesk = RawDial;

/// What a device asks of the host of a person's desk login. The host takes input in each.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asks {
    Stream,
    Pad,
    SpeedTest,
}

/// The host's close, as its code and its message's id.
#[cfg(target_os = "linux")]
async fn close_in_words(conn: &quinn::Connection) -> (u64, String) {
    let quinn::ConnectionError::ApplicationClosed(closed) = conn.closed().await else {
        panic!("the host closes the connection");
    };
    let said = refusal_frame(conn).await.unwrap_or_default();
    (closed.error_code.into(), said.reason_id)
}

/// A device dials the host of a person's desk login. `Err` is the host's refusal.
#[cfg(target_os = "linux")]
async fn dial_desk(
    port: u16,
    identity: &(String, String),
    asks: Asks,
    take_over: bool,
) -> Result<AtDesk, (u64, String)> {
    use punktfunk_core::quic::v2::{io as v2io, msg};
    let (conn, mut send, mut recv, media) = raw_dial(port, (&identity.0, &identity.1)).await;
    let hello = ClientHello {
        take_over,
        probe_only: asks == Asks::SpeedTest,
        ..plain_hello(None, Default::default())
    };
    let sent = match asks {
        Asks::Pad => v2io::send(&mut send, &PadHello(hello)).await,
        _ => v2io::send(&mut send, &hello).await,
    };
    sent.expect("the hello");
    while let Ok((ty, _)) = recv.read_frame().await {
        if ty == ServerHello::TYPE {
            v2io::send(&mut send, &Ready {}).await.expect("Ready");
            return Ok((conn, send, recv, media));
        }
        assert_eq!(ty, msg::Pending::TYPE);
    }
    Err(close_in_words(&conn).await)
}

/// What a refusal by a person's desk reads as.
#[cfg(target_os = "linux")]
fn at_desk() -> (u64, String) {
    let reason = punktfunk_core::reject::RejectReason::SeatUnavailable;
    let id = "apierr_account_at_desk".to_owned();
    (reason.close_code().into(), id)
}

/// What [`desk_host`] hands a test: its folder, the identity of a paired device, and the host's
/// pairing list.
#[cfg(target_os = "linux")]
type DeskHost = (std::path::PathBuf, (String, String), Arc<NativePairing>);

/// The host of a person's desk login on `port`, in a child process that runs `test`. The files
/// `State` and `LockedHint` in its folder are the login's, as a stand-in `loginctl` reads them,
/// which writes each ask to lock or unlock to `asked`. `None` in the parent.
#[cfg(target_os = "linux")]
fn desk_host(test: &str, port: u16) -> Option<DeskHost> {
    use crate::session_launch::launch_rows::in_scratch_child_with;
    use std::os::unix::fs::PermissionsExt as _;
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().to_str().unwrap();
    let path = format!("{folder}:{}", std::env::var("PATH").unwrap_or_default());
    let at_the_desk = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_SEAT_OWN_ACCOUNT", "1"),
        ("PUNKTFUNK_SEAT_DESK", "1"),
        ("PUNKTFUNK_TRUST_DIR", folder),
        ("RUNTIME_DIRECTORY", folder),
        ("PATH", &path),
    ];
    if !in_scratch_child_with(module_path!(), test, &at_the_desk) {
        return None;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let loginctl = trust.join("loginctl");
    let script = r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case $1 in
list-sessions) echo "7 $(id -u) $(id -un) seat0 tty2" ;;
show-session)
    printf 'Id=7\nName=%s\nUser=%s\nSeat=seat0\nClass=user\nRemote=no\n' "$(id -un)" "$(id -u)"
    printf 'State=%s\nLockedHint=%s\n' "$(cat State)" "$(cat LockedHint)" ;;
lock-session) echo yes >LockedHint && echo "$*" >>asked ;;
unlock-session) echo no >LockedHint && echo "$*" >>asked ;;
esac
"#;
    std::fs::write(&loginctl, script).unwrap();
    std::fs::set_permissions(&loginctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let body = serde_json::json!({"version": 1, "profiles": [
        {"id": PERSON, "display_name": "Jane", "os_account": {"kind": "seat", "seat": PERSON_SEAT}},
    ]});
    std::fs::write(trust.join("profiles.json"), body.to_string()).unwrap();
    std::fs::write(trust.join("seat-defaults.json"), r#"{"takeover": true}"#).unwrap();
    let np = NativePairing::load_with(Some(trust.join("paired.json")), None, false).unwrap();
    let identity = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
    np.add_with_access("Jane's phone", &fp, None).unwrap();
    let profiles =
        crate::profiles::Profiles::load_box(trust.join("profiles.json"), Some(PERSON_SEAT.into()));
    let np = Arc::new(np);
    let host = spawn_profile_host(port, 99, np.clone(), Arc::new(profiles));
    drop(up(port, host));
    Some((trust, identity, np))
}

/// Puts the login of [`desk_host`]'s person in logind's `state`, its lock screen up or not.
#[cfg(target_os = "linux")]
fn set_login(folder: &std::path::Path, (state, locked): (&str, &str)) {
    std::fs::write(folder.join("State"), state).unwrap();
    std::fs::write(folder.join("LockedHint"), locked).unwrap();
}

#[cfg(target_os = "linux")]
const LOCKED: (&str, &str) = ("active", "yes");
#[cfg(target_os = "linux")]
const OPEN: (&str, &str) = ("active", "no");
#[cfg(target_os = "linux")]
const BEHIND_ANOTHER: (&str, &str) = ("online", "yes");

/// A session that shows no desktop still sends input to it, so a person's desk answers it as it
/// answers a stream: locked it opens, unlocked only for the ask, behind another user never. It
/// asks logind to lift no lock.
#[cfg(target_os = "linux")]
#[test]
fn a_person_s_desk_checks_controllers_and_speed_tests_too() {
    const TEST: &str = "a_person_s_desk_checks_controllers_and_speed_tests_too";
    const PORT: u16 = 20141;
    let Some((folder, identity, _)) = desk_host(TEST, PORT) else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut wrong = Vec::new();
    for (login, take_over, opens) in [
        (LOCKED, false, true),
        (OPEN, false, false),
        (OPEN, true, true),
        (BEHIND_ANOTHER, false, false),
        (BEHIND_ANOTHER, true, false),
    ] {
        set_login(&folder, login);
        for asks in [Asks::Pad, Asks::SpeedTest] {
            let heard = rt.block_on(async {
                let dial = dial_desk(PORT, &identity, asks, take_over);
                let bound = std::time::Duration::from_secs(20);
                tokio::time::timeout(bound, dial).await.expect("an answer")
            });
            let heard = heard.map(drop);
            let want = if opens { Ok(()) } else { Err(at_desk()) };
            if heard != want {
                wrong.push(format!("{login:?} {asks:?} ask={take_over}: {heard:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(!folder.join("asked").exists(), "no lock was touched");
}

/// A dial of an unlocked desk goes by the device's own rule for a seat in use: *Takes over* gets it
/// with or without the ask, *Gets its own screen* only with it, and no other rule does. Nor does
/// any device while the box allows no takeover, nor one that a friend invite let in. A desk
/// behind another user goes to nobody.
#[cfg(target_os = "linux")]
#[test]
fn a_dial_of_an_unlocked_desk_goes_by_the_devices_rule() {
    use crate::vdisplay::policy::{ClientOverlay, DisplayPolicy, ModeConflict};
    const TEST: &str = "a_dial_of_an_unlocked_desk_goes_by_the_devices_rule";
    const PORT: u16 = 20143;
    let Some((folder, _, np)) = desk_host(TEST, PORT) else {
        return;
    };
    let mut boxed = DisplayPolicy::default();
    let mut devices = Vec::new();
    for rule in [
        ModeConflict::Steal,
        ModeConflict::Separate,
        ModeConflict::Join,
        ModeConflict::Reject,
    ] {
        for invited in [false, true] {
            let identity = endpoint::generate_identity_mldsa87().unwrap();
            let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
            match invited {
                true => np.admit_a_friend(&fp),
                false => np.add_with_access("Tablet", &fp, None).unwrap(),
            }
            let mut overlay = ClientOverlay::default();
            overlay.mode_conflict = Some(rule);
            boxed.clients.insert(fp, overlay);
            devices.push((rule, invited, identity));
        }
    }
    let boxed = serde_json::to_vec(&boxed).unwrap();
    std::fs::write(folder.join("display-settings.json"), boxed).unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let dial = |identity, asks, take_over| {
        let dial = dial_desk(PORT, identity, asks, take_over);
        let dial = async { tokio::time::timeout(std::time::Duration::from_secs(20), dial).await };
        rt.block_on(dial).expect("an answer").map(drop)
    };
    let mut wrong = Vec::new();
    for takeover in [true, false] {
        let defaults = serde_json::json!({"takeover": takeover}).to_string();
        std::fs::write(folder.join("seat-defaults.json"), defaults).unwrap();
        for login in [OPEN, BEHIND_ANOTHER] {
            set_login(&folder, login);
            for (rule, invited, identity) in &devices {
                for ask in [false, true] {
                    let by_rule = match rule {
                        ModeConflict::Steal => true,
                        ModeConflict::Separate => ask,
                        ModeConflict::Join | ModeConflict::Reject => false,
                    };
                    let opens = by_rule && takeover && !invited && login == OPEN;
                    let heard = dial(identity, Asks::Pad, ask);
                    let want = if opens { Ok(()) } else { Err(at_desk()) };
                    if heard != want {
                        let case = format!("{rule:?} invited={invited} ask={ask}");
                        wrong.push(format!("{case} takeover={takeover} {login:?}: {heard:?}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    std::fs::write(folder.join("seat-defaults.json"), r#"{"takeover": true}"#).unwrap();
    set_login(&folder, OPEN);
    let (_, _, takes_over) = &devices[0];
    assert_eq!(dial(takes_over, Asks::Stream, false), Ok(()), "a stream");
    assert!(!folder.join("asked").exists(), "left as found");
}

/// Input goes to whoever is in the foreground. So a stream, a speed test and a controller at a
/// person's desk all end once another user's session is in front, with the words a dial there
/// gets, and the host stops. The lock screen that was lifted is asked back. The person who locks
/// or unlocks their own desktop ends nothing.
#[cfg(target_os = "linux")]
#[test]
fn every_session_at_a_person_s_desk_ends_behind_another_user() {
    use std::time::Duration;
    const TEST: &str = "every_session_at_a_person_s_desk_ends_behind_another_user";
    const PORT: u16 = 20142;
    static STOPS: AtomicU32 = AtomicU32::new(0);
    let Some((folder, identity, _)) = desk_host(TEST, PORT) else {
        return;
    };
    let ended = |conn: quinn::Connection| async move {
        let close = close_in_words(&conn);
        let close = tokio::time::timeout(Duration::from_secs(10), close);
        close.await.expect("the session ends")
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for (round, asks) in [Asks::Stream, Asks::SpeedTest].into_iter().enumerate() {
            set_login(&folder, LOCKED);
            let first = dial_desk(PORT, &identity, asks, false).await.expect("in");
            let pad = dial_desk(PORT, &identity, Asks::Pad, false).await;
            let pad = pad.expect("a controller beside it");
            crate::hostsys::desk_lock::watch(|| {
                STOPS.fetch_add(1, Ordering::SeqCst);
            });
            for login in [LOCKED, OPEN] {
                set_login(&folder, login);
                tokio::time::sleep(Duration::from_millis(2500)).await;
                for conn in [&first.0, &pad.0] {
                    assert_eq!(conn.close_reason(), None, "{asks:?} {login:?}");
                }
            }
            assert_eq!(STOPS.load(Ordering::SeqCst), round as u32);

            set_login(&folder, BEHIND_ANOTHER);
            let (first, pad) = tokio::join!(ended(first.0.clone()), ended(pad.0.clone()));
            assert_eq!((first, pad), (at_desk(), at_desk()), "{asks:?}");
            let stopped = async {
                while STOPS.load(Ordering::SeqCst) != round as u32 + 1 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let stopped = tokio::time::timeout(Duration::from_secs(5), stopped).await;
            stopped.expect("the host stops");
            // Only the stream lifted the lock screen. Nobody saw it back behind the other user, so
            // the second watch asks for it once more, and then it is seen.
            let asked = async {
                let all = "unlock-session 7\n".to_owned() + &"lock-session 7\n".repeat(round + 1);
                while std::fs::read_to_string(folder.join("asked")).unwrap() != all {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let asked = tokio::time::timeout(Duration::from_secs(5), asked).await;
            asked.expect("the lock is asked back until it is seen");
        }
    });
}

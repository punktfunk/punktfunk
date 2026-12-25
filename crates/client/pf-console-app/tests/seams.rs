//! The seams' contract, run against the fakes: what every platform implementation must do.

use std::sync::Arc;

use pf_console_app::platform::fake::{
    self, FakeAudio, FakeDisplay, FakeLifecycle, FakePads, FakeStorage, FakeVideo,
};
use pf_console_app::platform::{
    thread_window, AudioOut, Display, PadFeedback, Pads, Platform, Refresh, SocketCalls, Storage,
    SystemCalls,
};

/// A display presents what the UI drew and reads it back at its own size.
#[test]
fn a_display_reads_back_what_was_drawn() {
    let mut display = FakeDisplay::new(64, 36);
    display
        .frame(&mut |canvas| {
            canvas.clear(skia_safe::Color::from_rgb(255, 0, 0));
        })
        .unwrap();
    let frame = display.read_back().unwrap().expect("a read-back");
    assert_eq!((frame.width, frame.height), (64, 36));
    assert_eq!(frame.pixels.len(), 64 * 36 * 4);
    assert_eq!(frame.pixels[..4], [255u8, 0, 0, 255]);
}

/// A port takes exactly one grain per write.
#[test]
fn an_audio_port_takes_whole_grains() {
    let audio = FakeAudio::default();
    let mut port = audio.open(2, 48_000).unwrap();
    let grain = vec![0.0; port.grain_frames() * 2];
    port.write(&grain).unwrap();
    assert!(port.write(&grain[..10]).is_err());
}

/// A pad held down stays reported while nothing changes.
#[test]
fn a_held_pad_stays_held() {
    let mut pads = FakePads::default();
    let held = pf_console_app::platform::PadSample {
        buttons: 1,
        ..Default::default()
    };
    pads.script.lock().unwrap().push_back(vec![held]);
    let mut out = Vec::new();
    pads.poll(&mut out);
    pads.poll(&mut out);
    assert_eq!(out, vec![held, held]);
}

#[test]
fn refresh_converts_to_hz_and_period() {
    assert_eq!(Refresh(119_880).hz(), 120);
    assert_eq!(Refresh(59_940).period_ns(), 16_683_350);
}

/// A window's rates come from what changed since the last one.
#[test]
fn a_socket_window_reads_as_rates() {
    let before = SocketCalls {
        polls: 100,
        batch_reads: 50,
        batch_datagrams: 200,
        ..SocketCalls::default()
    };
    let now = SocketCalls {
        polls: 300,
        batch_reads: 150,
        batch_datagrams: 600,
        batch_read_ns: 20_000_000,
        sends: 40,
        ..before
    };
    let line = now.window(&before, 10.0);
    assert!(line.starts_with("socket calls 10.0s: 34/s"), "{line}");
    assert!(
        line.contains("recvmmsg 10 (4.0 datagrams, 200 us each)"),
        "{line}"
    );
    assert!(
        line.ends_with("50 us a datagram, 0% of the window in recvmmsg"),
        "{line}"
    );
}

/// A window names each kind of request as calls a second and its callers' share of the window;
/// what no kind claims is the rest.
#[test]
fn a_system_call_window_splits_the_requests_by_kind() {
    let sockets_before = SocketCalls::default();
    let sockets = SocketCalls {
        polls: 1_000,
        batch_reads: 1_200,
        batch_read_ns: 7_300_000_000,
        send_tos: 1_300,
        ..SocketCalls::default()
    };
    let before = SystemCalls::default();
    let mut now = SystemCalls {
        calls: 30_000,
        ns: 9_600_000_000,
        poll_ns: 500_000_000,
        send_to_ns: 200_000_000,
        ..SystemCalls::default()
    };
    now.nv[0] = (3_000, 900_000_000);
    now.nv[1] = (2_400, 400_000_000);
    now.nv_opens = 7;
    let line = now.window(&before, &sockets, &sockets_before, 10.0);
    assert!(
        line.starts_with("system calls 10.0s: 3000/s, 96% of the window | sockets: recvmmsg 120 (73.0%), sendto 130 (2.0%), poll 100 (5.0%) waiting"),
        "{line}"
    );
    assert!(
        line.contains("graphics: gpu 300 (9.0%), nvdec 240 (4.0%), vic 0 (0.0%)"),
        "{line}"
    );
    assert!(
        line.contains("other 0 (0.0%), 7 devices opened |"),
        "{line}"
    );
    assert!(line.ends_with("the rest 2110 (3.0%)"), "{line}");
}

/// Threads of one name add up, and the busiest comes first.
#[test]
fn a_thread_window_ranks_the_threads_by_cpu_time() {
    let name = |n: &str, ns: u64| (n.to_string(), ns);
    let before = [
        name("main", 1_000_000_000),
        name("worker", 0),
        name("worker", 0),
    ];
    let now = [
        name("main", 2_000_000_000),
        name("worker", 3_000_000_000),
        name("worker", 1_000_000_000),
        name("late", 500_000_000),
    ];
    assert_eq!(
        thread_window(&now, &before, 10.0),
        "threads 10.0s: worker 40%, main 10%, late 5% of a core"
    );
}

/// The title on fakes: a menu test run draws the console, plays the cue of the press in its
/// script on the pad, captures the menu, writes the verdict and leaves through the one exit.
#[test]
fn a_menu_test_run_leaves_a_bundle_and_exits() {
    let storage = FakeStorage::temp("menu-run");
    std::fs::write(
        storage.data_dir().join("test-run.json"),
        r#"{"scenario":"menu","pads":[{"wait":1},{"press":["right"],"wait":30}]}"#,
    )
    .unwrap();
    let dir = storage.data_dir().to_path_buf();
    let pads = FakePads::default();
    let feedback = pads.feedback.clone();
    let title = std::thread::spawn(move || {
        pf_console_app::run(Platform {
            display: Box::new(FakeDisplay::new(640, 360)),
            video: Arc::new(FakeVideo::default()),
            audio: Arc::new(FakeAudio::default()),
            pads: Box::new(pads),
            storage: Arc::new(storage),
            lifecycle: Box::new(FakeLifecycle::default()),
            log: None,
            device: pf_console_app::platform::DeviceInfo {
                platform: "fake",
                ..Default::default()
            },
            title: fake::title(),
        })
    });
    let exit = title
        .join()
        .expect_err("the title only leaves through Lifecycle::exit");
    assert_eq!(exit.downcast_ref::<&str>(), Some(&"title exited"));
    let felt = feedback.lock().unwrap();
    let still = (0, PadFeedback::Rumble { low: 0, high: 0 });
    assert!(
        felt.len() > 1 && felt[0] != still && felt.last() == Some(&still),
        "{felt:?}"
    );
    assert!(
        !dir.join("test-run.json").exists(),
        "the scenario is consumed"
    );
    let bundle = std::fs::read_dir(dir.join("verdict"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let verdict: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bundle.join("verdict.json")).unwrap()).unwrap();
    assert_eq!(verdict["ok"], true, "{verdict}");
    assert!(bundle.join("frame-menu.png").exists());
    assert!(bundle.join("environment.json").exists());
}

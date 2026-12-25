//! The VR source against a driver over the real socket: the fake driver for the frame path, and
//! a hand-driven socket for the messages a well-behaved driver never sends.
#![cfg(target_os = "linux")]

use pf_capture::{Capturer, Feed, FirstFrame};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use pf_vr::proto::msg::{
    self, dashboard, decode, refuse, Caps, FormatModifier, FrameReady, Haptic, Health, Hello, Msg,
    OtherHeadset, Sender, SessionStart, MAX_MSG,
};
use pf_vr::proto::pose::{tracking, BodyPose, PoseSample};
use pf_vr::proto::shape::{Shape, FLAT};
use pf_vr::proto::{monotonic_ns, seqpacket, MAX_POOL, VERSION, XB24, XB30};
use pf_vr::{OtherVersion, PoolKind, SessionSpec, VrCapturer, VrServer};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use vr_fake_driver::{fake_pose, Options, Report};

fn sock_path() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("pf-vr-{}-{n}/vr.sock", std::process::id()))
}

fn spec(depth: u32) -> SessionSpec {
    SessionSpec {
        headset: SessionStart {
            session: 0,
            eye_width: 64,
            eye_height: 32,
            refresh_mhz: 90_000,
            flags: 0,
            vsync_to_photons_ns: 0,
            ipd_m: 0.063,
            projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
            strongest_shape: FLAT,
        },
        fourcc: XB24,
        pool: PoolKind::Memfd,
        depth,
        encoder_modifiers: None,
    }
}

fn fake(path: &Path, tick_ms: u64) -> (Options, JoinHandle<Result<Report, String>>) {
    let mut opts = Options::new(path.to_path_buf());
    opts.tick = Duration::from_millis(tick_ms);
    let run = opts.clone();
    let driver = std::thread::spawn(move || {
        vr_fake_driver::run(&run).map_err(|failed| format!("{} after {:?}", failed.0, failed.1))
    });
    (opts, driver)
}

/// Two asks at once give the server one socket, which a driver reaches.
#[test]
fn two_listens_at_once_bind_one_socket() {
    let path = sock_path();
    let server = VrServer::new().expect("a server");
    assert!(!server.listening() && !path.exists());
    let began = std::thread::scope(|s| {
        let calls = [0; 2].map(|_| s.spawn(|| server.listen(&path).expect("listen")));
        calls.map(|call| call.join().unwrap())
    });
    assert_ne!(began[0], began[1]);
    still_serves(&server, &path);
    drop(server);
    assert!(!path.exists());
}

fn within(ms: u64) -> FirstFrame {
    FirstFrame::Within(Duration::from_millis(ms))
}

fn dmabuf(frame: &CapturedFrame) -> &pf_frame::DmabufFrame {
    let FramePayload::Dmabuf(d) = &frame.payload else {
        panic!("a vr frame is a dmabuf")
    };
    d
}

/// The frame number the fake driver wrote into the frame's buffer.
fn painted(frame: &CapturedFrame) -> u64 {
    let d = dmabuf(frame);
    let mut bytes = [0u8; 8];
    rustix::io::pread(&d.fd, &mut bytes, u64::from(d.offset)).unwrap();
    u64::from_le_bytes(bytes)
}

/// Which buffer the frame is: each memfd is its own inode.
fn buffer(frame: &CapturedFrame) -> u64 {
    rustix::fs::fstat(&dmabuf(frame).fd).unwrap().st_ino
}

#[test]
fn frames_arrive_in_order_with_pose_and_target_time() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let head = BodyPose {
        position: [0.1, 1.7, -0.2],
        orientation: [1.0, 0.0, 0.0, 0.0],
        tracking: tracking::TRACKED,
        ..BodyPose::default()
    };
    let sample = PoseSample {
        head,
        ..PoseSample::default()
    };
    server.write_pose(&sample);
    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let (opts, driver) = fake(&path, 2);
    let (mut last_frame, mut last_pts) = (0, 0);
    for _ in 0..40 {
        let frame = cap.next_frame(within(5000)).unwrap();
        let n = painted(&frame);
        let meta = control
            .frame(frame.pts_ns)
            .expect("a delivered frame is logged");
        assert_eq!(meta.frame, n);
        assert_eq!(meta.pose, fake_pose(n));
        let now = monotonic_ns();
        assert!(meta.target_ns > now - 1_000_000_000 && meta.target_ns < now + 1_000_000_000);
        assert!(
            n > last_frame && frame.pts_ns > last_pts,
            "{n} after {last_frame}"
        );
        assert_eq!((frame.width, frame.height), (128, 32));
        assert_eq!(frame.format, PixelFormat::Rgbx);
        (last_frame, last_pts) = (n, frame.pts_ns);
    }
    opts.stop.store(true, Ordering::Relaxed);
    let report = driver.join().unwrap().unwrap();
    assert_eq!(report.head, Some(head), "the driver reads the host's poses");
    assert_eq!(report.sessions, 1);
    assert!(server.driver_health().is_some());
}

#[test]
fn a_buffer_returns_only_when_its_hold_drops() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(2)).unwrap();
    let (opts, driver) = fake(&path, 1);
    let a = cap.next_frame(within(5000)).unwrap();
    let mut b = cap.next_frame(within(5000)).unwrap();
    while buffer(&b) == buffer(&a) {
        b = cap.next_frame(within(5000)).unwrap();
    }
    // Both buffers are held: the driver has none, drops every frame, and the loop never waits.
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    assert!(cap.try_latest().unwrap().is_none());
    assert!(started.elapsed() < Duration::from_millis(50));
    assert_eq!(cap.pool_use().unwrap().withheld_peak, 2);
    let held = buffer(&b);
    let freed = buffer(&a);
    drop(a);
    let c = cap.next_frame(within(5000)).unwrap();
    assert_eq!(buffer(&c), freed, "only the freed buffer comes back");
    assert_ne!(buffer(&c), held);
    drop((b, c));
    opts.stop.store(true, Ordering::Relaxed);
    let report = driver.join().unwrap().unwrap();
    assert!(
        report.dropped > 10,
        "the driver dropped frames: {}",
        report.dropped
    );
}

#[test]
fn a_driver_that_dies_ends_the_session_and_the_next_gets_a_fresh_pool() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let (opts, driver) = fake(&path, 2);
    let first = cap.next_frame(within(5000)).unwrap();
    let old = control.frame(first.pts_ns).unwrap().generation;
    opts.stop.store(true, Ordering::Relaxed);
    driver.join().unwrap().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while cap.is_alive() {
        assert!(Instant::now() < deadline, "the session outlived its driver");
        std::thread::sleep(Duration::from_millis(5));
    }
    let err = cap
        .next_frame(within(100))
        .err()
        .expect("a dead session errs")
        .to_string();
    assert!(err.contains("disconnected"), "{err}");
    assert!(cap.try_latest().is_err());
    drop((first, cap));

    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let (opts, driver) = fake(&path, 2);
    let frame = cap.next_frame(within(5000)).unwrap();
    assert!(control.frame(frame.pts_ns).unwrap().generation > old);
    opts.stop.store(true, Ordering::Relaxed);
    let report = driver.join().unwrap().unwrap();
    assert_eq!(report.generations.len(), 1);
    assert!(report.generations[0] > old);
}

/// A driver socket driven by hand.
struct Raw {
    sock: OwnedFd,
    buf: Box<[u8; MAX_MSG]>,
}

impl Raw {
    fn connect(path: &Path) -> Raw {
        let sock = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        rustix::net::connect(&sock, &SocketAddrUnix::new(path).unwrap()).unwrap();
        rustix::net::sockopt::set_socket_timeout(
            &sock,
            rustix::net::sockopt::Timeout::Recv,
            Some(Duration::from_secs(5)),
        )
        .unwrap();
        Raw {
            sock,
            buf: Box::new([0; MAX_MSG]),
        }
    }

    /// Connected, welcomed, and its caps sent: LINEAR XB24 and XB30.
    fn welcomed(path: &Path) -> Raw {
        Raw::welcomed_with(
            path,
            &[FormatModifier::new(XB24, 0), FormatModifier::new(XB30, 0)],
        )
    }

    fn welcomed_with(path: &Path, caps: &[FormatModifier]) -> Raw {
        let mut raw = Raw::connect(path);
        raw.send(&Msg::Hello(Hello::ours()));
        assert!(matches!(raw.recv().unwrap().0, Msg::Welcome(_)));
        raw.send(&Msg::Caps(Box::new(Caps::new(caps).unwrap())));
        raw
    }

    fn send(&self, msg: &Msg) {
        seqpacket::send(self.sock.as_fd(), msg, &[]).unwrap();
    }

    fn recv(&mut self) -> io::Result<(Msg, Vec<OwnedFd>)> {
        let (n, fds) = seqpacket::recv(self.sock.as_fd(), &mut self.buf)?;
        Ok((
            decode(&self.buf[..n], fds.len(), Sender::Host).unwrap(),
            fds,
        ))
    }

    /// The host refused this socket for `reason`, then closed it.
    fn refused(&mut self, reason: u32) {
        match self.recv().unwrap().0 {
            Msg::Refuse(r) => assert_eq!(r.reason, reason, "{r}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            self.recv().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    /// The session start and the pool that follow it: the pool's generation.
    fn session(&mut self) -> u32 {
        assert!(matches!(self.recv().unwrap().0, Msg::SessionStart(_)));
        self.pool()
    }

    fn pool(&mut self) -> u32 {
        self.pool_record().generation
    }

    fn pool_record(&mut self) -> msg::Pool {
        match self.recv().unwrap() {
            (Msg::Pool(p), fds) if fds.len() == p.count as usize => p,
            other => panic!("{other:?}"),
        }
    }

    fn ready(&self, generation: u32, index: u32, frame: u64, range: u32) {
        self.ready_scene(generation, index, frame, range, (0, 0, 0));
    }

    /// An SDR frame with `shape`.
    fn ready_shaped(&self, generation: u32, index: u32, frame: u64, shape: Shape) {
        self.send(&Msg::FrameReady(FrameReady {
            shape,
            ..sdr(generation, index, frame)
        }));
    }

    /// `scene`: whether an HDR game runs, the dashboard's state, and the VR game's process.
    fn ready_scene(
        &self,
        generation: u32,
        index: u32,
        frame: u64,
        range: u32,
        scene: (u16, u16, u32),
    ) {
        let (hdr_game, dashboard, vr_pid) = scene;
        self.send(&Msg::FrameReady(FrameReady {
            range,
            hdr_game,
            dashboard,
            vr_pid,
            ..sdr(generation, index, frame)
        }));
    }
}

/// A flat SDR frame of no game.
fn sdr(generation: u32, index: u32, frame: u64) -> FrameReady {
    FrameReady {
        frame,
        target_ns: monotonic_ns(),
        generation,
        index,
        range: msg::range::SDR,
        hdr_game: 0,
        dashboard: dashboard::UNKNOWN,
        vr_pid: 0,
        pose: fake_pose(frame),
        shape: FLAT,
    }
}

/// The host survives each refusal: a good driver still streams.
fn still_serves(server: &VrServer, path: &Path) {
    let mut cap = server.open(spec(2)).unwrap();
    let (opts, driver) = fake(path, 2);
    cap.next_frame(within(5000)).unwrap();
    opts.stop.store(true, Ordering::Relaxed);
    driver.join().unwrap().unwrap();
}

#[test]
fn a_ready_for_a_replaced_pool_is_dropped() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let mut raw = Raw::welcomed(&path);
    let g1 = raw.session();
    raw.ready(g1, 0, 1, msg::range::SDR);
    let frame = cap.next_frame(within(5000)).unwrap();
    assert_eq!(control.frame(frame.pts_ns).unwrap().generation, g1);
    drop(frame);
    assert!(matches!(raw.recv().unwrap().0, Msg::Free(f) if f.generation == g1 && f.index == 0));

    control.replace_pool(XB30).unwrap();
    let g2 = raw.pool();
    assert!(g2 > g1);
    raw.ready(g1, 1, 2, msg::range::SDR);
    assert!(cap.next_frame(within(200)).is_err());
    assert!(cap.is_alive(), "a stale ready is no fault");
    raw.ready(g2, 0, 3, msg::range::PQ);
    let frame = cap.next_frame(within(5000)).unwrap();
    assert_eq!(frame.format, PixelFormat::X2Bgr10);
    assert_eq!(control.frame(frame.pts_ns).unwrap().generation, g2);
    assert!(cap.colour().hdr_meta.is_some());
}

#[test]
fn a_bad_buffer_index_ends_the_link() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let mut raw = Raw::welcomed(&path);
    let g = raw.session();
    raw.ready(g, 5, 1, msg::range::SDR);
    raw.refused(refuse::PROTOCOL);
    assert!(cap.next_frame(within(1000)).is_err());
    drop(cap);
    still_serves(&server, &path);
}

#[test]
fn a_ready_for_a_buffer_the_host_holds_ends_the_link() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let mut raw = Raw::welcomed(&path);
    let g = raw.session();
    raw.ready(g, 1, 1, msg::range::SDR);
    let held = cap.next_frame(within(5000)).unwrap();
    raw.ready(g, 1, 2, msg::range::SDR);
    raw.refused(refuse::PROTOCOL);
    drop((held, cap));
    still_serves(&server, &path);
}

#[test]
fn another_version_is_refused_with_its_reason() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    for theirs in [6, 99] {
        let r = dial_as(&path, theirs);
        assert_eq!((r.reason, r.host_version), (refuse::VERSION, 7));
        assert!(r.to_string().contains("install matching versions"), "{r}");
    }
    still_serves(&server, &path);
}

/// The host's refusal of a driver that says it speaks `version`.
fn dial_as(path: &Path, version: u32) -> msg::Refuse {
    let mut raw = Raw::connect(path);
    let magic = pf_vr::proto::MAGIC;
    raw.send(&Msg::Hello(Hello { magic, version }));
    match raw.recv().unwrap().0 {
        Msg::Refuse(r) => r,
        other => panic!("{other:?}"),
    }
}

/// A refused driver of another version counts while no driver is connected and its process
/// runs. The process here is a second run of this test, which dials once and waits for the end
/// of its input.
#[test]
fn a_refused_version_counts_while_its_process_runs() {
    const DIALS: &str = "PF_VR_TEST_DIALS";
    if let Some(path) = std::env::var_os(DIALS) {
        dial_as(Path::new(&path), VERSION - 1);
        io::stdin().read_line(&mut String::new()).unwrap();
        return;
    }
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    assert_eq!(server.other_version(), None);

    let pid = std::process::id();
    dial_as(&path, VERSION + 1);
    let newer = OtherVersion {
        version: VERSION + 1,
        pid,
    };
    assert_eq!(server.other_version(), Some(newer));
    let good = Raw::welcomed(&path);
    assert_eq!(server.other_version(), None, "a driver is connected");
    drop(good);
    until(|| !server.driver_connected());
    assert_eq!(server.other_version(), None, "a driver was connected since");
    let good = Raw::welcomed(&path);
    dial_as(&path, VERSION + 1);
    assert_eq!(server.other_version(), None, "beside a connected driver");
    drop(good);
    until(|| !server.driver_connected());
    assert_eq!(server.other_version(), Some(newer));

    let mut steamvr = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_refused_version_counts_while_its_process_runs"])
        .env(DIALS, &path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let older = OtherVersion {
        version: VERSION - 1,
        pid: steamvr.id(),
    };
    until(|| server.other_version() == Some(older));
    // Closes its input first.
    assert!(steamvr.wait().unwrap().success());
    assert_eq!(server.other_version(), None, "its process has ended");
}

/// Wait for `pred`, at most 30 s.
fn until(pred: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !pred() {
        assert!(Instant::now() < deadline, "it never came true");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_oversized_message_is_refused() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::welcomed(&path);
    rustix::net::send(
        &raw.sock,
        &[0u8; MAX_MSG + 1],
        rustix::net::SendFlags::empty(),
    )
    .unwrap();
    raw.refused(refuse::PROTOCOL);
    let mut raw = Raw::connect(&path);
    rustix::net::send(
        &raw.sock,
        &[0u8; MAX_MSG + 1],
        rustix::net::SendFlags::empty(),
    )
    .unwrap();
    raw.refused(refuse::PROTOCOL);
    still_serves(&server, &path);
}

#[test]
fn too_many_descriptors_are_refused() {
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    use std::mem::MaybeUninit;
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let pipes: Vec<_> = (0..=MAX_POOL).map(|_| std::io::pipe().unwrap()).collect();
    let fds: Vec<BorrowedFd> = pipes.iter().map(|(r, _)| r.as_fd()).collect();
    let mut out = [0u8; MAX_MSG];
    for welcomed in [false, true] {
        let mut raw = if welcomed {
            Raw::welcomed(&path)
        } else {
            Raw::connect(&path)
        };
        let n = Msg::Hello(Hello::ours()).encode(&mut out);
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_POOL + 1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        let bytes = [io::IoSlice::new(&out[..n])];
        rustix::net::sendmsg(&raw.sock, &bytes, &mut control, SendFlags::empty()).unwrap();
        raw.refused(refuse::PROTOCOL);
    }
    still_serves(&server, &path);
}

#[test]
fn a_driver_of_another_user_is_refused() {
    let path = sock_path();
    let other = rustix::process::geteuid().as_raw() + 1;
    let _server = VrServer::bind_for(&path, other).unwrap();
    let err = pf_vr::proto::driver::DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)])
        .err()
        .expect("refused");
    assert!(err.to_string().contains("another user"), "{err}");
}

#[test]
fn a_second_driver_is_refused_while_one_is_connected() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let _first = Raw::welcomed(&path);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server.driver_connected() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut second = Raw::connect(&path);
    second.send(&Msg::Hello(Hello::ours()));
    second.refused(refuse::BUSY);
}

/// The driver's other-headset report reaches the server and ends with its link; a quit goes to
/// the connected driver only, and only when its process is the one asked for.
#[test]
fn the_server_hears_another_headset_and_sends_quit() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    assert!(!server.quit_steamvr(|_| true));
    let mut raw = Raw::welcomed(&path);
    raw.send(&Msg::OtherHeadset(OtherHeadset { active: 1 }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server.other_headset() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!server.quit_steamvr(|_| false));
    let mut peer = None;
    assert!(server.quit_steamvr(|pid| {
        peer = Some(pid);
        true
    }));
    assert_eq!(peer, Some(std::process::id()), "the driver's pid");
    assert!(matches!(raw.recv().unwrap().0, Msg::Quit(_)));
    drop(raw);
    while server.driver_connected() || server.other_headset() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The host is told of each haptic once it can drain it. A driver that leaves stops both hands,
/// after what it sent, and says it left.
#[test]
fn a_driver_that_leaves_stops_both_hands() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let (tell, heard) = std::sync::mpsc::channel();
    server.on_haptic(move |driver| tell.send(driver).unwrap());
    let raw = Raw::welcomed(&path);
    let buzz = Haptic {
        device: msg::device::RIGHT,
        frequency_hz: 160.0,
        amplitude: 0.5,
        duration_s: 10.0,
    };
    raw.send(&Msg::Haptic(buzz));
    let news = || heard.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(news(), "the driver is there");
    assert_eq!(server.drain_haptics(), [buzz]);
    server.vibrate(buzz);
    assert!(news());
    drop(raw);
    assert!(!news(), "the driver left");
    let played = server.drain_haptics();
    let sent: Vec<_> = played.iter().map(|h| (h.device, h.amplitude)).collect();
    assert_eq!(sent, [(1, 0.5), (0, 0.0), (1, 0.0)]);
}

#[test]
fn a_flood_of_messages_is_refused() {
    let path = sock_path();
    let _server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::welcomed(&path);
    let mut out = [0u8; MAX_MSG];
    let n = Msg::Health(Health {
        frames_dropped: 0,
        semaphore: 0,
        presents_late: 0,
    })
    .encode(&mut out);
    for _ in 0..=pf_vr::MAX_PER_SECOND {
        if rustix::net::send(&raw.sock, &out[..n], rustix::net::SendFlags::NOSIGNAL).is_err() {
            break;
        }
    }
    let refusal = loop {
        match raw.recv() {
            Ok((Msg::Refuse(r), _)) => break r,
            Ok(_) => {}
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(refusal.reason, refuse::RATE);
}

#[test]
fn a_silent_connection_is_refused_in_time() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::connect(&path);
    raw.refused(refuse::TIMEOUT);
    still_serves(&server, &path);
}

#[test]
fn the_socket_is_private_to_its_user() {
    use std::os::unix::fs::PermissionsExt;
    let path = sock_path();
    let _server = VrServer::bind(&path).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert!(
        VrServer::bind(&path).is_err(),
        "a live socket is not taken over"
    );
}

#[allow(dead_code)]
fn _capturer_is_send(c: VrCapturer) -> Box<dyn Capturer + Send> {
    Box::new(c)
}

/// The welcome's descriptor takes no write, so no driver can change what the next one reads.
#[test]
fn a_driver_cannot_write_the_pose_plane() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::connect(&path);
    raw.send(&Msg::Hello(Hello::ours()));
    let (msg, fds) = raw.recv().unwrap();
    assert!(matches!(msg, Msg::Welcome(_)));
    assert!(rustix::io::pwrite(&fds[0], &[0xAA; 8], 0).is_err());
    drop((raw, fds));
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.driver_connected() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    pf_vr::proto::driver::DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).unwrap();
}

#[test]
fn a_pool_replaced_before_the_driver_connects_keeps_its_format() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let cap = server.open(spec(2)).unwrap();
    cap.control().replace_pool(XB30).unwrap();
    let mut raw = Raw::welcomed(&path);
    assert!(matches!(raw.recv().unwrap().0, Msg::SessionStart(_)));
    assert_eq!(raw.pool_record().fourcc, XB30);
}

/// A driver that lists no XB30 keeps the XB24 pool it has, and its frames keep arriving.
#[test]
fn a_pool_that_cannot_be_lent_leaves_the_last_one() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(2)).unwrap();
    let mut raw = Raw::welcomed_with(&path, &[FormatModifier::new(XB24, 0)]);
    let g = raw.session();
    let err = cap.control().replace_pool(XB30).unwrap_err().to_string();
    assert!(err.contains("lend a vr pool"), "{err}");
    assert!(cap.colour().hdr_meta.is_none(), "the pool is still 8-bit");
    raw.ready(g, 0, 1, msg::range::SDR);
    let frame = cap.next_frame(within(5000)).unwrap();
    assert_eq!(frame.format, PixelFormat::Rgbx);
    assert_eq!(cap.control().frame(frame.pts_ns).unwrap().generation, g);
}

#[test]
fn a_first_pool_that_cannot_be_lent_ends_the_session() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(2)).unwrap();
    let _raw = Raw::welcomed_with(&path, &[FormatModifier::new(XB30, 0)]);
    let err = cap.next_frame(within(5000)).err().unwrap().to_string();
    assert!(err.contains("lend a vr pool"), "{err}");
    assert!(!cap.is_alive());
}

/// The host learns from each frame whether an HDR game runs, also while the driver writes SDR,
/// and apart from it the dashboard's state and which VR game draws. A value the protocol does not
/// name ends the link.
#[test]
fn a_frame_says_which_games_run() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let mut raw = Raw::welcomed(&path);
    let g = raw.session();
    let scenes = [
        (1, (0, dashboard::UNKNOWN, 0)),
        (2, (1, dashboard::CLOSED, 0)),
        (1, (0, dashboard::OPEN, 883_031)),
    ];
    for (n, scene) in scenes {
        raw.ready_scene(g, n, n.into(), msg::range::SDR, scene);
        let frame = cap.next_frame(within(5000)).unwrap();
        let meta = control.frame(frame.pts_ns).unwrap();
        let got: (u16, u16, u32) = (meta.hdr_game.into(), meta.dashboard, meta.vr_pid);
        assert_eq!(got, scene);
        assert_eq!(server.dashboard(), scene.1);
    }
    raw.ready_scene(g, 0, 3, msg::range::SDR, (0, 3, 0));
    while !matches!(raw.recv().unwrap().0, Msg::Refuse(r) if r.reason == refuse::PROTOCOL) {}
    assert!(cap.next_frame(within(1000)).is_err());
}

/// The server keeps the dashboard's state of the newest frame, and none once its driver has left.
#[test]
fn the_dashboards_state_ends_with_its_driver() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    assert_eq!(server.dashboard(), dashboard::UNKNOWN);
    let mut cap = server.open(spec(3)).unwrap();
    let control = cap.control();
    let (opts, driver) = fake(&path, 10);
    let deadline = Instant::now() + Duration::from_secs(30);
    for scene in [(dashboard::CLOSED, 0), (dashboard::OPEN, 883_031)] {
        opts.dashboard.store(scene.0, Ordering::Relaxed);
        opts.vr_pid.store(scene.1, Ordering::Relaxed);
        loop {
            let frame = cap.next_frame(within(5000)).unwrap();
            let meta = control.frame(frame.pts_ns).unwrap();
            if (meta.dashboard, meta.vr_pid) == scene {
                break;
            }
            assert!(Instant::now() < deadline, "{meta:?}");
        }
        assert_eq!(server.dashboard(), scene.0);
    }
    opts.stop.store(true, Ordering::Relaxed);
    driver.join().unwrap().unwrap();
    until(|| !server.driver_connected());
    assert_eq!(server.dashboard(), dashboard::UNKNOWN);
}

/// A session does not begin with the dashboard's state of the last one: it may have changed while
/// no frames came.
#[test]
fn a_session_begins_without_the_last_ones_dashboard() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(3)).unwrap();
    let mut raw = Raw::welcomed(&path);
    let g = raw.session();
    raw.ready_scene(g, 0, 1, msg::range::SDR, (0, dashboard::OPEN, 0));
    drop(cap.next_frame(within(5000)).unwrap());
    assert!(matches!(raw.recv().unwrap().0, Msg::Free(_)));
    assert_eq!(server.dashboard(), dashboard::OPEN);
    drop(cap);
    assert!(matches!(raw.recv().unwrap().0, Msg::SessionEnd(_)));

    let mut cap = server.open(spec(3)).unwrap();
    assert_eq!(server.dashboard(), dashboard::UNKNOWN);
    let g = raw.session();
    raw.ready_scene(g, 0, 2, msg::range::SDR, (0, dashboard::CLOSED, 0));
    cap.next_frame(within(5000)).unwrap();
    assert_eq!(server.dashboard(), dashboard::CLOSED);
}

/// The server's drop joins the thread that runs handshakes, so a connection mid-handshake is
/// closed, never welcomed.
#[test]
fn dropping_the_server_mid_handshake_welcomes_no_driver() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::connect(&path);
    std::thread::sleep(Duration::from_millis(100));
    drop(server);
    let _ = seqpacket::send(raw.sock.as_fd(), &Msg::Hello(Hello::ours()), &[]);
    match raw.recv() {
        Ok((msg, _)) => panic!("{msg:?}"),
        Err(e) => assert_ne!(e.kind(), io::ErrorKind::WouldBlock, "{e}"),
    }
}

/// Descriptors riding on a refused message are closed, in the handshake and after it: once the
/// test drops its own read ends, a write finds no reader left.
#[test]
fn refused_descriptors_are_closed() {
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    use std::io::Write;
    use std::mem::MaybeUninit;
    let path = sock_path();
    let _server = VrServer::bind(&path).unwrap();
    let mut out = [0u8; MAX_MSG];
    let n = Msg::Hello(Hello::ours()).encode(&mut out);
    for welcomed in [false, true] {
        let mut raw = Raw::connect(&path);
        if welcomed {
            raw.send(&Msg::Hello(Hello::ours()));
            raw.recv().unwrap();
        }
        let (readers, mut writers): (Vec<_>, Vec<_>) =
            (0..MAX_POOL).map(|_| std::io::pipe().unwrap()).unzip();
        {
            let fds: Vec<BorrowedFd> = readers.iter().map(|r| r.as_fd()).collect();
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_POOL))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
            let bytes = [io::IoSlice::new(&out[..n])];
            rustix::net::sendmsg(&raw.sock, &bytes, &mut control, SendFlags::empty()).unwrap();
        }
        raw.refused(refuse::PROTOCOL);
        drop(readers);
        for w in &mut writers {
            let err = w.write_all(b"x").unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::BrokenPipe, "welcomed {welcomed}");
        }
    }
}

/// Connections that never say hello hold up no driver that does.
#[test]
fn silent_connections_hold_up_no_driver() {
    let path = sock_path();
    let _server = VrServer::bind(&path).unwrap();
    let mut silent = Vec::new();
    for _ in 0..20 {
        let s = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .unwrap();
        if rustix::net::connect(&s, &SocketAddrUnix::new(&path).unwrap()).is_ok() {
            silent.push(s);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let started = Instant::now();
    pf_vr::proto::driver::DriverLink::connect(&path, &[FormatModifier::new(XB24, 0)]).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
}

/// PQ comes only in an XB30 pool and SDR only in an XB24 one; a mismatch ends the link.
#[test]
fn a_ready_whose_range_does_not_fit_its_pool_ends_the_link() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut cap = server.open(spec(2)).unwrap();
    let mut raw = Raw::welcomed(&path);
    let g = raw.session();
    raw.ready(g, 0, 1, msg::range::PQ);
    raw.refused(refuse::PROTOCOL);
    assert!(cap.next_frame(within(1000)).is_err());
}

/// A session whose client reads shapes up to `strongest`.
fn shaped(strongest: Shape) -> SessionSpec {
    let mut spec = spec(3);
    spec.headset.strongest_shape = strongest;
    spec
}

/// The driver is told the session's strongest shape, and each frame keeps its own, up to that one,
/// also once newer frames came.
#[test]
fn a_frame_keeps_its_shape() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let strongest = [1.0, 0.8];
    let mut cap = server.open(shaped(strongest)).unwrap();
    let control = cap.control();
    let mut raw = Raw::welcomed(&path);
    match raw.recv().unwrap().0 {
        Msg::SessionStart(s) => assert_eq!(s.strongest_shape, strongest),
        other => panic!("{other:?}"),
    }
    let g = raw.pool();
    let frames = [(0, [0.487, 0.565]), (1, strongest), (2, FLAT)].map(|(n, shape)| {
        raw.ready_shaped(g, n, n.into(), shape);
        (cap.next_frame(within(5000)).unwrap().pts_ns, shape)
    });
    for (pts_ns, shape) in frames {
        assert_eq!(control.frame(pts_ns).unwrap().shape, shape);
    }
}

/// One axis over the strongest shape is enough, and a session of no shape takes flat frames alone.
#[test]
fn a_frame_over_the_strongest_shape_ends_the_link() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let over = 0.8f32.next_up();
    for (strongest, shape) in [
        ([1.0, 0.8], [0.5, over]),
        ([0.8, 1.0], [over, 0.5]),
        (FLAT, [0.01, 0.0]),
        (FLAT, [0.0, 0.01]),
    ] {
        let mut cap = server.open(shaped(strongest)).unwrap();
        let mut raw = Raw::welcomed(&path);
        let g = raw.session();
        raw.ready_shaped(g, 0, 1, shape);
        raw.refused(refuse::PROTOCOL);
        assert!(cap.next_frame(within(1000)).is_err());
    }
    still_serves(&server, &path);
}

/// A frame of the last session that arrives in the next one is dropped, whatever its shape: the
/// link stays, and the next session's own frames arrive.
#[test]
fn a_late_frame_with_another_sessions_shape_is_dropped() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    let mut raw = Raw::welcomed(&path);
    for (last, next) in [
        ([1.0, 0.8], FLAT),
        (FLAT, [1.0, 0.8]),
        ([1.0, 0.8], [0.5, 1.0]),
    ] {
        let mut cap = server.open(shaped(last)).unwrap();
        let old = raw.session();
        raw.ready_shaped(old, 0, 1, last);
        drop(cap.next_frame(within(5000)).unwrap());
        assert!(matches!(raw.recv().unwrap().0, Msg::Free(_)));
        drop(cap);
        assert!(matches!(raw.recv().unwrap().0, Msg::SessionEnd(_)));

        let mut cap = server.open(shaped(next)).unwrap();
        let control = cap.control();
        let new = raw.session();
        raw.ready_shaped(old, 1, 2, last);
        assert!(cap.next_frame(within(200)).is_err());
        assert!(cap.is_alive(), "a late frame is no fault");
        raw.ready_shaped(new, 0, 3, next);
        let frame = cap.next_frame(within(5000)).unwrap();
        let meta = control.frame(frame.pts_ns).unwrap();
        assert_eq!((meta.frame, meta.shape), (3, next));
        drop(frame);
        assert!(matches!(raw.recv().unwrap().0, Msg::Free(_)));
        drop(cap);
        assert!(matches!(raw.recv().unwrap().0, Msg::SessionEnd(_)));
    }
}

#[test]
fn a_headset_the_driver_would_refuse_is_not_opened() {
    let path = sock_path();
    let server = VrServer::bind(&path).unwrap();
    for width in [0, 1 << 31] {
        let mut bad = spec(2);
        bad.headset.eye_width = width;
        let err = server.open(bad).err().expect("refused").to_string();
        assert!(err.contains("session eye size"), "{err}");
    }
    let mut bad = spec(2);
    bad.headset.ipd_m = f32::NAN;
    assert!(server.open(bad).is_err());
    server.open(spec(2)).unwrap();
}

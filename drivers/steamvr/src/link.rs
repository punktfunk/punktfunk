//! The link to the host, on a thread of its own so that no SteamVR call ever waits on it.
//!
//! The thread connects, drains the host's messages as they come, and sends the driver's health
//! once a second. Whether SteamVR has another driver's headset goes out on each change and again
//! with each health. It calls nothing of vrserver's: the host's quit waits in [`Shared`] for
//! `RunFrame`. When the host is gone or refuses the driver, the thread drops the link, the
//! headset reads as gone, and it tries again after a pause that doubles up to [`BACKOFF_MAX`].
//! It logs one line per change of state, never one per attempt.

use crate::ffi::log;
use pf_vr_proto::driver::{DriverLink, Event, Lent, LinkError};
use pf_vr_proto::msg::{dashboard, FormatModifier, Haptic, Health, Pool, SessionStart};
use pf_vr_proto::shape::{is_window, FLAT};
use pf_vr_proto::shm::PoseReader;
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The first pause before connecting again.
pub const BACKOFF_MIN: Duration = Duration::from_millis(250);
/// The longest pause: a host that starts is seen within this.
pub const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// How often the host hears the driver's health.
const HEALTH_EVERY: Duration = Duration::from_secs(1);
/// The longest wait for a host message, so a stop is seen within it.
const POLL_MS: i32 = 250;

/// What the frame path counts for [`Health`].
#[derive(Default)]
pub struct Stats {
    pub frames_dropped: AtomicU64,
    pub presents_late: AtomicU32,
    /// A `msg::semaphore` code.
    pub semaphore: AtomicU32,
}

/// What the link thread publishes.
#[derive(Default)]
pub struct State {
    /// The live session, while the host runs one on this link.
    pub session: Option<SessionStart>,
    /// The pose plane of the live link.
    pub poses: Option<Arc<PoseReader>>,
    /// Counts links: a session number holds only within one link, as each host numbers its own.
    pub link: u64,
}

/// What the link thread shares with SteamVR's calls.
#[derive(Default)]
pub struct Shared {
    /// The live link; the frame path takes and hands over buffers through it.
    pub link: Mutex<Option<DriverLink>>,
    pub state: Mutex<State>,
    pub stats: Stats,
    stop: AtomicBool,
    /// A link is up, or the thread is connecting: a session may still come.
    trying: AtomicBool,
    wake: Condvar,
    /// The host asked to quit SteamVR, and `RunFrame` has not raised the event yet.
    quit: AtomicBool,
    /// Whether SteamVR has another driver's headset: 0 before the first look, 1 no, 2 yes.
    other_headset: AtomicU8,
    /// SteamVR's dashboard, a [`dashboard`] code. `RunFrame` writes it, the frame path reads it.
    dashboard: AtomicU16,
}

impl Shared {
    pub fn link(&self) -> MutexGuard<'_, Option<DriverLink>> {
        self.link.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ends the link thread within [`POLL_MS`] or its pause.
    pub fn stop(&self) {
        let _state = self.state();
        self.stop.store(true, Ordering::Relaxed);
        self.wake.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn trying(&self) -> bool {
        self.trying.load(Ordering::Relaxed)
    }

    /// Takes the host's quit, once.
    pub fn take_quit(&self) -> bool {
        self.quit.swap(false, Ordering::Relaxed)
    }

    /// What the last look at SteamVR's devices found; `true` when it changed.
    pub fn set_other_headset(&self, active: bool) -> bool {
        let v = 1 + u8::from(active);
        self.other_headset.swap(v, Ordering::Relaxed) != v
    }

    /// SteamVR says its dashboard opened or closed; `true` when that is news.
    pub fn set_dashboard(&self, open: bool) -> bool {
        let v = if open {
            dashboard::OPEN
        } else {
            dashboard::CLOSED
        };
        self.dashboard.swap(v, Ordering::Relaxed) != v
    }

    /// A [`dashboard`] code, `UNKNOWN` before the first event.
    pub fn dashboard(&self) -> u16 {
        self.dashboard.load(Ordering::Relaxed)
    }

    /// Sends a vibration to the host, which drops one it cannot take at once. With no link it
    /// goes nowhere, and the link thread finds a broken link itself.
    pub fn haptic(&self, h: Haptic) {
        if let Some(link) = self.link().as_mut() {
            let _ = link.haptic(h);
        }
    }

    fn other_headset(&self) -> Option<bool> {
        match self.other_headset.load(Ordering::Relaxed) {
            0 => None,
            v => Some(v == 2),
        }
    }

    fn health(&self) -> Health {
        Health {
            frames_dropped: self.stats.frames_dropped.load(Ordering::Relaxed),
            semaphore: self.stats.semaphore.load(Ordering::Relaxed),
            presents_late: self.stats.presents_late.load(Ordering::Relaxed),
        }
    }
}

/// What the link thread does with each host event, besides publishing the session. It runs
/// with no lock held, so the frame path keeps taking buffers meanwhile.
pub trait Events: Send + 'static {
    /// A new pool replaced the last: its record and a copy of its descriptors.
    fn pool(&mut self, pool: Pool, fds: Vec<OwnedFd>);
    /// The session or the link ended: forget the pool.
    fn gone(&mut self);
}

impl Events for () {
    fn pool(&mut self, _: Pool, _: Vec<OwnedFd>) {}
    fn gone(&mut self) {}
}

/// Whether nobody listens at `path`: no socket file, or one whose host is gone. It connects once
/// and hangs up, which the host takes without a log line, and never waits. A full queue is that
/// of a busy or stopped host. Any other error may pass: the link thread names it and tries again.
pub fn nobody_listens(path: &Path) -> bool {
    let connect = || {
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let sock =
            rustix::net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
        rustix::net::connect(&sock, &SocketAddrUnix::new(path)?)
    };
    matches!(connect(), Err(Errno::NOENT | Errno::CONNREFUSED))
}

pub fn spawn(
    shared: Arc<Shared>,
    path: PathBuf,
    caps: Vec<FormatModifier>,
    events: impl Events,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    shared.trying.store(true, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("pf-vr-link".into())
        .spawn(move || run(&shared, &path, &caps, events))
}

fn run(shared: &Shared, path: &Path, caps: &[FormatModifier], mut events: impl Events) {
    let mut said = String::new();
    let mut say = |line: String| {
        if line != said {
            log(&line);
            said = line;
        }
    };
    let mut pause = BACKOFF_MIN;
    while !shared.stopped() {
        shared.trying.store(true, Ordering::Relaxed);
        match DriverLink::connect(path, caps) {
            Ok(link) => {
                say("vr link connected".into());
                pause = BACKOFF_MIN;
                let mut state = shared.state();
                state.poses = Some(link.pose_reader());
                state.link += 1;
                drop(state);
                *shared.link() = Some(link);
                let end = serve(shared, &mut events);
                *shared.link() = None;
                let mut state = shared.state();
                (state.session, state.poses) = (None, None);
                drop(state);
                events.gone();
                match end {
                    Some(e) => say(format!("vr link ended: {e}")),
                    None => return,
                }
            }
            Err(LinkError::Io(e)) => say(format!("vr link waits for the host: {}", e.kind())),
            Err(e) => say(format!("vr link refused: {e}")),
        }
        shared.trying.store(false, Ordering::Relaxed);
        let guard = shared.state();
        drop(
            shared
                .wake
                .wait_timeout_while(guard, pause, |_| !shared.stopped())
                .unwrap_or_else(|e| e.into_inner()),
        );
        pause = (pause * 2).min(BACKOFF_MAX);
    }
}

/// Serve the live link until it fails, which is its end, or a stop (`None`).
fn serve(shared: &Shared, events: &mut impl Events) -> Option<LinkError> {
    let mut health_at = Instant::now();
    let mut told = None;
    // A copy of the socket, so the wait holds no lock the frame path takes.
    let sock = match shared
        .link()
        .as_ref()
        .map(|l| l.as_fd().try_clone_to_owned())
    {
        Some(Ok(sock)) => sock,
        Some(Err(e)) => return Some(LinkError::Io(e)),
        None => return None,
    };
    while !shared.stopped() {
        if let Err(e) = wait_readable(&sock) {
            return Some(LinkError::Io(e));
        }
        let mut guard = shared.link();
        let link = guard.as_mut()?;
        let polled = link.poll().and_then(|got| {
            if health_at.elapsed() >= HEALTH_EVERY {
                health_at = Instant::now();
                link.health(shared.health())?;
                // A full socket drops a report, so each health tick sends it again.
                told = None;
            }
            let other = shared.other_headset();
            if let Some(active) = other.filter(|_| other != told) {
                link.other_headset(active)?;
                told = other;
            }
            Ok(got)
        });
        let got = match polled {
            Ok(got) => got,
            Err(e) => return Some(e),
        };
        let pooled = got.iter().any(|e| matches!(e, Event::Pool(_)));
        let lent = match link.lent().filter(|_| pooled).map(copy).transpose() {
            Ok(lent) => lent,
            Err(e) => return Some(LinkError::Io(e)),
        };
        drop(guard);
        hand_over(shared, events, got, lent);
    }
    None
}

/// Acts on what one poll brought, in its order. `lent` is the newest pool of them, if any came.
fn hand_over(
    shared: &Shared,
    events: &mut impl Events,
    got: Vec<Event>,
    lent: Option<(Pool, Vec<OwnedFd>)>,
) {
    for event in got {
        match event {
            Event::SessionStart(s) => {
                log(&format!(
                    "vr session {} started: {}x{} per eye at {} mHz",
                    s.session, s.eye_width, s.eye_height, s.refresh_mhz
                ));
                events.gone();
                shared.state().session = Some(squeezable(s));
            }
            Event::Pool(_) => {}
            Event::SessionEnd => {
                log("vr session ended");
                events.gone();
                shared.state().session = None;
            }
            Event::Quit => {
                log("vr host asks SteamVR to quit");
                shared.quit.store(true, Ordering::Relaxed);
            }
        }
    }
    // After the events: it is the newest pool, and `shared` holds its session by now.
    if let Some((pool, fds)) = lent {
        events.pool(pool, fds);
    }
}

/// `s`, flat when the curve can't squeeze a window of its headset. The link takes any finite one.
fn squeezable(mut s: SessionStart) -> SessionStart {
    if s.strongest_shape != FLAT && !s.projection.into_iter().all(is_window) {
        log("a window of this headset can't be squeezed: its pictures stay flat");
        s.strongest_shape = FLAT;
    }
    s
}

fn copy(lent: &Lent) -> std::io::Result<(Pool, Vec<OwnedFd>)> {
    let fds: std::io::Result<Vec<_>> = lent.fds.iter().map(|fd| fd.try_clone()).collect();
    Ok((lent.pool, fds?))
}

/// Waits up to [`POLL_MS`] for the host's next message.
fn wait_readable(sock: &OwnedFd) -> std::io::Result<()> {
    let mut fds = [rustix::event::PollFd::new(
        sock,
        rustix::event::PollFlags::IN,
    )];
    let timeout = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: i64::from(POLL_MS) * 1_000_000,
    };
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_vr::proto::pose::{present, tracking, BodyPose, PoseSample};
    use pf_vr::{PoolKind, SessionSpec, VrServer};
    use pf_vr_proto::msg::refuse;
    use pf_vr_proto::XB24;

    fn spec() -> SessionSpec {
        SessionSpec {
            headset: SessionStart {
                session: 0,
                eye_width: 64,
                eye_height: 32,
                refresh_mhz: 90_000,
                flags: 0,
                vsync_to_photons_ns: 10_000_000,
                ipd_m: 0.063,
                projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                strongest_shape: pf_vr_proto::shape::FLAT,
            },
            fourcc: XB24,
            pool: PoolKind::Memfd,
            depth: 3,
            encoder_modifiers: None,
        }
    }

    fn until(what: &str, mut ok: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !ok() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[derive(Clone, Default)]
    struct Count(Arc<Mutex<(u32, u32)>>);

    impl Events for Count {
        fn pool(&mut self, pool: Pool, fds: Vec<OwnedFd>) {
            assert_eq!(fds.len(), pool.count as usize);
            self.0.lock().unwrap().0 += 1;
        }
        fn gone(&mut self) {
            self.0.lock().unwrap().1 += 1;
        }
    }

    /// The whole life of a link against the host's server: no host, a session with its pose
    /// plane, the session's end, the host gone mid-session, and a new host's session.
    #[test]
    fn the_link_follows_the_host() {
        let dir = std::env::temp_dir().join(format!("pf-vr-driver-{}", std::process::id()));
        let path = dir.join("vr.sock");
        let shared = Arc::new(Shared::default());
        let count = Count::default();
        let caps = vec![FormatModifier::new(XB24, 0)];
        let thread = spawn(shared.clone(), path.clone(), caps, count.clone()).unwrap();
        std::thread::sleep(BACKOFF_MIN);
        assert!(shared.state().session.is_none(), "no host, no headset");

        let server = VrServer::bind(&path).unwrap();
        let head = BodyPose {
            position: [0.0, 1.7, 0.0],
            orientation: [1.0, 0.0, 0.0, 0.0],
            tracking: tracking::TRACKED,
            ..BodyPose::default()
        };
        server.write_pose(&PoseSample {
            pose_ns: 7,
            present: present::HEAD,
            head,
            ..PoseSample::default()
        });
        let cap = server.open(spec()).unwrap();
        until("the session", || shared.state().session.is_some());
        until("the pool", || count.0.lock().unwrap().0 == 1);
        let poses = shared.state().poses.clone().unwrap();
        assert_eq!(poses.read().map(|s| s.head), Some(head));
        assert_eq!(shared.state().session.unwrap().eye_width, 64);
        until("the health report", || server.driver_health().is_some());

        drop(cap);
        until("the session's end", || shared.state().session.is_none());
        // A session at 119.88 Hz after one at 90: the driver takes each session's own rate.
        let mut faster = spec();
        faster.headset.refresh_mhz = 119_880;
        let _cap = server.open(faster).unwrap();
        until("the second session", || shared.state().session.is_some());
        assert_eq!(shared.state().session.unwrap().refresh_mhz, 119_880);

        drop(server);
        until("the host's loss", || shared.state().session.is_none());
        assert!(shared.state().poses.is_none());

        let server = VrServer::bind(&path).unwrap();
        let _cap = server.open(spec()).unwrap();
        until("a session on the new host", || {
            shared.state().session.is_some()
        });
        assert!(server.driver_connected());

        shared.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// One poll may bring a session's end with the next session and both their pools. The pool that
    /// is lent then comes in once, after its own session.
    #[test]
    fn a_pool_comes_with_its_own_session() {
        struct Widths(Arc<Shared>, Vec<[u32; 2]>);
        impl Events for Widths {
            fn pool(&mut self, pool: Pool, _: Vec<OwnedFd>) {
                let session = self.0.state().session.unwrap();
                self.1.push([session.eye_width * 2, pool.width]);
            }
            fn gone(&mut self) {}
        }
        let of = |eye_width| {
            let session = SessionStart {
                eye_width,
                ..spec().headset
            };
            let pool = Pool {
                modifier: 0,
                session: 0,
                generation: 1,
                count: 0,
                width: eye_width * 2,
                height: 32,
                fourcc: XB24,
                strides: [0; pf_vr_proto::MAX_POOL],
                offsets: [0; pf_vr_proto::MAX_POOL],
            };
            (session, pool)
        };
        let ((first, old), (second, new)) = (of(64), of(32));
        let shared = Arc::new(Shared::default());
        let mut events = Widths(shared.clone(), Vec::new());
        let got = vec![
            Event::SessionStart(first),
            Event::Pool(old),
            Event::SessionEnd,
            Event::SessionStart(second),
            Event::Pool(new),
        ];
        hand_over(&shared, &mut events, got, Some((new, Vec::new())));
        assert_eq!(events.1, [[64, 64]]);
        hand_over(&shared, &mut events, vec![Event::SessionEnd], None);
        assert_eq!(events.1.len(), 1, "no pool came");
    }

    /// One bad window, of either eye, keeps the whole session flat.
    #[test]
    fn a_session_with_a_bad_window_stays_flat() {
        let mut s = spec().headset;
        s.strongest_shape = [0.8, 1.0];
        assert_eq!(squeezable(s), s);
        for eye in 0..2 {
            for bad in [[0.0; 4], [1.0, -1.0, -1.0, 1.0], [-1.0, 1.0, -1e38, 1e38]] {
                let mut s = s;
                s.projection[eye] = bad;
                let got = squeezable(s);
                assert_eq!((got.strongest_shape, got.projection), (FLAT, s.projection));
            }
        }
    }

    /// The dashboard's state is unknown until SteamVR's first event, whichever it is, then follows
    /// each one. An event that repeats the state is no news.
    #[test]
    fn the_dashboard_follows_its_events() {
        use dashboard::{CLOSED, OPEN, UNKNOWN};
        for (opens, want) in [
            (
                [true, true, false],
                [(true, OPEN), (false, OPEN), (true, CLOSED)],
            ),
            (
                [false, false, true],
                [(true, CLOSED), (false, CLOSED), (true, OPEN)],
            ),
        ] {
            let shared = Shared::default();
            assert_eq!(shared.dashboard(), UNKNOWN);
            let got = opens.map(|open| (shared.set_dashboard(open), shared.dashboard()));
            assert_eq!(got, want);
        }
    }

    /// The host's quit waits for `RunFrame` and leaves the link up; the host hears each change
    /// of the other headset.
    #[test]
    fn quit_waits_for_run_frame_and_the_other_headset_reaches_the_host() {
        let dir = std::env::temp_dir().join(format!("pf-vr-driver-quit-{}", std::process::id()));
        let path = dir.join("vr.sock");
        let server = VrServer::bind(&path).unwrap();
        let shared = Arc::new(Shared::default());
        let thread = spawn(shared.clone(), path, Vec::new(), ()).unwrap();
        until("the driver", || server.driver_connected());
        assert!(server.quit_steamvr(|_| true));
        until("the quit", || shared.take_quit());
        assert!(!shared.take_quit(), "one quit, taken once");
        assert!(server.driver_connected());

        assert!(shared.set_other_headset(true));
        until("another headset", || server.other_headset());
        assert!(!shared.set_other_headset(true));
        assert!(shared.set_other_headset(false));
        until("the other headset's end", || !server.other_headset());

        shared.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A game's vibration reaches the host as the hand that owns the component, inside the bounds
    /// the host holds a driver to: it ends the link over any other value. So does the stop of one
    /// that may still run. A controller that is gone gets neither.
    #[test]
    fn a_vibration_reaches_the_host_and_keeps_the_link() {
        use crate::controller::tests::{both, both_there};
        let dir = std::env::temp_dir().join(format!("pf-vr-driver-buzz-{}", std::process::id()));
        let path = dir.join("vr.sock");
        let server = VrServer::bind(&path).unwrap();
        let shared = Arc::new(Shared::default());
        let thread = spawn(shared.clone(), path, Vec::new(), ()).unwrap();
        until("the driver", || server.driver_connected());
        until("the link", || shared.link().is_some());

        let (hands, [left, right]) = both_there();
        hands.steps(Some(both(1)), None, true, 1);
        let buzz = |component, seconds, hertz, amplitude, now_ns| {
            let pulse = hands.pulse(component, seconds, hertz, amplitude, now_ns);
            pulse.into_iter().for_each(|p| shared.haptic(p));
        };
        let inf = f32::INFINITY;
        // Each call, and what the host must hear: hand, hertz, amplitude, seconds. The stops come
        // after the left hand's later, shorter vibrations end and before its first one does.
        let heard = [
            ((left, 0.25, 160.0, 0.5), (0, 160.0, 0.5, 0.25)),
            ((right, 0.0, 200.0, 1.0), (1, 200.0, 1.0, 0.005)),
            ((left, -1.0, 200.0, 9.0), (0, 200.0, 1.0, 0.005)),
            ((left, f32::NAN, 200.0, 1.0), (0, 200.0, 1.0, 0.005)),
            ((right, 99.0, 1e9, 0.1), (1, 1e6 / 300.0, 0.1, 10.0)),
            ((right, inf, inf, inf), (1, 1e6 / 300.0, 1.0, 10.0)),
            ((left, 0.0, 1e-9, 1.0), (0, 1e6 / 65535.0, 1.0, 0.065_535)),
            ((left, 0.1, 160.0, 0.0), (0, 160.0, 0.0, 0.1)),
            ((left, 0.0, 0.0, -1.0), (0, 1e6 / 65535.0, 0.0, 0.065_535)),
        ];
        for ((component, seconds, hertz, amplitude), _) in heard {
            let now_ns = if amplitude > 0.0 { 1 } else { 200_000_000 };
            buzz(component, seconds, hertz, amplitude, now_ns);
        }
        let mut got = Vec::new();
        until("every vibration", || {
            got.extend(server.drain_haptics());
            got.len() >= heard.len()
        });
        for (h, (_, (device, hertz, amplitude, seconds))) in got.iter().zip(heard) {
            assert_eq!(
                (h.device, h.frequency_hz, h.amplitude),
                (device, hertz, amplitude)
            );
            assert!((h.duration_s - seconds).abs() < 1e-6, "{h:?}");
        }

        // The host hears only the last of these. The left controller is gone, and the right one's
        // vibration of 10 s has ended when its stop comes.
        let mut gone = both(1);
        gone.present &= !present::LEFT_CONTROLLER;
        hands.steps(Some(gone), None, true, 1);
        let end = 1 + 10_000_000_000;
        for (component, hertz, amplitude, now_ns) in [
            (left, 160.0, 1.0, 1),
            (left, 160.0, 0.0, 1),
            (0, 160.0, 1.0, 1),
            (right - 1, 160.0, 1.0, 1),
            (right, 0.0, 1.0, 1),
            (right, f32::NAN, 1.0, 1),
            (right, f32::NAN, 0.0, 1),
            (right, 160.0, f32::NAN, 1),
            (right, 160.0, 0.0, end),
            (right, 170.0, 1.0, end),
        ] {
            buzz(component, 0.1, hertz, amplitude, now_ns);
        }
        let mut got = Vec::new();
        until("the last vibration", || {
            got.extend(server.drain_haptics());
            got.iter().any(|h| h.frequency_hz == 170.0)
        });
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(server.driver_connected());

        shared.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The probe tells a host from a socket file whose host is gone, and takes no other error for
    /// either. The host keeps the driver it has: none of another version came, and the one it has
    /// did not leave.
    #[test]
    fn a_probe_finds_the_host_and_leaves_its_driver_alone() {
        let dir = std::env::temp_dir().join(format!("pf-vr-driver-probe-{}", std::process::id()));
        let path = dir.join("vr.sock");
        assert!(nobody_listens(&path), "no file");
        std::fs::create_dir_all(&dir).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists() && nobody_listens(&path), "a dead file");
        let long = dir.join("n".repeat(200));
        assert!(!nobody_listens(&long), "longer than an address holds");

        let server = VrServer::bind(&path).unwrap();
        let left = Arc::new(AtomicBool::new(false));
        let heard = left.clone();
        server.on_haptic(move |driver| {
            heard.fetch_or(!driver, Ordering::Relaxed);
        });
        let shared = Arc::new(Shared::default());
        let thread = spawn(shared.clone(), path.clone(), Vec::new(), ()).unwrap();
        until("the driver", || server.driver_connected());
        assert!(!nobody_listens(&path));
        // The host takes connections in order, so it has taken the probe once it answers this one.
        let next = DriverLink::connect(&path, &[]).err().expect("refused");
        assert!(matches!(next, LinkError::Refused(r) if r.reason == refuse::BUSY));
        assert!(server.driver_connected() && server.other_version().is_none());
        assert!(!left.load(Ordering::Relaxed));

        shared.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_host_that_never_accepts_cannot_hold_a_stop_or_a_probe() {
        let dir = std::env::temp_dir().join(format!("pf-vr-driver-stuck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vr.sock");
        let listener =
            rustix::net::socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap();
        rustix::net::bind(&listener, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        let shared = Arc::new(Shared::default());
        let thread = spawn(shared.clone(), path.clone(), Vec::new(), ()).unwrap();
        // Long enough for the first attempt to fill the queue and the next to meet it full.
        std::thread::sleep(pf_vr_proto::driver::HANDSHAKE * 2 + BACKOFF_MIN);
        let start = Instant::now();
        shared.stop();
        thread.join().unwrap();
        assert!(start.elapsed() < pf_vr_proto::driver::HANDSHAKE * 2 + Duration::from_millis(500));

        // The queue is still full. Its host is there all the same.
        let (said, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || said.send(nobody_listens(&path)));
        assert_eq!(heard.recv_timeout(Duration::from_secs(1)), Ok(false));
        let _ = std::fs::remove_dir_all(dir);
    }
}

//! [`VrServer`]: the host's end of the driver socket, and the state a session shares with it.
//!
//! The accept thread checks each connection's uid at once, then waits for its hello beside up to
//! `PENDING_MAX` others, so a silent connection holds up no other. A good hello gets a welcome
//! with the pose plane; anything else a refusal with its reason. The connected driver gets a reader thread
//! of its own; every message it sends passes [`pf_vr_proto::msg::decode`] and the checks here
//! before it changes anything, and the first one that fails ends the link with a refusal. A
//! driver can hold no more than its pool, and a flood past [`MAX_PER_SECOND`] ends the link.
//!
//! One VR session at a time ([`VrServer::open`]). It starts on the driver as soon as both exist:
//! a session start, then a pool. A driver that leaves ends the session; the next one gets the
//! next session's pool, never this one's.

use crate::capturer::{VrCapturer, VrFrameMeta};
use crate::pool::{BufHold, LentPool, PoolKind};
use anyhow::{anyhow, bail, Context, Result};
use pf_frame::{CapturedFrame, DmabufFrame, FramePayload, PixelFormat, Provenance};
use pf_vr_proto::msg::{
    dashboard, decode, device, range, refuse, FormatModifier, FrameReady, Haptic, Health, Msg,
    Pool, Quit, Refuse, Sender, SessionEnd, SessionStart, Welcome, HAPTIC_HZ, MAX_MSG,
};
use pf_vr_proto::shm::PoseWriter;
use pf_vr_proto::{monotonic_ns, seqpacket, MAX_POOL, VERSION, XB24, XB30};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use rustix::process::{pidfd_open, Pid, PidfdFlags};
use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long a connection has to say hello.
const HELLO_WITHIN: Duration = Duration::from_secs(2);
/// Connections waiting for their hello at once; one more refuses the oldest as busy. A driver
/// sends its hello right after it connects, so it is never the oldest for long.
const PENDING_MAX: usize = 8;
/// Messages a driver may send in one second: 120 frames, haptics and health fit many times over.
pub const MAX_PER_SECOND: u32 = 4096;
/// A ready more than this far from now is from another clock, and its frame is dropped.
const TARGET_SPAN_NS: u64 = 1_000_000_000;
/// Haptic pulses kept for the session to take; the oldest goes first.
const HAPTICS_KEPT: usize = 64;
/// Frames whose pose [`crate::VrControl::frame`] still finds.
const FRAMES_LOGGED: usize = 64;

/// What a session asks of the driver.
#[derive(Clone, Debug)]
pub struct SessionSpec {
    /// The headset as the driver reports it. `session` is the server's to fill.
    pub headset: SessionStart,
    /// [`XB24`] or [`XB30`].
    pub fourcc: u32,
    pub pool: PoolKind,
    /// Buffers per pool, 2 to [`MAX_POOL`].
    pub depth: u32,
    /// The modifiers the encoder reads; `None` takes any the driver lists.
    pub encoder_modifiers: Option<Vec<u64>>,
}

/// The connected driver's socket. Sends never wait: a driver that leaves its socket full is not
/// reading, and the link ends.
pub(crate) struct Conn {
    sock: OwnedFd,
    /// The peer's pid as the kernel gave it at accept; `None` when unread.
    pid: Option<u32>,
}

impl Conn {
    pub(crate) fn send(&self, msg: &Msg) {
        self.send_fds(msg, &[]);
    }

    fn send_fds(&self, msg: &Msg, fds: &[BorrowedFd<'_>]) {
        if let Err(e) = seqpacket::send(self.sock.as_fd(), msg, fds) {
            if e.kind() == io::ErrorKind::WouldBlock {
                tracing::warn!("vr driver left its socket full: link ended");
            }
            self.kill();
        }
    }

    /// End the link: the reader thread's receive returns at once, and the driver can't send.
    fn kill(&self) {
        let _ = rustix::net::shutdown(&self.sock, rustix::net::Shutdown::Both);
    }
}

impl Drop for Conn {
    /// Closing a unix socket with unread messages makes the driver's next receive fail with
    /// ECONNRESET before it reads the refusal. Shut, then drain what the driver already sent.
    fn drop(&mut self) {
        self.kill();
        let mut byte = [0u8; 1];
        for _ in 0..4096 {
            match rustix::net::recv(&self.sock, &mut byte, rustix::net::RecvFlags::DONTWAIT) {
                Ok((_, n)) if n > 0 => {}
                _ => break,
            }
        }
    }
}

struct Driver {
    conn: Arc<Conn>,
    caps: Option<Vec<FormatModifier>>,
}

/// A driver the host refused because it speaks another protocol version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherVersion {
    pub version: u32,
    /// Its process: the SteamVR that loaded it.
    pub pid: u32,
}

/// A session's half of the shared state; [`VrCapturer`] reads it.
pub(crate) struct Session {
    pub(crate) id: u32,
    spec: SessionSpec,
    fourcc: u32,
    /// The driver the session started on.
    on: Option<Weak<Conn>>,
    pub(crate) pool: Option<Arc<LentPool>>,
    /// The newest frame, until the loop takes it. A newer one drops it, which frees its buffer.
    pub(crate) mailbox: Option<CapturedFrame>,
    /// The format of the frame the loop holds; `None` before the first.
    pub(crate) holds: Option<PixelFormat>,
    /// Why the session can't deliver again.
    pub(crate) ended: Option<String>,
    pub(crate) active: bool,
    pub(crate) poked: bool,
    pub(crate) encoded: bool,
    pub(crate) log: VecDeque<VrFrameMeta>,
    /// An encoder refused a buffer of the lent pool. Each pool's frames carry a flag of their own.
    pub(crate) rebuild: Arc<AtomicBool>,
    health: pf_zerocopy::ZeroCopyHealth,
    last_pts: u64,
    delivered: u64,
}

pub(crate) struct State {
    driver: Option<Driver>,
    pub(crate) session: Option<Session>,
    next_session: u32,
    last_generation: u32,
    haptics: VecDeque<Haptic>,
    health: Option<Health>,
    /// The connected driver said SteamVR has another driver's headset active.
    other_headset: bool,
    /// [`VrServer::other_version`], with its process's pidfd.
    other_version: Option<(OtherVersion, OwnedFd)>,
}

impl Session {
    /// The fourcc the session's pool is in, or its first pool will be.
    pub(crate) fn fourcc(&self) -> u32 {
        self.fourcc
    }

    /// The newest frame, for the loop to hold.
    pub(crate) fn take_frame(&mut self) -> Option<CapturedFrame> {
        let frame = self.mailbox.take()?;
        self.holds = Some(frame.format);
        Some(frame)
    }
}

impl State {
    pub(crate) fn session_mut(&mut self, id: u32) -> Option<&mut Session> {
        self.session.as_mut().filter(|s| s.id == id)
    }
}

pub(crate) struct Hub {
    state: Mutex<State>,
    pub(crate) cond: Condvar,
    poses: Mutex<PoseWriter>,
    uid: u32,
    /// [`VrServer::dashboard`]. Written with `state` locked.
    dashboard: AtomicU16,
    /// [`VrServer::on_haptic`].
    heard: OnceLock<Box<dyn Fn(bool) + Send + Sync>>,
}

impl Hub {
    /// Queues `haptics` in `st`, then says so with the lock dropped. `driver` is whether the
    /// driver is still there.
    fn vibrate(&self, mut st: MutexGuard<'_, State>, haptics: &[Haptic], driver: bool) {
        for h in haptics {
            if st.haptics.len() == HAPTICS_KEPT {
                st.haptics.pop_front();
            }
            st.haptics.push_back(*h);
        }
        drop(st);
        if let Some(heard) = self.heard.get() {
            heard(driver);
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The host's end of the driver socket. It has no socket until [`Self::listen`].
pub struct VrServer {
    hub: Arc<Hub>,
    listener: Mutex<Option<Listener>>,
}

/// The bound socket and the thread that accepts on it.
struct Listener {
    path: PathBuf,
    wake: OwnedFd,
    accept: std::thread::JoinHandle<()>,
}

impl VrServer {
    /// [`pf_vr_proto::default_socket`].
    pub fn default_path() -> Result<PathBuf> {
        pf_vr_proto::default_socket().context("read HOME")
    }

    /// A server for a driver running as this user, with no socket yet.
    pub fn new() -> Result<VrServer> {
        Self::new_for(rustix::process::geteuid().as_raw())
    }

    fn new_for(uid: u32) -> Result<VrServer> {
        let hub = Arc::new(Hub {
            state: Mutex::new(State {
                driver: None,
                session: None,
                next_session: 1,
                last_generation: 0,
                haptics: VecDeque::new(),
                health: None,
                other_headset: false,
                other_version: None,
            }),
            cond: Condvar::new(),
            poses: Mutex::new(PoseWriter::create().context("create the pose plane")?),
            uid,
            dashboard: AtomicU16::new(dashboard::UNKNOWN),
            heard: OnceLock::new(),
        });
        Ok(VrServer {
            hub,
            listener: Mutex::default(),
        })
    }

    /// [`Self::new`], listening at `path`.
    pub fn bind(path: &Path) -> Result<VrServer> {
        Self::bind_for(path, rustix::process::geteuid().as_raw())
    }

    /// [`Self::bind`] for a driver running as `uid`. Any other uid is refused at connect.
    pub fn bind_for(path: &Path, uid: u32) -> Result<VrServer> {
        let server = Self::new_for(uid)?;
        server.listen(path)?;
        Ok(server)
    }

    /// Whether the server has its socket.
    pub fn listening(&self) -> bool {
        self.listener().is_some()
    }

    fn listener(&self) -> MutexGuard<'_, Option<Listener>> {
        self.listener.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Listen at `path`, mode 0600, and say whether this call began it: a server that listens
    /// stays at its first path.
    pub fn listen(&self, path: &Path) -> Result<bool> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut at = self.listener();
        if at.is_some() {
            return Ok(false);
        }
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("create {}", dir.display()))?;
        }
        let addr = SocketAddrUnix::new(path).with_context(|| format!("name {}", path.display()))?;
        let listener = socket()?;
        if path.exists() {
            if rustix::net::connect(&socket()?, &addr).is_ok() {
                bail!("another host serves vr at {}", path.display());
            }
            std::fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
        }
        rustix::net::bind(&listener, &addr).with_context(|| format!("bind {}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod {}", path.display()))?;
        rustix::net::listen(&listener, 4).context("listen on the vr socket")?;
        let (wake_r, wake) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
            .context("create the vr accept pipe")?;
        let accept = std::thread::Builder::new()
            .name("pf-vr-accept".into())
            .spawn({
                let hub = self.hub.clone();
                move || accept_loop(&hub, &listener, &wake_r)
            })
            .context("spawn the vr accept thread")?;
        *at = Some(Listener {
            path: path.to_owned(),
            wake,
            accept,
        });
        Ok(true)
    }

    /// Open the one VR session. It starts on the driver once one is connected.
    pub fn open(&self, spec: SessionSpec) -> Result<VrCapturer> {
        if spec.fourcc != XB24 && spec.fourcc != XB30 {
            bail!(
                "vr pool fourcc {:#010x} is neither XB24 nor XB30",
                spec.fourcc
            );
        }
        if !(2..=MAX_POOL as u32).contains(&spec.depth) {
            bail!("vr pool depth {} is outside 2..=6", spec.depth);
        }
        pf_vr_proto::msg::check_session(&spec.headset).map_err(|e| anyhow!("vr headset: {e}"))?;
        let mut st = self.hub.lock();
        if st.session.is_some() {
            bail!("a vr session is already open");
        }
        let id = st.next_session;
        st.next_session += 1;
        st.session = Some(Session {
            id,
            fourcc: spec.fourcc,
            spec,
            on: None,
            pool: None,
            mailbox: None,
            holds: None,
            ended: None,
            active: true,
            poked: false,
            encoded: false,
            log: VecDeque::new(),
            rebuild: Arc::default(),
            health: pf_zerocopy::zero_copy_health(
                u64::from_le_bytes(*b"pf-vr\0\0\0") ^ u64::from(id),
            ),
            last_pts: 0,
            delivered: 0,
        });
        // No frame says what the dashboard did between two sessions.
        self.hub
            .dashboard
            .store(dashboard::UNKNOWN, Ordering::Relaxed);
        start(&mut st);
        drop(st);
        self.hub.cond.notify_all();
        Ok(VrCapturer::new(self.hub.clone(), id))
    }

    /// End the open session, if any, as dropping its capturer does. Its capturer reads as dead
    /// from then on.
    pub fn end_session(&self) {
        let id = self.hub.lock().session.as_ref().map(|s| s.id);
        if let Some(id) = id {
            end(&self.hub, id);
        }
    }

    /// Publish the newest poses to the driver.
    pub fn write_pose(&self, sample: &pf_vr_proto::pose::PoseSample) {
        self.hub
            .poses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(sample);
    }

    pub fn driver_connected(&self) -> bool {
        self.hub.lock().driver.is_some()
    }

    /// Call `heard` after every haptic that is ready to drain, with `true`, and after the driver
    /// left, with `false`. It runs on the driver's reader thread and must not wait. One caller,
    /// once.
    pub fn on_haptic(&self, heard: impl Fn(bool) + Send + Sync + 'static) {
        let _ = self.hub.heard.set(Box::new(heard));
    }

    /// Queue `h` as if the driver had sent it.
    pub fn vibrate(&self, h: Haptic) {
        self.hub.vibrate(self.hub.lock(), &[h], true);
    }

    /// The haptic pulses the driver sent since the last call, oldest first. A driver that left
    /// has stopped both hands last.
    pub fn drain_haptics(&self) -> Vec<Haptic> {
        self.hub.lock().haptics.drain(..).collect()
    }

    /// The driver's last health report.
    pub fn driver_health(&self) -> Option<Health> {
        self.hub.lock().health
    }

    /// The connected driver said SteamVR has a headset of another driver active.
    pub fn other_headset(&self) -> bool {
        self.hub.lock().other_headset
    }

    /// SteamVR's dashboard, a [`dashboard`] code, as the driver's newest frame said it. `UNKNOWN`
    /// before a session's first frame and once the driver has left. It waits for no lock.
    pub fn dashboard(&self) -> u16 {
        self.hub.dashboard.load(Ordering::Relaxed)
    }

    /// The driver of another protocol version refused since a driver last connected, while its
    /// process runs. `None` while a driver is connected.
    pub fn other_version(&self) -> Option<OtherVersion> {
        let st = self.hub.lock();
        let (other, process) = st.other_version.as_ref()?;
        // A pidfd reads as ready once its process has ended.
        let mut ended = [PollFd::new(process, PollFlags::IN)];
        let runs = rustix::event::poll(&mut ended, Some(&Timespec::default())) == Ok(0);
        (runs && st.driver.is_none()).then_some(*other)
    }

    /// Ask the connected driver to quit SteamVR when `ours` holds for the pid of its process,
    /// read at accept. `false`, and nothing sent, with no driver, no pid, or `ours` false.
    pub fn quit_steamvr(&self, ours: impl FnOnce(u32) -> bool) -> bool {
        let st = self.hub.lock();
        let Some(driver) = st.driver.as_ref() else {
            return false;
        };
        if !driver.conn.pid.is_some_and(ours) {
            return false;
        }
        driver.conn.send(&Msg::Quit(Quit { reserved: 0 }));
        true
    }
}

impl Drop for VrServer {
    /// The accept thread runs every handshake, so once it is joined no driver can be installed.
    fn drop(&mut self) {
        let Some(listener) = self.listener().take() else {
            return;
        };
        let _ = rustix::io::write(&listener.wake, &[1]);
        let _ = listener.accept.join();
        if let Some(d) = self.hub.lock().driver.take() {
            d.conn.kill();
        }
        let _ = std::fs::remove_file(&listener.path);
    }
}

fn socket() -> Result<OwnedFd> {
    rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .context("create a vr socket")
}

fn accept_loop(hub: &Arc<Hub>, listener: &OwnedFd, wake: &OwnedFd) {
    let mut pending: Vec<(Arc<Conn>, Instant)> = Vec::new();
    loop {
        let now = Instant::now();
        pending.retain(|(conn, due)| {
            if *due > now {
                return true;
            }
            tracing::warn!("vr driver refused: no hello within 2s");
            send_refusal(conn, refuse::TIMEOUT);
            false
        });
        let timeout = pending
            .iter()
            .map(|(_, due)| *due - now)
            .min()
            .and_then(|d| Timespec::try_from(d).ok());
        let mut fds = vec![
            PollFd::new(wake, PollFlags::IN),
            PollFd::new(listener, PollFlags::IN),
        ];
        fds.extend(
            pending
                .iter()
                .map(|(c, _)| PollFd::new(&c.sock, PollFlags::IN)),
        );
        if rustix::event::poll(&mut fds, timeout.as_ref()).is_err() {
            continue;
        }
        if !fds[0].revents().is_empty() {
            return;
        }
        let ready: Vec<bool> = fds[2..].iter().map(|f| !f.revents().is_empty()).collect();
        let incoming = !fds[1].revents().is_empty();
        drop(fds);
        let mut i = 0;
        pending.retain(|(conn, _)| {
            i += 1;
            if ready[i - 1] {
                on_hello(hub, conn);
            }
            !ready[i - 1]
        });
        if !incoming {
            continue;
        }
        match rustix::net::accept_with(listener, SocketFlags::CLOEXEC) {
            Ok(sock) => {
                let peer = rustix::net::sockopt::socket_peercred(&sock).ok();
                let pid = peer.as_ref().map(|c| c.pid.as_raw_nonzero().get() as u32);
                let conn = Arc::new(Conn { sock, pid });
                if !peer_is_ours(hub, peer.map(|c| c.uid.as_raw())) {
                    send_refusal(&conn, refuse::USER);
                } else {
                    if pending.len() == PENDING_MAX {
                        tracing::warn!(
                            "vr driver refused: {PENDING_MAX} connections await a hello"
                        );
                        send_refusal(&pending.remove(0).0, refuse::BUSY);
                    }
                    pending.push((conn, Instant::now() + HELLO_WITHIN));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "vr driver connection not accepted");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn peer_is_ours(hub: &Hub, uid: Option<u32>) -> bool {
    if uid != Some(hub.uid) {
        tracing::warn!(?uid, "vr driver refused: it runs as another user");
        return false;
    }
    true
}

/// Refuse `conn` for `reason`; dropping it closes the socket after the refusal.
fn send_refusal(conn: &Conn, reason: u32) {
    conn.send(&Msg::Refuse(Refuse {
        reason,
        host_version: VERSION,
    }));
}

/// `conn` has a message, or hung up: take its hello, then welcome or refuse it. Poll said the
/// socket is readable, so the receive returns at once.
fn on_hello(hub: &Arc<Hub>, conn: &Arc<Conn>) {
    let sock = conn.sock.as_fd();
    let mut buf = [0u8; MAX_MSG];
    let hello = seqpacket::recv(sock, &mut buf);
    let hello = match hello {
        Ok((n, fds)) => decode(&buf[..n], fds.len(), Sender::Driver),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            tracing::warn!(error = %e, "vr driver refused: a malformed hello");
            return send_refusal(conn, refuse::PROTOCOL);
        }
        Err(_) => return,
    };
    match hello {
        Ok(Msg::Hello(h)) if h.version == VERSION => {}
        Ok(Msg::Hello(h)) => {
            tracing::warn!(
                driver = h.version,
                host = VERSION,
                "vr driver refused: it speaks another protocol version; install matching versions"
            );
            let other = conn.pid.and_then(|pid| {
                let process = pidfd_open(Pid::from_raw(pid as i32)?, PidfdFlags::empty()).ok()?;
                let version = h.version;
                Some((OtherVersion { version, pid }, process))
            });
            hub.lock().other_version = other;
            return send_refusal(conn, refuse::VERSION);
        }
        other => {
            tracing::warn!(message = ?other, "vr driver refused: no hello");
            return send_refusal(conn, refuse::PROTOCOL);
        }
    }
    let mut st = hub.lock();
    if st.driver.is_some() {
        drop(st);
        tracing::warn!("vr driver refused: another driver is connected");
        return send_refusal(conn, refuse::BUSY);
    }
    let welcome = Msg::Welcome(Welcome {
        version: VERSION,
        plane_bytes: pf_vr_proto::pose::PLANE_BYTES as u32,
    });
    conn.send_fds(
        &welcome,
        &[hub.poses.lock().unwrap_or_else(|e| e.into_inner()).fd()],
    );
    st.driver = Some(Driver {
        conn: conn.clone(),
        caps: None,
    });
    st.other_version = None;
    drop(st);
    tracing::info!("vr driver connected");
    let spawned = std::thread::Builder::new()
        .name("pf-vr-driver".into())
        .spawn({
            let (hub, conn) = (hub.clone(), conn.clone());
            move || read_loop(&hub, &conn)
        });
    if spawned.is_err() {
        conn.kill();
        gone(hub, conn);
    }
}

fn read_loop(hub: &Hub, conn: &Arc<Conn>) {
    let mut buf = Box::new([0u8; MAX_MSG]);
    let (mut window, mut count) = (Instant::now(), 0u32);
    let refused = loop {
        let (n, fds) = match seqpacket::recv(conn.sock.as_fd(), &mut buf) {
            Ok(got) => got,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                break Some((refuse::PROTOCOL, e.to_string()));
            }
            Err(_) => break None,
        };
        if window.elapsed() >= Duration::from_secs(1) {
            (window, count) = (Instant::now(), 0);
        }
        count += 1;
        if count > MAX_PER_SECOND {
            break Some((
                refuse::RATE,
                format!("over {MAX_PER_SECOND} messages a second"),
            ));
        }
        let msg = match decode(&buf[..n], fds.len(), Sender::Driver) {
            Ok(msg) => msg,
            Err(e) => break Some((refuse::PROTOCOL, e.to_string())),
        };
        if let Err(why) = on_message(hub, conn, msg) {
            break Some((refuse::PROTOCOL, why));
        }
    };
    // The slot frees before the refusal, so a driver that reconnects on it is not busy.
    gone(hub, conn);
    if let Some((reason, why)) = refused {
        tracing::warn!(why, "vr driver refused");
        send_refusal(conn, reason);
    }
    conn.kill();
}

fn on_message(hub: &Hub, conn: &Arc<Conn>, msg: Msg) -> Result<(), String> {
    let mut st = hub.lock();
    match msg {
        Msg::Caps(caps) => {
            let driver = st.driver.as_mut().filter(|d| Arc::ptr_eq(&d.conn, conn));
            let Some(driver @ Driver { caps: None, .. }) = driver else {
                return Err("caps out of turn".into());
            };
            driver.caps = Some(caps.list().to_vec());
            start(&mut st);
        }
        Msg::FrameReady(ready) => {
            on_ready(&mut st, conn, &ready)?;
            hub.dashboard.store(ready.dashboard, Ordering::Relaxed);
        }
        Msg::Haptic(h) => {
            hub.vibrate(st, &[h], true);
            return Ok(());
        }
        Msg::Health(h) => st.health = Some(h),
        Msg::OtherHeadset(h) => st.other_headset = h.active != 0,
        other => return Err(format!("message kind {} out of turn", other.kind())),
    }
    drop(st);
    hub.cond.notify_all();
    Ok(())
}

/// The driver at `conn` left: its session ends, and nothing vibrates for it any longer.
fn gone(hub: &Hub, conn: &Arc<Conn>) {
    let mut st = hub.lock();
    let left = st
        .driver
        .as_ref()
        .is_some_and(|d| Arc::ptr_eq(&d.conn, conn));
    if left {
        st.driver = None;
        st.other_headset = false;
        hub.dashboard.store(dashboard::UNKNOWN, Ordering::Relaxed);
        tracing::info!("vr driver disconnected");
    }
    if let Some(s) = st.session.as_mut()
        && on_conn(s, conn)
        && s.ended.is_none()
    {
        s.ended = Some("the vr driver disconnected".into());
        s.mailbox = None;
    }
    if left {
        let stop = |device| Haptic {
            device,
            frequency_hz: HAPTIC_HZ.0,
            amplitude: 0.0,
            duration_s: 0.0,
        };
        hub.vibrate(st, &[device::LEFT, device::RIGHT].map(stop), false);
    } else {
        drop(st);
    }
    hub.cond.notify_all();
}

fn on_conn(s: &Session, conn: &Arc<Conn>) -> bool {
    s.on.as_ref()
        .is_some_and(|w| w.ptr_eq(&Arc::downgrade(conn)))
}

/// Start the open session on the connected driver, once both exist and the driver listed what
/// it renders into.
fn start(st: &mut State) {
    let (Some(s), Some(driver)) = (st.session.as_mut(), st.driver.as_ref()) else {
        return;
    };
    if s.on.is_some() || s.ended.is_some() || driver.caps.is_none() {
        return;
    }
    s.on = Some(Arc::downgrade(&driver.conn));
    let headset = SessionStart {
        session: s.id,
        ..s.spec.headset
    };
    driver.conn.send(&Msg::SessionStart(headset));
    let fourcc = s.fourcc;
    let _ = lend(st, fourcc);
}

/// Lend the session's driver a new pool in `fourcc`; it replaces the last. Before the session
/// starts on a driver this records the fourcc its first pool takes. A pool that can't be
/// allocated leaves the last one lent; a first pool that can't be ends the session. A GBM
/// allocation runs under the session lock, which stalls `try_latest` for as long as it takes.
pub(crate) fn lend(st: &mut State, fourcc: u32) -> Result<()> {
    let Some(s) = st.session.as_mut() else {
        return Ok(());
    };
    let before = std::mem::replace(&mut s.fourcc, fourcc);
    let Some(driver) = st.driver.as_ref() else {
        return Ok(());
    };
    if s.ended.is_some() || !on_conn(s, &driver.conn) {
        return Ok(());
    }
    let generation = st.last_generation + 1;
    let caps = driver.caps.as_deref().unwrap_or_default();
    let modifiers: Vec<u64> = caps
        .iter()
        .filter(|c| c.fourcc == fourcc)
        .map(|c| c.modifier)
        .filter(|m| {
            s.spec
                .encoder_modifiers
                .as_ref()
                .is_none_or(|e| e.contains(m))
        })
        .collect();
    let h = s.spec.headset;
    let record = Pool {
        modifier: 0,
        session: s.id,
        generation,
        count: s.spec.depth,
        width: h.eye_width * 2,
        height: h.eye_height,
        fourcc,
        strides: [0; MAX_POOL],
        offsets: [0; MAX_POOL],
    };
    match LentPool::allocate(&s.spec.pool, record, &modifiers) {
        Ok(pool) => {
            st.last_generation = generation;
            let fds: Vec<BorrowedFd> = pool.fds.iter().map(|f| f.as_fd()).collect();
            driver.conn.send_fds(&Msg::Pool(pool.record), &fds);
            s.pool = Some(Arc::new(pool));
            s.rebuild = Arc::default();
            Ok(())
        }
        Err(e) => {
            let e = e.context("lend a vr pool");
            if s.pool.is_some() {
                s.fourcc = before;
            } else {
                tracing::warn!(error = %format!("{e:#}"), "vr pool not lent");
                s.ended = Some(format!("{e:#}"));
            }
            Err(e)
        }
    }
}

/// End session `id`: the driver reports no headset again.
pub(crate) fn end(hub: &Hub, id: u32) {
    let mut st = hub.lock();
    let Some(mut s) = st.session.take_if(|s| s.id == id) else {
        return;
    };
    s.mailbox = None;
    if let Some(conn) = s.on.as_ref().and_then(Weak::upgrade) {
        conn.send(&Msg::SessionEnd(SessionEnd { session: id }));
    }
    drop(st);
    hub.cond.notify_all();
}

fn on_ready(st: &mut State, conn: &Arc<Conn>, ready: &FrameReady) -> Result<(), String> {
    if ready.generation > st.last_generation {
        return Err(format!("a ready for pool {} never lent", ready.generation));
    }
    let Some(s) = st
        .session
        .as_mut()
        .filter(|s| s.ended.is_none() && on_conn(s, conn))
    else {
        return Ok(());
    };
    let Some(pool) = s
        .pool
        .clone()
        .filter(|p| p.record.generation == ready.generation)
    else {
        return Ok(());
    };
    // The host lends XB30 only for PQ. SDR in a 10-bit buffer would be 8-bit content widened,
    // which a stream carries only from a real 10-bit source.
    if (ready.range == range::PQ) != (pool.record.fourcc == XB30) {
        return Err(format!(
            "a ready of range {} in a {:#010x} pool",
            ready.range, pool.record.fourcc
        ));
    }
    // Below the generation filter: a late frame of an earlier session may have a shape over this
    // session's strongest, and it is dropped above.
    let strongest = s.spec.headset.strongest_shape;
    if ready.shape.iter().zip(&strongest).any(|(k, most)| k > most) {
        return Err(format!(
            "a ready of shape {:?} in a session of at most {strongest:?}",
            ready.shape
        ));
    }
    if !pool.take(ready.index) {
        return Err(format!(
            "a ready for buffer {} the driver does not hold",
            ready.index
        ));
    }
    let weak = Arc::downgrade(conn);
    let late = ready.target_ns.abs_diff(monotonic_ns()) > TARGET_SPAN_NS;
    let fd = match pool.fds[ready.index as usize].try_clone() {
        Ok(fd) if s.active && !late => fd,
        other => {
            if let Err(e) = other {
                tracing::warn!(error = %e, "vr frame dropped: dup its buffer");
            }
            BufHold::release(&pool, &weak, ready.index);
            return Ok(());
        }
    };
    let rec = &pool.record;
    let format = PixelFormat::from_drm_fourcc(rec.fourcc).expect("pool fourcc is XB24 or XB30");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    s.last_pts = now.max(s.last_pts + 1);
    s.delivered += 1;
    if s.log.len() == FRAMES_LOGGED {
        s.log.pop_front();
    }
    s.log.push_back(VrFrameMeta {
        pts_ns: s.last_pts,
        frame: ready.frame,
        pose: ready.pose,
        target_ns: ready.target_ns,
        range: ready.range,
        hdr_game: ready.hdr_game == 1,
        dashboard: ready.dashboard,
        vr_pid: ready.vr_pid,
        generation: ready.generation,
        shape: ready.shape,
    });
    let waiting = s.mailbox.replace(CapturedFrame {
        width: rec.width,
        height: rec.height,
        pts_ns: s.last_pts,
        format,
        payload: FramePayload::Dmabuf(DmabufFrame {
            fd,
            fourcc: rec.fourcc,
            modifier: rec.modifier,
            plane1: None,
            offset: rec.offsets[ready.index as usize],
            stride: rec.strides[ready.index as usize],
            hold: Some(Arc::new(BufHold {
                index: ready.index,
                pool: pool.clone(),
                conn: weak,
            })),
            health: s.health.clone(),
            rebuild: s.rebuild.clone(),
        }),
        cursor: None,
        provenance: Provenance::source(s.delivered, 0),
    });
    if let Some(old) = waiting {
        let waited_us = (s.last_pts - old.pts_ns) / 1000;
        tracing::debug!(waited_us, "waiting vr frame replaced by a newer one");
    }
    Ok(())
}

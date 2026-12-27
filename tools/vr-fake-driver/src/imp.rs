use pf_vr_proto::driver::{DriverLink, Event, LinkError};
use pf_vr_proto::msg::{
    decode, device, range, refuse, semaphore, FormatModifier, FrameReady, Haptic, Health, Hello,
    Msg, Sender, MAX_MSG,
};
use pf_vr_proto::pose::{BodyPose, Controller, Eyes, Pose};
use pf_vr_proto::shape::{Shape, FLAT};
use pf_vr_proto::{monotonic_ns, seqpacket, MAGIC, VERSION, XB24, XB30};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How the fake driver behaves.
#[derive(Clone, Debug)]
pub struct Options {
    pub path: PathBuf,
    /// The protocol version it says it speaks. With any but the host's it is refused, and dials
    /// again until `stop`.
    pub version: u32,
    /// How often the host refused `version`, for a caller to read during the run.
    pub refusals: Arc<AtomicU32>,
    /// What the driver says it renders into.
    pub caps: Vec<FormatModifier>,
    /// One frame per tick.
    pub tick: Duration,
    /// Stop after this many frames ready or dropped; `None` runs until `stop`.
    pub frames: Option<u64>,
    /// After [`Options::frames`] the driver keeps its link and reads nothing more, until `stop`.
    pub lingers: bool,
    pub stop: Arc<AtomicBool>,
    /// What the newest pose sample holds, its `present` bits, for a caller to read during the run.
    pub present: Arc<AtomicU32>,
    /// The left and the right controller in that sample.
    pub controllers: Arc<Mutex<[Controller; 2]>>,
    /// The eyes in that sample.
    pub eyes: Arc<Mutex<Eyes>>,
    /// A haptic pulse every this many frames; 0 sends none.
    pub haptic_every: u64,
    /// Frames are numbered from one past this, so the frames of two runs tell apart.
    pub frame_base: u64,
    /// Whether an HDR game runs, for a caller to change during the run.
    pub hdr_game: Arc<AtomicBool>,
    /// SteamVR's dashboard, a [`pf_vr_proto::msg::dashboard`] code, for a caller to change during
    /// the run.
    pub dashboard: Arc<AtomicU16>,
    /// The process of the VR game that draws, 0 for none, for a caller to change during the run.
    pub vr_pid: Arc<AtomicU32>,
    /// Report another driver's headset active, as SteamVR with the owner's headset would.
    pub other_headset: bool,
    /// Keep running on the host's quit, as a SteamVR that does not quit would.
    pub ignore_quit: bool,
}

impl Options {
    /// LINEAR XB24 and XB30, 90 frames a second, until `stop`.
    pub fn new(path: PathBuf) -> Options {
        Options {
            path,
            version: VERSION,
            refusals: Arc::default(),
            caps: vec![FormatModifier::new(XB24, 0), FormatModifier::new(XB30, 0)],
            tick: Duration::from_micros(11_111),
            frames: None,
            lingers: false,
            stop: Arc::default(),
            present: Arc::default(),
            controllers: Arc::default(),
            eyes: Arc::default(),
            haptic_every: 0,
            frame_base: 0,
            hdr_game: Arc::default(),
            dashboard: Arc::default(),
            vr_pid: Arc::default(),
            other_headset: false,
            ignore_quit: false,
        }
    }
}

/// What one run did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Frames the host took, in order: the frame number, the generation and buffer index.
    pub ready: Vec<(u64, u32, u32)>,
    /// Frames dropped: no free buffer, or a full socket.
    pub dropped: u64,
    pub sessions: u32,
    /// The strongest shape each session named, in order.
    pub strongest: Vec<Shape>,
    /// Sessions the host ended.
    pub ends: u32,
    /// The generation of every pool lent, in order.
    pub generations: Vec<u32>,
    /// The newest head pose read from the pose plane, if the host wrote one.
    pub head: Option<BodyPose>,
    /// The host asked SteamVR to quit. The run ended there unless [`Options::ignore_quit`].
    pub quit: bool,
}

/// The pose frame `frame` is rendered for: a head turning slowly, a metre and a half up.
pub fn fake_pose(frame: u64) -> Pose {
    let half = (frame as f32 * 0.001).sin() * 0.5;
    Pose {
        position: [frame as f32 * 0.0001, 1.5, 0.0],
        orientation: [half.cos(), 0.0, half.sin(), 0.0],
    }
}

/// The shape frame `frame` has in a session whose strongest is `strongest`: another one for each of
/// 256 frames in a row, none over the strongest, and flat only when that is.
pub fn fake_shape(frame: u64, strongest: Shape) -> Shape {
    let part = (frame % 256 + 1) as f32 / 256.0;
    strongest.map(|most| most * part)
}

/// How long a driver the host refused waits before it connects again: the real driver's first
/// pause.
const PAUSE: Duration = Duration::from_millis(250);

/// Say hello as a driver of `version`: whether the host refuses that version.
fn refused_as(path: &Path, version: u32) -> std::io::Result<bool> {
    let kind = (SocketType::SEQPACKET, SocketFlags::CLOEXEC);
    let sock = rustix::net::socket_with(AddressFamily::UNIX, kind.0, kind.1, None)?;
    rustix::net::connect(&sock, &SocketAddrUnix::new(path)?)?;
    let magic = MAGIC;
    seqpacket::send(sock.as_fd(), &Msg::Hello(Hello { magic, version }), &[])?;
    let mut buf = [0u8; MAX_MSG];
    let (n, fds) = seqpacket::recv(sock.as_fd(), &mut buf)?;
    let answer = decode(&buf[..n], fds.len(), Sender::Host);
    Ok(matches!(answer, Ok(Msg::Refuse(r)) if r.reason == refuse::VERSION))
}

/// Connect, then tick until [`Options::frames`], [`Options::stop`] or the host's quit. A refusal
/// as busy is tried again after [`PAUSE`] until [`Options::stop`]: the host frees the slot
/// of a driver that left only once its reader sees the socket close. An error is the link
/// ending: the host refused the driver otherwise, left, or sent what the driver does not
/// accept. The report so far comes with it.
pub fn run(opts: &Options) -> Result<Report, Box<(LinkError, Report)>> {
    let mut report = Report::default();
    if opts.version != VERSION {
        while !opts.stop.load(Ordering::Relaxed) {
            let refused = refused_as(&opts.path, opts.version).unwrap_or(false);
            opts.refusals.fetch_add(refused.into(), Ordering::Relaxed);
            std::thread::sleep(PAUSE);
        }
        return Ok(report);
    }
    let mut link = loop {
        match DriverLink::connect(&opts.path, &opts.caps) {
            Ok(link) => break link,
            Err(LinkError::Refused(r))
                if r.reason == refuse::BUSY && !opts.stop.load(Ordering::Relaxed) =>
            {
                std::thread::sleep(PAUSE);
            }
            Err(e) => return Err(Box::new((e, report))),
        }
    };
    match ticks(opts, &mut link, &mut report) {
        Ok(()) => Ok(report),
        Err(e) => Err(Box::new((e, report))),
    }
}

fn ticks(opts: &Options, link: &mut DriverLink, report: &mut Report) -> Result<(), LinkError> {
    let mut frame = opts.frame_base;
    let poses = link.pose_reader();
    if opts.other_headset {
        link.other_headset(true)?;
    }
    while !opts.stop.load(Ordering::Relaxed)
        && opts.frames.is_none_or(|n| frame - opts.frame_base < n)
    {
        for event in link.poll()? {
            match event {
                Event::SessionStart(s) => {
                    report.sessions += 1;
                    report.strongest.push(s.strongest_shape);
                }
                Event::Pool(pool) => report.generations.push(pool.generation),
                Event::SessionEnd => report.ends += 1,
                Event::Quit => {
                    report.quit = true;
                    if !opts.ignore_quit {
                        return Ok(());
                    }
                }
            }
        }
        if let Some(s) = poses.read() {
            report.head = Some(s.head);
            *opts.eyes.lock().unwrap_or_else(PoisonError::into_inner) = s.eyes;
            opts.present.store(s.present, Ordering::Relaxed);
            let seen = opts.controllers.lock();
            *seen.unwrap_or_else(PoisonError::into_inner) = [s.left, s.right];
        }
        if link.lent().is_some() {
            frame += 1;
            hand_over(opts, link, report, frame)?;
            if opts.haptic_every != 0 && frame % opts.haptic_every == 0 {
                link.haptic(Haptic {
                    device: device::RIGHT,
                    frequency_hz: 160.0,
                    amplitude: 0.5,
                    duration_s: 0.01,
                })?;
            }
            if frame % 30 == 0 {
                link.health(Health {
                    frames_dropped: report.dropped,
                    semaphore: semaphore::FOUND,
                    presents_late: 0,
                })?;
            }
        }
        std::thread::sleep(opts.tick);
    }
    while opts.lingers && !opts.stop.load(Ordering::Relaxed) {
        std::thread::sleep(opts.tick);
    }
    Ok(())
}

fn hand_over(
    opts: &Options,
    link: &mut DriverLink,
    report: &mut Report,
    frame: u64,
) -> Result<(), LinkError> {
    let Some((generation, index)) = link.take() else {
        report.dropped += 1;
        return Ok(());
    };
    let lent = link.lent().expect("a buffer was taken from the live pool");
    let pool = lent.pool;
    if pool.modifier == 0 {
        let at = u64::from(pool.offsets[index as usize]);
        let fd = &lent.fds[index as usize];
        rustix::io::pwrite(fd, &frame.to_le_bytes(), at).map_err(std::io::Error::from)?;
    }
    let range = if pool.fourcc == XB30 {
        range::PQ
    } else {
        range::SDR
    };
    let ready = FrameReady {
        frame,
        target_ns: monotonic_ns() + 22_000_000,
        generation,
        index,
        range,
        hdr_game: opts.hdr_game.load(Ordering::Relaxed).into(),
        dashboard: opts.dashboard.load(Ordering::Relaxed),
        vr_pid: opts.vr_pid.load(Ordering::Relaxed),
        pose: fake_pose(frame),
        shape: fake_shape(frame, report.strongest.last().copied().unwrap_or(FLAT)),
    };
    if link.ready(ready)? {
        report.ready.push((frame, generation, index));
    } else {
        report.dropped += 1;
    }
    Ok(())
}

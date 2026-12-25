//! Every message between host and driver. A message is an 8-byte header, its kind and a zero
//! word, then the kind's record, exactly as long as that record. [`decode`] checks the length,
//! the side that may send the kind, how many descriptors ride with it and every field's range,
//! so a receiver acts only on a message that passed.
//!
//! [`Hello`] and [`Refuse`] never change: any two versions agree on them, so a mismatch is
//! refused with its reason instead of misread. Every other record belongs to [`crate::VERSION`].
//!
//! A conversation: the driver sends [`Hello`]; the host answers [`Welcome`] with the pose plane,
//! or [`Refuse`] and closes. The driver sends [`Caps`]. For a session the host sends
//! [`SessionStart`] and a [`Pool`]; the driver sends [`FrameReady`] for a buffer it finished, the
//! host [`Free`] when the encoder let go of it. A new [`Pool`] replaces the last; a ready for an
//! older generation is dropped. [`SessionEnd`] retires the pool. The driver says whether SteamVR
//! has another driver's headset active ([`OtherHeadset`]), and the host may ask it to quit
//! SteamVR ([`Quit`]).

use crate::pose::Pose;
use crate::shape::{is_shape, Shape};
use crate::{MAX_POOL, XB24, XB30};
use bytemuck::{Pod, Zeroable};

/// Message kinds. The number is the first word of every message.
pub mod kind {
    pub const HELLO: u32 = 1;
    pub const REFUSE: u32 = 2;
    pub const WELCOME: u32 = 3;
    pub const CAPS: u32 = 4;
    pub const SESSION_START: u32 = 5;
    pub const SESSION_END: u32 = 6;
    pub const POOL: u32 = 7;
    pub const FREE: u32 = 8;
    pub const FRAME_READY: u32 = 9;
    pub const HAPTIC: u32 = 10;
    pub const HEALTH: u32 = 11;
    pub const QUIT: u32 = 12;
    pub const OTHER_HEADSET: u32 = 13;
}

/// The header before every record.
pub const HEADER: usize = 8;

/// The most format and modifier pairs a [`Caps`] lists.
pub const MAX_CAPS: usize = 64;

/// The longest message, a [`Caps`].
pub const MAX_MSG: usize = HEADER + size_of::<Caps>();

/// Driver to host, first. Frozen across versions.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Hello {
    /// [`crate::MAGIC`].
    pub magic: u32,
    pub version: u32,
}

impl Hello {
    pub const fn ours() -> Hello {
        Hello {
            magic: crate::MAGIC,
            version: crate::VERSION,
        }
    }
}

/// Why the host closed the link. [`Refuse::reason`].
pub mod refuse {
    /// The driver speaks another version.
    pub const VERSION: u32 = 1;
    /// Another driver is connected.
    pub const BUSY: u32 = 2;
    /// The driver runs as another user than the host.
    pub const USER: u32 = 3;
    /// A message failed its checks or came out of turn.
    pub const PROTOCOL: u32 = 4;
    /// The driver sent more messages than any frame rate needs.
    pub const RATE: u32 = 5;
    /// No hello came in time.
    pub const TIMEOUT: u32 = 6;
}

/// Host to driver, then the host closes. Frozen across versions.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Refuse {
    /// A [`refuse`] code.
    pub reason: u32,
    /// The version the host speaks.
    pub host_version: u32,
}

impl std::fmt::Display for Refuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.host_version;
        match self.reason {
            refuse::VERSION => write!(
                f,
                "the host speaks vr protocol {v} and this driver {}: install matching versions",
                crate::VERSION
            ),
            refuse::BUSY => f.write_str("another driver is connected to the host"),
            refuse::USER => f.write_str("the driver runs as another user than the host"),
            refuse::PROTOCOL => f.write_str("the host refused a malformed message"),
            refuse::RATE => f.write_str("the driver sent too many messages"),
            refuse::TIMEOUT => f.write_str("the driver sent no hello in time"),
            other => write!(f, "the host refused the driver, reason {other}"),
        }
    }
}

/// Host to driver, after a good hello. Carries the pose plane's memfd.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Welcome {
    pub version: u32,
    /// The pose plane's size, at least [`crate::pose::PLANE_BYTES`].
    pub plane_bytes: u32,
}

/// A format the driver can render into, with one modifier it can attach.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct FormatModifier {
    pub modifier: u64,
    /// [`XB24`] or [`XB30`].
    pub fourcc: u32,
    /// Zero.
    pub reserved: u32,
}

impl FormatModifier {
    pub const fn new(fourcc: u32, modifier: u64) -> Self {
        FormatModifier {
            modifier,
            fourcc,
            reserved: 0,
        }
    }
}

/// Driver to host, once after the welcome: every format and modifier the driver can render into.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Caps {
    pub count: u32,
    /// Zero.
    pub reserved: u32,
    pub entries: [FormatModifier; MAX_CAPS],
}

impl Caps {
    /// `None` past [`MAX_CAPS`] entries.
    pub fn new(list: &[FormatModifier]) -> Option<Caps> {
        let mut caps = Caps::zeroed();
        caps.entries.get_mut(..list.len())?.copy_from_slice(list);
        caps.count = list.len() as u32;
        Some(caps)
    }

    pub fn list(&self) -> &[FormatModifier] {
        &self.entries[..(self.count as usize).min(MAX_CAPS)]
    }
}

/// [`SessionStart::flags`].
pub mod session {
    /// The client shows HDR: while an HDR game runs, frames may be written in BT.2020 PQ.
    pub const HDR: u32 = 1 << 0;
}

/// Host to driver: a VR session starts, and what the headset is. Outside a session the driver
/// reports no headset.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SessionStart {
    pub session: u32,
    /// The size of an eye in the stream; the pool's buffers hold both eyes side by side.
    pub eye_width: u32,
    pub eye_height: u32,
    /// The panel's refresh in millihertz.
    pub refresh_mhz: u32,
    /// [`session`] bits.
    pub flags: u32,
    /// From a vsync to its photons on the client, for `Prop_SecondsFromVsyncToPhotons_Float`.
    pub vsync_to_photons_ns: u32,
    /// The distance between the lens centres, metres.
    pub ipd_m: f32,
    /// Per eye, the tangents of its field of view: left, right, top, bottom, as OpenVR's
    /// `GetProjectionRaw` returns them. Index 0 is the left eye.
    pub projection: [[f32; 4]; 2],
    /// The strongest shape the client reads, on each axis; [`FLAT`](crate::shape::FLAT) is none.
    pub strongest_shape: Shape,
}

const _: () = assert!(size_of::<SessionStart>() == 68);

/// Host to driver: the session ended and its pool is retired.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SessionEnd {
    pub session: u32,
}

/// Host to driver: buffers to render into, one descriptor each, all of one layout. A pool
/// replaces any earlier one of the session.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Pool {
    /// The DRM format modifier, one the driver listed in its [`Caps`].
    pub modifier: u64,
    pub session: u32,
    /// Counts up across sessions; never zero.
    pub generation: u32,
    pub count: u32,
    /// Both eyes side by side.
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    /// Per buffer, its row pitch and its first byte, in bytes.
    pub strides: [u32; MAX_POOL],
    pub offsets: [u32; MAX_POOL],
}

/// Host to driver: buffer `index` of `generation` is free to render into again.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Free {
    pub generation: u32,
    pub index: u32,
}

/// [`FrameReady::range`].
pub mod range {
    /// sRGB, BT.709, in an [`crate::XB24`] pool's buffer.
    pub const SDR: u32 = 0;
    /// BT.2020 PQ, in an [`crate::XB30`] pool's buffer.
    pub const PQ: u32 = 1;
}

/// [`FrameReady::dashboard`]: SteamVR's own menu, which opens in front of the scene.
pub mod dashboard {
    /// SteamVR has told the driver nothing of it yet.
    pub const UNKNOWN: u16 = 0;
    pub const CLOSED: u16 = 1;
    pub const OPEN: u16 = 2;
}

/// Driver to host: buffer `index` holds a finished frame. Sent only once the GPU is done with it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FrameReady {
    /// The driver's frame counter.
    pub frame: u64,
    /// When the frame is meant to be seen: the time its pose was predicted for.
    pub target_ns: u64,
    pub generation: u32,
    pub index: u32,
    /// A [`range`] code.
    pub range: u32,
    /// 1 while an HDR game runs: one that drew its picture in float, so with light above SDR
    /// white, and holds a float texture still. This frame may be in 8 bits, as under the
    /// dashboard. Else 0. It says nothing of the `range` the driver wrote the frame in.
    pub hdr_game: u16,
    /// A [`dashboard`] code, as the driver knew it when it drew this frame.
    pub dashboard: u16,
    /// The process of the VR game that draws: one that is not SteamVR's own drew the scene and
    /// holds its textures still. SteamVR's own are its compositor and its Home. The scene of this
    /// frame may be SteamVR's, as under the dashboard. 0 while no VR game draws.
    pub vr_pid: u32,
    /// The head pose the game rendered for.
    pub pose: Pose,
    /// How the driver squeezed this frame, two numbers from 0 to 1. The link does not compare it
    /// with [`SessionStart::strongest_shape`]: a reader takes a frame over that on either axis as
    /// flat.
    pub shape: Shape,
}

const _: () = assert!(size_of::<FrameReady>() == 72);

/// [`Haptic::device`].
pub mod device {
    pub const LEFT: u32 = 0;
    pub const RIGHT: u32 = 1;
}

/// What OpenVR's driver documentation clamps a vibration's frequency to, in hertz, and its longest
/// duration in seconds.
pub const HAPTIC_HZ: (f32, f32) = (1e6 / 65535.0, 1e6 / 300.0);
pub const HAPTIC_MAX_S: f32 = 10.0;

/// Driver to host: a vibration a game asked for.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Haptic {
    /// A [`device`] code.
    pub device: u32,
    /// Within [`HAPTIC_HZ`].
    pub frequency_hz: f32,
    /// From 0 to 1. 0 stops what plays.
    pub amplitude: f32,
    /// At most [`HAPTIC_MAX_S`].
    pub duration_s: f32,
}

/// [`Health::semaphore`].
pub mod semaphore {
    pub const UNKNOWN: u32 = 0;
    /// The driver waits for SteamVR's own per-texture semaphore before each copy.
    pub const FOUND: u32 = 1;
    /// A texture has no semaphore: its frames are copied unsynchronised and may show a
    /// part-written frame.
    pub const MISSING: u32 = 2;
}

/// Driver to host: how the driver is doing, at most a few times a second.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Health {
    /// Frames dropped since the driver loaded: no free buffer, or a full socket.
    pub frames_dropped: u64,
    /// A [`semaphore`] code.
    pub semaphore: u32,
    /// `Present` calls that took longer than 5 ms since the driver loaded.
    pub presents_late: u32,
}

/// Host to driver: quit SteamVR. The host sends it only to a SteamVR it started, once no VR
/// session needs it; the driver raises `VREvent_DriverRequestedQuit`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Quit {
    /// Zero.
    pub reserved: u32,
}

/// Driver to host, after its caps and whenever it changes: whether SteamVR has a headset of
/// another driver active. The host starts no VR session on top of one.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct OtherHeadset {
    /// 1 when one is active, else 0.
    pub active: u32,
}

/// One decoded message.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Hello(Hello),
    Refuse(Refuse),
    Welcome(Welcome),
    /// Boxed: a caps record is ten times any other message.
    Caps(Box<Caps>),
    SessionStart(SessionStart),
    SessionEnd(SessionEnd),
    Pool(Pool),
    Free(Free),
    FrameReady(FrameReady),
    Haptic(Haptic),
    Health(Health),
    Quit(Quit),
    OtherHeadset(OtherHeadset),
}

/// Who sent a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    Host,
    Driver,
}

/// Why a message was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtoError {
    /// Shorter than the header.
    Short(usize),
    UnknownKind(u32),
    /// A kind the other side never sends.
    WrongSide(u32),
    Length {
        kind: u32,
        len: usize,
    },
    Fds {
        kind: u32,
        got: usize,
    },
    /// A field out of its range, by name.
    Field(&'static str),
}

impl std::fmt::Display for ProtoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            ProtoError::Short(len) => write!(f, "vr message of {len} bytes has no header"),
            ProtoError::UnknownKind(k) => write!(f, "unknown vr message kind {k}"),
            ProtoError::WrongSide(k) => write!(f, "vr message kind {k} from the wrong side"),
            ProtoError::Length { kind, len } => {
                write!(f, "vr message kind {kind} of {len} bytes")
            }
            ProtoError::Fds { kind, got } => {
                write!(f, "vr message kind {kind} with {got} descriptors")
            }
            ProtoError::Field(name) => write!(f, "vr message field out of range: {name}"),
        }
    }
}

impl std::error::Error for ProtoError {}

impl Msg {
    pub fn kind(&self) -> u32 {
        match self {
            Msg::Hello(_) => kind::HELLO,
            Msg::Refuse(_) => kind::REFUSE,
            Msg::Welcome(_) => kind::WELCOME,
            Msg::Caps(_) => kind::CAPS,
            Msg::SessionStart(_) => kind::SESSION_START,
            Msg::SessionEnd(_) => kind::SESSION_END,
            Msg::Pool(_) => kind::POOL,
            Msg::Free(_) => kind::FREE,
            Msg::FrameReady(_) => kind::FRAME_READY,
            Msg::Haptic(_) => kind::HAPTIC,
            Msg::Health(_) => kind::HEALTH,
            Msg::Quit(_) => kind::QUIT,
            Msg::OtherHeadset(_) => kind::OTHER_HEADSET,
        }
    }

    /// The record's bytes, after the header.
    fn body(&self) -> &[u8] {
        match self {
            Msg::Hello(m) => bytemuck::bytes_of(m),
            Msg::Refuse(m) => bytemuck::bytes_of(m),
            Msg::Welcome(m) => bytemuck::bytes_of(m),
            Msg::Caps(m) => bytemuck::bytes_of(&**m),
            Msg::SessionStart(m) => bytemuck::bytes_of(m),
            Msg::SessionEnd(m) => bytemuck::bytes_of(m),
            Msg::Pool(m) => bytemuck::bytes_of(m),
            Msg::Free(m) => bytemuck::bytes_of(m),
            Msg::FrameReady(m) => bytemuck::bytes_of(m),
            Msg::Haptic(m) => bytemuck::bytes_of(m),
            Msg::Health(m) => bytemuck::bytes_of(m),
            Msg::Quit(m) => bytemuck::bytes_of(m),
            Msg::OtherHeadset(m) => bytemuck::bytes_of(m),
        }
    }

    /// Write the message into `out`; its length.
    pub fn encode(&self, out: &mut [u8; MAX_MSG]) -> usize {
        let body = self.body();
        out[..4].copy_from_slice(&self.kind().to_le_bytes());
        out[4..HEADER].fill(0);
        out[HEADER..HEADER + body.len()].copy_from_slice(body);
        HEADER + body.len()
    }

    /// How many descriptors ride with this message.
    pub fn fds(&self) -> usize {
        match self {
            Msg::Welcome(_) => 1,
            Msg::Pool(p) => p.count as usize,
            _ => 0,
        }
    }
}

fn record<T: Pod>(kind: u32, body: &[u8]) -> Result<T, ProtoError> {
    if body.len() != size_of::<T>() {
        return Err(ProtoError::Length {
            kind,
            len: HEADER + body.len(),
        });
    }
    Ok(bytemuck::pod_read_unaligned(body))
}

fn check(ok: bool, field: &'static str) -> Result<(), ProtoError> {
    if ok {
        Ok(())
    } else {
        Err(ProtoError::Field(field))
    }
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn format_ok(fourcc: u32) -> bool {
    fourcc == XB24 || fourcc == XB30
}

/// `bytes`, a whole datagram from `from` that came with `fds` descriptors, as a checked message.
pub fn decode(bytes: &[u8], fds: usize, from: Sender) -> Result<Msg, ProtoError> {
    let (head, body) = bytes
        .split_at_checked(HEADER)
        .ok_or(ProtoError::Short(bytes.len()))?;
    let kind = u32::from_le_bytes(head[..4].try_into().expect("four bytes"));
    check(head[4..] == [0; 4], "header")?;
    let msg = match kind {
        kind::HELLO => Msg::Hello(record(kind, body)?),
        kind::REFUSE => Msg::Refuse(record(kind, body)?),
        kind::WELCOME => Msg::Welcome(record(kind, body)?),
        kind::CAPS => Msg::Caps(Box::new(record(kind, body)?)),
        kind::SESSION_START => Msg::SessionStart(record(kind, body)?),
        kind::SESSION_END => Msg::SessionEnd(record(kind, body)?),
        kind::POOL => Msg::Pool(record(kind, body)?),
        kind::FREE => Msg::Free(record(kind, body)?),
        kind::FRAME_READY => Msg::FrameReady(record(kind, body)?),
        kind::HAPTIC => Msg::Haptic(record(kind, body)?),
        kind::HEALTH => Msg::Health(record(kind, body)?),
        kind::QUIT => Msg::Quit(record(kind, body)?),
        kind::OTHER_HEADSET => Msg::OtherHeadset(record(kind, body)?),
        other => return Err(ProtoError::UnknownKind(other)),
    };
    let sender = match msg {
        Msg::Hello(_)
        | Msg::Caps(_)
        | Msg::FrameReady(_)
        | Msg::Haptic(_)
        | Msg::Health(_)
        | Msg::OtherHeadset(_) => Sender::Driver,
        _ => Sender::Host,
    };
    if sender != from {
        return Err(ProtoError::WrongSide(kind));
    }
    validate(&msg)?;
    if fds != msg.fds() {
        return Err(ProtoError::Fds { kind, got: fds });
    }
    Ok(msg)
}

/// The ranges a [`SessionStart`] must keep: what a driver accepts, and so what a host may ask.
pub fn check_session(m: &SessionStart) -> Result<(), ProtoError> {
    let eye = 1..=8192;
    check(
        eye.contains(&m.eye_width) && eye.contains(&m.eye_height),
        "session eye size",
    )?;
    check(
        (1_000..=1_000_000).contains(&m.refresh_mhz),
        "session refresh",
    )?;
    check(m.flags & !session::HDR == 0, "session flags")?;
    check(
        m.vsync_to_photons_ns <= 1_000_000_000,
        "session photon latency",
    )?;
    check(
        m.ipd_m.is_finite() && m.ipd_m > 0.0 && m.ipd_m < 0.5,
        "session ipd",
    )?;
    check(finite(m.projection.as_flattened()), "session projection")?;
    check(is_shape(&m.strongest_shape), "session strongest shape")
}

fn validate(msg: &Msg) -> Result<(), ProtoError> {
    match msg {
        Msg::Hello(m) => check(m.magic == crate::MAGIC, "hello magic"),
        Msg::Refuse(_) | Msg::SessionEnd(_) => Ok(()),
        Msg::Welcome(m) => check(
            m.plane_bytes as usize >= crate::pose::PLANE_BYTES,
            "welcome plane size",
        ),
        Msg::Caps(m) => {
            check(
                m.count as usize <= MAX_CAPS && m.reserved == 0,
                "caps count",
            )?;
            check(
                m.list()
                    .iter()
                    .all(|e| format_ok(e.fourcc) && e.reserved == 0),
                "caps format",
            )?;
            check(
                m.entries[m.list().len()..]
                    .iter()
                    .all(|e| *e == FormatModifier::default()),
                "caps tail",
            )
        }
        Msg::SessionStart(m) => check_session(m),
        Msg::Pool(m) => {
            let n = m.count as usize;
            check((1..=MAX_POOL).contains(&n), "pool count")?;
            check(m.generation != 0, "pool generation")?;
            check(
                (1..=16384).contains(&m.width) && (1..=16384).contains(&m.height),
                "pool size",
            )?;
            check(format_ok(m.fourcc), "pool format")?;
            check(
                m.strides[..n].iter().all(|&s| s >= m.width * 4),
                "pool stride",
            )?;
            check(
                m.strides[n..]
                    .iter()
                    .chain(&m.offsets[n..])
                    .all(|&v| v == 0),
                "pool tail",
            )
        }
        Msg::Free(m) => check(m.generation != 0, "free generation"),
        Msg::FrameReady(m) => {
            check(m.generation != 0, "ready generation")?;
            check(m.range == range::SDR || m.range == range::PQ, "ready range")?;
            check(
                m.hdr_game <= 1 && m.dashboard <= dashboard::OPEN && m.vr_pid <= i32::MAX as u32,
                "ready scene",
            )?;
            check(m.target_ns != 0, "ready target time")?;
            check(m.pose.is_finite(), "ready pose")?;
            check(is_shape(&m.shape), "ready shape")
        }
        Msg::Haptic(m) => {
            check(
                m.device == device::LEFT || m.device == device::RIGHT,
                "haptic device",
            )?;
            check(
                finite(&[m.frequency_hz, m.amplitude, m.duration_s]),
                "haptic value",
            )?;
            check(
                (HAPTIC_HZ.0..=HAPTIC_HZ.1).contains(&m.frequency_hz)
                    && (0.0..=1.0).contains(&m.amplitude)
                    && (0.0..=HAPTIC_MAX_S).contains(&m.duration_s),
                "haptic range",
            )
        }
        Msg::Health(m) => check(m.semaphore <= semaphore::MISSING, "health semaphore"),
        Msg::Quit(m) => check(m.reserved == 0, "quit reserved"),
        Msg::OtherHeadset(m) => check(m.active <= 1, "other headset"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One well-formed message of every kind.
    pub(crate) fn every_kind() -> Vec<Msg> {
        let pool = Pool {
            modifier: 0x0300_0000_0060_6014,
            session: 3,
            generation: 9,
            count: 2,
            width: 4000,
            height: 2040,
            fourcc: XB30,
            strides: [16000, 16128, 0, 0, 0, 0],
            offsets: [0, 64, 0, 0, 0, 0],
        };
        vec![
            Msg::Hello(Hello::ours()),
            Msg::Refuse(Refuse {
                reason: refuse::VERSION,
                host_version: 2,
            }),
            Msg::Welcome(Welcome {
                version: crate::VERSION,
                plane_bytes: crate::pose::PLANE_BYTES as u32,
            }),
            Msg::Caps(Box::new(
                Caps::new(&[FormatModifier::new(XB24, 0), FormatModifier::new(XB30, 7)]).unwrap(),
            )),
            Msg::SessionStart(SessionStart {
                session: 3,
                eye_width: 2000,
                eye_height: 2040,
                refresh_mhz: 90_000,
                flags: session::HDR,
                vsync_to_photons_ns: 11_000_000,
                ipd_m: 0.063,
                projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
                strongest_shape: [1.0, 0.8],
            }),
            Msg::SessionEnd(SessionEnd { session: 3 }),
            Msg::Pool(pool),
            Msg::Free(Free {
                generation: 9,
                index: 1,
            }),
            Msg::FrameReady(FrameReady {
                frame: 1234,
                target_ns: 5_000_000_000,
                generation: 9,
                index: 1,
                range: range::PQ,
                hdr_game: 1,
                dashboard: dashboard::OPEN,
                vr_pid: 883_031,
                pose: Pose::IDENTITY,
                shape: [0.487, 0.565],
            }),
            Msg::Haptic(Haptic {
                device: device::RIGHT,
                frequency_hz: 160.0,
                amplitude: 0.5,
                duration_s: 0.02,
            }),
            Msg::Health(Health {
                frames_dropped: 3,
                semaphore: semaphore::FOUND,
                presents_late: 0,
            }),
            Msg::Quit(Quit { reserved: 0 }),
            Msg::OtherHeadset(OtherHeadset { active: 1 }),
        ]
    }

    fn side(msg: &Msg) -> Sender {
        match msg {
            Msg::Hello(_)
            | Msg::Caps(_)
            | Msg::FrameReady(_)
            | Msg::Haptic(_)
            | Msg::Health(_)
            | Msg::OtherHeadset(_) => Sender::Driver,
            _ => Sender::Host,
        }
    }

    #[test]
    fn every_kind_round_trips_and_only_from_its_side() {
        let mut out = [0u8; MAX_MSG];
        for msg in every_kind() {
            let n = msg.encode(&mut out);
            let from = side(&msg);
            assert_eq!(decode(&out[..n], msg.fds(), from), Ok(msg.clone()));
            let other = if from == Sender::Host {
                Sender::Driver
            } else {
                Sender::Host
            };
            assert_eq!(
                decode(&out[..n], msg.fds(), other),
                Err(ProtoError::WrongSide(msg.kind()))
            );
        }
    }

    #[test]
    fn the_frozen_records_keep_their_bytes() {
        let mut out = [0u8; MAX_MSG];
        let n = Msg::Hello(Hello::ours()).encode(&mut out);
        assert_eq!(&out[..n], b"\x01\0\0\0\0\0\0\0PFVR\x07\0\0\0");
        let refuse = Msg::Refuse(Refuse {
            reason: refuse::BUSY,
            host_version: 7,
        });
        let n = refuse.encode(&mut out);
        assert_eq!(&out[..n], b"\x02\0\0\0\0\0\0\0\x02\0\0\0\x07\0\0\0");
        assert_eq!(MAX_MSG, 8 + 8 + 64 * 16);
    }

    /// A length one off, a wrong descriptor count and each range check refuse.
    #[test]
    fn a_bad_message_is_refused_by_name() {
        let mut out = [0u8; MAX_MSG];
        let ready = |f: &dyn Fn(&mut FrameReady)| {
            let Msg::FrameReady(mut r) = every_kind()[8] else {
                unreachable!()
            };
            f(&mut r);
            Msg::FrameReady(r)
        };
        let start = |strongest_shape| {
            let Msg::SessionStart(s) = every_kind()[4] else {
                unreachable!()
            };
            Msg::SessionStart(SessionStart {
                strongest_shape,
                ..s
            })
        };
        let haptic = |frequency_hz, duration_s| {
            Msg::Haptic(Haptic {
                device: device::LEFT,
                frequency_hz,
                amplitude: 0.0,
                duration_s,
            })
        };
        for edge in [haptic(HAPTIC_HZ.0, 0.0), haptic(HAPTIC_HZ.1, HAPTIC_MAX_S)] {
            let n = edge.encode(&mut out);
            assert_eq!(decode(&out[..n], 0, Sender::Driver), Ok(edge));
        }
        let n = Msg::Hello(Hello::ours()).encode(&mut out);
        assert_eq!(
            decode(&out[..n - 1], 0, Sender::Driver),
            Err(ProtoError::Length { kind: 1, len: 15 })
        );
        assert_eq!(
            decode(&out[..n], 2, Sender::Driver),
            Err(ProtoError::Fds { kind: 1, got: 2 })
        );
        assert_eq!(
            decode(&out[..3], 0, Sender::Driver),
            Err(ProtoError::Short(3))
        );
        out[..4].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            decode(&out[..n], 0, Sender::Driver),
            Err(ProtoError::UnknownKind(99))
        );
        let rows: [(Msg, &str); 16] = [
            (Msg::Quit(Quit { reserved: 1 }), "quit reserved"),
            (
                Msg::OtherHeadset(OtherHeadset { active: 2 }),
                "other headset",
            ),
            (ready(&|r| r.range = 2), "ready range"),
            (ready(&|r| r.hdr_game = 2), "ready scene"),
            (ready(&|r| r.dashboard = 3), "ready scene"),
            (ready(&|r| r.vr_pid = 1 << 31), "ready scene"),
            (ready(&|r| r.pose.orientation[3] = f32::NAN), "ready pose"),
            (ready(&|r| r.shape = [f32::NAN, 0.0]), "ready shape"),
            (ready(&|r| r.shape = [0.0, 1.01]), "ready shape"),
            (start([-0.01, 0.0]), "session strongest shape"),
            (start([1.0, f32::INFINITY]), "session strongest shape"),
            (ready(&|r| r.generation = 0), "ready generation"),
            (ready(&|r| r.target_ns = 0), "ready target time"),
            (haptic(15.0, 0.1), "haptic range"),
            (haptic(3334.0, 0.1), "haptic range"),
            (haptic(160.0, 10.1), "haptic range"),
        ];
        for (msg, field) in rows {
            let n = msg.encode(&mut out);
            assert_eq!(
                decode(&out[..n], 0, side(&msg)),
                Err(ProtoError::Field(field))
            );
        }
        let Msg::Pool(mut pool) = every_kind()[6] else {
            unreachable!()
        };
        pool.count = 7;
        let n = Msg::Pool(pool).encode(&mut out);
        assert_eq!(
            decode(&out[..n], 7, Sender::Host),
            Err(ProtoError::Field("pool count"))
        );
    }

    /// Any bytes decode or refuse; nothing panics, and what decodes encodes back to itself.
    /// A tiny xorshift stands in for a fuzzer, seeded from every well-formed message.
    #[test]
    fn arbitrary_bytes_never_panic() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut seeds: Vec<Vec<u8>> = every_kind()
            .iter()
            .map(|m| {
                let mut out = [0u8; MAX_MSG];
                let n = m.encode(&mut out);
                out[..n].to_vec()
            })
            .collect();
        seeds.push(Vec::new());
        let mut out = [0u8; MAX_MSG];
        for round in 0..200_000 {
            let mut bytes = seeds[round % seeds.len()].clone();
            for _ in 0..1 + next() % 4 {
                match next() % 3 {
                    0 if !bytes.is_empty() => {
                        let at = next() as usize % bytes.len();
                        bytes[at] = next() as u8;
                    }
                    1 => bytes.truncate(next() as usize % (bytes.len() + 1)),
                    _ => bytes.push(next() as u8),
                }
            }
            let fds = (next() % 8) as usize;
            for from in [Sender::Host, Sender::Driver] {
                if let Ok(msg) = decode(&bytes, fds, from) {
                    let n = msg.encode(&mut out);
                    assert_eq!(decode(&out[..n], fds, from), Ok(msg));
                }
            }
        }
    }
}

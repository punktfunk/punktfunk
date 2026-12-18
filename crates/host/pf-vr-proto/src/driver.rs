//! The driver's end of the link: connect and hand-shake once, then never block. [`DriverLink::poll`]
//! drains what the host sent; [`DriverLink::take`] hands out a free buffer of the live pool, or
//! none, and then the frame is dropped; [`DriverLink::ready`] gives it to the host. A full socket
//! drops the message instead of waiting. Any error means the host is gone or refused the driver:
//! the driver drops the link, reports no headset and connects again later.
//!
//! [`DriverLink::pose_reader`] hands out the pose plane on its own, so the thread that reads poses
//! never waits on the thread that hands frames over.

use crate::msg::{
    decode, Caps, FormatModifier, FrameReady, Haptic, Health, Hello, Msg, OtherHeadset, Pool,
    ProtoError, Refuse, Sender, SessionStart, MAX_MSG,
};
use crate::pose::Pose;
use crate::seqpacket;
use crate::shm::PoseReader;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long [`DriverLink::connect`] waits for the host's answer to its hello.
pub const HANDSHAKE: Duration = Duration::from_secs(2);

/// Why the link ended.
#[derive(Debug)]
pub enum LinkError {
    Io(io::Error),
    /// The host refused this driver, and said why.
    Refused(Refuse),
    /// The host sent something this driver does not accept.
    Proto(ProtoError),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Io(e) => write!(f, "vr link: {e}"),
            LinkError::Refused(r) => r.fmt(f),
            LinkError::Proto(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LinkError {}

impl From<io::Error> for LinkError {
    fn from(e: io::Error) -> Self {
        LinkError::Io(e)
    }
}

impl From<rustix::io::Errno> for LinkError {
    fn from(e: rustix::io::Errno) -> Self {
        LinkError::Io(e.into())
    }
}

/// What changed in one [`DriverLink::poll`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// A session started: report the headset.
    SessionStart(SessionStart),
    /// The session ended: report no headset, and forget the pool.
    SessionEnd,
    /// A new pool replaced the last: import its buffers.
    Pool(Pool),
    /// The host asks the driver to quit SteamVR.
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Free,
    Rendering,
    WithHost,
}

/// The live pool: its record, a descriptor per buffer and where each buffer is.
pub struct Lent {
    pub pool: Pool,
    pub fds: Vec<OwnedFd>,
    slots: Vec<Slot>,
}

pub struct DriverLink {
    sock: OwnedFd,
    poses: Arc<PoseReader>,
    session: Option<SessionStart>,
    lent: Option<Lent>,
    buf: Box<[u8; MAX_MSG]>,
}

impl DriverLink {
    /// Connect to the host at `path`, hand-shake and list `caps`. Blocks up to twice
    /// [`HANDSHAKE`], also when the host never accepts; call it off SteamVR's frame calls.
    pub fn connect(path: &Path, caps: &[FormatModifier]) -> Result<DriverLink, LinkError> {
        let caps = Caps::new(caps).ok_or(LinkError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "more formats than one caps message holds",
        )))?;
        let sock = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        // Linux bounds a unix connect to a full listen queue by the send timeout.
        for timeout in [
            rustix::net::sockopt::Timeout::Send,
            rustix::net::sockopt::Timeout::Recv,
        ] {
            rustix::net::sockopt::set_socket_timeout(&sock, timeout, Some(HANDSHAKE))?;
        }
        rustix::net::connect(&sock, &SocketAddrUnix::new(path)?)?;
        // A host that refuses at once may close before the hello lands; its refusal still reads.
        let sent = seqpacket::send(sock.as_fd(), &Msg::Hello(Hello::ours()), &[]);
        let mut buf = Box::new([0u8; MAX_MSG]);
        let (n, fds) = match seqpacket::recv(sock.as_fd(), &mut buf) {
            Ok(got) => got,
            Err(e) => return Err(sent.err().unwrap_or(e).into()),
        };
        let poses = match decode(&buf[..n], fds.len(), Sender::Host).map_err(LinkError::Proto)? {
            Msg::Refuse(r) => return Err(LinkError::Refused(r)),
            Msg::Welcome(w) if w.version == crate::VERSION => PoseReader::map(fds[0].as_fd())?,
            _ => return Err(LinkError::Proto(ProtoError::Field("welcome"))),
        };
        rustix::net::sockopt::set_socket_timeout(&sock, rustix::net::sockopt::Timeout::Recv, None)?;
        rustix::io::ioctl_fionbio(&sock, true)?;
        seqpacket::send(sock.as_fd(), &Msg::Caps(Box::new(caps)), &[])?;
        Ok(DriverLink {
            sock,
            poses: Arc::new(poses),
            session: None,
            lent: None,
            buf,
        })
    }

    /// Everything the host sent since the last call, in order.
    pub fn poll(&mut self) -> Result<Vec<Event>, LinkError> {
        let mut events = Vec::new();
        loop {
            let (n, fds) = match seqpacket::recv(self.sock.as_fd(), &mut self.buf) {
                Ok(got) => got,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(events),
                Err(e) => return Err(e.into()),
            };
            match decode(&self.buf[..n], fds.len(), Sender::Host).map_err(LinkError::Proto)? {
                Msg::Refuse(r) => return Err(LinkError::Refused(r)),
                Msg::SessionStart(s) => {
                    self.session = Some(s);
                    self.lent = None;
                    events.push(Event::SessionStart(s));
                }
                Msg::SessionEnd(end) => {
                    if self.session.is_some_and(|s| s.session == end.session) {
                        self.session = None;
                        self.lent = None;
                        events.push(Event::SessionEnd);
                    }
                }
                Msg::Pool(pool) => {
                    if self.session.is_some_and(|s| s.session == pool.session) {
                        let slots = vec![Slot::Free; pool.count as usize];
                        self.lent = Some(Lent { pool, fds, slots });
                        events.push(Event::Pool(pool));
                    }
                }
                Msg::Quit(_) => events.push(Event::Quit),
                Msg::Free(free) => {
                    if let Some(lent) = self.lent.as_mut()
                        && lent.pool.generation == free.generation
                        && let Some(slot @ Slot::WithHost) = lent.slots.get_mut(free.index as usize)
                    {
                        *slot = Slot::Free;
                    }
                }
                _ => return Err(LinkError::Proto(ProtoError::Field("host message"))),
            }
        }
    }

    pub fn session(&self) -> Option<&SessionStart> {
        self.session.as_ref()
    }

    pub fn lent(&self) -> Option<&Lent> {
        self.lent.as_ref()
    }

    /// A free buffer of the live pool, now the driver's to render into: its generation and index.
    /// `None`: every buffer is out, and this frame is dropped.
    pub fn take(&mut self) -> Option<(u32, u32)> {
        let lent = self.lent.as_mut()?;
        let i = lent.slots.iter().position(|s| *s == Slot::Free)?;
        lent.slots[i] = Slot::Rendering;
        Some((lent.pool.generation, i as u32))
    }

    /// Hand a buffer [`Self::take`] gave out to the host, finished. `false`: the frame was dropped
    /// (the pool changed, or the socket is full) and the buffer is free again.
    pub fn ready(
        &mut self,
        generation: u32,
        index: u32,
        frame: u64,
        pose: Pose,
        target_ns: u64,
        range: u32,
    ) -> Result<bool, LinkError> {
        let Some(lent) = self
            .lent
            .as_mut()
            .filter(|l| l.pool.generation == generation)
        else {
            return Ok(false);
        };
        let Some(slot @ Slot::Rendering) = lent.slots.get_mut(index as usize) else {
            return Ok(false);
        };
        let msg = Msg::FrameReady(FrameReady {
            frame,
            target_ns,
            generation,
            index,
            range,
            pose,
        });
        match seqpacket::send(self.sock.as_fd(), &msg, &[]) {
            Ok(()) => {
                *slot = Slot::WithHost;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                *slot = Slot::Free;
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Give back a buffer [`Self::take`] gave out, unrendered.
    pub fn untake(&mut self, generation: u32, index: u32) {
        if let Some(lent) = self
            .lent
            .as_mut()
            .filter(|l| l.pool.generation == generation)
            && let Some(slot @ Slot::Rendering) = lent.slots.get_mut(index as usize)
        {
            *slot = Slot::Free;
        }
    }

    pub fn haptic(&mut self, haptic: Haptic) -> Result<(), LinkError> {
        self.send_or_drop(&Msg::Haptic(haptic))
    }

    pub fn health(&mut self, health: Health) -> Result<(), LinkError> {
        self.send_or_drop(&Msg::Health(health))
    }

    /// Tell the host whether SteamVR has a headset of another driver active.
    pub fn other_headset(&mut self, active: bool) -> Result<(), LinkError> {
        self.send_or_drop(&Msg::OtherHeadset(OtherHeadset {
            active: u32::from(active),
        }))
    }

    fn send_or_drop(&self, msg: &Msg) -> Result<(), LinkError> {
        match seqpacket::send(self.sock.as_fd(), msg, &[]) {
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// The pose plane, to read the newest poses from any thread without a syscall or a lock.
    pub fn pose_reader(&self) -> Arc<PoseReader> {
        self.poses.clone()
    }
}

/// The socket, to wait for the host's next message with `poll(2)` before [`DriverLink::poll`].
impl AsFd for DriverLink {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_host_that_never_accepts_cannot_hold_a_connect() {
        let dir = std::env::temp_dir().join(format!("pf-vr-proto-accept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vr.sock");
        let _ = std::fs::remove_file(&path);
        let listener =
            rustix::net::socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).unwrap();
        rustix::net::bind(&listener, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        rustix::net::listen(&listener, 0).unwrap();
        // The first attempts fill the queue; the later ones meet a full queue.
        for _ in 0..3 {
            let start = Instant::now();
            assert!(DriverLink::connect(&path, &[]).is_err());
            assert!(start.elapsed() < HANDSHAKE * 2 + Duration::from_millis(500));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

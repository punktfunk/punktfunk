//! The decoder port, the picture relay and the video plane's settings.

use std::borrow::Cow;
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write as _};
use std::os::fd::{AsRawFd as _, RawFd};
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pf_bitstream::h265::poc_widen::{vcl_nals, PocWidener};
use pf_v4l2dec::uapi::{V4l2Buffer, VIDIOC_DQBUF, VIDIOC_QBUF};
use pf_video_codec::Codec;

use crate::profile::{parse_profile, Caps};

/// `amvdec_ioc.h`, the same on the 4.9 and 5.15 kernels. A code whose name says `int` but whose
/// argument is a pointer carries the pointer; the kernel does not read the encoded size.
mod ioc {
    pub const SYSINFO: u32 = 0x4004_530a;
    pub const TSTAMP_US64: u32 = 0x4004_5395;
    /// `AMSTREAM_IOC_SET` over [`super::Parm`], whose `cmd` is one of the three below.
    pub const SET: u32 = 0x4010_53c2;
    pub const SET_VFORMAT: u32 = 0x105;
    pub const PORT_INIT: u32 = 0x111;
    pub const SET_FRAME_BASE_PATH: u32 = 0x174;
    /// On `/dev/amvideo`, with the value itself as the argument.
    pub const TRICKMODE: u32 = 0x4004_5312;
}

/// `FRAME_BASE_PATH_AMLVIDEO_AMVIDEO`: decoder, then the relay node, then the video plane.
const PATH_RELAY_TO_PLANE: u64 = 1;
/// `SYNC_OUTSIDE`: the driver runs no A/V sync of its own.
const SYNC_OUTSIDE: u64 = 0x02;
/// `NO_POC_REORDER`, H.264 only: a picture leaves the decoder once it is decoded. HEVC does so
/// on its own when the stream declares no reordering, and reads this bit as "I-frames only".
const SHOW_IN_DECODE_ORDER: u64 = 0x08;

/// How long [`Decoder::feed`] waits for a full input queue, which holds a dozen pictures or more.
const FEED_WAIT: Duration = Duration::from_millis(100);

/// `struct am_ioctl_parm`.
#[repr(C)]
struct Parm {
    data: u64,
    cmd: u32,
    reserved: u32,
}

/// `struct dec_sysinfo` as a 64-bit program lays it out.
#[repr(C)]
#[derive(Default)]
struct Sysinfo {
    format: u32,
    width: u32,
    height: u32,
    /// One picture's time in 1/96000 s.
    rate: u32,
    extra: u32,
    status: u32,
    ratio: u32,
    pad: u32,
    param: u64,
    ratio64: u64,
}

const _: () = {
    assert!(size_of::<Parm>() == 16);
    assert!(size_of::<Sysinfo>() == 48);
    assert!(std::mem::offset_of!(Sysinfo, param) == 32);
};

/// What [`Decoder::open`] decodes.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Where the picture sits on the output, in its pixels. Edges past the output are cropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The codecs this box decodes. Empty where the SoC is not Amlogic's.
pub fn caps() -> Caps {
    std::fs::read_to_string("/sys/class/amstream/vcodec_profile")
        .map(|text| parse_profile(&text))
        .unwrap_or_default()
}

struct Refs(PocWidener);

// SAFETY: only the reference counts of the parser inside keep it on one thread. No copy of them
// leaves the widener, so all of them move with it, and `Decoder` uses it through `&mut self`.
unsafe impl Send for Refs {}

impl Refs {
    fn new() -> Self {
        Self(PocWidener::new())
    }
}

/// One open decoder, its pictures on the video plane. Dropping it closes the port and puts the
/// plane's settings back.
pub struct Decoder {
    config: Config,
    /// `None` only while [`Self::reset`] swaps ports.
    port: Option<File>,
    /// Recodes HEVC. The decoder drops a picture whose set marks two references current, and
    /// loses a long-term reference behind a wrap of the picture count.
    refs: Option<Refs>,
    relay: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    /// Last: a field drops after the ones above it, so the plane is idle when these go back.
    _knobs: Knobs,
}

impl Decoder {
    /// Opens the port and shows the plane. `on_picture` runs on the relay's thread for each
    /// decoded picture, with the timestamp it was fed under, as it goes to the plane.
    pub fn open(
        config: Config,
        place: Rect,
        on_picture: impl FnMut(u64) + Send + 'static,
    ) -> Result<Self> {
        let knobs = Knobs::set(&[
            ("/sys/class/tsync/enable", "0"),
            // Each refresh takes every waiting picture and shows the newest.
            ("/sys/class/video/freerun_mode", "1"),
            ("/sys/class/video/screen_mode", "1"),
            ("/sys/class/video/axis", &axis(place)),
            ("/sys/class/video/disable_video", "0"),
        ]);
        let port = open_port(&config)?;
        let plane = open("/dev/amvideo", libc::O_RDWR)?;
        // SAFETY: the argument is the value itself; the kernel dereferences nothing.
        check(unsafe { libc::ioctl(plane.as_raw_fd(), ioc::TRICKMODE as _, 0) })?;
        let node = open("/dev/video10", libc::O_RDWR)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let relay = std::thread::Builder::new()
            .name("amvideo-relay".into())
            .spawn(move || relay(&node, &stopped, on_picture))?;
        Ok(Self {
            config,
            port: Some(port),
            refs: (config.codec == Codec::H265).then(Refs::new),
            relay: Some(relay),
            stop,
            _knobs: knobs,
        })
    }

    /// Hands the decoder one whole access unit. `pts_us` comes back with its picture; `0` reads
    /// as none. `WouldBlock` means the decoder has stopped taking input. After any error only
    /// [`Self::reset`] and a keyframe bring a picture.
    pub fn feed(&mut self, au: &[u8], pts_us: u64) -> Result<()> {
        let au = match &mut self.refs {
            Some(refs) => {
                // The kernel of an Amlogic TV stick panics over these.
                if vcl_nals(au) > 1 {
                    return Err(invalid("HEVC picture in several slices"));
                }
                match refs.0.recode(au) {
                    Some(au) => au,
                    None => {
                        self.refs = None;
                        return Err(invalid("HEVC reference sets that do not recode"));
                    }
                }
            }
            None => Cow::Borrowed(au),
        };
        let mut port = self.port.as_ref().ok_or(ErrorKind::NotConnected)?;
        ioctl(port.as_raw_fd(), ioc::TSTAMP_US64, &mut { pts_us })?;
        let deadline = Instant::now() + FEED_WAIT;
        let mut rest = &*au;
        while !rest.is_empty() {
            match port.write(rest) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Starts over on a fresh port. The next access unit must be a keyframe.
    pub fn reset(&mut self) -> Result<()> {
        self.port = None;
        self.port = Some(open_port(&self.config)?);
        self.refs = self.refs.take().map(|_| Refs::new());
        Ok(())
    }

    /// `true` once when a keyframe is due with nothing lost: the recoded picture count nears its
    /// end, a quarter of an hour in at 60 pictures a second.
    pub fn keyframe_due(&mut self) -> bool {
        self.refs.as_mut().is_some_and(|refs| refs.0.refresh_due())
    }
}

/// Moves the picture on the output.
pub fn place(at: Rect) -> Result<()> {
    std::fs::write("/sys/class/video/axis", axis(at))
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.port = None;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(relay) = self.relay.take() {
            let _ = relay.join();
        }
    }
}

fn axis(r: Rect) -> String {
    format!(
        "{} {} {} {}",
        r.x,
        r.y,
        r.x + r.width - 1,
        r.y + r.height - 1
    )
}

fn open_port(config: &Config) -> Result<File> {
    // `vformat_e`, the `vdec_type_t` beside it, and the port that takes whole pictures.
    let (vformat, format, path) = match config.codec {
        Codec::H264 => (2, 4, "/dev/amstream_vframe"),
        Codec::H265 => (11, 15, "/dev/amstream_hevc_frame"),
        Codec::Av1 => (16, 18, "/dev/amstream_hevc_frame"),
        Codec::PyroWave => return Err(ErrorKind::Unsupported.into()),
    };
    let port = open(path, libc::O_WRONLY)?;
    let fd = port.as_raw_fd();
    set(fd, ioc::SET_VFORMAT, vformat)?;
    set(fd, ioc::SET_FRAME_BASE_PATH, PATH_RELAY_TO_PLANE)?;
    let low_delay = match config.codec {
        Codec::H264 => SHOW_IN_DECODE_ORDER,
        _ => 0,
    };
    let mut sysinfo = Sysinfo {
        format,
        width: config.width,
        height: config.height,
        rate: 96_000 / config.fps.max(1),
        param: SYNC_OUTSIDE | low_delay,
        ..Sysinfo::default()
    };
    ioctl(fd, ioc::SYSINFO, &mut sysinfo)?;
    set(fd, ioc::PORT_INIT, 0)?;
    Ok(port)
}

/// Passes each decoded picture on to the plane. The relay node holds a picture until a program
/// takes it and hands it back; undrained, the decoder stops after eight to eleven.
fn relay(node: &File, stop: &AtomicBool, mut on_picture: impl FnMut(u64)) {
    let fd = node.as_raw_fd();
    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is one live `pollfd` and the count passed is 1.
        if unsafe { libc::poll(&mut pfd, 1, 50) } <= 0 {
            continue;
        }
        let mut buf = V4l2Buffer {
            type_: 1, // V4L2_BUF_TYPE_VIDEO_CAPTURE
            ..V4l2Buffer::default()
        };
        if ioctl(fd, VIDIOC_DQBUF, &mut buf).is_err() {
            // Ready with nothing to take: the plane's own queue is full until its next refresh.
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        // The timestamp's halves are the two 32-bit halves of the fed microseconds.
        let pts_us = (buf.timestamp_sec as u64) << 32 | (buf.timestamp_usec as u64 & 0xffff_ffff);
        buf.flags = 0;
        let _ = ioctl(fd, VIDIOC_QBUF, &mut buf);
        on_picture(pts_us);
    }
}

/// Kernel settings changed for a stream, with the values they had.
struct Knobs(Vec<(String, String)>);

impl Knobs {
    /// A setting this kernel lacks is skipped.
    fn set(values: &[(&str, &str)]) -> Self {
        let mut saved = Vec::new();
        for (path, value) in values {
            let Ok(old) = std::fs::read_to_string(path) else {
                continue;
            };
            // Some read back with a legend: `1:full stretch`, `0: disabled`.
            let old = old.split(':').next().unwrap_or_default().trim();
            saved.push((path.to_string(), old.to_string()));
            let _ = std::fs::write(path, value);
        }
        Self(saved)
    }
}

impl Drop for Knobs {
    fn drop(&mut self) {
        for (path, value) in self.0.iter().rev() {
            let _ = std::fs::write(path, value);
        }
    }
}

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn open(path: &str, access: i32) -> Result<File> {
    std::fs::OpenOptions::new()
        .read(access != libc::O_WRONLY)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| Error::new(e.kind(), format!("open {path}: {e}")))
}

fn set(fd: RawFd, cmd: u32, data: u64) -> Result<()> {
    let mut parm = Parm {
        data,
        cmd,
        reserved: 0,
    };
    ioctl(fd, ioc::SET, &mut parm)
        .map_err(|e| Error::new(e.kind(), format!("decoder port setting {cmd:#x}: {e}")))
}

/// `ioctl` over a struct, with `EINTR` retried. `T` must be the struct the kernel reads for
/// `request`.
fn ioctl<T>(fd: RawFd, request: u32, arg: &mut T) -> Result<()> {
    loop {
        // SAFETY: `fd` is an open device and `arg` is a live, exclusively borrowed `T` as long
        // as the struct the kernel copies for `request`.
        match check(unsafe { libc::ioctl(fd, request as _, std::ptr::from_mut(arg)) }) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

fn check(r: i32) -> Result<()> {
    if r < 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

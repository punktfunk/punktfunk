//! Host half of `punktfunk-encode-worker`
//! (design: `design/gpu-priority-capability-worker.md`). The worker half and the vocabulary
//! they share are [`super::worker`].
//!
//! [`RemotePyroWave`] is an `Encoder` that forwards a PyroWave session to the
//! capability-carrying worker. It sits under `TrackedEncoder`, so session accounting, the
//! encode-stall watchdog, encoder recovery and the forwarding rot-guard apply unchanged.
//!
//! A PyroWave open is only reached after the codec was negotiated, so a hard error here is a
//! dead stream. Every rung therefore falls back to the in-process encoder at default GPU
//! priority: env-off, missing binary, spawn, handshake, version skew, and encoder-init open the
//! proxy in-process; a non-dmabuf frame, a worker that refuses frame after frame, a lost device,
//! or socket EOF mid-session pin a live proxy there (the last two get one respawn first).
//!
//! Fallback logs share the clause *"encoding in-process at default GPU priority"* so one
//! `grep` finds every rung.

use super::pyrowave::ENCODE_WAIT;
use super::worker::{self, FromWorker, PriorityOutcome, ToWorker, WireCursor};
use crate::cursor_cache::{CursorCache, Key, Verdict};
use crate::env_knobs::Knobs;
use crate::pyrowave_wire::{wire_sequence, AuStream, FrameBudget, WINDOW_PREFIX};
use crate::{
    AuChunk, ChromaFormat, Codec, EncodedFrame, Encoder, EncoderCaps, OpenParams, Widened,
};
use anyhow::{bail, Context, Result};
use pf_frame::{CapturedFrame, FramePayload};
use pf_zerocopy::ipc::{self, resolve_worker_path, WorkerPath, ENCODE_WORKER_BIN as WORKER_BIN};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;

/// Handshake budget, matching the zerocopy worker's GPU bring-up. Covers Vulkan instance +
/// device create and the pyrowave object; a cold driver load can take seconds. Blowing it
/// means the driver is wedged, which would wedge the in-process encoder too.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Budget for what builds, rebuilds or idles inside the worker. Its reset waits 5 s for the frames
/// in flight, so a worker silent for twice that is wedged inside a driver call, not slow.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Budget for a frame and the messages between frames, which wait on nothing longer than the
/// worker's own [`ENCODE_WAIT`]. The stream's thread stands still for it, so the host's stall
/// watch can't run and this must not outlast that watch's 2 s.
const FRAME_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

// A frame that hangs on the GPU is the worker's answer to give: it keeps its device.
const _: () = assert!(ENCODE_WAIT.as_millis() < FRAME_REPLY_TIMEOUT.as_millis());

/// How long the worker may take over `msg`. Its first frame compiles the wavelet's pipelines,
/// which takes a slow CPU with a cold shader cache seconds; `encoded` says that is behind it.
fn reply_timeout(msg: &ToWorker, encoded: bool) -> Duration {
    match msg {
        ToWorker::Frame { .. } if !encoded => REPLY_TIMEOUT,
        ToWorker::Frame { .. }
        | ToWorker::SetWireChunking { .. }
        | ToWorker::Reconfigure { .. } => FRAME_REPLY_TIMEOUT,
        ToWorker::Hello { .. }
        | ToWorker::SetInputCrop { .. }
        | ToWorker::Recolour { .. }
        | ToWorker::Reset => REPLY_TIMEOUT,
    }
}

/// Refusals in a row that end the worker's session. The host resets the encoder after each one and
/// waits 100 ms, then 200 ms, so the third outlasts a game that filled video memory for a moment.
/// It leaves three of the host's five resets.
const REFUSALS_TO_LEAVE: u32 = 3;

/// Session parameters, so an in-process fallback can open mid-session with the same values.
#[derive(Clone)]
struct Params {
    /// The session GPU's render node: the worker and the fallback open on it.
    node: std::path::PathBuf,
    width: u32,
    height: u32,
    fps: u32,
    chroma: ChromaFormat,
    /// Negotiated stream depth (8 or 10) and the BT.2020 PQ flag.
    bit_depth: u8,
    hdr: bool,
    /// The knobs the session opened with; a respawn and the fallback reuse them.
    knobs: Knobs,
    /// The host's crop ([`Encoder::set_input_crop`]) once taken; a respawn and the fallback
    /// replay it.
    crop: Option<[u32; 4]>,
    /// The wire sequence after the last polled AU's, where a respawn and the fallback go on.
    wire_seq: u8,
}

enum Fail {
    /// Transport broke. Surfaces as `submit` `Err` so the host rebuild path runs;
    /// [`RemotePyroWave::reset`] is the one respawn.
    Dead(anyhow::Error),
    /// Worker alive, this frame refused ([`REFUSALS_TO_LEAVE`]). A refusal marked
    /// `capture_rebuild` has already fed the capture's raw-dmabuf latch here in the host.
    Encode(String),
}

/// Live worker: socket, child, and the caches that keep the steady state free of descriptors.
#[derive(Debug)]
struct Link {
    sock: OwnedFd,
    child: Option<Child>,
    /// Worker's AU return memfd, received once in `Ready`. Bytes cannot ride in the message body
    /// (see [`super::worker`]). `None` only between spawn and handshake so `Drop` can reap on every
    /// failure path.
    au_buf: Option<File>,
    rbuf: Vec<u8>,
    /// Dmabuf keys whose fd the worker already holds; the fd crosses only on first sight.
    sent_keys: HashSet<u64>,
    /// The cursor bitmap the worker has pixels for. A moving pointer re-sends position only.
    cursor: CursorCache,
    /// The worker has returned an AU ([`reply_timeout`]).
    encoded: bool,
}

impl Drop for Link {
    fn drop(&mut self) {
        // Worker exits on socket EOF (`self.sock` drops after this). Park, don't wait: a worker
        // wedged in a driver ioctl sits in D state and ignores SIGKILL; session teardown must
        // not block on a process that may never die.
        if let Some(child) = self.child.take() {
            ipc::park_child(child);
            sweep_later();
        }
    }
}

/// Collect a parked worker without waiting for the next one to be spawned, which may never
/// happen: once when it had time to exit, and once past the 20 s the reaper gives a hung one.
fn sweep_later() {
    let sweeps = || {
        for wait in [Duration::from_secs(1), Duration::from_secs(20)] {
            std::thread::sleep(wait);
            ipc::sweep_reaper();
        }
    };
    // Without the thread the next spawn still sweeps.
    let _ = std::thread::Builder::new()
        .name("pf-worker-reap".into())
        .spawn(sweeps);
}

impl Link {
    /// Send one request and take its single reply. Every host→worker message has exactly one
    /// reply, so the two sides cannot desync on turn-taking.
    fn request(&mut self, msg: &ToWorker, fds: &[BorrowedFd]) -> Result<FromWorker> {
        worker::send_eintr(self.sock.as_fd(), msg, fds).context("send to the encode worker")?;
        let (reply, _) = worker::recv_eintr::<FromWorker>(
            self.sock.as_fd(),
            &mut self.rbuf,
            Some(reply_timeout(msg, self.encoded)),
        )
        .context("no reply from the encode worker")?;
        Ok(reply)
    }

    /// Encode one frame. The reply is the buffer-release signal — the same lifetime as
    /// `Encoder::submit`: the caller holds the frame until its AU comes back. A frame that
    /// carried a new bitmap and failed leaves the worker's copy unknown, so the next one sends it.
    fn encode(&mut self, frame: &CapturedFrame) -> Result<EncodedFrame, Fail> {
        let send_bitmap = frame.cursor.as_ref().is_some_and(|c| {
            let key = Key {
                serial: c.serial,
                pq: false,
            };
            self.cursor.decide(key) == Verdict::Upload
        });
        let r = self.send_frame(frame, send_bitmap);
        if send_bitmap && r.is_err() {
            self.cursor.forget();
        }
        r
    }

    fn send_frame(
        &mut self,
        frame: &CapturedFrame,
        send_bitmap: bool,
    ) -> Result<EncodedFrame, Fail> {
        let FramePayload::Dmabuf(d) = &frame.payload else {
            // `submit` routes every non-dmabuf payload in-process before this.
            return Err(Fail::Encode("not a dmabuf payload".into()));
        };
        let key = dmabuf_key(d.fd.as_fd()).map_err(|e| Fail::Dead(e.into()))?;
        // Built once and re-sent on a `NeedFd` retry: the worker drops every descriptor of a
        // refused frame, so a retry that dropped the cursor would blend a stale pointer.
        // Empty bitmaps upload too: the worker's invariant is "pixels for every serial asked",
        // and skipping empty would make "no upload" mean both new-and-empty and already-sent.
        let upload = match frame.cursor.as_ref() {
            Some(c) if send_bitmap => Some(
                worker::cursor_upload(&c.rgba, c.w, c.h)
                    .map_err(|e| Fail::Dead(anyhow::Error::from(e).context("stage the cursor")))?,
            ),
            _ => None,
        };
        let cursor = frame.cursor.as_ref().map(|c| {
            let (w, h) = worker::cursor_part(c.w, c.h);
            WireCursor {
                x: c.x,
                y: c.y,
                w,
                h,
                serial: c.serial,
                hot_x: c.hot_x,
                hot_y: c.hot_y,
                visible: c.visible,
                upload: upload.as_ref().map(|(_, n)| *n),
            }
        });

        let mut attempts = 0;
        let reply = loop {
            attempts += 1;
            let has_fd = self.sent_keys.insert(key);
            let msg = ToWorker::Frame {
                key,
                has_fd,
                fourcc: d.fourcc,
                modifier: d.modifier,
                offset: d.offset,
                stride: d.stride,
                plane1: d.plane1,
                width: frame.width,
                height: frame.height,
                pts_ns: frame.pts_ns,
                format: frame.format.into(),
                cursor: cursor.clone(),
            };
            // Descriptor order is the protocol: dmabuf first (iff first sight), cursor second.
            let mut fds: Vec<BorrowedFd> = Vec::new();
            if has_fd {
                fds.push(d.fd.as_fd());
            }
            if let Some((f, _)) = upload.as_ref() {
                fds.push(f.as_fd());
            }
            match self.request(&msg, &fds).map_err(Fail::Dead)? {
                // Worker evicted this key (or the caches diverged): forget "already sent" and
                // retry once, with the fd.
                FromWorker::NeedFd if attempts == 1 => {
                    self.sent_keys.remove(&key);
                    continue;
                }
                FromWorker::NeedFd => {
                    return Err(Fail::Dead(anyhow::anyhow!(
                        "the encode worker still lacks the dmabuf fd after a resend (desync)"
                    )))
                }
                other => break other,
            }
        };
        match reply {
            FromWorker::Au {
                len,
                pts_ns,
                keyframe,
                chunk_aligned,
                encode_us,
                ..
            } => {
                let au_buf = self.au_buf.as_ref().ok_or_else(|| {
                    Fail::Dead(anyhow::anyhow!("no AU return buffer (no handshake)"))
                })?;
                // The worker's length sizes an allocation: bound it before trusting it.
                let cap = au_buf.metadata().map_or(0, |m| m.len());
                if !au_len_in_buffer(len, cap) {
                    return Err(Fail::Dead(anyhow::anyhow!(
                        "AU length {len} outside the return buffer ({cap} bytes)"
                    )));
                }
                let data = read_au(au_buf, len).map_err(|e| {
                    Fail::Dead(anyhow::Error::from(e).context("read the AU return buffer"))
                })?;
                self.encoded = true;
                tracing::trace!(len, encode_us, "pyrowave: AU from the encode worker");
                Ok(EncodedFrame {
                    data,
                    pts_ns,
                    keyframe,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned,
                })
            }
            FromWorker::EncodeErr {
                message,
                capture_rebuild,
            } => {
                if capture_rebuild {
                    super::vk_util::reject_dmabuf(d, &message);
                }
                Err(Fail::Encode(message))
            }
            other => Err(Fail::Dead(anyhow::anyhow!(
                "unexpected encode worker reply to a frame: {other:?}"
            ))),
        }
    }
}

/// Whether an AU length the worker reports can be read out of its return buffer. An honest
/// worker never returns an empty AU.
fn au_len_in_buffer(len: usize, buffer: u64) -> bool {
    len != 0 && len as u64 <= buffer
}

/// Dmabuf identity across frames: its inode, the key the zerocopy importer uses too.
fn dmabuf_key(fd: BorrowedFd) -> io::Result<u64> {
    Ok(pf_zerocopy::fd_identity(fd)?.1)
}

/// The first `len` bytes of `file`, in a buffer from [`crate::au_pool`]: a reused buffer is
/// zero-filled only where it grows. The read is positioned: the worker holds the same open
/// file, so a cursor read would move its offset too. A file shorter than `len` is an
/// `UnexpectedEof`.
fn read_au(file: &File, len: usize) -> io::Result<Vec<u8>> {
    let mut data = crate::au_pool::take();
    data.resize(len, 0);
    let mut filled = 0;
    while filled < len {
        match rustix::io::pread(file, &mut data[filled..], filled as u64) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(data)
}

#[derive(Debug)]
struct Handshake {
    link: Link,
    caps: EncoderCaps,
    priority: PriorityOutcome,
    device: String,
}

/// Spawn a worker on `exe` and complete the handshake. Any `Err` is a ladder rung: the caller
/// warns once and encodes in-process.
fn spawn_link(exe: &Path, p: &Params, bitrate_bps: u64) -> Result<Handshake> {
    // Pin the worker's inode, never `self_exe()`: this binary is a different file from the host
    // (it carries the capability the host must never have). Pinning also means a package upgrade
    // between here and exec still runs the build we resolved.
    let pinned =
        ipc::PinnedExe::open(exe).with_context(|| format!("open {} for exec", exe.display()))?;
    let host = std::process::id().to_string();
    let args = ["--fd", "3", "--parent", &host];
    let (sock, child) = ipc::spawn_worker(&pinned.exec_path(), WORKER_BIN, &args)
        .with_context(|| format!("spawn {}", exe.display()))?;
    // Built before the handshake so `Drop` reaps the child on every `?` in `handshake`.
    handshake(
        Link {
            sock,
            child: Some(child),
            au_buf: None,
            rbuf: Vec::new(),
            sent_keys: HashSet::new(),
            cursor: CursorCache::default(),
            encoded: false,
        },
        p,
        bitrate_bps,
    )
}

/// Handshake split from spawn so the ladder rungs are testable against a plain socket.
fn handshake(mut link: Link, p: &Params, bitrate_bps: u64) -> Result<Handshake> {
    let hello = ToWorker::Hello {
        proto: worker::PROTO_VERSION,
        workspace_version: worker::WORKSPACE_VERSION.to_string(),
        drm_node: p.node.to_string_lossy().into_owned(),
        width: p.width,
        height: p.height,
        fps: p.fps,
        bitrate_bps,
        chroma444: p.chroma.is_444(),
        bit_depth: p.bit_depth,
        hdr: p.hdr,
        // The host's intent, forwarded. The worker strips this variable from its own environment,
        // so the operator's knob cannot silently mean something different across the boundary.
        priority_intent: p.knobs.queue_priority.clone(),
        wire_seq: p.wire_seq,
    };
    // Naming the handshake is load-bearing. A worker that dies during startup races this send:
    // win, and death is the EOF the recv reads; lose, and send takes EPIPE. One cause, one
    // diagnosis — without this context the EPIPE side degrades to a bare "Broken pipe".
    worker::send_eintr(link.sock.as_fd(), &hello, &[])
        .context("encode worker handshake: send Hello (died on startup?)")?;
    let (ready, fds) = worker::recv_eintr::<FromWorker>(
        link.sock.as_fd(),
        &mut link.rbuf,
        Some(HANDSHAKE_TIMEOUT),
    )
    .context("encode worker handshake (died on startup?)")?;
    match ready {
        FromWorker::Ready {
            proto,
            workspace_version,
            priority,
            device,
            chroma444,
            blends_cursor,
        } => {
            // Host and worker are different files, so lockstep skew is a real deployment state
            // and must degrade to the in-process encoder, not a session that cannot decode.
            if proto != worker::PROTO_VERSION || workspace_version != worker::WORKSPACE_VERSION {
                bail!(
                    "encode worker version skew: worker proto {proto} v{workspace_version}, \
                     host proto {} v{} — host and worker must ship lockstep",
                    worker::PROTO_VERSION,
                    worker::WORKSPACE_VERSION
                );
            }
            let au_buf = fds
                .into_iter()
                .next()
                .context("Ready carried no AU return buffer")?;
            link.au_buf = Some(File::from(au_buf));
            Ok(Handshake {
                link,
                caps: EncoderCaps {
                    // The values the worker actually opened. A hardcoded default mis-reports a
                    // 4:4:4 open and fires a spurious "chroma disagrees with Welcome" warn.
                    blends_cursor,
                    chroma_444: chroma444,
                    // A worker of this protocol takes `SetInputCrop`; the fallback replays it.
                    downscales_input: true,
                    crops_input: true,
                    ..EncoderCaps::default()
                },
                priority,
                device,
            })
        }
        FromWorker::InitErr { message } => {
            bail!("encode worker did not open its encoder: {message}")
        }
        other => bail!("unexpected encode worker handshake: {other:?}"),
    }
}

/// Open a PyroWave session, preferring the capability-carrying worker.
///
/// The one seam Linux `open_video` PyroWave arms go through. Not wired into Windows: that
/// platform has no such worker.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_preferring_worker(
    node: &Path,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    chroma: ChromaFormat,
    bit_depth: u8,
    hdr: bool,
    knobs: &Knobs,
) -> Result<Box<dyn Encoder>> {
    // In-process until a worker is up; a worker that never came up has no respawn to spend.
    let mut session = RemotePyroWave {
        link: None,
        inline: None,
        params: Params {
            node: node.to_path_buf(),
            width,
            height,
            fps,
            chroma,
            bit_depth,
            hdr,
            knobs: knobs.clone(),
            crop: None,
            wire_seq: 0,
        },
        bitrate_bps,
        worker_path: PathBuf::new(),
        caps: EncoderCaps::default(),
        stream: AuStream::default(),
        pending: VecDeque::new(),
        respawn_used: true,
        refused: 0,
    };
    let path = match resolve_worker_path() {
        WorkerPath::Off => {
            tracing::info!(
                "pyrowave: PUNKTFUNK_ENCODE_WORKER=off — encoding in-process at default GPU priority"
            );
            return session.in_process();
        }
        WorkerPath::Missing => {
            tracing::warn!(
                worker = WORKER_BIN,
                "pyrowave: the encode worker was not found beside the host binary or on PATH — \
                 encoding in-process at default GPU priority (the GPU-preemption lever needs the \
                 capability-carrying worker; set PUNKTFUNK_ENCODE_WORKER to its path)"
            );
            return session.in_process();
        }
        WorkerPath::Found(p) => p,
    };
    let hs = match spawn_link(&path, &session.params, bitrate_bps) {
        Ok(hs) => hs,
        Err(e) => {
            // A group the account joined while logged in counts only from its next login.
            let denied = e.chain().any(|c| {
                c.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
            });
            tracing::warn!(
                worker = %path.display(),
                error = %format!("{e:#}"),
                next_login_may_fix = denied,
                "pyrowave: the encode worker did not come up — encoding in-process at default \
                 GPU priority"
            );
            return session.in_process();
        }
    };
    match hs.priority {
        PriorityOutcome::Granted(class) => tracing::info!(
            priority = ?class,
            device = %hs.device,
            worker = %path.display(),
            "pyrowave: encoding in the capability-carrying worker at an elevated global queue \
             priority (the encode dispatch preempts a GPU-bound game where the driver honors it)"
        ),
        PriorityOutcome::Refused => tracing::warn!(
            device = %hs.device,
            worker = %path.display(),
            "pyrowave: every global queue priority class was refused — encoding at default \
             priority; the encode worker needs CAP_SYS_NICE, and punktfunk-host must not carry \
             it (KWin stops identifying the host); PYROWAVE_QUEUE_PRIORITY=off silences this"
        ),
        PriorityOutcome::NotRequested => tracing::info!(
            device = %hs.device,
            worker = %path.display(),
            "pyrowave: encoding in the capability-carrying worker, no queue priority requested"
        ),
    }
    session.link = Some(hs.link);
    session.caps = hs.caps;
    session.worker_path = path;
    session.respawn_used = false;
    Ok(Box::new(session))
}

/// Drop an encoder whose device did not come back. Its `Drop` waits for the device to go idle,
/// which a hung GPU never does, so it waits on a thread of its own.
fn retire(dead: super::pyrowave::PyroWaveEncoder) {
    let _ = std::thread::Builder::new()
        .name("pf-pyro-retire".into())
        .spawn(move || drop(dead));
}

/// A PyroWave session encoded in `punktfunk-encode-worker`, with the in-process encoder as the
/// floor, also where there is no worker. See the module docs for the ladder.
pub(crate) struct RemotePyroWave {
    /// Live worker, or `None` once this session is pinned in-process.
    link: Option<Link>,
    /// In-process encoder, opened lazily on any mid-session rung. Once open, this process encodes
    /// the rest of the session — the worker is not re-attempted per frame.
    inline: Option<super::pyrowave::PyroWaveEncoder>,
    params: Params,
    /// Live rate, so a fallback opens at the bitrate ABR last set, not the session start rate.
    bitrate_bps: u64,
    worker_path: PathBuf,
    caps: EncoderCaps,
    /// Datagram-aligned boundary, mirrored here as well as forwarded (it changes the AU bytes),
    /// and the streamed-AU cursor — the proxy's in both modes, so exactly one can ever be open
    /// (see [`Self::poll_chunk`]).
    stream: AuStream,
    /// AUs the worker returned that the caller has not polled. Empty in in-process mode except
    /// leftovers from the fallback, which [`Self::poll_whole`] drains first.
    pending: VecDeque<EncodedFrame>,
    /// One respawn per session. After that, in-process: a worker that dies twice will keep dying,
    /// and burning the host's reset budget (`MAX_ENCODER_RESETS`) on it costs the session.
    respawn_used: bool,
    /// Frames the worker has refused since its last AU.
    refused: u32,
}

impl RemotePyroWave {
    /// Drop the worker and encode in-process for the rest of the session.
    fn pin_inline(&mut self, reason: &str) {
        if self.link.take().is_some() {
            tracing::warn!(
                worker = %self.worker_path.display(),
                reason,
                "pyrowave: leaving the encode worker — encoding in-process at default GPU \
                 priority for the rest of this session"
            );
        }
    }

    /// This session with its in-process encoder open, for a host that has no worker.
    fn in_process(mut self) -> Result<Box<dyn Encoder>> {
        self.inline_mut()?;
        Ok(Box::new(self))
    }

    /// In-process encoder, opened on demand at the session's current parameters with trait-set
    /// state replayed onto it.
    fn inline_mut(&mut self) -> Result<&mut super::pyrowave::PyroWaveEncoder> {
        if self.inline.is_none() {
            let mut e = super::pyrowave::PyroWaveEncoder::open(
                &self.params.node,
                self.params.width,
                self.params.height,
                self.params.fps,
                self.bitrate_bps,
                self.params.chroma,
                self.params.bit_depth,
                self.params.hdr,
                &self.params.knobs,
            )
            .context("open the in-process PyroWave encoder")?;
            e.set_wire_seq(self.params.wire_seq);
            // Replay: the boundary changes the AU bytes, so a fallback that forgot it would ship
            // dense AUs flagged as datagram-aligned. (Bitrate needs no replay — it is an open
            // parameter above.)
            if let Some(shard) = self.stream.wire_chunk {
                e.set_wire_chunking(shard);
            }
            // The crop decides which picture a capture-sized frame becomes.
            if let Some(rect) = self.params.crop {
                e.set_input_crop(rect)?;
            }
            self.inline = Some(e);
        }
        Ok(self.inline.as_mut().expect("just opened"))
    }

    /// The next AU of either half. Its wire sequence is the last one the client got.
    fn poll_whole(&mut self) -> Result<Option<EncodedFrame>> {
        let au = match (self.pending.pop_front(), self.inline.as_mut()) {
            (None, Some(e)) => e.poll()?,
            (au, _) => au,
        };
        if let Some(f) = &au {
            let head = if f.chunk_aligned { WINDOW_PREFIX } else { 0 };
            if let Some(seq) = wire_sequence(&f.data, head) {
                self.params.wire_seq = (seq + 1) & 7;
            }
        }
        Ok(au)
    }

    /// The worker, or the encoder in this process, goes to the next proxy and changes its colour:
    /// a new one opens a device and compiles the wavelet's shaders, which no depth changes.
    fn recoloured(&mut self, p: &OpenParams) -> Option<RemotePyroWave> {
        let open = &self.params;
        let same = (p.codec, p.width, p.height, p.fps, p.chroma)
            == (
                Codec::PyroWave,
                open.width,
                open.height,
                open.fps,
                open.chroma,
            );
        if !same {
            return None;
        }
        // At most one of the two is open.
        let (mut link, mut inline) = (self.link.take(), self.inline.take());
        if let Some(worker) = link.as_mut() {
            let ask = ToWorker::Recolour {
                bit_depth: p.bit_depth,
                hdr: p.hdr,
                bitrate_bps: p.bitrate_bps,
            };
            match worker.request(&ask, &[]) {
                Ok(FromWorker::Ack { ok: true }) => {}
                Ok(FromWorker::EncodeErr { message, .. }) => {
                    tracing::warn!(error = %message, "pyrowave: the encode worker kept its colour");
                    self.link = link;
                    return None;
                }
                // One request, one reply: this worker is out of step, and another one opens.
                other => {
                    tracing::warn!(?other, "pyrowave: no answer to another colour");
                    return None;
                }
            }
            worker.sent_keys.clear();
        } else if let Err(e) = inline.as_mut()?.recolour(p.bit_depth, p.hdr, p.bitrate_bps) {
            tracing::warn!(error = %format!("{e:#}"), "pyrowave: in-process encoder kept its colour");
            self.inline = inline;
            return None;
        }
        Some(RemotePyroWave {
            link,
            inline,
            params: Params {
                bit_depth: p.bit_depth,
                hdr: p.hdr,
                crop: None,
                ..self.params.clone()
            },
            bitrate_bps: p.bitrate_bps,
            worker_path: self.worker_path.clone(),
            caps: self.caps,
            stream: AuStream::default(),
            pending: VecDeque::new(),
            respawn_used: self.respawn_used,
            refused: 0,
        })
    }
}

impl Encoder for RemotePyroWave {
    /// Submit-driven: the worker encodes what `submit` hands it, so the loop submits this tick's
    /// frame rather than draining AUs the backend already holds. Written out because a silently
    /// inherited default here would disable the feature for every worker-backed session.
    fn ready_aus(&mut self, _deadline: std::time::Instant) -> Option<usize> {
        None
    }

    /// The loop numbers what it submits. Written out for the same reason as `ready_aus`.
    fn wire_index(&self) -> Option<u32> {
        None
    }

    /// Submit-driven, so the loop's own access-unit watch catches this backend's stalls; there is
    /// no driver-side clock to report. Written out for the same reason as `ready_aus`.
    fn telemetry(&self) -> Option<pf_frame::health::EncoderTelemetry> {
        None
    }

    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        let dmabuf = matches!(frame.payload, FramePayload::Dmabuf(_));
        // A request between two frames found the worker gone. The host answers this with `reset`,
        // which is the one respawn; encoding here would settle the session in-process.
        if dmabuf && self.link.is_none() && self.inline.is_none() && !self.respawn_used {
            bail!("pyrowave encode worker went away between two frames");
        }
        // CPU-backed frames reach this encoder (4:4:4 with zero-copy off; the raw-dmabuf degrade
        // latch). 1080p BGRA is ~8 MB (~480 MB/s at 60 fps) and must not cross the socket; the
        // in-process encoder uploads into its own device.
        if self.link.is_some() && !dmabuf {
            self.pin_inline(
                "capture delivered a non-dmabuf frame, which the worker path cannot take",
            );
        }
        if self.link.is_some() {
            match self
                .link
                .as_mut()
                .expect("checked just above")
                .encode(frame)
            {
                Ok(au) => {
                    self.refused = 0;
                    self.pending.push_back(au);
                    return Ok(());
                }
                Err(Fail::Dead(e)) => {
                    // Worker gone. Surface it so the host rebuild path runs; `reset` is the one
                    // respawn.
                    self.link = None;
                    return Err(e.context("pyrowave encode worker"));
                }
                Err(Fail::Encode(message)) => {
                    // Its `reset` goes to the same worker, whose elevated queue no encoder in
                    // this process gets. An import refusal already fed the capture's latch.
                    self.refused += 1;
                    if self.refused < REFUSALS_TO_LEAVE {
                        bail!("pyrowave encode worker refused a frame: {message}");
                    }
                    self.pin_inline(&format!("the worker failed a frame: {message}"));
                }
            }
        }
        self.inline_mut()?.submit(frame)
    }

    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        // Every PyroWave AU is a keyframe, so there is no per-frame reference bookkeeping to pin
        // to the wire index.
        let _ = wire_index;
        self.submit(frame)
    }

    fn caps(&self) -> EncoderCaps {
        // Once in-process, the live encoder is authoritative; before that, the values the worker
        // reported for the encoder it opened.
        match self.inline.as_ref() {
            Some(e) => e.caps(),
            None => self.caps,
        }
    }

    fn request_keyframe(&mut self) {
        // Intra-only: every AU is already a keyframe.
    }

    fn set_hdr_meta(&mut self, _meta: Option<pf_frame::HdrMeta>) {
        // PyroWave carries no VUI/SEI grade — the colour contract is the CSC shader's.
    }

    fn invalidate_ref_frames(&mut self, _first_frame: i64, _last_frame: i64) -> bool {
        // No references to invalidate.
        false
    }

    fn distrust_references(&mut self) {
        // Intra-only: no RFI anchor trust to withdraw. Written out rather than inherited because
        // this is the proxy — an unforwarded default would mean the worker never hears the call.
        // The trait-coverage test below exists to catch that. The no-op is a visible decision.
    }

    fn set_reference_floor(&mut self, _acked: Option<crate::Acked>) {
        // Intra-only: no frame references another.
    }

    fn note_confirmed(&mut self, _acked: Option<crate::Acked>) {
        // Intra-only: no reference to keep.
    }

    fn set_wave_heals(&mut self, _heals: bool) {
        // Intra-only: every frame is a whole picture, so no wave ever starts.
    }

    fn set_pipelined(&mut self, _on: bool) -> bool {
        // Encode is synchronous; no pipelined-retrieve mode.
        false
    }

    fn widen(&mut self) -> Widened {
        // PyroWave encodes in one compute pass: there is no second engine to add.
        Widened::No
    }

    fn hold_to_one(&mut self, _on: bool) {
        // Encode is synchronous: no frame waits in flight behind another.
    }

    fn can_submit(&self) -> bool {
        // The worker finishes each submission synchronously.
        true
    }

    fn complete_at_submit(&self) -> bool {
        // The worker answers a frame with its access unit. The in-process encoder only queues the
        // GPU work, and `poll` waits for it.
        self.link.is_some()
    }

    fn set_au_wake(&mut self, _wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
        // Synchronous: no AU finishes off the loop.
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        self.stream.check_whole_poll()?;
        self.poll_whole()
    }

    /// PyroWave has no quantizer to report.
    fn last_avg_qp(&self) -> Option<u32> {
        None
    }

    /// Encode is synchronous on both rungs, so `poll` never blocks on hardware and there is
    /// no handle to park on. Written out for the same reason as `ready_aus`.
    fn ready_event(&self) -> Option<isize> {
        None
    }

    fn supports_chunked_poll(&self) -> bool {
        self.stream.supports_chunked_poll()
    }

    fn poll_chunk(&mut self) -> Result<Option<AuChunk>> {
        // Streamed-AU cut needs no protocol. `submit` is synchronous, so an AU in `pending` is
        // complete and the same cut runs here. The cursor is the proxy's in both modes (the
        // fallback's `poll_chunk` is never called), so exactly one can be open.
        if let Some(chunk) = self.stream.next_open() {
            return Ok(Some(chunk));
        }
        Ok(self.poll_whole()?.and_then(|f| self.stream.cut(f)))
    }

    fn reset(&mut self) -> bool {
        // A rebuild forfeits every in-flight frame, including a half-handed-out AU — drop the
        // cursor first so the next `poll_chunk` cannot splice a dead AU's tail onto a fresh one.
        self.stream.reset();
        self.pending.clear();
        if let Some(link) = self.link.as_mut() {
            // A Reset message, not a respawn: the expensive thing is the priority-elevated
            // device. A respawn would re-run the global-priority ladder and could land on a
            // different class than this session was measured at. A wedged worker times this
            // out, a lost device answers `false`: both fall through to the one-respawn rung.
            match link.request(&ToWorker::Reset, &[]) {
                Ok(FromWorker::Ack { ok: true }) => {
                    link.sent_keys.clear();
                    return true;
                }
                Ok(other) => {
                    tracing::warn!(?other, "pyrowave: no rebuild in the encode worker");
                    self.link = None;
                }
                Err(e) => {
                    tracing::warn!(
                        worker = %self.worker_path.display(),
                        error = %format!("{e:#}"),
                        "pyrowave: the encode worker died mid-session — rebuilding the encoder"
                    );
                    self.link = None;
                }
            }
        }
        if self.link.is_none() && self.inline.is_none() && !self.respawn_used {
            self.respawn_used = true;
            match spawn_link(&self.worker_path, &self.params, self.bitrate_bps) {
                Ok(hs) => {
                    self.caps = hs.caps;
                    self.link = Some(hs.link);
                    if let Some(shard) = self.stream.wire_chunk {
                        // Same replay the in-process fallback does: the boundary changes AU bytes.
                        self.set_wire_chunking(shard);
                    }
                    // A worker without the crop would refuse every capture-sized frame.
                    match self.params.crop.map(|r| self.set_input_crop(r)) {
                        Some(Err(e)) => self.pin_inline(&format!(
                            "the respawned worker did not take the crop: {e:#}"
                        )),
                        _ => {
                            tracing::info!(
                                worker = %self.worker_path.display(),
                                priority = ?hs.priority,
                                "pyrowave: respawned the encode worker after a mid-session death"
                            );
                            return true;
                        }
                    }
                }
                Err(e) => tracing::warn!(
                    worker = %self.worker_path.display(),
                    error = %format!("{e:#}"),
                    "pyrowave: the encode worker would not respawn — encoding in-process at \
                     default GPU priority for the rest of this session"
                ),
            }
        }
        if let Some(mut open) = self.inline.take() {
            if open.reset() {
                self.inline = Some(open);
                return true;
            }
            // Its device is lost or hung, and an encoder on that device stays so.
            retire(open);
        }
        match self.inline_mut() {
            // A freshly opened in-process encoder is the rebuild the caller asked for.
            Ok(_) => true,
            Err(e) => {
                tracing::error!(
                    error = %format!("{e:#}"),
                    "pyrowave: no encoder left after the worker went away — the session cannot \
                     recover"
                );
                false
            }
        }
    }

    fn hand_over(&mut self, p: &OpenParams) -> Option<Box<dyn Encoder>> {
        self.recoloured(p).map(|next| Box::new(next) as _)
    }

    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        // Kept once an encoder has it: a respawn or a fallback opens at the rate ABR settled on.
        // A refused rate is dropped: the host stays at the old one, or opens another proxy.
        if let Some(link) = self.link.as_mut() {
            match link.request(&ToWorker::Reconfigure { bitrate_bps: bps }, &[]) {
                Ok(FromWorker::Ack { ok }) => {
                    if ok {
                        self.bitrate_bps = bps;
                    }
                    return ok;
                }
                Ok(other) => {
                    tracing::warn!(
                        ?other,
                        "pyrowave: unexpected encode worker reply to Reconfigure"
                    )
                }
                Err(e) => tracing::warn!(
                    error = %format!("{e:#}"),
                    "pyrowave: the encode worker did not accept a bitrate retarget"
                ),
            }
            // One request, one reply: a link that missed or mismatched its reply is out of
            // step, and the late Ack would answer the next frame. Drop it; the next `submit`
            // asks for the respawn if no rebuild comes first.
            self.link = None;
            // Report failure and let ABR use its rebuild path, which lands on `reset`.
            return false;
        }
        self.bitrate_bps = bps;
        match self.inline.as_mut() {
            Some(e) => e.reconfigure_bitrate(bps),
            // Nothing is open yet; the new rate is now the one the open will use.
            None => true,
        }
    }

    fn bitrate_retarget_is_synchronous(&self) -> bool {
        // `Reconfigure` blocks for the worker's Ack, which it sends only after its own
        // `reconfigure_bitrate` returns; the in-process fallback applies the rate in-call.
        true
    }

    fn retarget_settled(&self) -> bool {
        // Synchronous, as above: a retarget has settled once `reconfigure_bitrate` returns.
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        // Both halves size a frame from these four, so the worker need not be asked.
        let p = &self.params;
        let budget = FrameBudget::new(self.bitrate_bps, p.fps, p.width, p.height);
        Some(budget.applied_bitrate_bps())
    }

    /// PyroWave has no QP.
    fn min_qp(&self) -> Option<u8> {
        None
    }

    fn set_wire_chunking(&mut self, shard_payload: usize) {
        // Same floor as the in-process impl, so mirrored state and the worker's cannot disagree
        // about whether chunking is on.
        if !self.stream.set_chunking(shard_payload) {
            return;
        }
        if let Some(link) = self.link.as_mut() {
            // Must cross: it changes the packetize boundary and the rate budget (AU bytes).
            // Only the streamed-AU cut stays host-side.
            match link.request(&ToWorker::SetWireChunking { shard_payload }, &[]) {
                // Not the in-process sentence: the worker emits that one itself, and two identical
                // lines from two processes read as a bug. This is the host-ring copy.
                Ok(_) => tracing::info!(
                    shard_payload,
                    "pyrowave: datagram-aligned packetization forwarded to the encode worker \
                     (partial-frame loss mode)"
                ),
                Err(e) => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "pyrowave: the encode worker did not accept the datagram-aligned boundary"
                    );
                    // Out of step as above: its late reply would answer the next frame.
                    self.link = None;
                }
            }
        }
        if let Some(e) = self.inline.as_mut() {
            e.set_wire_chunking(shard_payload);
        }
    }

    fn set_send_spread_us(&mut self, _us: u32) {
        // Only the direct-NVENC split arbitration consumes this; PyroWave never splits.
    }

    fn set_input_ring_depth(&mut self, _depth: usize) {
        // The encoder imports the capture dmabuf and CSCs it into its own images, so the
        // capturer's ring depth constrains nothing here.
    }

    fn set_input_crop(&mut self, rect: [u32; 4]) -> Result<()> {
        if let Some(link) = self.link.as_mut() {
            match link.request(&ToWorker::SetInputCrop { rect }, &[]) {
                Ok(FromWorker::Ack { ok: true }) => {}
                Ok(FromWorker::EncodeErr { message, .. }) => {
                    bail!("pyrowave encode worker: {message}")
                }
                // One request, one reply: a link out of step would answer the next frame.
                Ok(other) => {
                    self.link = None;
                    bail!("unexpected encode worker reply to the crop: {other:?}")
                }
                Err(e) => {
                    self.link = None;
                    return Err(e.context("pyrowave encode worker"));
                }
            }
        }
        if let Some(e) = self.inline.as_mut() {
            e.set_input_crop(rect)?;
        }
        self.params.crop = Some(rect);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        // Nothing is in flight across the socket: `submit` returns only once the AU is in
        // `pending`. Unlike the in-process encoder, whose `submit`/`poll` split leaves a fence.
        match self.inline.as_mut() {
            Some(e) => e.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::worker::GrantedClass;
    use super::*;
    use pf_frame::{CursorOverlay, DmabufFrame, PixelFormat};

    #[test]
    fn an_au_length_must_fit_the_return_buffer() {
        assert!(au_len_in_buffer(1, 1));
        assert!(au_len_in_buffer(4096, 1 << 20));
        assert!(!au_len_in_buffer(0, 1 << 20));
        assert!(!au_len_in_buffer((1 << 20) + 1, 1 << 20));
    }
    use std::io::Seek;
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileExt;
    use std::sync::Arc;

    /// The AU is the file's first `len` bytes, read without moving the shared cursor: a longer
    /// file (the last AU was bigger) loses its tail, and a shorter one is an error, never a
    /// zero-padded AU.
    #[test]
    fn read_au_returns_the_prefix_and_refuses_a_short_file() {
        let mut f = File::from(memfd());
        let au: Vec<u8> = (0..1_500_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        f.write_all_at(&au, 0).unwrap();
        assert_eq!(read_au(&f, au.len()).unwrap(), au);
        assert_eq!(read_au(&f, 1000).unwrap(), au[..1000]);
        assert_eq!(read_au(&f, 1).unwrap(), au[..1]);
        let err = read_au(&f, au.len() + 1).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(f.stream_position().unwrap(), 0);
    }

    fn params() -> Params {
        Params {
            node: "/dev/dri/renderD128".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            chroma: ChromaFormat::Yuv420,
            bit_depth: 8,
            hdr: false,
            knobs: Knobs::from_env(),
            crop: None,
            wire_seq: 0,
        }
    }

    /// A `Link` wired to a socket the test drives itself — the only way to exercise the per-frame
    /// path without a GPU.
    fn mock_link(sock: OwnedFd, au_buf: File) -> Link {
        Link {
            sock,
            child: None,
            au_buf: Some(au_buf),
            rbuf: Vec::new(),
            sent_keys: HashSet::new(),
            cursor: CursorCache::default(),
            encoded: true,
        }
    }

    /// [`params`]'s session on a worker at the other end of `sock`.
    fn proxy(sock: OwnedFd) -> RemotePyroWave {
        RemotePyroWave {
            link: Some(mock_link(sock, File::from(memfd()))),
            inline: None,
            params: params(),
            bitrate_bps: 40_000_000,
            worker_path: PathBuf::from("/usr/bin/punktfunk-encode-worker"),
            caps: EncoderCaps::default(),
            stream: AuStream::default(),
            pending: VecDeque::new(),
            respawn_used: false,
            refused: 0,
        }
    }

    /// A worker that answers each request with the next of `replies` and returns what it was
    /// asked.
    fn scripted(peer: OwnedFd, replies: Vec<FromWorker>) -> std::thread::JoinHandle<Vec<ToWorker>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let answer = |reply: FromWorker| {
                let (msg, _) =
                    worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
                worker::send_eintr(peer.as_fd(), &reply, &[]).unwrap();
                msg
            };
            replies.into_iter().map(answer).collect()
        })
    }

    /// What a worker says of a frame whose import finds no memory.
    fn no_memory() -> FromWorker {
        FromWorker::EncodeErr {
            message: "import dmabuf: ERROR_OUT_OF_DEVICE_MEMORY".into(),
            capture_rebuild: false,
        }
    }

    /// An AU of one byte, already in the return buffer `proxy` reads.
    fn an_au(proxy: &RemotePyroWave) -> FromWorker {
        let au_buf = proxy.link.as_ref().unwrap().au_buf.as_ref().unwrap();
        au_buf.write_all_at(&[1], 0).unwrap();
        FromWorker::Au {
            key: 0,
            len: 1,
            pts_ns: 42,
            keyframe: true,
            chunk_aligned: false,
            encode_us: 1,
        }
    }

    /// [`handshake`] against a socket instead of a spawned child.
    fn handshake_on(sock: OwnedFd) -> Result<Handshake> {
        handshake(mock_link(sock, File::from(memfd())), &params(), 40_000_000)
    }

    /// A dmabuf-shaped frame whose "dmabuf" is a memfd: the host half only fstats the descriptor
    /// and passes it, so this exercises the real key/cache/`SCM_RIGHTS` path.
    fn frame(fd: OwnedFd, cursor: Option<CursorOverlay>) -> CapturedFrame {
        CapturedFrame {
            provenance: Default::default(),
            width: 1920,
            height: 1080,
            pts_ns: 42,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Dmabuf(DmabufFrame {
                fd,
                fourcc: 0x3432_5258,
                modifier: 0,
                plane1: None,
                offset: 0,
                stride: 1920 * 4,
                hold: None,
                health: pf_zerocopy::zero_copy_health(42),
                rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
            cursor,
        }
    }

    fn memfd() -> OwnedFd {
        let (f, _) = worker::cursor_upload(&[], 0, 0).unwrap();
        OwnedFd::from(f)
    }

    /// A binary that exists, execs, and exits at once. Resolved off `PATH` rather than hardcoded
    /// to `/bin/false`: NixOS ships only `/bin/sh` in `/bin`, and `PinnedExe::open` needs a real
    /// path (a bare name would fail OPEN and take the spawn-failure rung).
    fn a_binary_that_exits_immediately() -> PathBuf {
        std::env::var_os("PATH")
            .as_deref()
            .map(std::env::split_paths)
            .into_iter()
            .flatten()
            .map(|d| d.join("false"))
            .find(|p| p.is_file())
            .expect("a `false` binary on PATH")
    }

    /// Ladder rung: the binary exists and runs but is not a worker — the same rung a worker that
    /// dies during Vulkan bring-up takes. Which half of the handshake reports the death is a
    /// race this test does not pin: send-then-EOF vs EPIPE. What is pinned is that both name
    /// the handshake.
    #[test]
    fn a_worker_that_exits_immediately_is_a_handshake_failure() {
        let err =
            spawn_link(&a_binary_that_exits_immediately(), &params(), 40_000_000).unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("handshake"),
            "the rung must name the handshake: {text}"
        );
    }

    /// EPIPE half of the rung above, without the race: the peer is closed before Hello, so the
    /// send cannot succeed. Fails if the send's context is trimmed to a bare "send Hello".
    #[test]
    fn a_worker_that_died_before_hello_still_names_the_handshake() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        drop(peer); // the worker is gone before the host writes a byte
        let err = handshake_on(host).unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("handshake"),
            "the rung must name the handshake even when the death beats the Hello: {text}"
        );
    }

    /// Ladder rung: a binary that does not exist — operator-set path typo, or a half-installed
    /// package.
    #[test]
    fn a_missing_binary_is_a_spawn_failure() {
        let err = spawn_link(
            Path::new("/nonexistent/punktfunk-encode-worker"),
            &params(),
            40_000_000,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("punktfunk-encode-worker"));
    }

    /// Ladder rung: the worker started, spoke, and did not open its encoder. An answer, not a
    /// death, so the host encodes in-process.
    #[test]
    fn an_init_error_fails_the_handshake_without_looking_like_a_death() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None);
            worker::send_eintr(
                peer.as_fd(),
                &FromWorker::InitErr {
                    message: "GPU lacks pyrowave-required Vulkan features".into(),
                },
                &[],
            )
            .unwrap();
        });
        let err = handshake_on(host).unwrap_err();
        server.join().unwrap();
        let text = format!("{err:#}");
        assert!(
            text.contains("did not open its encoder") && text.contains("Vulkan features"),
            "the rung must carry the worker's own diagnosis: {text}"
        );
    }

    /// A session that ends leaves no zombie behind, with no later session to collect it.
    #[test]
    fn a_dropped_link_reaps_its_worker() {
        let (host, _peer) = ipc::socketpair_seqpacket().unwrap();
        let mut link = mock_link(host, File::from(memfd()));
        let child = std::process::Command::new(a_binary_that_exits_immediately())
            .spawn()
            .unwrap();
        let proc = PathBuf::from(format!("/proc/{}", child.id()));
        link.child = Some(child);
        drop(link);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while proc.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the worker is a zombie"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Ladder rung: a dead worker gets one respawn from `reset`, then the session is in-process.
    /// Driven with a dead socket and `/bin/false` so the respawn attempt is real and fails. A
    /// proxy that retried every `reset` would burn the host's reset budget (`MAX_ENCODER_RESETS`).
    #[test]
    fn reset_respawns_the_worker_at_most_once() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        drop(peer); // the worker is already gone
        let mut proxy = RemotePyroWave {
            // Spawns, then exits without a handshake — the respawn attempt runs for real and
            // fails, which is the case this budget exists for.
            worker_path: PathBuf::from("/bin/false"),
            ..proxy(host)
        };
        // Reply never comes: the link dies, the one respawn is spent and fails, session in-process.
        let _ = proxy.reset();
        assert!(proxy.respawn_used, "the one respawn must have been spent");
        assert!(proxy.link.is_none(), "/bin/false cannot become a worker");
        // Every later reset stays in-process — the budget is spent, not renewed.
        let _ = proxy.reset();
        assert!(proxy.respawn_used);
        assert!(proxy.link.is_none());
    }

    /// A worker whose device is lost stays alive and answers every reset with `false`. It is
    /// replaced: another worker opens another device.
    #[test]
    fn a_worker_that_lost_its_device_is_replaced() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = scripted(peer, vec![FromWorker::Ack { ok: false }]);
        let mut proxy = RemotePyroWave {
            worker_path: PathBuf::from("/bin/false"),
            ..proxy(host)
        };
        // Without a GPU the encoder that follows does not open: only the replacing is asserted.
        let _ = proxy.reset();
        assert!(proxy.link.is_none(), "the worker with the lost device");
        assert!(proxy.respawn_used, "another worker was asked for");
        assert_eq!(server.join().unwrap(), [ToWorker::Reset]);
    }

    /// A worker that dies between two frames is found gone by whatever the host asks next. The
    /// frame after it asks for the respawn instead of settling the session in-process.
    #[test]
    fn a_worker_lost_between_frames_still_gets_its_respawn() {
        let asks: [fn(&mut RemotePyroWave); 2] = [
            |p| assert!(!p.reconfigure_bitrate(20_000_000)),
            |p| p.set_wire_chunking(1408),
        ];
        for ask in asks {
            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            drop(peer);
            let mut proxy = proxy(host);
            ask(&mut proxy);
            assert!(proxy.link.is_none());
            let err = proxy.submit(&frame(memfd(), None)).unwrap_err();
            assert!(format!("{err:#}").contains("went away"), "{err:#}");
            assert!(proxy.inline.is_none() && !proxy.respawn_used);
        }
    }

    /// Only the worker has the access unit ready when `submit` returns.
    #[test]
    fn an_access_unit_is_complete_at_submit_only_from_the_worker() {
        let (host, _peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        assert!(proxy.complete_at_submit());
        proxy.pin_inline("test");
        assert!(!proxy.complete_at_submit());
    }

    /// A worker that refuses a rate, answers out of step or is gone leaves the proxy at the old
    /// one, where a respawn opens.
    #[test]
    fn a_refused_rate_leaves_the_old_one() {
        let replies = [
            Some(FromWorker::Ack { ok: false }),
            Some(FromWorker::NeedFd),
            None,
        ];
        for reply in replies {
            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            // The peer stays open past the ask only where it answers.
            let _peer = reply.as_ref().map(|reply| {
                worker::send_eintr(peer.as_fd(), reply, &[]).unwrap();
                peer
            });
            let mut proxy = proxy(host);
            assert!(!proxy.reconfigure_bitrate(20_000_000), "{reply:?}");
            let refused = matches!(reply, Some(FromWorker::Ack { .. }));
            assert_eq!(proxy.link.is_some(), refused, "{reply:?}");
            assert_eq!(proxy.bitrate_bps, 40_000_000, "{reply:?}");
        }
    }

    /// A frame never gets less than its picture's floor, so the proxy reports what that costs at
    /// its frame rate once the rate asked for is lower. Another mode opens another proxy.
    #[test]
    fn the_proxy_reports_the_rate_the_frame_floor_produces() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        assert_eq!(proxy.applied_bitrate_bps(), Some(40_000_000));
        worker::send_eintr(peer.as_fd(), &FromWorker::Ack { ok: true }, &[]).unwrap();
        assert!(proxy.reconfigure_bitrate(5_000_000));
        assert_eq!(proxy.applied_bitrate_bps(), Some(7_864_320));
        proxy.params.fps = 120;
        assert_eq!(proxy.applied_bitrate_bps(), Some(15_728_640));
        (proxy.params.width, proxy.params.height) = (3840, 2160);
        assert_eq!(proxy.applied_bitrate_bps(), Some(62_914_560));
    }

    /// A new worker numbers its first frame after the last one the client got, dense or in
    /// windows: the client's decoder takes a lower number for a late one and drops the frame.
    #[test]
    fn a_new_worker_goes_on_with_the_wire_sequence() {
        for (last, chunk_aligned, next) in [(5u8, false, 6u8), (7, true, 0)] {
            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            let mut proxy = proxy(host);
            let mut au = vec![0u8; if chunk_aligned { WINDOW_PREFIX } else { 0 }];
            au.extend([0, 0, 0, last << 4, 0, 0, 0, 0]);
            let au_buf = proxy.link.as_ref().unwrap().au_buf.as_ref().unwrap();
            au_buf.write_all_at(&au, 0).unwrap();
            let reply = FromWorker::Au {
                key: 0,
                len: au.len(),
                pts_ns: 42,
                keyframe: true,
                chunk_aligned,
                encode_us: 1,
            };
            let server = scripted(peer, vec![reply]);
            proxy.submit(&frame(memfd(), None)).unwrap();
            assert_eq!(proxy.params.wire_seq, 0, "the client got nothing yet");
            assert!(proxy.poll().unwrap().is_some());
            server.join().unwrap();

            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            let refusal = FromWorker::InitErr {
                message: "enough seen".into(),
            };
            let server = scripted(peer, vec![refusal]);
            let link = mock_link(host, File::from(memfd()));
            assert!(handshake(link, &proxy.params, 40_000_000).is_err());
            match &server.join().unwrap()[0] {
                ToWorker::Hello { wire_seq, .. } => assert_eq!(*wire_seq, next),
                other => panic!("expected Hello: {other:?}"),
            }
        }
    }

    /// Ladder rung: a CPU-backed frame. It reaches this encoder (4:4:4 with zero-copy off, or
    /// after the raw-dmabuf degrade latch), and ~8 MB per frame must never cross the socket.
    /// Asserts the classification (link dropped), not the submit result, which needs a Vulkan
    /// device for the in-process encoder.
    #[test]
    fn a_cpu_frame_leaves_the_worker_for_the_rest_of_the_session() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let cpu = CapturedFrame {
            provenance: Default::default(),
            width: 64,
            height: 64,
            pts_ns: 0,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(vec![0u8; 64 * 64 * 4]),
            cursor: None,
        };
        let _ = proxy.submit(&cpu);
        assert!(
            proxy.link.is_none(),
            "a non-dmabuf payload must pin the session in-process"
        );
        // Nothing was ever asked of the worker: the rung fires before the socket is touched.
        drop(proxy);
        let mut buf = Vec::new();
        assert_eq!(
            worker::recv_eintr::<ToWorker>(
                peer.as_fd(),
                &mut buf,
                Some(Duration::from_millis(200))
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    /// Ladder rung: proto/workspace skew. Host and worker are different files, so this is a real
    /// deployment state and must land on the in-process encoder rather than a broken session.
    #[test]
    fn version_skew_fails_the_handshake() {
        for (proto, version) in [
            (
                worker::PROTO_VERSION + 1,
                worker::WORKSPACE_VERSION.to_string(),
            ),
            (worker::PROTO_VERSION, "0.0.1-stale".to_string()),
        ] {
            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            let server = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None);
                worker::send_eintr(
                    peer.as_fd(),
                    &FromWorker::Ready {
                        proto,
                        workspace_version: version,
                        priority: PriorityOutcome::Granted(GrantedClass::Realtime),
                        device: "mock".into(),
                        chroma444: false,
                        blends_cursor: true,
                    },
                    &[],
                )
                .unwrap();
            });
            let err = handshake_on(host).unwrap_err();
            server.join().unwrap();
            assert!(
                format!("{err:#}").contains("version skew"),
                "unexpected error: {err:#}"
            );
        }
    }

    /// Per-frame path, host side: the fd crosses once, the cursor bitmap only when its serial
    /// changes, and the AU comes back through the memfd rather than the message body.
    #[test]
    fn frames_pass_the_fd_once_and_the_au_comes_back_through_the_buffer() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let au_buf = File::from(memfd());
        let au = vec![0x7Eu8; 300_000];
        let expect = au.clone();
        let server_buf = au_buf.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut seen: Vec<(bool, Option<usize>)> = Vec::new();
            for _ in 0..3 {
                let (msg, fds) =
                    worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
                let ToWorker::Frame {
                    key,
                    has_fd,
                    cursor,
                    ..
                } = msg
                else {
                    panic!("expected a frame");
                };
                let want = usize::from(has_fd)
                    + usize::from(cursor.as_ref().is_some_and(|c| c.upload.is_some()));
                assert_eq!(fds.len(), want, "descriptor count must match the flags");
                seen.push((has_fd, cursor.and_then(|c| c.upload)));
                server_buf.write_all_at(&expect, 0).unwrap();
                worker::send_eintr(
                    peer.as_fd(),
                    &FromWorker::Au {
                        key,
                        len: expect.len(),
                        pts_ns: 42,
                        keyframe: true,
                        chunk_aligned: false,
                        encode_us: 4400,
                    },
                    &[],
                )
                .unwrap();
            }
            seen
        });

        let mut link = mock_link(host, au_buf);
        let cursor = |serial: u64| {
            Some(CursorOverlay {
                x: 1,
                y: 2,
                w: 32,
                h: 32,
                rgba: Arc::new(vec![9u8; 32 * 32 * 4]),
                serial,
                hot_x: 0,
                hot_y: 0,
                visible: true,
            })
        };
        // Same buffer three times (one memfd, re-passed), with the cursor bitmap changing once.
        let dmabuf = memfd();
        for c in [cursor(1), cursor(1), cursor(2)] {
            let f = frame(dmabuf.try_clone().unwrap(), c);
            let got = match link.encode(&f) {
                Ok(au) => au,
                Err(Fail::Dead(e)) => panic!("worker died: {e:#}"),
                Err(Fail::Encode(m)) => panic!("encode error: {m}"),
            };
            assert_eq!(got.data, au, "the AU must arrive byte-for-byte");
            assert_eq!(got.pts_ns, 42);
            assert!(got.keyframe);
        }
        let seen = server.join().unwrap();
        assert_eq!(
            seen,
            vec![
                (true, Some(32 * 32 * 4)),
                (false, None),
                (false, Some(32 * 32 * 4))
            ],
            "the dmabuf fd crosses once; the cursor crosses only on a serial change"
        );
    }

    /// A pointer larger than the blend texture has the size of the part that crossed, on the
    /// frame that sends the bitmap and on the ones that reuse it: the worker reads rows by it.
    #[test]
    fn a_large_cursor_has_the_size_of_what_crossed() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let server = scripted(peer, vec![an_au(&proxy), an_au(&proxy)]);
        let cursor = CursorOverlay {
            x: 1,
            y: 2,
            w: 300,
            h: 280,
            rgba: Arc::new(vec![9u8; 300 * 280 * 4]),
            serial: 1,
            hot_x: 0,
            hot_y: 0,
            visible: true,
        };
        for _ in 0..2 {
            proxy.submit(&frame(memfd(), Some(cursor.clone()))).unwrap();
        }
        let sizes = server.join().unwrap().into_iter().map(|m| match m {
            ToWorker::Frame {
                cursor: Some(c), ..
            } => (c.w, c.h, c.upload),
            other => panic!("expected a frame with a cursor: {other:?}"),
        });
        let want = [(256, 256, Some(256 * 256 * 4)), (256, 256, None)];
        assert_eq!(sizes.collect::<Vec<_>>(), want);
    }

    /// A `NeedFd` (worker evicted the key) is answered by one retry carrying the fd again.
    #[test]
    fn need_fd_resends_the_descriptor_once() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let au_buf = File::from(memfd());
        let server_buf = au_buf.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut flags = Vec::new();
            for i in 0..2 {
                let (msg, fds) =
                    worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
                let ToWorker::Frame { key, has_fd, .. } = msg else {
                    panic!("expected a frame");
                };
                flags.push((has_fd, fds.len()));
                let reply = if i == 0 {
                    FromWorker::NeedFd
                } else {
                    server_buf.write_all_at(&[1, 2, 3], 0).unwrap();
                    FromWorker::Au {
                        key,
                        len: 3,
                        pts_ns: 0,
                        keyframe: true,
                        chunk_aligned: false,
                        encode_us: 1,
                    }
                };
                worker::send_eintr(peer.as_fd(), &reply, &[]).unwrap();
            }
            flags
        });
        let mut link = mock_link(host, au_buf);
        // Pretend the key already crossed, so the first attempt sends no descriptor.
        let dmabuf = memfd();
        link.sent_keys.insert(dmabuf_key(dmabuf.as_fd()).unwrap());
        let f = frame(dmabuf, None);
        let au = match link.encode(&f) {
            Ok(au) => au,
            Err(Fail::Dead(e)) => panic!("worker died: {e:#}"),
            Err(Fail::Encode(m)) => panic!("encode error: {m}"),
        };
        assert_eq!(au.data, vec![1, 2, 3]);
        assert_eq!(server.join().unwrap(), vec![(false, 0), (true, 1)]);
    }

    /// Ladder rung: the worker dies mid-stream. The transport error must classify as `Dead`
    /// (host rebuild, then one respawn) and never as a per-frame encode error.
    #[test]
    fn a_worker_that_dies_mid_stream_is_a_transport_death() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        drop(peer);
        let mut link = mock_link(host, File::from(memfd()));
        let f = frame(memfd(), None);
        match link.encode(&f) {
            Err(Fail::Dead(_)) => {}
            Err(Fail::Encode(m)) => panic!("a dead socket must not read as an encode error: {m}"),
            Ok(_) => panic!("a dead socket must not produce an AU"),
        }
    }

    /// A worker that hangs inside a driver call is given up on about when the host's stall watch
    /// would act, and the host's recovery takes over.
    #[test]
    fn a_silent_worker_is_given_up_on_within_the_stall_window() {
        let (host, _peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let asked = std::time::Instant::now();
        let err = proxy.submit(&frame(memfd(), None)).unwrap_err();
        let waited = asked.elapsed();
        assert!(waited < REPLY_TIMEOUT / 2, "{waited:?}");
        assert!(format!("{err:#}").contains("no reply from the encode worker"));
        assert!(proxy.link.is_none(), "`reset` opens another one");
        assert!(err.downcast_ref::<crate::TerminalEncoderError>().is_none());
    }

    /// A worker's first frame compiles its pipelines and gets the time a build gets.
    #[test]
    fn a_workers_first_frame_has_the_longer_budget() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let server = scripted(peer, vec![an_au(&proxy)]);
        proxy.link.as_mut().unwrap().encoded = false;
        proxy.submit(&frame(memfd(), None)).unwrap();
        assert!(proxy.link.as_ref().unwrap().encoded);
        let asked = server.join().unwrap().remove(0);
        assert_eq!(reply_timeout(&asked, false), REPLY_TIMEOUT);
        assert_eq!(reply_timeout(&asked, true), FRAME_REPLY_TIMEOUT);
    }

    /// A live worker refusal stays an encode error and forwards its capture-rebuild verdict.
    #[test]
    fn a_refused_frame_is_an_encode_error() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
            worker::send_eintr(
                peer.as_fd(),
                &FromWorker::EncodeErr {
                    message: "unsupported dmabuf fourcc".into(),
                    capture_rebuild: true,
                },
                &[],
            )
            .unwrap();
        });
        let mut link = mock_link(host, File::from(memfd()));
        let mut f = frame(memfd(), None);
        let FramePayload::Dmabuf(d) = &mut f.payload else {
            unreachable!()
        };
        d.modifier = 7;
        let rebuild = d.rebuild.clone();
        match link.encode(&f) {
            Err(Fail::Encode(m)) => assert!(m.contains("fourcc")),
            Err(Fail::Dead(e)) => panic!("a live worker's refusal must not read as death: {e:#}"),
            Ok(_) => panic!("a refusal must not produce an AU"),
        }
        assert!(rebuild.load(std::sync::atomic::Ordering::Relaxed));
        server.join().unwrap();
    }

    /// A game that fills video memory for a moment costs its frame, not the worker: the host's
    /// reset goes to the same worker, and the next frame encodes there.
    #[test]
    fn a_refused_frame_keeps_the_worker() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let replies = vec![no_memory(), FromWorker::Ack { ok: true }, an_au(&proxy)];
        let server = scripted(peer, replies);
        let f = frame(memfd(), None);
        let err = proxy.submit(&f).unwrap_err();
        assert!(format!("{err:#}").contains("OUT_OF_DEVICE_MEMORY"));
        assert!(proxy.inline.is_none(), "no encoder opened in this process");
        assert!(proxy.reset(), "the worker takes the reset");
        proxy
            .submit(&f)
            .expect("the same worker encodes the next frame");
        assert_eq!(proxy.refused, 0, "an AU ends the run of refusals");
        assert_eq!(proxy.poll().unwrap().unwrap().data, [1]);
        assert_eq!(server.join().unwrap()[1], ToWorker::Reset);
    }

    /// A reset worker holds no buffer, so the next frame brings its descriptor again.
    #[test]
    fn a_reset_worker_gets_the_descriptors_again() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let au = || an_au(&proxy);
        let server = scripted(peer, vec![au(), au(), FromWorker::Ack { ok: true }, au()]);
        let f = frame(memfd(), None);
        proxy.submit(&f).unwrap();
        proxy.submit(&f).unwrap();
        assert!(proxy.reset());
        proxy.submit(&f).unwrap();
        let asked = server.join().unwrap().into_iter().map(|m| match m {
            ToWorker::Frame { has_fd, .. } => Some(has_fd),
            _ => None,
        });
        let want = [Some(true), Some(false), None, Some(true)];
        assert_eq!(asked.collect::<Vec<_>>(), want);
    }

    /// A worker that refuses every frame is left, so the session goes on in this process.
    #[test]
    fn a_worker_that_refuses_every_frame_is_left() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = scripted(peer, (0..REFUSALS_TO_LEAVE).map(|_| no_memory()).collect());
        let mut proxy = proxy(host);
        let f = frame(memfd(), None);
        for _ in 1..REFUSALS_TO_LEAVE {
            assert!(proxy.submit(&f).is_err());
            assert!(proxy.link.is_some());
        }
        // The in-process open needs a GPU: only the leaving is asserted.
        let _ = proxy.submit(&f);
        assert!(proxy.link.is_none());
        server.join().unwrap();
    }

    /// The crop crosses to the worker and is kept for a respawn and the fallback. A worker that
    /// declines one fails the call, so the host reopens at the source's size.
    #[test]
    fn the_crop_crosses_to_the_worker_and_a_refusal_fails_the_call() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut asked = Vec::new();
            for reply in [
                FromWorker::Ack { ok: true },
                FromWorker::EncodeErr {
                    message: "a 64x64 crop would upscale".into(),
                    capture_rebuild: false,
                },
            ] {
                let (msg, _) =
                    worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
                asked.push(msg);
                worker::send_eintr(peer.as_fd(), &reply, &[]).unwrap();
            }
            asked
        });
        let mut proxy = proxy(host);
        let (taken, refused) = ([0, 0, 3840, 2160], [0, 0, 64, 64]);
        proxy
            .set_input_crop(taken)
            .expect("the worker took the crop");
        let err = proxy.set_input_crop(refused).unwrap_err();
        assert!(format!("{err:#}").contains("upscale"), "{err:#}");
        assert_eq!(
            proxy.params.crop,
            Some(taken),
            "only a taken crop is replayed"
        );
        assert!(proxy.link.is_some(), "a refusal is an answer, not a death");
        assert_eq!(
            server.join().unwrap(),
            [taken, refused].map(|rect| ToWorker::SetInputCrop { rect })
        );
    }

    /// [`params`]'s session in HDR.
    fn hdr() -> OpenParams {
        OpenParams {
            codec: Codec::PyroWave,
            format: PixelFormat::X2Bgr10,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_bps: 50_000_000,
            cuda: false,
            bit_depth: 10,
            hdr: true,
            chroma: ChromaFormat::Yuv420,
            cursor_blend: false,
            slices: 1,
            single_reference: false,
            full_range: true,
            min_qp: Default::default(),
        }
    }

    /// The open worker changes its colour and goes to the next proxy, which has no crop and
    /// sends each buffer's descriptor again: the worker let go of the last pool's.
    #[test]
    fn another_colour_keeps_the_worker() {
        let (host, peer) = ipc::socketpair_seqpacket().unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let (msg, _) = worker::recv_eintr::<ToWorker>(peer.as_fd(), &mut buf, None).unwrap();
            worker::send_eintr(peer.as_fd(), &FromWorker::Ack { ok: true }, &[]).unwrap();
            (msg, peer)
        });
        let mut old = proxy(host);
        old.params.crop = Some([0, 0, 3840, 2160]);
        let sent = &mut old.link.as_mut().unwrap().sent_keys;
        sent.insert(7);
        let next = old.recoloured(&hdr()).expect("the worker took the colour");
        let (asked, _peer) = server.join().unwrap();
        let want = ToWorker::Recolour {
            bit_depth: 10,
            hdr: true,
            bitrate_bps: 50_000_000,
        };
        assert_eq!(asked, want);
        assert!(old.link.is_none(), "one proxy speaks to the worker");
        let p = &next.params;
        assert_eq!((p.bit_depth, p.hdr, p.crop), (10, true, None));
        assert!(next.link.expect("the worker").sent_keys.is_empty());
        assert_eq!(next.bitrate_bps, 50_000_000);
    }

    /// Without a worker the encoder in this process changes its colour, and its device stays.
    #[test]
    #[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
    fn another_colour_keeps_the_in_process_encoder() {
        let (host, _peer) = ipc::socketpair_seqpacket().unwrap();
        let mut old = proxy(host);
        old.link = None;
        old.params.node = crate::vk_util::box_node();
        old.inline_mut().expect("open");
        let mut next = old.recoloured(&hdr()).expect("the encoder took the colour");
        assert!(old.inline.is_none() && next.inline.is_some());
        assert_eq!((next.params.bit_depth, next.params.hdr), (10, true));
        assert!(next.reconfigure_bitrate(5_000_000));
        let inline = next.inline.as_ref().unwrap().applied_bitrate_bps();
        assert_eq!(
            (inline, next.applied_bitrate_bps()),
            (Some(7_864_320), inline)
        );
        let f = crate::test_frames::cpu_frame(1920, 1080, 1, [90, 60, 30, 255]);
        next.submit(&f).expect("submit");
        assert!(next.poll().expect("poll").is_some());
    }

    /// A worker that keeps its colour says so and encodes on. One that answers out of step is
    /// dropped. Another size is not asked for.
    #[test]
    fn a_worker_that_takes_no_other_colour_hands_nothing_over() {
        let refusal = FromWorker::EncodeErr {
            message: "no memory for the planes".into(),
            capture_rebuild: false,
        };
        for (reply, keeps) in [(refusal, true), (FromWorker::NeedFd, false)] {
            let (host, peer) = ipc::socketpair_seqpacket().unwrap();
            worker::send_eintr(peer.as_fd(), &reply, &[]).unwrap();
            let mut proxy = proxy(host);
            assert!(proxy.hand_over(&hdr()).is_none(), "{reply:?}");
            assert_eq!(proxy.link.is_some(), keeps, "{reply:?}");
            assert_eq!(proxy.params.bit_depth, 8, "{reply:?}");
        }
        let (host, _peer) = ipc::socketpair_seqpacket().unwrap();
        let mut proxy = proxy(host);
        let wider = OpenParams {
            width: 2560,
            ..hdr()
        };
        assert!(proxy.hand_over(&wider).is_none());
        assert!(proxy.link.is_some());
    }

    /// Every `Encoder` trait method must be written here. The proxy has two backends, so an
    /// unforwarded default silently disables a feature only on worker-backed sessions.
    #[test]
    fn the_proxy_writes_every_trait_method() {
        crate::smoke_pattern::assert_writes_every_encoder_method(
            include_str!("pyrowave_remote.rs"),
            "impl Encoder for RemotePyroWave {",
        );
    }
}

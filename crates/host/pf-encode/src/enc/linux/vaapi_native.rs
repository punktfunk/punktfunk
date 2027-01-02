//! The VAAPI encoder behind [`Encoder`]: `pf_libva`'s session, and the only one.
//!
//! A loss is answered by predicting from a slot the client still has
//! (`invalidate_ref_frames`), or by an intra refresh wave when none survives
//! (`design/vulkan-intra-refresh.md` §10), an ABR step retargets in place
//! (`reconfigure_bitrate`), and HEVC Main 10 carries the HDR10 SEI.
//! `submit` enqueues and `poll` collects — blocking until `set_pipelined` turns
//! the wait into a `vaQuerySurfaceStatus` probe under GPU contention.
//!
//! H.264 and HEVC on AMD and Intel. AV1 there is Vulkan Video's.

use std::collections::VecDeque;
use std::os::fd::AsRawFd as _;

use anyhow::{anyhow, bail, ensure, Context, Result};
use pf_frame::{CapturedFrame, CursorOverlay, FramePayload, PixelFormat};
use pf_libva::encode::{CodecParams, Encoder as Session, Stripe};
use pf_libva::{Display, DmabufSource, Libva};
use pf_vaapi::drm::ExportedPlane;
use pf_vaapi::enc_params::SessionParams;
use pf_vaapi::hevc::{HdrStatic, COLOUR_BT2020_PQ, COLOUR_BT709};
use pf_vaapi::vpp;
use pf_zerocopy::gbm::{GbmBo, GbmDevice, GBM_BO_USE_RENDERING};

use super::{ChromaFormat, Codec, EncodedFrame, Encoder, EncoderCaps};
use crate::cpu_ingest::{CpuIngest, Target};
use crate::cursor_cache::{CursorCache, Key, Verdict};
use crate::env_knobs::Knobs;
use crate::rfi::{
    self, plan_slot_recovery, FrameRef, MidWave, Pending, Recovery, RecoveryPolicy, WaveMark,
};
use crate::unspent::Unspent;

/// Slots a session keeps: how far back a recovery anchor may reach. A report
/// names frames the client missed two frames ago and spends a round trip
/// arriving, so the ring must still hold the picture before the loss — eight is
/// 80 ms at 100 fps, past a Wi-Fi report. The level's DPB may allow fewer.
const SLOTS: u8 = 8;

/// Shared completion inbox populated by the `DoneWaiter` thread so the encode thread never
/// calls `vaSyncBuffer` concurrently with the waiter (avoids `context->mutex` stalls on
/// Mesa 25.0-26.2).
type DoneInbox = std::sync::Arc<(
    std::sync::Mutex<Vec<(pf_libva::VaBufferId, pf_libva::VaStatus)>>,
    std::sync::Condvar,
)>;

/// One slice of the coded-buffer waiter's `vaSyncBuffer` wait so settle and drop return promptly.
const WAITER_SLICE_NS: u64 = 50_000_000;

/// How long a blocking collect waits for the waiter's answer. A device that left answers every
/// slice as timed out, so the buffer never completes; past this the caller resets the encoder.
const ARMED_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Take `coded`'s finished status out of `inbox`. With `wait`, blocks until the waiter posts
/// it, for at most `limit`; without, `None` while it is still out.
fn take_done(
    inbox: &DoneInbox,
    coded: pf_libva::VaBufferId,
    wait: bool,
    limit: std::time::Duration,
) -> Result<Option<pf_libva::VaStatus>> {
    let deadline = std::time::Instant::now() + limit;
    let mut list = inbox.0.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(i) = list.iter().position(|&(b, _)| b == coded) {
            return Ok(Some(list.swap_remove(i).1));
        }
        if !wait {
            return Ok(None);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        ensure!(
            !left.is_zero(),
            "vaapi: coded buffer {coded} did not finish within {} ms",
            limit.as_millis()
        );
        list = inbox
            .1
            .wait_timeout(list, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// The wave knobs, read once when the encoder opens so a frame does not scan the environment.
#[derive(Clone, Copy)]
struct WaveKnobs {
    /// [`rfi::wave_enabled`].
    enabled: bool,
    /// [`rfi::pinned_cycle`].
    pinned: Option<u32>,
}

pub struct NativeVaapiEncoder {
    /// The session GPU's render node; every reopen opens on it.
    node: std::path::PathBuf,
    /// Waits each pipelined coded buffer (`vaSyncBuffer`) and rings `au_wake`. Declared
    /// before `session` and dropped first in `drop_session` and `Drop`.
    done_waiter: Option<crate::DoneWaiter<pf_libva::VaBufferId>>,
    /// Coded buffers whose `vaSyncBuffer` already finished on `done_waiter`.
    done_bufs: DoneInbox,
    /// Attempted to spawn `done_waiter` for the current session; reset on `drop_session`.
    waiter_tried: bool,
    /// The loop's AU wake (`Encoder::set_au_wake`), kept across reopens and resets.
    au_wake: crate::AuWake,
    /// `None` between a [`Encoder::reset`] and the submit that reopens.
    session: Option<Session>,
    params: SessionParams,
    waves: WaveKnobs,
    codec: CodecParams,
    hdr: Option<HdrStatic>,
    force_kf: bool,
    /// A loss plan's anchor, consumed by the next picture that encodes.
    anchor: Option<usize>,
    /// The newest frame the client confirmed, while the host holds confirmed references.
    reference_floor: Option<crate::Acked>,
    /// What the client confirmed it decoded clean, whatever the link.
    confirmed: Option<crate::Acked>,
    /// `distrust_references` latched, at this wire: no slot anchors a loss until an IDR
    /// goes out or the client confirms a frame from that wire on.
    distrusted: Option<i64>,
    /// The two pictures the session never replaces, in host wires: a late loss's anchor.
    kept: rfi::Kept,
    /// Intra refresh wave in flight: the rung a loss with no anchor takes instead of the
    /// IDR ([`recovery_policy`]).
    recovery: Recovery,
    /// The host's wire index minus the session's own picture count.
    wire_offset: i64,
    /// The host's index for the picture being submitted, until `submit` has a session to
    /// measure [`Self::wire_offset`] against: a reopened session counts from zero.
    wire_index: Option<u32>,
    /// One [`PendingMeta`] per picture the session holds, in encode order —
    /// `poll` pairs a collected picture back with its meta.
    meta: VecDeque<PendingMeta>,
    /// `set_pipelined`: `poll` probes the oldest pending encode instead of
    /// waiting the driver's surface out.
    pipelined: bool,
    /// Lays out CPU frames as 4-byte pixels; its scratch is reused across frames.
    ingest: CpuIngest,
    /// The part of each picture this session encodes ([`Encoder::set_input_crop`]).
    crop: Option<[u32; 4]>,
    /// The conversion draws [`CapturedFrame::cursor`]. Off for good once that fails.
    blends: bool,
    /// The pointer bitmap the session holds.
    cursor: CursorCache,
    /// `PUNKTFUNK_VAAPI_DUMP=<file>`: every access unit, appended, for a decoder to look at.
    dump: Option<std::fs::File>,
    /// What the firmware may carry unspent since the session opened, on an AMD encoder that
    /// reopens on a count ([`crate::vcn_firmware::unspent_due_bits`]). The session is CBR
    /// with no filler.
    rate_unspent: Option<Unspent>,
    /// Access units collected ahead of a planned reopen, oldest first. `poll` hands them out
    /// before the new session's.
    drained: VecDeque<EncodedFrame>,
}

impl NativeVaapiEncoder {
    /// A session at `full_range` (`false` is studio): the VPP writes it and the VUI states it.
    /// A producer's NV12 or P010 encoded as imported arrives at it from capture's pod.
    /// `slices` is the client's ask per picture, cut as far as the driver takes it.
    /// `single_reference` keeps one slot, so nothing older than the last picture is held.
    /// `cursor_blend` draws each frame's pointer; the caller has [`blends_pointer`]'s yes.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        node: &std::path::Path,
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        bit_depth: u8,
        chroma: ChromaFormat,
        // BT.2020 PQ vs BT.709. Independent of depth: 10-bit SDR is Main10 under BT.709.
        hdr: bool,
        full_range: bool,
        cursor_blend: bool,
        slices: u32,
        single_reference: bool,
        knobs: &Knobs,
    ) -> Result<Self> {
        ensure!(!chroma.is_444(), "the native VAAPI encoder is 4:2:0 only");
        let ten_bit = bit_depth == 10;
        let codec = match codec {
            Codec::H264 => {
                ensure!(
                    !ten_bit,
                    "ten-bit H.264 is not a path here; HEVC Main 10 is"
                );
                CodecParams::H264
            }
            Codec::H265 => CodecParams::Hevc {
                ten_bit,
                colour: if hdr { COLOUR_BT2020_PQ } else { COLOUR_BT709 },
            },
            Codec::Av1 | Codec::PyroWave => {
                bail!("the native VAAPI encoder does not encode {codec:?}")
            }
        };
        let mut params = SessionParams {
            width,
            height,
            fps_num: fps,
            fps_den: 1,
            bitrate_bps: bitrate_bps.min(u64::from(u32::MAX)) as u32,
            slots: SLOTS,
            max_num_reorder_frames: 0,
            initial_qp: 26,
            vbv_frames: super::vbv_frames_env() as f32,
            full_range,
            slices: slices.clamp(1, 32),
        };
        params.slots = match codec {
            _ if single_reference => 1,
            CodecParams::H264 => SLOTS.min(params.h264_max_slots()),
            CodecParams::Hevc { .. } => SLOTS.min(params.hevc_max_slots()),
        };
        let mut this = Self {
            node: node.to_path_buf(),
            done_waiter: None,
            done_bufs: std::sync::Arc::new((
                std::sync::Mutex::new(Vec::new()),
                std::sync::Condvar::new(),
            )),
            waiter_tried: false,
            au_wake: Default::default(),
            session: None,
            params,
            waves: WaveKnobs {
                enabled: rfi::wave_enabled(),
                pinned: rfi::pinned_cycle(),
            },
            codec,
            hdr: None,
            force_kf: true,
            anchor: None,
            distrusted: None,
            reference_floor: None,
            confirmed: None,
            kept: rfi::Kept::default(),
            recovery: Recovery::default(),
            wire_offset: 0,
            wire_index: None,
            meta: VecDeque::new(),
            pipelined: false,
            ingest: CpuIngest::default(),
            crop: None,
            blends: cursor_blend,
            cursor: CursorCache::default(),
            dump: knobs
                .vaapi_dump
                .as_deref()
                .and_then(|p| std::fs::File::create(p).ok()),
            rate_unspent: None,
            drained: VecDeque::new(),
        };
        this.open_session()?;
        tracing::info!(
            ?codec,
            width,
            height,
            fps,
            bitrate_bps,
            slots = params.slots,
            slices = this.session.as_ref().map(Session::slice_count),
            reopens_on_a_count = this.rate_unspent.is_some(),
            reopen_due_bits = this.rate_unspent.map(|u| u.due_bits()),
            au_wake_capable = this
                .session
                .as_ref()
                .is_some_and(|s| s.coded_sync().is_some()),
            "native VAAPI encode session open"
        );
        Ok(this)
    }

    /// Open on the session GPU, never the first node that initialises.
    fn open_session(&mut self) -> Result<()> {
        let va = Libva::load().context("libva")?;
        let node = self.node.clone();
        let display = open_display(va, &node)
            .with_context(|| format!("VAAPI display on {}", node.display()))?;
        let mut session =
            Session::new(display, self.params, self.codec).map_err(|e| anyhow!("{e:#}"))?;
        session.set_hdr(self.hdr);
        session.set_source_crop(self.crop);
        session.set_au_buffers(crate::au_pool::take);
        self.session = Some(session);
        self.cursor.rebuild();
        self.force_kf = true;
        self.rate_unspent = crate::vcn_firmware::unspent_due_bits(&node)
            .map(|due_bits| Unspent::with_due_bits(true, due_bits));
        Ok(())
    }

    /// Drop the session; the next submit reopens it with an IDR.
    fn drop_session(&mut self) {
        // Joined first: the waiter holds a non-owning `VaDisplay` + `vaSyncBuffer` pointer
        // into `self.session`.
        drop(self.done_waiter.take());
        self.done_bufs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.waiter_tried = false;
        self.session = None;
        self.meta.clear();
        self.anchor = None;
        self.recovery = Recovery::default();
        self.force_kf = true;
    }

    /// Arm the background `vaSyncBuffer` waiter for a newly submitted pipelined picture.
    /// Returns `true` when the waiter now owns `vaSyncBuffer` for `coded`.
    fn arm_coded(&mut self, coded: pf_libva::VaBufferId) -> bool {
        if !self.waiter_tried {
            self.waiter_tried = true;
            if let Some(sync) = self.session.as_ref().and_then(Session::coded_sync) {
                let done = std::sync::Arc::clone(&self.done_bufs);
                let wait = move |buf: pf_libva::VaBufferId| {
                    // SAFETY: `self.done_waiter` joins before `self.session` drops in
                    // `drop_session` and `Drop`; every coded buffer is settled in `collect`
                    // or `submit`'s full-pool drain before `vaMapBuffer` or reuse.
                    let Some(status) = (unsafe { sync.wait_slice(buf, WAITER_SLICE_NS) }) else {
                        return false;
                    };
                    let mut list = done.0.lock().unwrap_or_else(|e| e.into_inner());
                    list.push((buf, status));
                    done.1.notify_all();
                    true
                };
                self.done_waiter =
                    crate::DoneWaiter::spawn("pf-va-enc-done", wait, self.au_wake.clone());
            }
        }
        if let Some(waiter) = &self.done_waiter {
            waiter.arm(coded);
            return true;
        }
        false
    }

    /// Take a waiter-completed `coded` buffer and settle it on `done_waiter` before the caller
    /// maps or reuses it. With `wait`, blocks for at most [`ARMED_WAIT`].
    fn take_armed_done(
        &self,
        coded: pf_libva::VaBufferId,
        wait: bool,
    ) -> Result<Option<pf_libva::VaStatus>> {
        let Some(status) = take_done(&self.done_bufs, coded, wait, ARMED_WAIT)? else {
            return Ok(None);
        };
        if let Some(waiter) = &self.done_waiter {
            waiter.settle(coded);
        }
        Ok(Some(status))
    }

    /// Reopen before the firmware's unspent budget overflows: only a new context initializes
    /// its rate control. The pictures in flight are collected first and wait in `drained`,
    /// because the host pairs each access unit with a frame by order.
    fn reopen_if_due(&mut self) -> Result<()> {
        if !self.rate_unspent.is_some_and(|u| u.due()) {
            return Ok(());
        }
        while !self.meta.is_empty() {
            let Some(au) = self.collect(true)? else {
                return Ok(());
            };
            self.drained.push_back(au);
        }
        tracing::info!(
            bits = self.rate_unspent.map(|u| u.bits()),
            "VAAPI rate control carries unspent budget near its limit — reopening the session"
        );
        self.drop_session();
        Ok(())
    }

    /// Wait or poll for the oldest pending picture and settle its coded buffer with
    /// `done_waiter` before the caller maps or reuses it.
    fn settle_oldest_pending(&mut self, wait: bool) -> Result<bool> {
        let Some(coded) = self
            .session
            .as_ref()
            .and_then(Session::oldest_pending_coded)
        else {
            return Ok(false);
        };
        let meta_idx = self.session.as_ref().map_or(0, Session::ready_len);
        if self.meta.get(meta_idx).is_some_and(|m| m.armed) {
            let Some(status) = self.take_armed_done(coded, wait)? else {
                return Ok(false);
            };
            if let Some(m) = self.meta.get_mut(meta_idx) {
                m.armed = false;
            }
            self.session
                .as_mut()
                .expect("checked above")
                .check_sync_status(status)?;
        } else {
            let session = self.session.as_mut().expect("checked above");
            let Some(coded) = session.poll_pending_coded(wait)? else {
                return Ok(false);
            };
            if let Some(waiter) = &self.done_waiter {
                waiter.settle(coded);
            }
        }
        Ok(true)
    }

    /// Collect the oldest finished picture. `wait` waits the driver's surface out; without
    /// it an encode still running yields `None`.
    fn collect(&mut self, wait: bool) -> Result<Option<EncodedFrame>> {
        if self.session.is_none() {
            return Ok(None);
        }
        let pic = if let Some(pic) = self.session.as_mut().and_then(Session::take_ready) {
            pic
        } else if self.settle_oldest_pending(wait)? {
            self.session
                .as_mut()
                .expect("checked above")
                .finish_pending()?
        } else {
            return Ok(None);
        };
        // The hold rides `meta` through `collect`: the producer stays locked out of
        // the source dmabuf until the encode that read it has synced.
        let PendingMeta {
            pts_ns,
            mark,
            source_hold: _hold,
            armed: _,
        } = self
            .meta
            .pop_front()
            .expect("every enqueued picture queued its meta");
        if let Some(f) = &mut self.dump {
            use std::io::Write as _;
            let _ = f.write_all(&pic.bytes);
        }
        if let Some(unspent) = &mut self.rate_unspent {
            let fps = (self.params.fps_num / self.params.fps_den.max(1)).max(1);
            let budget = u64::from(self.params.bitrate_bps / fps);
            unspent.note(budget, pic.bytes.len() as u64 * 8);
        }
        Ok(Some(EncodedFrame {
            data: pic.bytes,
            pts_ns,
            keyframe: pic.is_idr,
            recovery_anchor: pic.recovery_anchor,
            recovery_point: mark.point() && !pic.is_idr,
            recovery_close: mark.close() && !pic.is_idr,
            chunk_aligned: false,
        }))
    }
}

/// Probe picture size. iHD binds a Tile4 import compressed only above 64×64, so a smaller probe
/// never reads a compressed candidate the way a capture frame is read.
const PROBE_DIM: u32 = 128;
/// Edge of one probe cell, and the gray level each cell is painted at.
const PROBE_CELL: u32 = 32;
const PROBE_LEVELS: [u8; 4] = [32, 96, 160, 224];
/// Luma a cell may stray from its level and still read as written.
const PROBE_SLACK: u8 = 16;

/// Allocate a `PROBE_DIM`² BO tiled exactly as `modifier` on `node`'s GBM device, one plane.
/// `None` is a refused candidate, never a host failure.
fn alloc_probe_bo(node: &std::path::Path, fourcc: u32, modifier: u64) -> Option<GbmBo> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)
        .ok()?;
    let device = std::rc::Rc::new(GbmDevice::open(file).ok()?);
    let bo = GbmBo::alloc(
        &device,
        PROBE_DIM,
        PROBE_DIM,
        fourcc,
        &[modifier],
        GBM_BO_USE_RENDERING,
    )
    .ok()?;
    (bo.planes == 1 && bo.modifier == modifier && bo.stride != 0).then_some(bo)
}

/// Prove one candidate on the session's own render node: the GPU paints gray cells
/// into a BO of that modifier, a real H.264/8-bit dmabuf submit goes through the
/// native session, then the same import is converted to NV12 and every cell must
/// read back at its level. An import libva accepts but reads wrong, such as a
/// compressed layout read raw, fails here. A probe the driver cannot paint or read
/// back keeps the submit's verdict.
fn probe_capture_modifier(node: &std::path::Path, fourcc: u32, modifier: u64) -> bool {
    use pf_frame::DmabufFrame;
    let Some(bo) = alloc_probe_bo(node, fourcc, modifier) else {
        return false;
    };
    let painted = match paint_probe(&bo, fourcc) {
        Ok(painted) => painted,
        Err(e) => {
            tracing::info!(
                modifier = format_args!("{modifier:#x}"),
                error = %format!("{e:#}"),
                "VAAPI capture modifier kept unchecked: the probe was not painted"
            );
            false
        }
    };
    let Ok(mut enc) = NativeVaapiEncoder::open(
        node,
        Codec::H264,
        PROBE_DIM,
        PROBE_DIM,
        60,
        1_000_000,
        8,
        ChromaFormat::Yuv420,
        false,
        true,
        false,
        1,
        false,
        &Knobs::from_env(),
    ) else {
        return false;
    };
    let Ok(fd) = bo.fd.try_clone() else {
        return false;
    };
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: PROBE_DIM,
        height: PROBE_DIM,
        pts_ns: 0,
        format: PixelFormat::Bgrx,
        payload: FramePayload::Dmabuf(DmabufFrame {
            // A dup, owned by the frame: closed once on drop. `bo.fd` stays open
            // through the submit and is closed by the guard after.
            fd,
            fourcc,
            modifier,
            offset: bo.offset,
            stride: bo.stride,
            plane1: None,
            hold: None,
            health: pf_zerocopy::zero_copy_health(modifier ^ u64::from(fourcc)),
            rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        cursor: None,
    };
    if enc.submit(&frame).is_err() {
        return false;
    }
    if !painted {
        return true;
    }
    let plane = ExportedPlane {
        fd: bo.fd.as_raw_fd(),
        offset: bo.offset,
        stride: bo.stride,
    };
    match probe_read_back(node, fourcc, modifier, &[plane]) {
        Ok(None) => true,
        Ok(Some(OffLevel { x, y, got, want })) => {
            tracing::info!(
                fourcc = format_args!("{fourcc:#010x}"),
                modifier = format_args!("{modifier:#x}"),
                x,
                y,
                got,
                want,
                "VAAPI capture modifier refused: the picture reads back wrong"
            );
            false
        }
        Err(e) => {
            tracing::info!(
                modifier = format_args!("{modifier:#x}"),
                error = %format!("{e:#}"),
                "VAAPI capture modifier kept unchecked: the read-back did not run"
            );
            true
        }
    }
}

/// Paint the probe's gray cells through the GPU. `false` for a fourcc it has no gray for.
fn paint_probe(bo: &GbmBo, fourcc: u32) -> Result<bool> {
    let Some(format) = PixelFormat::from_drm_fourcc(fourcc) else {
        return Ok(false);
    };
    if probe_gray(format, 0).is_none() {
        return Ok(false);
    }
    bo.write(PROBE_DIM, PROBE_DIM, |rows, pitch| {
        for y in 0..PROBE_DIM {
            for x in 0..PROBE_DIM {
                let at = y as usize * pitch + x as usize * 4;
                if let Some(px) = probe_gray(format, probe_level(x, y)) {
                    rows[at..at + 4].copy_from_slice(&px);
                }
            }
        }
    })?;
    Ok(true)
}

/// The level of the cell holding (`x`, `y`): every level on every row of cells.
fn probe_level(x: u32, y: u32) -> u8 {
    PROBE_LEVELS[((x / PROBE_CELL + 2 * (y / PROBE_CELL)) % 4) as usize]
}

/// One gray pixel of luma `v` in `format`'s little-endian bytes.
fn probe_gray(format: PixelFormat, v: u8) -> Option<[u8; 4]> {
    match format {
        PixelFormat::Bgrx | PixelFormat::Bgra | PixelFormat::Rgbx | PixelFormat::Rgba => {
            Some([v, v, v, 0xff])
        }
        PixelFormat::X2Rgb10 | PixelFormat::X2Bgr10 => {
            let c = u32::from(v) << 2 | u32::from(v) >> 6;
            Some((3 << 30 | c << 20 | c << 10 | c).to_le_bytes())
        }
        _ => None,
    }
}

/// A probe cell read back off its level: the luma at its centre (`x`, `y`) and the level.
#[derive(Debug, PartialEq, Eq)]
struct OffLevel {
    x: u32,
    y: u32,
    got: u8,
    want: u8,
}

/// A libva display on `node`. Opening one loads the GPU vendor's VA driver, so it runs under
/// [`pf_zerocopy::cuda::driver_load`].
fn open_display(va: Libva, node: &std::path::Path) -> Result<Display> {
    let _loading = pf_zerocopy::cuda::driver_load();
    Display::open_path(va, &node.to_string_lossy())
}

/// Import the painted probe again, convert it to full-range NV12 and return the first cell
/// off its level; `None` when every cell reads as painted. One plane is packed RGB, two a
/// producer's own NV12 or P010.
fn probe_read_back(
    node: &std::path::Path,
    fourcc: u32,
    modifier: u64,
    planes: &[ExportedPlane],
) -> Result<Option<OffLevel>> {
    use pf_vaapi::drm::VA_FOURCC_NV12;
    use pf_vaapi::vpp::VA_RT_FORMAT_YUV420;
    let display = open_display(Libva::load()?, node)?;
    let converter = pf_libva::vpp::Vpp::new(&display, PROBE_DIM, PROBE_DIM, true)?;
    let mut surfaces = Vec::new();
    let found = (|| {
        let source = display.import_dmabuf(&DmabufSource {
            width: PROBE_DIM,
            height: PROBE_DIM,
            drm_fourcc: fourcc,
            modifier,
            planes,
        })?;
        surfaces.push(source);
        let target = display.create_surface(
            VA_RT_FORMAT_YUV420,
            Some(VA_FOURCC_NV12),
            PROBE_DIM,
            PROBE_DIM,
        )?;
        surfaces.push(target);
        converter.convert(
            &display,
            source,
            (PROBE_DIM, PROBE_DIM),
            planes.len() == 1,
            COLOUR_BT709,
            target,
        )?;
        display.map_image(target, |image, ptr| {
            let pitch = image.pitches[0] as usize;
            let len = pitch * (PROBE_DIM as usize - 1) + PROBE_DIM as usize;
            // SAFETY: the mapped image holds its luma plane at `offsets[0]`, `PROBE_DIM` rows
            // `pitch` apart, until `map_image` unmaps it after this closure.
            let luma =
                unsafe { std::slice::from_raw_parts(ptr.add(image.offsets[0] as usize), len) };
            Ok(first_off_level(luma, pitch))
        })
    })();
    for surface in surfaces {
        display.destroy_surface(surface);
    }
    converter.destroy(&display);
    found
}

/// The first cell whose centre luma strays more than [`PROBE_SLACK`] from its level.
fn first_off_level(luma: &[u8], pitch: usize) -> Option<OffLevel> {
    let half = PROBE_CELL / 2;
    (0..PROBE_DIM / PROBE_CELL)
        .flat_map(|cy| (0..PROBE_DIM / PROBE_CELL).map(move |cx| (cx, cy)))
        .map(|(cx, cy)| (cx * PROBE_CELL + half, cy * PROBE_CELL + half))
        .find_map(|(x, y)| {
            let (got, want) = (luma[y as usize * pitch + x as usize], probe_level(x, y));
            (got.abs_diff(want) > PROBE_SLACK).then_some(OffLevel { x, y, got, want })
        })
}

/// Intel's single-plane layouts, newest first: 4-tiled, Y-tiled, X-tiled.
const INTEL_TILED: [u64; 3] = [
    0x0100_0000_0000_0009,
    0x0100_0000_0000_0002,
    0x0100_0000_0000_0001,
];

/// The layouts [`vaapi_capture_modifiers`] tries on `node`: what the Vulkan device owning that
/// node samples. A host can run VA with no Vulkan driver for the GPU; an Intel node then tries
/// its known layouts. The proof decides either way.
pub(crate) fn capture_candidates(node: &std::path::Path, fourcc: u32) -> Vec<u64> {
    if let Some(list) = super::vk_util::node_capture_modifiers(fourcc, node) {
        return list;
    }
    let intel = pf_gpu::enumerate()
        .iter()
        .find(|g| g.handle.render_node.as_deref() == Some(node))
        .is_some_and(|g| g.vendor_id == pf_gpu::VENDOR_INTEL);
    if intel {
        INTEL_TILED.to_vec()
    } else {
        Vec::new()
    }
}

/// The `candidates` subset libva imports and reads right for `fourcc` on `node`, each proved
/// by [`probe_capture_modifier`]. Verdicts are cached per (node rdev, fourcc, modifier) so each
/// is proved once per device.
pub(crate) fn vaapi_capture_modifiers(
    node: &std::path::Path,
    fourcc: u32,
    candidates: &[u64],
) -> Vec<u64> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Mutex, OnceLock};
    #[allow(clippy::type_complexity)]
    static CACHE: OnceLock<Mutex<HashMap<(u64, u32, u64), bool>>> = OnceLock::new();
    let rdev = std::fs::metadata(node).map(|m| m.rdev()).unwrap_or(0);
    let mut accepted: Vec<u64> = Vec::new();
    for &m in candidates {
        if m == 0 || accepted.contains(&m) {
            continue;
        }
        let key = (rdev, fourcc, m);
        // The lock guards the map, not the probe: a concurrent first probe of the
        // same candidate may run twice; the verdict is identical and last-write wins.
        let cached = CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied();
        let ok = match cached {
            Some(v) => v,
            None => {
                let v = probe_capture_modifier(node, fourcc, m);
                CACHE
                    .get_or_init(|| Mutex::new(HashMap::new()))
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, v);
                v
            }
        };
        if ok {
            accepted.push(m);
        }
    }
    tracing::info!(
        fourcc = format_args!("{fourcc:#010x}"),
        ?accepted,
        "VAAPI: encoder-proved tiled capture modifiers (LINEAR is always appended)"
    );
    accepted
}

/// Intel's layouts a two-plane picture is read from where it lies: 4-tiled, Y-tiled. Mesa's
/// Intel driver allows a video surface no other tiling.
pub(crate) const INTEL_PLANAR_TILED: [u64; 2] = [0x0100_0000_0000_0009, 0x0100_0000_0000_0002];

/// What a producer's own NV12 or P010 may arrive as for the session that opens for `codec`
/// at this depth: the whole offer, LINEAR (0) included.
///
/// Intel's shader encoder reads its source as tiled: the driver copies a LINEAR NV12 first and
/// reads a LINEAR P010 as it lies, so a ten-bit offer has no LINEAR there. On the full
/// entrypoint the proved tiled layouts lead. The low-power entrypoint reads LINEAR in place, and
/// so does every other vendor, so those keep LINEAR alone. Cached per (node, codec, depth)
/// once a session has answered.
pub(crate) fn planar_capture_modifiers(
    node: &std::path::Path,
    codec: Codec,
    ten_bit: bool,
) -> Vec<u64> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Mutex, OnceLock};
    #[allow(clippy::type_complexity)]
    static CACHE: OnceLock<Mutex<HashMap<(u64, bool, bool), Vec<u64>>>> = OnceLock::new();
    let rdev = std::fs::metadata(node).map(|m| m.rdev()).unwrap_or(0);
    let key = (rdev, codec == Codec::H264, ten_bit);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let offer = cached_answer(cache, key, || {
        let intel = pf_gpu::enumerate()
            .iter()
            .find(|g| g.handle.render_node.as_deref() == Some(node))
            .is_some_and(|g| g.vendor_id == pf_gpu::VENDOR_INTEL);
        let (tiled, linear) = if intel {
            planar_layouts(node, codec, ten_bit)?
        } else {
            (false, true)
        };
        let mut offer = Vec::new();
        if tiled {
            offer.extend(
                INTEL_PLANAR_TILED
                    .into_iter()
                    .filter(|&m| probe_planar_modifier(node, codec, ten_bit, m)),
            );
        }
        if linear {
            offer.push(0);
        }
        if tiled {
            tracing::info!(
                ?codec,
                ten_bit,
                ?offer,
                "VAAPI: the full encode entrypoint reads a tiled planar capture in place"
            );
        }
        Some(offer)
    });
    // With no session to ask, LINEAR is safe at eight bits. A ten-bit capture stays on packed
    // RGB, which every session reads right.
    offer.unwrap_or_else(|| if ten_bit { Vec::new() } else { vec![0] })
}

/// `cache`'s entry for `key`, else what `probe` answers. `None`, a probe that could not ask, is
/// not kept: the next caller asks again. The lock guards the map, not the probe, so two first
/// callers may both probe; their answers are the same.
fn cached_answer<K: Eq + std::hash::Hash, V: Clone>(
    cache: &std::sync::Mutex<std::collections::HashMap<K, V>>,
    key: K,
    probe: impl FnOnce() -> Option<V>,
) -> Option<V> {
    let map = || cache.lock().unwrap_or_else(|e| e.into_inner());
    let kept = map().get(&key).cloned();
    if kept.is_some() {
        return kept;
    }
    let answer = probe()?;
    map().insert(key, answer.clone());
    Some(answer)
}

/// Whether an Intel session for `codec` at this depth is offered tiled layouts, on the full
/// entrypoint, and whether it reads LINEAR right: all but a P010 in the shader encoder. `None`
/// when no session opens.
fn planar_layouts(node: &std::path::Path, codec: Codec, ten_bit: bool) -> Option<(bool, bool)> {
    let enc = probe_session(node, codec, ten_bit, PROBE_DIM).ok()?;
    let session = enc.session.as_ref()?;
    Some((!session.low_power(), !ten_bit || session.vdenc()))
}

/// A `dim`² session of the codec and depth a real one opens with.
fn probe_session(
    node: &std::path::Path,
    codec: Codec,
    ten_bit: bool,
    dim: u32,
) -> Result<NativeVaapiEncoder> {
    NativeVaapiEncoder::open(
        node,
        codec,
        dim,
        dim,
        60,
        1_000_000,
        if ten_bit { 10 } else { 8 },
        ChromaFormat::Yuv420,
        false,
        true,
        false,
        1,
        false,
        &Knobs::from_env(),
    )
}

/// The probe's gray cells as a two-plane picture in tight rows, chroma neutral. A ten-bit
/// sample is the level in the high byte of a little-endian word.
fn planar_probe_picture(ten_bit: bool) -> Vec<u8> {
    let sample = |v: u8| if ten_bit { vec![0, v] } else { vec![v] };
    let luma = (0..PROBE_DIM)
        .flat_map(|y| (0..PROBE_DIM).map(move |x| probe_level(x, y)))
        .flat_map(sample);
    let chroma = (0..PROBE_DIM * PROBE_DIM / 2).flat_map(|_| sample(128));
    luma.chain(chroma).collect()
}

/// [`probe_capture_modifier`] for a producer's own NV12 or P010: the Vulkan device that owns
/// the node paints the cells into an image of that modifier, the session of the real codec
/// and depth takes it as its picture, and the import must read back at every level. Any step
/// that does not run refuses the candidate; LINEAR or packed RGB carries the stream then.
fn probe_planar_modifier(
    node: &std::path::Path,
    codec: Codec,
    ten_bit: bool,
    modifier: u64,
) -> bool {
    use super::planar_probe;
    let (format, fourcc) = if ten_bit {
        (PixelFormat::P010, u32::from_le_bytes(*b"P010"))
    } else {
        (PixelFormat::Nv12, u32::from_le_bytes(*b"NV12"))
    };
    let dim = (PROBE_DIM, PROBE_DIM);
    let picture = planar_probe_picture(ten_bit);
    let Some(buf) = planar_probe::paint(node, modifier, ten_bit, dim, &picture) else {
        return false;
    };
    let (Ok(mut enc), Ok(fd)) = (
        probe_session(node, codec, ten_bit, PROBE_DIM),
        buf.fd.try_clone(),
    ) else {
        return false;
    };
    let [luma, chroma] = buf.planes;
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: PROBE_DIM,
        height: PROBE_DIM,
        pts_ns: 0,
        format,
        payload: FramePayload::Dmabuf(pf_frame::DmabufFrame {
            fd,
            fourcc,
            modifier,
            offset: luma.0,
            stride: luma.1,
            plane1: Some(chroma),
            hold: None,
            health: pf_zerocopy::zero_copy_health(modifier ^ u64::from(fourcc)),
            rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        cursor: None,
    };
    if enc.submit(&frame).is_err() {
        return false;
    }
    let plane = |(offset, stride)| ExportedPlane {
        fd: buf.fd.as_raw_fd(),
        offset,
        stride,
    };
    match probe_read_back(node, fourcc, modifier, &[plane(luma), plane(chroma)]) {
        Ok(None) => true,
        Ok(Some(OffLevel { x, y, got, want })) => {
            tracing::info!(
                fourcc = format_args!("{fourcc:#010x}"),
                modifier = format_args!("{modifier:#x}"),
                x,
                y,
                got,
                want,
                "VAAPI capture modifier refused: the planar picture reads back wrong"
            );
            false
        }
        Err(e) => {
            tracing::info!(
                modifier = format_args!("{modifier:#x}"),
                error = %format!("{e:#}"),
                "VAAPI capture modifier refused: the planar read-back did not run"
            );
            false
        }
    }
}

/// Whether a native session for `codec` at this depth opens on `node`, by the questions the
/// open itself asks. AV1 is not a native path.
pub fn probe_can_encode(node: &std::path::Path, codec: Codec, ten_bit: bool) -> bool {
    probe_entrypoint(node, codec, ten_bit).unwrap_or(false)
}

/// [`probe_can_encode`] with a probe that could not ask told apart: `None` when no VAAPI
/// display opened, `Some(false)` when the driver lacks what an open needs.
pub(crate) fn probe_entrypoint(
    node: &std::path::Path,
    codec: Codec,
    ten_bit: bool,
) -> Option<bool> {
    let params = match codec {
        Codec::H264 if !ten_bit => CodecParams::H264,
        Codec::H265 => CodecParams::Hevc {
            ten_bit,
            colour: COLOUR_BT709,
        },
        Codec::H264 | Codec::Av1 | Codec::PyroWave => return Some(false),
    };
    let display = match Libva::load().and_then(|va| open_display(va, node)) {
        Ok(d) => d,
        Err(e) => {
            // The resolution holds off asking again and warns once per entry, so this line
            // stays at debug.
            tracing::debug!(error = %format!("{e:#}"), "no VAAPI display to probe");
            return None;
        }
    };
    let answer = pf_libva::encode::can_encode(&display, params);
    if let Err(e) = &answer {
        tracing::debug!(?codec, ten_bit, error = %format!("{e:#}"), "VAAPI serves no session");
    }
    Some(answer.is_ok())
}

/// Whether the driver of `node` draws a pointer in a session's conversion at this depth and
/// colour ([`pf_libva::vpp::blends_pointer`]). `None` when no display opened to ask. A pass that
/// fails is a no: the pointer is left to the compositor.
pub(crate) fn blends_pointer(node: &std::path::Path, ten_bit: bool, hdr: bool) -> Option<bool> {
    let display = Libva::load().and_then(|va| open_display(va, node)).ok()?;
    let colour = if hdr { COLOUR_BT2020_PQ } else { COLOUR_BT709 };
    let blends = pf_libva::vpp::blends_pointer(&display, ten_bit, colour);
    if let Err(e) = &blends {
        tracing::info!(ten_bit, hdr, error = %format!("{e:#}"), "VAAPI pointer blend did not run");
    }
    Some(blends.unwrap_or(false))
}

/// Give `session` a frame's pointer: the bitmap when it is not the one `held` names, the place
/// every time. An HDR session takes it re-encoded as PQ.
fn hand_pointer(
    session: &mut Session,
    held: &mut CursorCache,
    cursor: Option<&CursorOverlay>,
    pq: bool,
) -> Result<()> {
    session.place_pointer(None);
    let Some(c) = cursor.filter(|c| c.w > 0 && c.h > 0) else {
        return Ok(());
    };
    let serial = c.serial;
    if held.decide(Key { serial, pq }) == Verdict::Upload {
        let bitmap = if pq { c.pq_rgba() } else { c.rgba.clone() };
        session.upload_pointer(&bitmap, (c.w, c.h))?;
    }
    session.place_pointer(Some((c.x, c.y)));
    Ok(())
}

/// How a session recovers, on the knobs read at open. iHD tracks each reference's refreshed
/// rows itself and a stripe that jumps back to the top never heals there, so a loss mid-wave
/// queues a fresh wave behind the one in flight. There is no wave before the first picture, and
/// none without the driver's row unit (`rows`, [`Session::wave_rows`]): the caller keyframes.
fn recovery_policy(
    rows: Option<u32>,
    next_wire: i64,
    params: &SessionParams,
    waves: WaveKnobs,
) -> RecoveryPolicy {
    let fps = (params.fps_num / params.fps_den.max(1)).max(1);
    RecoveryPolicy {
        cycle: rows
            .filter(|_| waves.enabled && next_wire > 0)
            .map(|rows| rfi::wave_cycle(rows, fps, u32::MAX, waves.pinned)),
        mid_wave: MidWave::Queue,
        abandons: true,
    }
}

/// What `poll` pairs back to a collected picture. `source_hold` is the deferred-requeue
/// hold of a direct-ingested dmabuf: kept in the queue until `collect` synced the encode,
/// it makes the producer's rewrite wait out the GPU read.
struct PendingMeta {
    pts_ns: u64,
    mark: WaveMark,
    source_hold: Option<pf_frame::FrameHold>,
    /// `true` when `done_waiter` owns `vaSyncBuffer` for this picture's coded buffer.
    armed: bool,
}

/// Describe one captured dmabuf for libva and route tiled rejection back to capture.
/// `true` = the import was retained as the encode source (VPP was skipped), so the
/// caller must hold the producer off the buffer until collect.
fn submit_captured_dmabuf(
    session: &mut Session,
    frame: &CapturedFrame,
    d: &pf_frame::DmabufFrame,
) -> Result<bool> {
    let fd = d.fd.as_raw_fd();
    let mut planes = vec![ExportedPlane {
        fd,
        offset: d.offset,
        stride: d.stride,
    }];
    if let Some((offset, stride)) = d.plane1 {
        planes.push(ExportedPlane { fd, offset, stride });
    } else if d.fourcc == vpp::DRM_FORMAT_NV12 || d.fourcc == vpp::DRM_FORMAT_P010 {
        // Producer-reported numbers: a wrapped sum would import plane 1 from the wrong place.
        let offset = d
            .stride
            .checked_mul(frame.height)
            .and_then(|n| n.checked_add(d.offset))
            .context("contiguous chroma plane offset overflows u32")?;
        planes.push(ExportedPlane {
            fd,
            offset,
            stride: d.stride,
        });
    }
    let imported = session.submit_dmabuf(&DmabufSource {
        width: frame.width,
        height: frame.height,
        drm_fourcc: d.fourcc,
        modifier: d.modifier,
        planes: &planes,
    });
    let direct = match imported {
        Ok(direct) => direct,
        Err(e) => {
            if d.modifier != 0 {
                super::vk_util::reject_dmabuf(d, &format!("{e:#}"));
            }
            return Err(e);
        }
    };
    if d.modifier != 0 {
        d.health.note_raw_import_ok();
    }
    Ok(direct)
}

impl Encoder for NativeVaapiEncoder {
    /// A mirrored head or crop may scale down ([`source_fits`]).
    /// Tiled dmabuf rejection marks its capture for a LINEAR rebuild before returning.
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        let out = (self.params.width, self.params.height);
        ensure!(
            source_fits((frame.width, frame.height), self.crop, out),
            "captured frame {}x{} (crop {:?}) does not fit encoder {}x{}",
            frame.width,
            frame.height,
            self.crop,
            out.0,
            out.1
        );
        self.reopen_if_due()?;
        if self.session.is_none() {
            self.open_session()?;
        }
        // Drain and settle the oldest coded buffer before `encode*` when the pool is full so
        // `acquire_coded` never maps or reuses a buffer the waiter thread still watches.
        if self.session.as_ref().is_some_and(Session::coded_pool_full)
            && self.settle_oldest_pending(true)?
        {
            self.session
                .as_mut()
                .expect("opened above")
                .finish_pending_to_ready()?;
        }
        let session = self.session.as_mut().expect("opened above");
        if let Some(wire_index) = self.wire_index.take() {
            self.wire_offset = i64::from(wire_index) - session.next_wire();
        }
        if self.blends {
            let pq = matches!(self.codec, CodecParams::Hevc { colour, .. } if colour == COLOUR_BT2020_PQ);
            let handed = hand_pointer(session, &mut self.cursor, frame.cursor.as_ref(), pq);
            if let Err(e) = handed {
                tracing::warn!(error = %format!("{e:#}"), "VAAPI pointer upload failed");
                self.blends = false;
            }
        }
        let source_hold = match &frame.payload {
            FramePayload::Cpu(_) => {
                let staged = self.ingest.stage(frame, Target::AsCaptured)?;
                let fourcc = packed_rgb(staged.fmt)?;
                session.submit_packed(
                    staged.bytes,
                    fourcc,
                    frame.width,
                    frame.height,
                    staged.row,
                )?;
                None
            }
            // The hold matters only when the import itself is the encode source: a
            // VPP conversion has already read the dmabuf by the time it returns.
            FramePayload::Dmabuf(d) => {
                if submit_captured_dmabuf(session, frame, d)? {
                    d.hold.clone()
                } else {
                    None
                }
            }
            FramePayload::Cuda(_) => bail!(
                "a CUDA frame reached the VAAPI encoder — that payload is NVENC-only; set \
                 PUNKTFUNK_ZEROCOPY=0 or don't pin PUNKTFUNK_ENCODER=vaapi-native on an NVIDIA host"
            ),
            FramePayload::Pixelless => {
                bail!("the VAAPI encoder needs pixels; got a pixel-less frame")
            }
        };
        self.blends &= !session.pointer_failed();
        // The link loses packets: the newest picture the client confirmed, as an anchor. On a
        // long path the confirmations name only newer ones, and the kept pin is the one still
        // held. None resident keeps the chain.
        let confirmed = self
            .reference_floor
            .filter(|_| self.anchor.is_none())
            .and_then(|acked| {
                let refs: Vec<(usize, i64)> = session
                    .slots()
                    .into_iter()
                    .map(|(slot, wire)| (slot, wire + self.wire_offset))
                    .collect();
                rfi::pick_acked(&refs, &acked)
                    .or_else(|| self.kept.confirmed_pin(&refs))
                    .map(|(slot, _)| slot)
            });
        let pending = Pending {
            idr: self.force_kf,
            anchor: self.anchor.is_some(),
            acked: confirmed.is_some(),
            loss: false,
        };
        let rows = session.wave_rows();
        let policy = recovery_policy(rows, session.next_wire(), &self.params, self.waves);
        let plan = rfi::plan_frame(self.recovery, pending, &policy);
        let slot = self.anchor.or(confirmed);
        // An owed IDR outranks a recovery anchor, as on NVENC and Vulkan.
        match (slot.filter(|_| plan.refs != FrameRef::Idr), plan.wave) {
            (Some(slot), _) => session.encode_anchored(slot)?,
            (None, Some(w)) => {
                let rows = rows.context("a wave on a driver that refreshes no rows")?;
                let (first_row, rows) = w.stripe(rows);
                let stripe = Stripe {
                    first_row: first_row as u16,
                    rows: rows as u16,
                };
                // A spoiled close still leans on the lost frame: never an anchor.
                session.encode_wave(stripe, plan.dirty)?
            }
            (None, None) => session.encode(plan.refs == FrameRef::Idr)?,
        }
        if plan.refs == FrameRef::Idr {
            self.distrusted = None;
        }
        // The picture is in: spend the plan. A failed encode above leaves the anchor, the
        // owed IDR and the wave as they were, and the retry plans the same frame.
        self.anchor = None;
        self.force_kf = false;
        self.recovery = plan.next;
        let offset = self.wire_offset;
        let held: Vec<i64> = session
            .slots()
            .into_iter()
            .map(|(_, w)| w + offset)
            .collect();
        let wire = session.next_wire() - 1 + offset;
        self.kept
            .step(wire, !plan.dirty, self.confirmed.as_ref(), |w| {
                held.contains(&w)
            });
        session.keep([self.kept.pin, self.kept.candidate].map(|w| w.map(|w| w - offset)));
        self.meta.push_back(PendingMeta {
            pts_ns: frame.pts_ns,
            mark: plan.mark,
            source_hold,
            armed: false,
        });
        if self.pipelined
            && let Some(coded) = self
                .session
                .as_ref()
                .and_then(Session::newest_pending_coded)
            && self.arm_coded(coded)
            && let Some(m) = self.meta.back_mut()
        {
            m.armed = true;
        }
        Ok(())
    }

    /// The session numbers pictures from zero; the host's index is that plus an
    /// offset, re-learnt on every submit so a rebuild cannot desync the two.
    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        self.wire_index = Some(wire_index);
        self.submit(frame)
    }

    fn caps(&self) -> EncoderCaps {
        EncoderCaps {
            supports_rfi: self.params.slots > 1,
            downscales_input: true,
            crops_input: true,
            blends_cursor: self.blends,
            ..Default::default()
        }
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    fn set_hdr_meta(&mut self, meta: Option<pf_frame::HdrMeta>) {
        self.hdr = meta.map(|m| HdrStatic {
            display_primaries: m.display_primaries,
            white_point: m.white_point,
            max_display_mastering_luminance: m.max_display_mastering_luminance,
            min_display_mastering_luminance: m.min_display_mastering_luminance,
            max_cll: m.max_cll,
            max_fall: m.max_fall,
        });
        if let Some(s) = &mut self.session {
            s.set_hdr(self.hdr);
        }
    }

    /// The slot plan on the session's trusted slots, in the host's wire domain:
    /// taint what the loss touched, anchor the next picture on the newest older
    /// one. With none, or while distrusted, a wave answers. `false` when the session
    /// cannot wave either — the caller keyframes.
    fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
        if first < 0 || last < first {
            return false;
        }
        let Some(session) = &mut self.session else {
            return false;
        };
        let refs: Vec<(usize, i64)> = session
            .slots()
            .into_iter()
            .map(|(slot, wire)| (slot, wire + self.wire_offset))
            .collect();
        let plan = plan_slot_recovery(&refs, first, self.reference_floor.as_ref());
        session.distrust(plan.tainted);
        // A frame coded since the distrust decoded clean at the client: its chain is whole.
        if self
            .distrusted
            .zip(self.confirmed)
            .is_some_and(|(at, c)| c.last >= at)
        {
            self.distrusted = None;
        }
        self.anchor = plan
            .anchor
            .or_else(|| self.kept.confirmed_pin(&refs).filter(|&(_, w)| w < first))
            .map(|(slot, _)| slot)
            .filter(|_| self.distrusted.is_none());
        if self.anchor.is_some() {
            return true;
        }
        // A wave in flight sweeps away a loss before its start; one inside the sweep spoils
        // its close. The start is `index` pictures back: a skipped wire index only moves it
        // earlier, which spoils more, never less.
        let next_ts = session.next_wire() + self.wire_offset;
        let spoils = self
            .recovery
            .wave
            .is_some_and(|w| w.spoiled_by(Some(next_ts - i64::from(w.index)), next_ts, last));
        let policy = recovery_policy(
            session.wave_rows(),
            session.next_wire(),
            &self.params,
            self.waves,
        );
        if let Some(next) = self.recovery.lose(&policy, spoils) {
            tracing::debug!(
                first,
                last,
                mid_wave = self.recovery.wave.is_some(),
                cycle = ?policy.cycle,
                "vaapi-native RFI: no reference older than the loss — an intra refresh wave \
                 instead of an IDR"
            );
            self.recovery = next;
            return true;
        }
        tracing::debug!(
            first,
            last,
            slots = refs.len(),
            "vaapi-native RFI declined: the ring holds no reference older than the loss — \
             caller falls back to its (coalesced) keyframe path"
        );
        false
    }

    fn set_reference_floor(&mut self, acked: Option<crate::Acked>) {
        self.reference_floor = acked;
    }

    fn set_wave_heals(&mut self, heals: bool) {
        self.waves.enabled = heals && rfi::wave_enabled();
    }

    fn note_confirmed(&mut self, acked: Option<crate::Acked>) {
        self.confirmed = acked;
    }

    /// The slots stay predicted from, so no IDR comes unasked: the loop owns that.
    fn distrust_references(&mut self) {
        // A pending anchor names a slot that is no longer trusted.
        self.anchor = None;
        if let Some(s) = &self.session {
            self.distrusted = Some(s.next_wire() + self.wire_offset);
        }
    }

    /// The oldest finished picture. Sync mode waits the driver's surface out; `pipelined`
    /// probes it, so an encode still running yields `None` and the AU rides a tick behind
    /// instead of holding the loop.
    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        if let Some(au) = self.drained.pop_front() {
            return Ok(Some(au));
        }
        self.collect(!self.pipelined)
    }

    /// Probe instead of wait: under contention the AU rides a tick behind rather
    /// than holding the loop on the driver's surface. Refused on a driver that calls every
    /// picture unfinished: there an AU would come only once the coded buffers run out.
    fn set_pipelined(&mut self, on: bool) -> bool {
        let probes = |s: &Session| s.answers_a_probe();
        self.pipelined = on && self.session.as_ref().is_none_or(probes);
        self.pipelined
    }

    /// The coded-buffer waiter rings it once a pipelined picture's `vaSyncBuffer` completes.
    fn set_au_wake(&mut self, wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
        self.au_wake.set(wake);
    }

    /// Drop the session and what it owed; the next submit reopens it with an IDR.
    fn reset(&mut self) -> bool {
        self.drained.clear();
        self.drop_session();
        true
    }

    /// Retarget in place: the next picture is rate-controlled to `bps`.
    ///
    /// VA-API has no query for what the driver settled on — the rate goes out
    /// with every picture in `VAEncMiscParameterRateControl` and nothing comes
    /// back — so [`Encoder::applied_bitrate_bps`] reports what this session will
    /// ask for, and [`va_rate_bps`] is the one clamp it can know about.
    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        let bps = va_rate_bps(bps);
        self.params.bitrate_bps = bps;
        if let Some(s) = &mut self.session {
            s.set_bitrate(bps);
        }
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        Some(u64::from(self.params.bitrate_bps))
    }

    fn set_input_crop(&mut self, rect: [u32; 4]) -> Result<()> {
        let [_, _, w, h] = rect;
        ensure!(
            w >= self.params.width && h >= self.params.height,
            "vaapi: a {w}x{h} crop would upscale into the {}x{} session",
            self.params.width,
            self.params.height
        );
        self.crop = Some(rect);
        if let Some(session) = self.session.as_mut() {
            session.set_source_crop(self.crop);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

impl Drop for NativeVaapiEncoder {
    fn drop(&mut self) {
        // Joined first: the waiter holds a non-owning `VaDisplay` + `vaSyncBuffer` pointer
        // into `self.session`.
        drop(self.done_waiter.take());
    }
}

/// Whether an `out`-sized session takes `crop` (`x, y, width, height`) of a `frame`, or all of
/// it: never enlarged. A crop's shape is the host's plan, which rounds to even sizes and has a
/// least height. A whole frame of another shape is a capture this session wasn't opened for.
fn source_fits(frame: (u32, u32), crop: Option<[u32; 4]>, out: (u32, u32)) -> bool {
    let [x, y, w, h] = crop.unwrap_or([0, 0, frame.0, frame.1]).map(u64::from);
    let (ew, eh) = (u64::from(out.0), u64::from(out.1));
    x + w <= u64::from(frame.0)
        && y + h <= u64::from(frame.1)
        && w >= ew
        && h >= eh
        && (crop.is_some() || (w * eh).abs_diff(h * ew) < 2 * w.max(h))
}

/// The rate a VA-API session can actually ask for.
///
/// `VAEncMiscParameterRateControl::bits_per_second` is a `u32`, so a higher ask
/// is truncated. Reported as applied rather than swallowed: the caller reads the
/// truncation as a short apply and stops promising the client a rate no VA-API
/// driver can be told about.
fn va_rate_bps(asked_bps: u64) -> u32 {
    u32::try_from(asked_bps).unwrap_or_else(|_| {
        tracing::warn!(
            asked_bps,
            applied_bps = u32::MAX,
            "VA-API rate control carries a 32-bit rate — the ask is truncated"
        );
        u32::MAX
    })
}

/// The packed-RGB fourcc a CPU frame staged in its own order ([`CpuIngest`]) uploads
/// as. `Bgrx` uploads as `BGRA`: same bytes, and iHD allocates no `BGRX`.
fn packed_rgb(staged: PixelFormat) -> Result<u32> {
    Ok(match staged {
        PixelFormat::Bgrx | PixelFormat::Bgra => vpp::VA_FOURCC_BGRA,
        PixelFormat::Rgbx | PixelFormat::Rgba => vpp::VA_FOURCC_RGBA,
        PixelFormat::X2Rgb10 => vpp::VA_FOURCC_X2R10G10B10,
        PixelFormat::X2Bgr10 => vpp::VA_FOURCC_X2B10G10R10,
        other => bail!("no native VAAPI ingest for CPU {other:?} frames"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::vk_util::box_node;

    /// Slices the hardware tests ask for: `PF_WAVE_SLICES`, else 8, so every recovery test
    /// runs with a cut picture.
    fn test_slices() -> u32 {
        std::env::var("PF_WAVE_SLICES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8)
    }

    /// A blocking take returns what the waiter posts, and errors once its limit passes with
    /// nothing posted.
    #[test]
    fn a_blocking_take_gives_up_at_its_limit() {
        use std::time::Duration;
        let inbox = DoneInbox::default();
        assert_eq!(take_done(&inbox, 7, false, Duration::ZERO).unwrap(), None);
        assert!(take_done(&inbox, 7, true, Duration::from_millis(20)).is_err());
        let poster = std::sync::Arc::clone(&inbox);
        let post = std::thread::spawn(move || {
            poster.0.lock().unwrap().push((7, 0));
            poster.1.notify_all();
        });
        assert_eq!(
            take_done(&inbox, 7, true, Duration::from_secs(5)).unwrap(),
            Some(0)
        );
        post.join().unwrap();
    }

    /// A loss with no reference starts a wave only on a driver that refreshes rows. Elsewhere
    /// the encoder declines it, which is the caller's cue for an IDR.
    #[test]
    fn a_driver_that_refreshes_no_rows_runs_no_wave() {
        let params = SessionParams {
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            bitrate_bps: 20_000_000,
            slots: SLOTS,
            max_num_reorder_frames: 0,
            initial_qp: 26,
            vbv_frames: 1.0,
            full_range: true,
            slices: 1,
        };
        let waves = WaveKnobs {
            enabled: true,
            pinned: None,
        };
        let lose = |rows, next_wire, waves| {
            Recovery::default().lose(&recovery_policy(rows, next_wire, &params, waves), false)
        };
        assert!(lose(Some(34), 9, waves).is_some_and(|r| r.wave.is_some()));
        assert_eq!(lose(None, 9, waves), None);
        assert_eq!(lose(Some(34), 0, waves), None, "before the first picture");
        let off = WaveKnobs {
            enabled: false,
            ..waves
        };
        assert_eq!(lose(Some(34), 9, off), None);
    }

    /// Every crop and size the host plans for a client's view fits, the shapes that miss by a
    /// rounding or by the least height included. An enlarged crop, one outside the frame and a
    /// whole frame of another shape don't.
    #[test]
    fn every_planned_crop_fits() {
        use punktfunk_core::video_fit::{Reframe, VideoFit};
        for head in [(2560, 1440), (1920, 1080), (5120, 1440), (1080, 1920)] {
            for view in [(960, 542), (640, 362), (640, 360), (1280, 800), (500, 1600)] {
                for fit in [VideoFit::Fit, VideoFit::Crop, VideoFit::Stretch] {
                    let r = Reframe::plan(fit, head, view);
                    assert!(source_fits(head, Some(r.crop), r.out), "{fit:?} {r:?}");
                }
            }
        }
        let (head, whole) = ((1920, 1080), [0, 0, 1920, 1080]);
        assert!(source_fits(head, None, (1280, 720)));
        assert!(!source_fits(head, None, (1280, 800)));
        assert!(!source_fits(head, Some(whole), (2560, 1440)));
        assert!(!source_fits(head, Some([2, 0, 1920, 1080]), (1280, 720)));
    }

    /// A probe that could not ask leaves the cache empty, so the next caller asks again. An
    /// answer stays.
    #[test]
    fn a_probe_that_could_not_ask_is_not_remembered() {
        let cache = std::sync::Mutex::new(std::collections::HashMap::new());
        assert_eq!(cached_answer(&cache, 1, || None), None);
        assert_eq!(cached_answer(&cache, 1, || Some(7)), Some(7));
        assert_eq!(cached_answer(&cache, 1, || None), Some(7));
        assert_eq!(cached_answer(&cache, 2, || Some(8)), Some(8));
    }

    /// A probe read back as painted passes; one cell off its level by more than the slack
    /// names that cell.
    #[test]
    fn the_probe_check_finds_a_cell_off_its_level() {
        let pitch = PROBE_DIM as usize + 64;
        let mut luma = vec![0u8; pitch * PROBE_DIM as usize];
        for y in 0..PROBE_DIM {
            for x in 0..PROBE_DIM {
                luma[y as usize * pitch + x as usize] = probe_level(x, y);
            }
        }
        assert_eq!(first_off_level(&luma, pitch), None);
        luma[48 * pitch + 80] = probe_level(80, 48) + PROBE_SLACK;
        assert_eq!(first_off_level(&luma, pitch), None, "within the slack");
        luma[48 * pitch + 80] = probe_level(80, 48) + PROBE_SLACK + 1;
        let want = probe_level(80, 48);
        assert_eq!(
            first_off_level(&luma, pitch),
            Some(OffLevel {
                x: 80,
                y: 48,
                got: want + PROBE_SLACK + 1,
                want
            })
        );
    }

    /// Every row of cells holds every level, and gray packs the same in each 10-bit order.
    #[test]
    fn the_probe_paints_every_level_in_each_fourcc() {
        let mut seen: Vec<u8> = (0..PROBE_DIM / PROBE_CELL)
            .map(|cx| probe_level(cx * PROBE_CELL, 0))
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, PROBE_LEVELS);
        assert_eq!(probe_gray(PixelFormat::Bgrx, 96), Some([96, 96, 96, 0xff]));
        let ten = u32::from_le_bytes(probe_gray(PixelFormat::X2Rgb10, 255).unwrap());
        assert_eq!(ten, 0xffff_ffff);
        assert_eq!(
            probe_gray(PixelFormat::X2Bgr10, 160),
            probe_gray(PixelFormat::X2Rgb10, 160)
        );
        assert_eq!(probe_gray(PixelFormat::Nv12, 96), None);
    }

    /// Each packed-RGB capture candidate of this box's render node through the full proof,
    /// with refusals logged. Ignored: needs a VAAPI device; run with `--nocapture`.
    #[test]
    #[ignore = "needs a VAAPI device"]
    fn capture_candidates_prove_on_this_device() {
        let _ = tracing_subscriber::fmt()
            .with_test_writer()
            .with_env_filter("pf_encode=info")
            .try_init();
        for fourcc in [vpp::DRM_FORMAT_XRGB8888, vpp::DRM_FORMAT_ARGB8888] {
            let candidates = capture_candidates(&box_node(), fourcc);
            let accepted = vaapi_capture_modifiers(&box_node(), fourcc, &candidates);
            println!("{fourcc:#010x}: candidates {candidates:#x?} accepted {accepted:#x?}");
            assert!(accepted.iter().all(|m| candidates.contains(m)));
        }
    }

    /// The read-back catches a wrong read on real hardware: a probe painted in the first tiled
    /// candidate, imported as the last, must leave a cell off its level. Ignored: needs a VAAPI
    /// device with two tiled candidates.
    #[test]
    #[ignore = "needs a VAAPI device"]
    fn the_read_back_catches_a_layout_read_as_another() {
        let fourcc = vpp::DRM_FORMAT_XRGB8888;
        let tiled: Vec<u64> = capture_candidates(&box_node(), fourcc)
            .into_iter()
            .filter(|&m| m != 0)
            .collect();
        let (Some(&painted), Some(&declared)) = (tiled.first(), tiled.last()) else {
            panic!("no tiled candidate on this device");
        };
        assert_ne!(painted, declared, "needs two tiled candidates");
        let node = box_node();
        let bo = alloc_probe_bo(&node, fourcc, painted).expect("allocate the probe");
        assert!(paint_probe(&bo, fourcc).expect("paint the probe"));
        let plane = [ExportedPlane {
            fd: bo.fd.as_raw_fd(),
            offset: bo.offset,
            stride: bo.stride,
        }];
        assert_eq!(
            probe_read_back(&node, fourcc, painted, &plane).unwrap(),
            None
        );
        let wrong = probe_read_back(&node, fourcc, declared, &plane).unwrap();
        println!("{painted:#x} read as {declared:#x}: {wrong:?}");
        assert!(wrong.is_some(), "a layout read as another passed");
    }

    /// 24-bit CPU frames become 32-bit with an opaque alpha; 32-bit ones upload
    /// as they are.
    #[test]
    fn packed_rgb_repacks_24_bit_only() {
        let frame = |format, width, bytes: &[u8]| CapturedFrame {
            width,
            height: 1,
            pts_ns: 0,
            format,
            payload: FramePayload::Cpu(bytes.to_vec()),
            cursor: None,
            provenance: Default::default(),
        };
        let mut ingest = CpuIngest::default();
        let bgr = frame(PixelFormat::Bgr, 2, &[1, 2, 3, 4, 5, 6]);
        let out = ingest.stage(&bgr, Target::AsCaptured).unwrap();
        assert_eq!(packed_rgb(out.fmt).unwrap(), vpp::VA_FOURCC_BGRA);
        assert_eq!(out.bytes, &[1, 2, 3, 255, 4, 5, 6, 255]);
        let bgrx = frame(PixelFormat::Bgrx, 2, &[9; 8]);
        let out = ingest.stage(&bgrx, Target::AsCaptured).unwrap();
        assert_eq!(packed_rgb(out.fmt).unwrap(), vpp::VA_FOURCC_BGRA);
        let FramePayload::Cpu(payload) = &bgrx.payload else {
            unreachable!()
        };
        assert_eq!(out.bytes.as_ptr(), payload.as_ptr(), "no copy");
        assert!(packed_rgb(PixelFormat::Nv12).is_err());
    }

    /// The rate control buffer is 32 bits wide, so an ask past it is truncated
    /// and reported as truncated — never echoed back as if the driver took it.
    #[test]
    fn a_rate_past_the_buffers_width_is_reported_truncated() {
        assert_eq!(va_rate_bps(2_000_000), 2_000_000);
        assert_eq!(va_rate_bps(u64::from(u32::MAX)), u32::MAX);
        assert_eq!(va_rate_bps(u64::from(u32::MAX) + 1), u32::MAX);
        assert_eq!(va_rate_bps(u64::MAX), u32::MAX);
    }

    /// The trait contract on real silicon: an IDR first, P after, a loss answered
    /// by a recovery anchor and not an IDR, and a bitrate step accepted in place.
    ///
    /// `cargo test -p pf-encode native_vaapi_smoke -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_smoke() {
        let (w, h) = (320u32, 240u32);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            Codec::H264,
            w,
            h,
            60,
            4_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        assert!(enc.caps().supports_rfi);
        let frame = |i: u32| {
            let mut buf = vec![0u8; (w * h * 4) as usize];
            for px in buf.chunks_exact_mut(4) {
                px.copy_from_slice(&[(i * 8) as u8, 0x40, 0xC0, 0xFF]);
            }
            CapturedFrame {
                provenance: Default::default(),
                width: w,
                height: h,
                pts_ns: u64::from(i) * 16_666_666,
                format: PixelFormat::Bgrx,
                payload: FramePayload::Cpu(buf),
                cursor: None,
            }
        };
        let mut aus = Vec::new();
        for i in 0..10 {
            enc.submit_indexed(&frame(i), 100 + i).expect("submit");
            aus.push(enc.poll().expect("poll").expect("an AU per submit"));
        }
        assert!(aus[0].keyframe);
        assert!(aus[1..]
            .iter()
            .all(|au| !au.keyframe && !au.recovery_anchor));
        // Wire 108 and 109 were lost; the anchor must be 107.
        assert!(
            enc.invalidate_ref_frames(108, 109),
            "a slot older than the loss survives"
        );
        assert!(enc.reconfigure_bitrate(2_000_000));
        assert_eq!(enc.applied_bitrate_bps(), Some(2_000_000));
        enc.submit_indexed(&frame(10), 110).expect("submit");
        let recovery = enc.poll().expect("poll").expect("an AU");
        assert!(recovery.recovery_anchor && !recovery.keyframe);
        // Everything is tainted: no anchor, so a wave answers instead of the IDR.
        assert!(enc.invalidate_ref_frames(100, 110));
        assert!(
            enc.recovery.wave.is_some(),
            "the wave starts where the IDR used to"
        );
        assert!(enc.reset());
        enc.submit(&frame(11)).expect("submit after reset");
        assert!(
            enc.poll().unwrap().unwrap().keyframe,
            "a rebuild starts with an IDR"
        );
    }
    /// A planned reopen on real silicon: the pictures in flight come out first and in
    /// order, the new session opens on an IDR and counts from zero, and none is lost.
    ///
    /// `cargo test -p pf-encode native_vaapi_planned_reopen -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_planned_reopen() {
        let (w, h) = (320u32, 240u32);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            Codec::H264,
            w,
            h,
            60,
            4_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        assert_eq!(
            enc.rate_unspent.map(|u| u.due_bits()),
            crate::vcn_firmware::unspent_due_bits(&box_node()),
            "the session counts to its own card's threshold"
        );
        for i in 0..2u32 {
            enc.submit_indexed(&scroll_frame(w, h, i), 100 + i)
                .expect("submit");
        }
        let mut due = Unspent::new(true);
        while !due.due() {
            due.note(1 << 24, 0);
        }
        enc.rate_unspent = Some(due);
        enc.submit_indexed(&scroll_frame(w, h, 2), 102)
            .expect("submit");
        assert_eq!(enc.wire_offset, 102, "the new session counts from zero");
        assert!(!enc.rate_unspent.is_some_and(|u| u.due()));
        let mut keys = Vec::new();
        while let Some(au) = enc.poll().expect("poll") {
            keys.push(au.keyframe);
        }
        assert_eq!(keys, [true, false, true]);
    }

    /// Pipelined coded buffers ring the AU wake on real silicon, rings alone drain every AU
    /// still in flight, sync submits never ring, full-pool back-to-back submits settle safely,
    /// and dropping with armed buffers joins the waiter first.
    ///
    /// `cargo test -p pf-encode native_vaapi_pipelined_rings_the_au_wake -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_pipelined_rings_the_au_wake() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        const FRAMES: u32 = 240;
        const W: u32 = 1920;
        const H: u32 = 1080;
        fn drain(enc: &mut NativeVaapiEncoder) -> u32 {
            let mut aus = 0;
            while enc.poll().expect("poll").is_some() {
                aus += 1;
            }
            aus
        }

        let period = Duration::from_secs(1) / 120;
        let frame = |i: u32| scroll_frame(W, H, i);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            Codec::H265,
            W,
            H,
            120,
            20_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        let (ring, rung) = mpsc::channel();
        enc.set_au_wake(Some(std::sync::Arc::new(move || {
            let _ = ring.send(());
        })));

        for i in 0..3 {
            enc.submit_indexed(&frame(i), i).expect("sync submit");
            assert_eq!(drain(&mut enc), 1, "sync: the AU follows its submit");
        }
        assert!(rung.try_recv().is_err(), "a sync submit rang the wake");

        assert!(enc.set_pipelined(true), "pipelined retrieve refused");
        let (mut aus, mut rings, mut by_ring) = (0u32, 0u32, 0u32);
        for i in 3..3 + FRAMES {
            let next = frame(i);
            let tick = Instant::now();
            enc.submit_indexed(&next, i).expect("pipelined submit");
            aus += drain(&mut enc);
            while rung
                .recv_timeout(period.saturating_sub(tick.elapsed()))
                .is_ok()
            {
                rings += 1;
                let got = drain(&mut enc);
                by_ring += got;
                aus += got;
            }
        }
        while aus < FRAMES {
            rung.recv_timeout(Duration::from_secs(2))
                .expect("a ring for an AU still on the GPU");
            rings += 1;
            let got = drain(&mut enc);
            by_ring += got;
            aus += got;
        }
        println!(
            "vaapi pipelined wake: {FRAMES} AUs, {rings} rings, {by_ring} AUs taken on a ring"
        );
        assert_eq!(aus, FRAMES, "one AU per pipelined frame");
        assert!(rings <= FRAMES, "{rings} rings for {FRAMES} submits");
        assert!(
            enc.done_waiter.is_some(),
            "expected audited driver to spawn coded-buffer waiter"
        );

        // Five back-to-back submits exceed CODED_BUFS=4 and exercise full-pool pre-eviction settle.
        for i in 3 + FRAMES..8 + FRAMES {
            enc.submit_indexed(&frame(i), i).expect("full-pool submit");
        }
        let mut burst = 0;
        while burst < 5 {
            burst += drain(&mut enc);
            if burst < 5 {
                rung.recv_timeout(Duration::from_secs(2))
                    .expect("a ring for a burst AU still on the GPU");
            }
        }
        assert_eq!(burst, 5, "all five back-to-back submits returned");

        // Back to sync: nothing arms a buffer, so nothing rings.
        assert!(!enc.set_pipelined(false));
        std::thread::sleep(Duration::from_millis(100));
        while rung.try_recv().is_ok() {}
        for i in 8 + FRAMES..11 + FRAMES {
            enc.submit_indexed(&frame(i), i).expect("sync submit");
            assert_eq!(drain(&mut enc), 1, "sync: the AU follows its submit");
        }
        assert!(
            rung.recv_timeout(Duration::from_millis(100)).is_err(),
            "a sync submit rang the wake"
        );

        assert!(enc.set_pipelined(true));
        for i in 11 + FRAMES..13 + FRAMES {
            enc.submit_indexed(&frame(i), i).expect("pipelined submit");
        }
        drop(enc);
    }

    /// BGRX frame `i` of `smoke_pattern::scroll_pattern`: rows band by luma and move `i`
    /// frames' worth (down by default), so the encoder must reach for rows above to predict it.
    fn scroll_frame(w: u32, h: u32, i: u32) -> CapturedFrame {
        let buf = crate::smoke_pattern::scroll_pattern(w as usize, h as usize, i as usize);
        CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: u64::from(i) * 16_666_666,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(buf),
            cursor: None,
        }
    }

    /// A client whose decoder keeps one reference gets a stream that states one and never names
    /// an older picture; the usual stream is written beside it.
    #[test]
    #[ignore = "needs an Intel or AMD GPU with VAAPI encode"]
    fn native_vaapi_reference_count() {
        let (w, h) = (1920, 1080);
        for codec in [Codec::H264, Codec::H265] {
            for single in [false, true] {
                let mut enc = NativeVaapiEncoder::open(
                    &box_node(),
                    codec,
                    w,
                    h,
                    60,
                    20_000_000,
                    8,
                    ChromaFormat::Yuv420,
                    false,
                    false,
                    false,
                    1,
                    single,
                    &Knobs::from_env(),
                )
                .expect("open");
                let count = crate::smoke_pattern::reference_count_stream;
                count(&mut enc, "vaapi", codec, single, |i| {
                    scroll_frame(w, h, i as u32)
                });
            }
        }
    }

    /// The wave replaces the IDR: an RFI with every reference tainted starts one; its start
    /// and close AU carry the mark, nothing in between does, no IDR follows frame 0, and a
    /// later loss of the plain P after the wave re-anchors on the close (a fully swept
    /// picture is trusted). `PF_WAVE_DUMP=<dir>` writes the full stream and the client's
    /// view with the pre-wave P frames lost: decoded side by side, the close must match
    /// the full decode. A driver that refreshes no rows declines the wave.
    ///
    /// `cargo test -p pf-encode native_vaapi_wave -- --ignored --nocapture`
    fn run_wave_smoke(codec: Codec, ext: &str) {
        let (w, h) = (256u32, 256u32);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            codec,
            w,
            h,
            60,
            4_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        const WAVE_START: usize = 3;
        // `PF_WAVE_SPOIL=1`: two frames into the wave a frame inside its sweep is lost, so
        // it closes unmarked and the wave queued behind it carries the start and close.
        let restart = std::env::var("PF_WAVE_SPOIL").is_ok_and(|v| v == "1");
        let mut start2 = WAVE_START;
        let mut aus = Vec::new();
        let mut cycle = 0usize;
        let mut i = 0usize;
        loop {
            if i == WAVE_START {
                let session = enc.session.as_ref().expect("a session");
                let (rows, low_power) = (session.wave_rows(), session.low_power());
                eprintln!("run_wave_smoke: rows {rows:?}, low_power={low_power}");
                let waves = enc.invalidate_ref_frames(0, WAVE_START as i64 - 1);
                assert_eq!(
                    waves,
                    rows.is_some(),
                    "a wave where the driver refreshes rows"
                );
                if !waves {
                    return;
                }
                let w = enc.recovery.wave.expect("the wave is armed");
                assert_eq!(w.index, 0);
                cycle = w.cycle as usize;
                if restart {
                    start2 = WAVE_START + cycle;
                }
            }
            if restart && i == WAVE_START + 2 {
                let lost = (i - 1) as i64;
                assert!(
                    enc.invalidate_ref_frames(lost, lost),
                    "a loss inside the sweep"
                );
                assert!(
                    enc.recovery.spoiled && enc.recovery.queued,
                    "spoiled, one queued"
                );
                assert_eq!(
                    enc.recovery.wave.map(|w| w.index),
                    Some(2),
                    "the sweep runs on"
                );
            }
            let after_wave = start2 + cycle; // the plain P after the close
            let anchor_p = after_wave + 1;
            if cycle > 0 && i == anchor_p {
                assert!(
                    enc.invalidate_ref_frames(after_wave as i64, after_wave as i64),
                    "the wave close is a trusted anchor"
                );
            }
            enc.submit_indexed(&scroll_frame(w, h, i as u32), i as u32)
                .expect("submit");
            aus.push(enc.poll().expect("poll").expect("an AU per submit"));
            if cycle > 0 && i == anchor_p {
                break;
            }
            i += 1;
        }
        let close = start2 + cycle - 1;
        let after_wave = close + 1;
        let anchor_p = after_wave + 1;
        assert!(enc.recovery.wave.is_none(), "the wave closed");
        assert!(aus[0].keyframe, "frame 0 is the IDR");
        for (i, au) in aus.iter().enumerate().skip(1) {
            assert!(!au.data.is_empty(), "AU {i} empty");
            assert!(
                !au.keyframe,
                "AU {i}: no IDR after frame 0 — the wave replaced it"
            );
            let start = i == WAVE_START || i == start2;
            assert_eq!(
                au.recovery_point,
                start || i == close,
                "AU {i}: recovery_point marks every start and the close"
            );
            assert_eq!(au.recovery_close, i == close, "AU {i}: the close bit");
            assert_eq!(
                au.recovery_anchor,
                i == anchor_p,
                "AU {i}: the only anchor P answers the post-wave loss"
            );
        }
        if let Ok(dir) = std::env::var("PF_WAVE_DUMP") {
            let full: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
            let p = format!("{dir}/vaenc-wave-smoke.{ext}");
            std::fs::write(&p, &full).unwrap_or_else(|e| panic!("write {p}: {e}"));
            // The client's view: the pre-wave P frames lost, and the restart's frame too.
            let dropped: Vec<u8> = aus
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    *i == 0 || (*i >= WAVE_START && !(restart && *i == WAVE_START + 1))
                })
                .flat_map(|(_, a)| a.data.iter().copied())
                .collect();
            let p2 = format!("{dir}/vaenc-wave-smoke-dropped.{ext}");
            std::fs::write(&p2, &dropped).unwrap_or_else(|e| panic!("write {p2}: {e}"));
            eprintln!(
                "run_wave_smoke: wrote {p} ({} bytes, {} AUs) and {p2} (frames 1..{} dropped; \
                 the close at {close} must decode identical to the full stream)",
                full.len(),
                aus.len(),
                WAVE_START,
            );
        }
    }

    /// The anchor soak ([`crate::smoke_pattern::Soak`], its `PF_WAVE_*` knobs). With
    /// `PF_WAVE_CONFIRM` and a `PF_WAVE_LAG` past the slot ring, every ask anchors on the kept
    /// picture instead of starting a wave.
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_anchor_soak() {
        let soak = crate::smoke_pattern::Soak::from_env();
        let (w, h) = (soak.w, soak.h);
        let bps = soak.mbps * 1_000_000;
        let knobs = Knobs::from_env();
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            soak.codec,
            w,
            h,
            soak.fps,
            bps,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &knobs,
        )
        .expect("open");
        soak.run("vaapi", &mut enc, |i| scroll_frame(w, h, i as u32));
    }

    /// The pictures ffmpeg decodes from `stream`, as 4:2:0 planes back to back, and what it
    /// logged on the way.
    fn decode_all(stream: &[u8], name: &str, demuxer: &str) -> (Vec<u8>, String) {
        let path = std::env::temp_dir().join(format!("{name}-{}.{demuxer}", std::process::id()));
        std::fs::write(&path, stream).expect("write the stream");
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", demuxer, "-i"])
            .arg(&path)
            .args(["-fps_mode", "passthrough", "-f", "rawvideo"])
            .args(["-pix_fmt", "yuv420p", "-"])
            .output()
            .expect("run ffmpeg");
        let _ = std::fs::remove_file(&path);
        assert!(out.status.success(), "{name}");
        (out.stdout, String::from_utf8_lossy(&out.stderr).into())
    }

    /// The PSNR of each band of 16 rows in a decoded picture's `luma`, against the BT.709
    /// studio luma of [`scroll_frame`] `i`.
    fn bands_db(luma: &[u8], w: u32, h: u32, i: u32) -> Vec<f64> {
        let bgrx = crate::smoke_pattern::scroll_pattern(w as usize, h as usize, i as usize);
        let band = w as usize * 16;
        luma.chunks(band)
            .zip(bgrx.chunks(band * 4))
            .map(|(got, sent)| {
                let err: f64 = got
                    .iter()
                    .zip(sent.chunks_exact(4))
                    .map(|(&y, px)| {
                        let [b, g, r] = [px[0], px[1], px[2]].map(f64::from);
                        let want = 16.0 + (0.0722 * b + 0.7152 * g + 0.2126 * r) * 219.0 / 255.0;
                        (f64::from(y) - want).powi(2)
                    })
                    .sum();
                10.0 * (255.0 * 255.0 / (err / got.len() as f64).max(1e-6)).log10()
            })
            .collect()
    }

    /// The worst of [`bands_db`].
    fn worst_band_db(luma: &[u8], w: u32, h: u32, i: u32) -> f64 {
        let bands = bands_db(luma, w, h, i);
        bands.into_iter().fold(f64::INFINITY, f64::min)
    }

    /// A `side`² pointer of four gray cells: light, clear, half light, dark.
    fn gray_cells(serial: u64, side: usize, at: (i32, i32)) -> CursorOverlay {
        let cells = [[224, 255], [224, 0], [224, 128], [32, 255]];
        let half = side / 2;
        let rgba = (0..side * side)
            .flat_map(|i| {
                let [v, a] = cells[i % side / half + i / side / half * 2];
                [v, v, v, a]
            })
            .collect();
        CursorOverlay {
            x: at.0,
            y: at.1,
            w: side as u32,
            h: side as u32,
            rgba: std::sync::Arc::new(rgba),
            serial,
            hot_x: 0,
            hot_y: 0,
            visible: true,
        }
    }

    /// The first luma of a `w`-wide decoded picture off a gray `base` with `cursor` over it,
    /// 6 pixels around an outline or a cell line left out: `(x, y, got, want)`.
    fn off_pointer(
        luma: &[u8],
        w: usize,
        base: u8,
        cursor: Option<&CursorOverlay>,
        pq: bool,
    ) -> Option<(usize, usize, u8, u8)> {
        let bitmap = cursor.map(|c| (c, if pq { c.pq_rgba() } else { c.rgba.clone() }));
        let want = |x: i32, y: i32| {
            let under = f64::from(base);
            let over = bitmap.as_ref().and_then(|(c, rgba)| {
                let (px, py) = (x - c.x, y - c.y);
                let inside = (0..c.w as i32).contains(&px) && (0..c.h as i32).contains(&py);
                inside.then(|| &rgba[(py as usize * c.w as usize + px as usize) * 4..][..4])
            });
            let level = over.map_or(under, |p| {
                under + (f64::from(p[0]) - under) * f64::from(p[3]) / 255.0
            });
            (16.0 + level * 219.0 / 255.0).round() as u8
        };
        luma.iter().enumerate().step_by(3).find_map(|(i, &got)| {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            let level = want(x, y);
            let flat = [(-6, -6), (6, -6), (-6, 6), (6, 6)]
                .iter()
                .all(|(dx, dy)| want(x + dx, y + dy) == level);
            (flat && got.abs_diff(level) > 8).then_some((i % w, i / w, got, level))
        })
    }

    /// A solid gray frame at the depth of the session's capture.
    fn gray_frame(w: u32, h: u32, base: u8, ten_bit: bool, i: usize) -> CapturedFrame {
        let format = if ten_bit {
            PixelFormat::X2Rgb10
        } else {
            PixelFormat::Bgrx
        };
        let px = probe_gray(format, base).expect("a gray");
        CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: i as u64 * 16_666_666,
            format,
            payload: FramePayload::Cpu(px.repeat((w * h) as usize)),
            cursor: None,
        }
    }

    /// The stream carries the pointer: moved, cut at an edge, a new bitmap of another size, and
    /// none, in H.264 and in HEVC at both depths and in PQ.
    #[test]
    #[ignore = "needs a real VAAPI device and ffmpeg"]
    fn a_pointer_decodes_where_it_lies() {
        let (w, h, base) = (640u32, 352u32, 96u8);
        let cells = |serial, side, at| Some(gray_cells(serial, side, at));
        let steps = [
            None,
            cells(1, 64, (101, 61)),
            cells(1, 64, (-17, 30)),
            cells(2, 128, (301, 101)),
            None,
            cells(1, 64, (w as i32 - 40, h as i32 - 40)),
        ];
        for (codec, demuxer, depth, hdr) in [
            (Codec::H264, "h264", 8, false),
            (Codec::H265, "hevc", 8, false),
            (Codec::H265, "hevc", 10, false),
            (Codec::H265, "hevc", 10, true),
        ] {
            let name = format!("{codec:?} {depth} bit hdr={hdr}");
            let asked = std::time::Instant::now();
            let blends = blends_pointer(&box_node(), depth == 10, hdr);
            println!("{name}: {blends:?} answered in {:?}", asked.elapsed());
            if blends != Some(true) {
                continue;
            }
            let mut enc = NativeVaapiEncoder::open(
                &box_node(),
                codec,
                w,
                h,
                60,
                30_000_000,
                depth,
                ChromaFormat::Yuv420,
                hdr,
                false,
                true,
                test_slices(),
                false,
                &Knobs::from_env(),
            )
            .expect("open");
            let mut stream = Vec::new();
            for (i, cursor) in steps.iter().enumerate() {
                let mut frame = gray_frame(w, h, base, depth == 10, i);
                frame.cursor = cursor.clone();
                enc.submit(&frame).expect("submit");
                stream.extend(enc.poll().expect("poll").expect("an AU per submit").data);
            }
            assert!(enc.caps().blends_cursor);
            let (yuv, log) = decode_all(&stream, &format!("pf-pointer-{depth}-{hdr}"), demuxer);
            assert!(log.is_empty(), "{name}: {log}");
            let luma = (w * h) as usize;
            assert_eq!(yuv.len(), steps.len() * luma * 3 / 2, "{name}");
            for (i, (yuv, cursor)) in yuv.chunks_exact(luma * 3 / 2).zip(&steps).enumerate() {
                let off = off_pointer(&yuv[..luma], w as usize, base, cursor.as_ref(), hdr);
                assert_eq!(off, None, "{name}, picture {i}: x, y, got, want");
            }
        }
    }

    /// A bitmap that can't be uploaded costs the pointer, not the picture: the frame encodes
    /// bare, and the session says it draws none from then on.
    #[test]
    #[ignore = "needs a real VAAPI device and ffmpeg"]
    fn a_pointer_that_fails_leaves_the_picture() {
        let (w, h, base) = (640u32, 352u32, 96u8);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            Codec::H264,
            w,
            h,
            60,
            30_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            false,
            true,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        assert!(enc.caps().blends_cursor);
        let mut stream = Vec::new();
        for i in 0..2 {
            let mut cursor = gray_cells(i as u64, 64, (101, 61));
            if i == 0 {
                cursor.rgba = std::sync::Arc::new(vec![255; 64]);
            }
            let mut frame = gray_frame(w, h, base, false, i);
            frame.cursor = Some(cursor);
            enc.submit(&frame).expect("submit");
            stream.extend(enc.poll().expect("poll").expect("an AU per submit").data);
            assert!(!enc.caps().blends_cursor, "picture {i}");
        }
        let (yuv, _) = decode_all(&stream, "pf-pointer-lost", "h264");
        let luma = (w * h) as usize;
        for (i, yuv) in yuv.chunks_exact(luma * 3 / 2).enumerate() {
            let off = off_pointer(&yuv[..luma], w as usize, base, None, false);
            assert_eq!(off, None, "picture {i}: x, y, got, want");
        }
    }

    /// A 640x352 session for the tests that decode [`scroll_frame`]s back, at studio range.
    fn scroll_session(codec: Codec) -> NativeVaapiEncoder {
        NativeVaapiEncoder::open(
            &box_node(),
            codec,
            640,
            352,
            60,
            30_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            false,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open")
    }

    const SCROLL_DEMUXERS: [(Codec, &str); 2] = [(Codec::H264, "h264"), (Codec::H265, "hevc")];

    /// On a lossy link the reference is the newest picture the client confirmed, with newer
    /// unconfirmed ones still held. Each such picture must be coded, without an IDR, and
    /// decode as the picture that went in.
    #[test]
    #[ignore = "needs a real VAAPI device and ffmpeg"]
    fn a_reference_behind_the_newest_picture_decodes() {
        const PLAIN: u32 = 6;
        let (w, h) = (640u32, 352u32);
        for (codec, demuxer) in SCROLL_DEMUXERS {
            let mut enc = scroll_session(codec);
            let mut stream = Vec::new();
            for i in 0..PLAIN + 6 {
                // The newest held picture is `i - 1`; the client confirmed `i - 3` and before.
                enc.set_reference_floor((i >= PLAIN).then(|| crate::Acked {
                    last: i64::from(i) - 3,
                    mask: u16::MAX,
                }));
                enc.submit_indexed(&scroll_frame(w, h, i), i)
                    .unwrap_or_else(|e| panic!("{codec:?} picture {i}: {e:#}"));
                let au = enc.poll().expect("poll").expect("an AU per submit");
                assert_eq!(au.keyframe, i == 0, "{codec:?} picture {i}");
                assert_eq!(au.recovery_anchor, i >= PLAIN, "{codec:?} picture {i}");
                stream.extend_from_slice(&au.data);
            }
            let (yuv, log) = decode_all(&stream, &format!("pf-floor-{codec:?}"), demuxer);
            assert!(log.is_empty(), "{codec:?}: {log}");
            let db: Vec<f64> = yuv
                .chunks_exact((w * h * 3 / 2) as usize)
                .zip(0..)
                .map(|(yuv, i)| worst_band_db(&yuv[..(w * h) as usize], w, h, i))
                .collect();
            println!("{codec:?}: worst band per picture {db:.1?} dB");
            assert_eq!(db.len() as u32, PLAIN + 6, "{codec:?}: every picture");
            assert!(db.iter().all(|&d| d > 30.0), "{codec:?}: {db:.1?}");
        }
    }

    /// At 32 frames of round trip the confirmations soon name only pictures newer than the pin.
    /// Each picture still references a confirmed one, and so does the answer to a loss.
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn a_long_round_trip_keeps_a_confirmed_reference() {
        const TRIP: i64 = 32;
        const END: i64 = 60;
        for (codec, _) in SCROLL_DEMUXERS {
            let mut enc = scroll_session(codec);
            for i in 0..END {
                let confirmed = Some(crate::Acked {
                    last: i - TRIP,
                    mask: u16::MAX,
                });
                enc.note_confirmed(confirmed);
                enc.set_reference_floor(confirmed.filter(|_| i > TRIP));
                enc.submit_indexed(&scroll_frame(640, 352, i as u32), i as u32)
                    .expect("submit");
                let au = enc.poll().expect("poll").expect("an AU per submit");
                assert_eq!(au.recovery_anchor, i > TRIP, "{codec:?} picture {i}");
            }
            assert!(enc.invalidate_ref_frames(END - TRIP, END - 1));
            assert!(enc.anchor.is_some(), "{codec:?}: a wave answered the loss");
        }
    }

    /// A client whose every reference is wrong sees the whole picture again once the host says
    /// it healed: at a wave's close, or at an IDR where the driver refreshes no rows. The wrong
    /// references are a second session's black pictures: the same headers, so any decoder takes
    /// them. `PUNKTFUNK_VAAPI_LOW_POWER=0` runs Intel's full HEVC entrypoint, which refreshes
    /// none.
    #[test]
    #[ignore = "needs a real VAAPI device and ffmpeg"]
    fn a_loss_with_no_reference_heals() {
        const LOST: u32 = 12;
        let (w, h) = (640u32, 352u32);
        let code = |enc: &mut NativeVaapiEncoder, frame: &CapturedFrame, i: u32| {
            enc.submit_indexed(frame, i).expect("submit");
            enc.poll().expect("poll").expect("an AU per submit")
        };
        for (codec, demuxer) in SCROLL_DEMUXERS {
            let (mut enc, mut wrong) = (scroll_session(codec), scroll_session(codec));
            let mut black = scroll_frame(w, h, 0);
            black.payload = FramePayload::Cpu(vec![0; (w * h * 4) as usize]);
            let mut client = Vec::new();
            for i in 0..LOST {
                code(&mut enc, &scroll_frame(w, h, i), i);
                client.extend(code(&mut wrong, &black, i).data);
            }
            let waves = enc.invalidate_ref_frames(0, i64::from(LOST) - 1);
            if !waves {
                enc.request_keyframe();
            }
            let healed = (LOST..LOST + 60)
                .find(|&i| {
                    let au = code(&mut enc, &scroll_frame(w, h, i), i);
                    client.extend_from_slice(&au.data);
                    au.recovery_close || au.keyframe
                })
                .expect("the loss heals within a second");
            let (yuv, log) = decode_all(&client, &format!("pf-heal-{codec:?}"), demuxer);
            assert!(log.is_empty(), "{codec:?}: {log}");
            let last = yuv.len() - (w * h * 3 / 2) as usize;
            let db = worst_band_db(&yuv[last..last + (w * h) as usize], w, h, healed);
            println!(
                "{codec:?}: {} at picture {healed}, worst band {db:.1} dB",
                if waves { "wave closed" } else { "IDR" }
            );
            assert!(db > 30.0, "{codec:?}: worst band {db:.1} dB");
        }
    }

    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_wave_h264() {
        run_wave_smoke(Codec::H264, "h264");
    }

    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_wave_hevc() {
        run_wave_smoke(Codec::H265, "h265");
    }

    /// A direct-ingest hold lives exactly as long as its `PendingMeta`: once the
    /// frame and the original Arc are gone the meta still pins it, and popping the
    /// meta is what lets the producer back in.
    #[test]
    fn pending_meta_keeps_the_source_hold_alive() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        struct Probe(Arc<AtomicBool>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let probe = Arc::new(Probe(dropped.clone()));
        let meta = PendingMeta {
            pts_ns: 0,
            mark: WaveMark::None,
            source_hold: Some(probe),
            armed: false,
        };
        assert!(
            !dropped.load(Ordering::SeqCst),
            "PendingMeta keeps the hold alive"
        );
        drop(meta);
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// Coded-buffer exhaustion plus `ready`: five submits ahead of any collect must
    /// not drop a picture — the fifth submit's `acquire_coded` drains the oldest into
    /// `ready`, and every AU comes back in encode order.
    ///
    /// `cargo test -p pf-encode native_vaapi_collect_depth -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_vaapi_collect_depth() {
        let (w, h) = (320u32, 240u32);
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            Codec::H264,
            w,
            h,
            60,
            4_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            true,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        for i in 0..5u32 {
            enc.submit_indexed(&scroll_frame(w, h, i), i)
                .expect("submit");
        }
        let mut aus = Vec::new();
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
        assert_eq!(aus.len(), 5, "every queued picture drains");
        assert!(aus[0].keyframe);
        assert!(aus[1..].iter().all(|au| !au.keyframe));
        assert!(
            aus.windows(2).all(|w| w[0].pts_ns < w[1].pts_ns),
            "AUs come back in encode order"
        );
    }

    /// The probe says yes to a codec and depth exactly when a session opens for it: H.264 and
    /// both HEVC depths yes, AV1 and ten-bit H.264 no. AMD's HEVC encoder takes no picture
    /// narrower than 130 pixels.
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn native_probe_matches_open() {
        for (codec, ten_bit, want) in [
            (Codec::H264, false, true),
            (Codec::H265, false, true),
            (Codec::H265, true, true),
            (Codec::Av1, false, false),
            (Codec::H264, true, false),
        ] {
            let opened = probe_session(&box_node(), codec, ten_bit, 256);
            let name = format!("{codec:?} ten_bit={ten_bit}: {:?}", opened.as_ref().err());
            assert_eq!(opened.is_ok(), want, "{name}");
            assert_eq!(
                probe_can_encode(&box_node(), codec, ten_bit),
                want,
                "{name}"
            );
        }
    }

    /// A producer's planar picture in tight rows: luma, then chroma. Dark left half, bright
    /// right half, and a coloured band over picture rows `h/4..h/2`.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn planar_picture(w: u32, h: u32, ten_bit: bool) -> Vec<u8> {
        let sample = |v: u8| if ten_bit { vec![0, v] } else { vec![v] };
        let luma = (0..h)
            .flat_map(|_| (0..w).map(move |x| if x < w / 2 { 60 } else { 200 }))
            .flat_map(sample);
        let chroma = (0..h / 2).flat_map(move |cy| {
            let band = (h / 8..h / 4).contains(&cy);
            let pair = if band { [90, 180] } else { [128, 128] };
            (0..w).map(move |i| pair[(i % 2) as usize])
        });
        luma.chain(chroma.flat_map(sample)).collect()
    }

    /// Bytes from one LINEAR row to the next: tight, but AMD imports whole multiples of 256 only.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn linear_pitch(vendor: u32, row: u32) -> u32 {
        match vendor {
            pf_gpu::VENDOR_AMD => row.next_multiple_of(256),
            _ => row,
        }
    }

    /// The tight rows of `row` bytes in `tight`, laid out `pitch` bytes apart.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn pitched(tight: &[u8], row: u32, pitch: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(tight.len() / row as usize * pitch as usize);
        for bytes in tight.chunks(row as usize) {
            out.extend_from_slice(bytes);
            out.resize(out.len() + (pitch - row) as usize, 0);
        }
        out
    }

    /// [`planar_picture`] as `modifier` lays it out, through the lane that hands it to the
    /// encoder as imported: the first decoded picture's Y, U and V planes at 8 bits. LINEAR
    /// puts chroma on the 16-row boundary gamescope puts it on.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn direct_planar(
        codec: Codec,
        (w, h): (u32, u32),
        ten_bit: bool,
        modifier: u64,
    ) -> [Vec<u8>; 3] {
        use crate::test_dmabuf::{decode_first, LinearDmabuf};
        let node = box_node();
        let tight = planar_picture(w, h, ten_bit);
        let (fmt, fourcc, depth) = if ten_bit {
            (PixelFormat::P010, b"P010", 10u8)
        } else {
            (PixelFormat::Nv12, b"NV12", 8)
        };
        let stride = w * u32::from(depth.div_ceil(8));
        let luma_len = (stride * h) as usize;
        // Held to the end: each frame is a dup of one of these.
        let (linear, tiled);
        let frame = if modifier == 0 {
            let chroma_row = h.next_multiple_of(16);
            let mut bytes = tight[..luma_len].to_vec();
            bytes.resize((stride * chroma_row) as usize, 0);
            bytes.extend_from_slice(&tight[luma_len..]);
            let vendor = pf_gpu::enumerate()
                .iter()
                .find(|g| g.handle.render_node.as_deref() == Some(node.as_path()))
                .map(|g| g.vendor_id)
                .expect("the render node's GPU");
            let pitch = linear_pitch(vendor, stride);
            linear = LinearDmabuf::on(vendor, &pitched(&bytes, stride, pitch));
            linear.planar_frame(fmt, fourcc, (w, h), pitch, chroma_row * pitch)
        } else {
            tiled = crate::planar_probe::paint(&node, modifier, ten_bit, (w, h), &tight)
                .expect("the node's Vulkan device has that planar image");
            let mut frame = linear_frame_shell(fmt, fourcc, (w, h), &tiled.fd);
            if let FramePayload::Dmabuf(d) = &mut frame.payload {
                d.modifier = modifier;
                (d.offset, d.stride) = tiled.planes[0];
                d.plane1 = Some(tiled.planes[1]);
            }
            frame
        };
        let mut enc = NativeVaapiEncoder::open(
            &box_node(),
            codec,
            w,
            h,
            60,
            20_000_000,
            depth,
            ChromaFormat::Yuv420,
            false,
            false,
            false,
            test_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        enc.submit(&frame).expect("submit");
        let stream = enc.poll().expect("poll").expect("an AU").data;
        let name = format!("pf-direct-{codec:?}-{depth}-{modifier:x}");
        let raw = decode_first(
            &stream,
            &name,
            if ten_bit { "yuv420p10le" } else { "yuv420p" },
        );
        let eight: Vec<u8> = if ten_bit {
            raw.chunks_exact(2)
                .map(|p| (u16::from_le_bytes([p[0], p[1]]) >> 2) as u8)
                .collect()
        } else {
            raw
        };
        let (luma, chroma) = ((w * h) as usize, (w * h / 4) as usize);
        assert_eq!(eight.len(), luma + 2 * chroma, "{name}: one 4:2:0 picture");
        [
            eight[..luma].to_vec(),
            eight[luma..luma + chroma].to_vec(),
            eight[luma + chroma..].to_vec(),
        ]
    }

    /// A held dmabuf frame over `fd`, its layout left for the caller to fill.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn linear_frame_shell(
        fmt: PixelFormat,
        fourcc: &[u8; 4],
        (w, h): (u32, u32),
        fd: &std::os::fd::OwnedFd,
    ) -> CapturedFrame {
        CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: 0,
            format: fmt,
            payload: FramePayload::Dmabuf(pf_frame::DmabufFrame {
                fd: fd.try_clone().expect("dup"),
                fourcc: u32::from_le_bytes(*fourcc),
                modifier: 0,
                plane1: None,
                offset: 0,
                stride: 0,
                hold: Some(std::sync::Arc::new(())),
                health: pf_zerocopy::zero_copy_health(0x5003),
                rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
            cursor: None,
        }
    }

    /// The decoded [`planar_picture`]: its luma edge in one column on every row, its colour
    /// on the band's rows and on no others. A misread pitch walks the edge; chroma read from
    /// another row moves the band.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn assert_planar_picture(name: &str, [y, u, v]: &[Vec<u8>; 3], w: u32, h: u32) {
        let (w, h) = (w as usize, h as usize);
        for row in [8, h / 2, h - 8] {
            let edge = (0..w).find(|&x| y[row * w + x] > 128);
            assert_eq!(edge, Some(w / 2), "{name}: luma edge on row {row}");
        }
        let (cw, ch) = (w / 2, h / 2);
        let near = |got: u8, want: i32| (i32::from(got) - want).abs() <= 16;
        for (row, (want_u, want_v)) in [
            (ch / 4 - 6, (128, 128)),
            (ch / 4 + 6, (90, 180)),
            (ch / 2 - 6, (90, 180)),
            (ch / 2 + 6, (128, 128)),
            (ch - 1, (128, 128)),
        ] {
            let (got_u, got_v) = (u[row * cw + cw / 4], v[row * cw + cw / 4]);
            assert!(
                near(got_u, want_u) && near(got_v, want_v),
                "{name}: chroma row {row} is ({got_u}, {got_v}), want ({want_u}, {want_v})"
            );
        }
    }

    /// The first byte of a LINEAR capture's buffer that differs from `bytes`, read by the CPU.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    fn first_change(frame: &CapturedFrame, bytes: &[u8]) -> Option<usize> {
        use std::os::fd::AsRawFd;
        let FramePayload::Dmabuf(d) = &frame.payload else {
            panic!("a dmabuf frame");
        };
        let (fd, len) = (d.fd.as_raw_fd(), bytes.len());
        // SAFETY: a fresh shared read-only mapping of an fd `frame` keeps open, over a buffer
        // allocated with at least `len` bytes; the slice ends before the unmap.
        unsafe {
            let map = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            );
            assert_ne!(map, libc::MAP_FAILED, "{}", std::io::Error::last_os_error());
            let held = std::slice::from_raw_parts(map.cast::<u8>(), len);
            let change = held.iter().zip(bytes).position(|(a, b)| a != b);
            libc::munmap(map, len);
            change
        }
    }

    /// The encoder only reads a producer's own LINEAR NV12, at a height off the 16-row grid, with
    /// the chroma plane right below the picture or on the grid. Each picture decodes whole, down
    /// to its last row, and the buffer still holds the bytes the producer left in it.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    #[test]
    #[ignore = "needs a VAAPI device that reads LINEAR in place, and ffmpeg"]
    fn a_linear_producer_picture_is_only_read() {
        const CHROMA: [u8; 2] = [100, 150];
        const BELOW: [u8; 2] = [180, 80];
        const PICTURES: usize = 6;
        let (w, h) = (1920u32, 1080u32);
        let (row, luma) = (w as usize, (w * h) as usize);
        let node = box_node();
        let vendor = pf_gpu::enumerate()
            .iter()
            .find(|g| g.handle.render_node.as_deref() == Some(node.as_path()))
            .map(|g| g.vendor_id)
            .expect("the render node's GPU");
        let pitch = linear_pitch(vendor, w);
        for (codec, demuxer, chroma_row) in [
            (Codec::H264, "h264", 1088),
            (Codec::H264, "h264", 1080),
            (Codec::H265, "hevc", 1080),
        ] {
            let mut enc = NativeVaapiEncoder::open(
                &node,
                codec,
                w,
                h,
                60,
                60_000_000,
                8,
                ChromaFormat::Yuv420,
                false,
                false,
                false,
                test_slices(),
                false,
                &Knobs::from_env(),
            )
            .expect("open");
            let name = format!("{codec:?} chroma at row {chroma_row}");
            let mut stream = Vec::new();
            for i in 0..PICTURES {
                let bgrx = crate::smoke_pattern::scroll_pattern(row, h as usize, i);
                let mut nv12: Vec<u8> = bgrx
                    .chunks_exact(4)
                    .map(|px| {
                        let [b, g, r] = [px[0], px[1], px[2]].map(f64::from);
                        (16.5 + (0.0722 * b + 0.7152 * g + 0.2126 * r) * 219.0 / 255.0) as u8
                    })
                    .collect();
                nv12.resize(row * chroma_row, 235);
                nv12.extend(CHROMA.repeat(luma / 4));
                nv12.extend(BELOW.repeat(row * 8));
                let nv12 = pitched(&nv12, w, pitch);
                let buffer = crate::test_dmabuf::LinearDmabuf::on(vendor, &nv12);
                let chroma = pitch * chroma_row as u32;
                let frame = buffer.planar_frame(PixelFormat::Nv12, b"NV12", (w, h), pitch, chroma);
                enc.submit(&frame).expect("submit");
                stream.extend(enc.poll().expect("poll").expect("an AU per submit").data);
                let changed = first_change(&frame, &nv12).map(|at| at / pitch as usize);
                assert_eq!(changed, None, "{name}, picture {i}: a row was written");
            }
            let (yuv, log) = decode_all(&stream, &format!("pf-linear-{codec:?}"), demuxer);
            assert!(log.is_empty(), "{name}: {log}");
            assert_eq!(yuv.len(), PICTURES * luma * 3 / 2, "{name}: 1920x1080");
            for (i, yuv) in yuv.chunks_exact(luma * 3 / 2).enumerate() {
                let bands = bands_db(&yuv[..luma], w, h, i as u32);
                let whole = bands.iter().copied().fold(f64::INFINITY, f64::min);
                let last = &bands[bands.len() - 2..];
                println!("{name}, picture {i}: worst band {whole:.1} dB, last two {last:.1?}");
                assert!(
                    whole > 30.0,
                    "{name}, picture {i}: worst band {whole:.1} dB"
                );
                let planes = yuv[luma..].chunks_exact(luma / 4);
                for (plane, chroma) in planes.zip(CHROMA) {
                    let got = [0, 4, 200, 530, 538].map(|r| plane[r * row / 2 + row / 4]);
                    assert!(
                        got.iter().all(|&c| c.abs_diff(chroma) <= 8),
                        "{name}, picture {i}: chroma {got:?}, want {chroma}"
                    );
                }
            }
        }
    }

    /// Every layout the host offers a producer's own picture in decodes as the picture: at
    /// both depths, at a height off the 16-row grid and one on it. On Intel's full entrypoint
    /// that is the tiled layouts, and a ten-bit offer without LINEAR.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    #[test]
    #[ignore = "needs a real VAAPI device and ffmpeg"]
    fn every_offered_planar_layout_decodes_as_the_picture() {
        for (codec, ten_bit) in [
            (Codec::H264, false),
            (Codec::H265, false),
            (Codec::H265, true),
        ] {
            let offer = planar_capture_modifiers(&box_node(), codec, ten_bit);
            eprintln!("{codec:?} ten_bit={ten_bit}: offer {offer:x?}");
            for modifier in offer {
                for (w, h) in [(1920, 1080), (1280, 720)] {
                    let name = format!("{codec:?} ten_bit={ten_bit} {modifier:#x} {w}x{h}");
                    let planes = direct_planar(codec, (w, h), ten_bit, modifier);
                    assert_planar_picture(&name, &planes, w, h);
                }
            }
        }
    }

    /// Intel's shader encoder reads a LINEAR P010 as if it were tiled, so the offer leaves it
    /// out there; the picture it would have made is not the picture.
    #[cfg(any(feature = "nvenc", feature = "vulkan-encode"))]
    #[test]
    #[ignore = "needs an Intel VAAPI device on its shader encoder, and ffmpeg"]
    fn the_full_entrypoint_misreads_a_linear_p010() {
        assert_eq!(
            planar_layouts(&box_node(), Codec::H265, true),
            Some((true, false)),
            "not the shader encoder"
        );
        assert!(!planar_capture_modifiers(&box_node(), Codec::H265, true).contains(&0));
        let (w, h) = (1280, 720);
        let [y, _, _] = direct_planar(Codec::H265, (w, h), true, 0);
        let row = (h / 2 * w) as usize;
        let edge = (0..w as usize).find(|&x| y[row + x] > 128);
        assert_ne!(edge, Some(w as usize / 2), "the driver reads it right now");
    }
}

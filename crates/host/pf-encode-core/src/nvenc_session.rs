//! One direct-NVENC session, shared by the Windows D3D11 and Linux CUDA backends: the caps
//! probe, the bitrate-ceiling open ladder, per-frame submit (pic params, forced IDR, recovery
//! anchor, intra refresh wave), RFI, the split arbiter, in-place reconfigure, and the three
//! retrieve paths (blocking, chunked, two-thread).
//!
//! Each backend keeps what its OS owns: the library load, the device it opens on, how an
//! input surface is filled and registered, the retrieve thread's wait, and teardown of its own
//! registrations. Built on [`super::nvenc_core`].
//!
//! Invariant: `encoder` is live whenever `pending` is non-empty or `inited` is set, and every
//! `pending` entry names one of `bitstreams` with an encode submitted. Only this module writes
//! the fields that carry it.

use super::nvenc_core::{
    apply_low_latency_config, build_init_params, cached_ceiling, cached_split_verdict, encode_cap,
    force_frame_mode, open_split_mode, plan_range_recovery, preset_guid, resolve_slices,
    resolve_split_subframe, resolve_subframe, sample_complete, seed_config, seed_pic_params,
    seed_preset_config, session_wave_cycle, slice_offsets_len, slice_ready, store_ceiling,
    store_split_verdict, subframe_env_forced, try_encode_cap, unsent_tail, ArbAction,
    BitstreamLock, CeilingKey, EncodeApi, LowLatencyConfig, NvStatusExt, RangePlan, SplitArbiter,
    SplitKey, HW_ENCODE_DONE,
};
use super::nvenc_status;
use super::parameter_sets::slice_count;
use super::{
    resolve_split_mode, widest_split, AuChunk, Codec, EncodedFrame, EncoderApi, MinQp, Widened,
};
use crate::rfi::{
    plan_frame, FramePlan, FrameRef, MidWave, Pending, Recovery, RecoveryPolicy, Wave, WaveMark,
};
use anyhow::{anyhow, bail, Context, Result};
use nvidia_video_codec_sdk::sys::nvEncodeAPI as nv;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Bitstream pool per session. Stays above [`async_inflight_cap`] so a bitstream is never
/// reused mid-encode.
pub const POOL: usize = 8;

const DISABLE: u32 = nv::NV_ENC_SPLIT_ENCODE_MODE::NV_ENC_SPLIT_DISABLE_MODE as u32;

/// `NV_ENC_ERR_ENCODER_BUSY` asks for the same picture again after a few milliseconds. Three
/// waits of 2 ms stay under half a frame at 60 fps.
const BUSY_RETRIES: u32 = 3;
const BUSY_WAIT: Duration = Duration::from_millis(2);

/// `PUNKTFUNK_NVENC_ASYNC=1`: two-thread retrieve from session open.
pub fn async_retrieve_requested() -> bool {
    crate::knobs::get().nvenc_async == 1
}

/// `PUNKTFUNK_NVENC_ASYNC=0`: never escalate to pipelined retrieve (Linux `set_pipelined`).
pub fn async_retrieve_vetoed() -> bool {
    crate::knobs::get().nvenc_async == 2
}

/// Two-thread in-flight cap (`PUNKTFUNK_NVENC_ASYNC_DEPTH`, default 4, clamped `2..=POOL-1`).
/// Read once per process: it is the submit backpressure condition.
pub fn async_inflight_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        match crate::knobs::get().nvenc_async_depth {
            0 => 4,
            n => usize::from(n),
        }
        .clamp(2, POOL - 1)
    })
}

/// The input carries full chroma: packed RGB, which NVENC CSCs itself, or planar YUV444.
/// FREXT `chromaFormatIDC = 3` engages only on one of these.
pub const fn full_chroma_input(fmt: nv::NV_ENC_BUFFER_FORMAT) -> bool {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    matches!(
        fmt,
        F::NV_ENC_BUFFER_FORMAT_ARGB
            | F::NV_ENC_BUFFER_FORMAT_ARGB10
            | F::NV_ENC_BUFFER_FORMAT_ABGR10
            | F::NV_ENC_BUFFER_FORMAT_YUV444
    )
}

/// 10-bit input samples: AV1 `inputPixelBitDepthMinus8` follows the surface.
const fn ten_bit_input(fmt: nv::NV_ENC_BUFFER_FORMAT) -> bool {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    matches!(
        fmt,
        F::NV_ENC_BUFFER_FORMAT_ARGB10
            | F::NV_ENC_BUFFER_FORMAT_ABGR10
            | F::NV_ENC_BUFFER_FORMAT_YUV420_10BIT
    )
}

/// The device a session opens on: `deviceType` and `device` of
/// `NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS` (an `ID3D11Device` or a `CUcontext`).
#[derive(Clone, Copy)]
pub struct OpenTarget {
    pub device_type: nv::NV_ENC_DEVICE_TYPE,
    pub device: *mut c_void,
}

/// `nvEncOpenEncodeSessionEx` on `target`. A failed open may still hold a session slot, so any
/// handle it returned is destroyed before the status comes back.
///
/// # Safety
/// `target.device` is a live device of `target.device_type` for the call.
pub unsafe fn open_session(
    api: &EncodeApi,
    target: OpenTarget,
) -> std::result::Result<*mut c_void, nv::NVENCSTATUS> {
    let mut params = nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
        version: nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
        deviceType: target.device_type,
        device: target.device,
        apiVersion: nv::NVENCAPI_VERSION,
        ..Default::default()
    };
    let mut enc: *mut c_void = std::ptr::null_mut();
    // SAFETY: per the contract; `params` (version set) and `enc` are live locals.
    if let Err(e) = unsafe { (api.open_encode_session_ex)(&mut params, &mut enc) }.nv_ok() {
        if !enc.is_null() {
            // SAFETY: the handle the failed open returned; nothing else holds it.
            let _ = unsafe { (api.destroy_encoder)(enc) };
        }
        return Err(e);
    }
    // Kernel-mode handshake succeeded: a later `NV_ENC_ERR_INVALID_VERSION` is not driver skew.
    nvenc_status::note_session_opened();
    Ok(enc)
}

/// The blocking lock a retrieve thread runs: wait for the encode, copy the AU, unlock.
///
/// # Safety
/// `enc` is a live session and `bs` one of its bitstreams with an encode submitted; both
/// outlive the call.
pub unsafe fn lock_copy(
    api: &EncodeApi,
    enc: usize,
    bs: usize,
) -> std::result::Result<(Vec<u8>, bool, u32), String> {
    // SAFETY: per the contract; the guard copies the bytes, then unlocks on drop.
    match unsafe { BitstreamLock::new(api, enc as *mut c_void, bs as *mut c_void, false, None) } {
        Ok(lock) => Ok((
            crate::au_pool::copied(lock.bytes()),
            lock.keyframe(),
            lock.avg_qp(),
        )),
        Err(e) => Err(format!(
            "lock_bitstream (retrieve thread): {e:?} — {}",
            nvenc_status::explain(e)
        )),
    }
}

/// One in-flight encode for the retrieve thread. Handles travel as `usize` (process-global
/// driver handles); the thread is joined before the session is destroyed. `event` is the
/// Windows completion event, `0` on Linux.
pub struct RetrieveJob {
    pub bs: usize,
    pub event: usize,
}

/// A finished retrieve (AU, keyframe flag, and frame average quantizer — or error). `bs` lets
/// the encode thread check FIFO pairing.
pub struct RetrieveDone {
    pub bs: usize,
    pub result: std::result::Result<(Vec<u8>, bool, u32), String>,
}

/// A backend's retrieve loop: take jobs until the channel closes, send each result back.
pub type RetrieveLoop = fn(usize, mpsc::Receiver<RetrieveJob>, DoneTx);

/// The retrieve thread's end of the completion channel. Each result goes to the encode thread
/// first, then rings the session loop's [`crate::AuWake`], so the loop polls it at once.
pub struct DoneTx {
    tx: mpsc::Sender<RetrieveDone>,
    wake: crate::AuWake,
}

impl DoneTx {
    /// `Err` once the encode thread dropped the receiver: teardown.
    pub fn send(&self, done: RetrieveDone) -> Result<(), mpsc::SendError<RetrieveDone>> {
        self.tx.send(done)?;
        self.wake.ring();
        Ok(())
    }
}

/// Two-thread retrieve: job/done channels, the thread, and AUs backpressure absorbed that
/// `poll` hands out first.
struct AsyncRetrieve {
    work_tx: Option<mpsc::SyncSender<RetrieveJob>>,
    done_rx: mpsc::Receiver<RetrieveDone>,
    join: Option<std::thread::JoinHandle<()>>,
    ready: VecDeque<(EncodedFrame, u32)>,
}

impl AsyncRetrieve {
    /// Close the job channel so the thread finishes queued jobs against the live session, drop
    /// completions nobody absorbed, and join it once it left its loop: it owns the done sender,
    /// so `Disconnected` is that moment. `false` = still inside the driver after `limit`;
    /// dropping the handle detaches the thread.
    fn stop(mut self, limit: Duration) -> bool {
        drop(self.work_tx.take());
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.done_rx.recv_timeout(left) {
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => return false,
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        true
    }
}

/// Keeps a raw capture source alive until its AU is retrieved (`pf_frame::FrameHold`).
pub type SourceHold = std::sync::Arc<dyn std::any::Any + Send + Sync>;

/// One submitted picture.
pub struct PendingEncode {
    pub bs: nv::NV_ENC_OUTPUT_PTR,
    map: nv::NV_ENC_INPUT_PTR,
    pts_ns: u64,
    /// First frame after a successful RFI: the client lifts its freeze here.
    anchor: bool,
    /// IDR predicted at submit, for chunks that ship before `pictureType` is known.
    idr_hint: bool,
    mark: WaveMark,
    _hold: Option<SourceHold>,
}

/// doNotWait sample cadence. Slice completions land ~0.2–1 ms apart; 50 µs stays under one
/// slice time without hammering the driver.
const CHUNK_SAMPLE_INTERVAL: Duration = Duration::from_micros(50);

/// Chunked readback of the front in-flight AU. `Some` from the first emitted chunk until
/// `last`; [`NvSession::poll`] refuses while it exists (a whole-AU poll would re-emit the
/// shipped prefix).
pub struct ChunkState {
    emitted: usize,
    slices_out: u32,
    opened: bool,
    /// Every emitted byte, compared to the finishing lock's AU. A doNotWait
    /// `bitstreamSizeInBytes` can run ahead of flushed slice bytes and ship unwritten buffer;
    /// the wire stays self-consistent, so only this compare sees it.
    shadow: Vec<u8>,
}

impl ChunkState {
    fn new() -> Self {
        ChunkState {
            emitted: 0,
            slices_out: 0,
            opened: false,
            shadow: Vec::new(),
        }
    }
}

/// What the driver reports for one codec on one GPU.
#[derive(Clone, Copy, Debug)]
pub struct NvCaps {
    pub max_width: i32,
    pub max_height: i32,
    pub ten_bit: bool,
    pub yuv444: bool,
    pub rfi: bool,
    pub custom_vbv: bool,
    pub async_encode: bool,
    pub subframe: bool,
    pub dynamic_slice: bool,
    /// Probed, never inferred from a rejection: the driver accepts a split wider than the
    /// hardware and silently encodes narrower (`max_forced_split_mode`).
    pub engines: u32,
    pub max_ltr: u32,
    pub intra_refresh: bool,
}

/// Capabilities by GPU and codec, for the process. The driver is part of the GPU's identity: one
/// installed later brings its adapter back under a new LUID.
fn known_caps() -> &'static Mutex<HashMap<(u64, Codec), NvCaps>> {
    static CAPS: OnceLock<Mutex<HashMap<(u64, Codec), NvCaps>>> = OnceLock::new();
    CAPS.get_or_init(Default::default)
}

/// One filled input for [`NvSession::encode`].
pub struct EncodeInput {
    /// The backend's registration of the surface holding this frame.
    pub reg: nv::NV_ENC_REGISTERED_PTR,
    /// `inputPitch`; 0 takes the registration's.
    pub pitch: u32,
    /// The slot's completion event on an async session, else null.
    pub event: *mut c_void,
    pub pts_ns: u64,
    pub hold: Option<SourceHold>,
}

/// Where [`NvSession::encode`] spent its time, for the `PUNKTFUNK_PERF` submit split.
pub struct EncodeTimes {
    pub map: Duration,
    pub pic: Duration,
}

/// What [`open_at_ceiling`] opened.
pub struct Opened<H> {
    pub handle: H,
    pub bps: u64,
    /// The split mode that opened; reconfigure and the ceiling key re-present it.
    pub split_mode: u32,
    /// A bitrate ceiling the search proved, to cache under `split_mode`.
    pub ceiling: Option<u64>,
}

/// NVENC rejects `initialize_encoder` above the codec level's bitrate. Open at `requested` (or
/// the `cached` ceiling below it), then isolate a split rejection by retrying split-disabled,
/// then bisect `[FLOOR, target]` to within 20 Mbps. A driver that refuses the split even at the
/// floor refuses it at every rate, so the search runs again without it.
///
/// Only a param/caps rejection means "no split" or "above the ceiling"; any other error ends the
/// search, so a transient failure never drops the split or caches a bogus ceiling. The search
/// holds the best session while it opens the next, so the session cap can end it: that returns
/// the session in hand, with no ceiling, and the error only when nothing is held.
pub fn open_at_ceiling<H>(
    requested: u64,
    split_mode: u32,
    cached: Option<u64>,
    mut open: impl FnMut(u64, u32) -> Result<H>,
    mut destroy: impl FnMut(H),
) -> Result<Opened<H>> {
    const FLOOR_BPS: u64 = 10_000_000;
    const CLAMP_TOL_BPS: u64 = 20_000_000;
    let mut target = requested;
    if let Some(ceiling) = cached.filter(|&c| requested > c) {
        tracing::info!(
            requested_mbps = requested / 1_000_000,
            ceiling_mbps = ceiling / 1_000_000,
            "NVENC: requested bitrate above the cached codec-level ceiling — opening at the \
             ceiling"
        );
        target = ceiling;
    }
    let mut probe = open(target, split_mode);
    // The cache is advisory: a stale entry must not wedge the open.
    if probe.is_err() && target < requested {
        target = requested;
        probe = open(requested, split_mode);
    }
    // AV1 can reject AUTO split as INVALID_PARAM, which reads like a bitrate cap and would
    // fail even at the floor.
    let mut used_split = split_mode;
    if split_mode != DISABLE && matches!(&probe, Err(e) if nvenc_status::is_param_rejection(e)) {
        probe = open(target, DISABLE);
        if probe.is_ok() {
            tracing::warn!("NVENC: split-encode rejected by codec/config — disabled");
            used_split = DISABLE;
        }
    }
    match probe {
        Ok(handle) => {
            return Ok(Opened {
                handle,
                bps: target,
                split_mode: used_split,
                ceiling: None,
            })
        }
        Err(e) if !nvenc_status::is_param_rejection(&e) => return Err(e),
        Err(_) => {}
    }
    // The best session at `split`, its rate, and whether that rate is a proven ceiling.
    let mut search = |split: u32| -> Result<(H, u64, bool)> {
        // `lo` is the highest known-good rate (the floor assumed), `hi` the lowest rejected.
        let (mut lo, mut hi) = (FLOOR_BPS, target);
        let mut best: Option<(H, u64)> = None;
        while hi > lo + CLAMP_TOL_BPS {
            let mid = lo + (hi - lo) / 2;
            match open(mid, split) {
                Ok(h) => {
                    if let Some((old, _)) = best.replace((h, mid)) {
                        destroy(old);
                    }
                    lo = mid;
                }
                Err(e) if nvenc_status::is_param_rejection(&e) => hi = mid,
                Err(e) => {
                    let Some((h, kept_bps)) = best else {
                        return Err(e);
                    };
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        kept_mbps = kept_bps / 1_000_000,
                        "NVENC bitrate search ended early — keeping the open session"
                    );
                    return Ok((h, kept_bps, false));
                }
            }
        }
        if let Some((h, bps)) = best {
            return Ok((h, bps, true));
        }
        let h = open(FLOOR_BPS, split)
            .context("NVENC initialize_encoder rejected even at the floor bitrate")?;
        Ok((h, FLOOR_BPS, true))
    };
    let mut found = search(used_split);
    if used_split != DISABLE && matches!(&found, Err(e) if nvenc_status::is_param_rejection(e)) {
        tracing::warn!("NVENC: split-encode rejected at every bitrate — disabled");
        used_split = DISABLE;
        found = search(DISABLE);
    }
    let (handle, bps, proven) = found?;
    tracing::warn!(
        requested_mbps = requested / 1_000_000,
        clamped_mbps = bps / 1_000_000,
        "NVENC: requested bitrate above the GPU codec-level ceiling — clamped to the max accepted"
    );
    Ok(Opened {
        handle,
        bps,
        split_mode: used_split,
        ceiling: proven.then_some(bps),
    })
}

/// What one open session owns and a fresh open derives again. [`NvSession::close`] replaces it
/// whole, so a field added here cannot outlive its session. [`NvSession`] derefs to it.
pub struct Live {
    encoder: *mut c_void,
    /// Submits on this session; the next one's bitstream slot is `next % POOL`.
    next: usize,
    bitstreams: Vec<nv::NV_ENC_OUTPUT_PTR>,
    pending: VecDeque<PendingEncode>,
    inited: bool,
    /// Opened with `enableEncodeAsync` (Windows completion events). Linux is always sync.
    pub session_async: bool,
    async_rt: Option<AsyncRetrieve>,
    /// Chunked poll armed (`slices ≥ 2` ∧ sub-frame ∧ sync retrieve on this thread).
    pub subframe_chunks: bool,
    pub chunk: Option<ChunkState>,
    /// Slices in this session's first AU: the count the driver really cuts for the one asked
    /// ([`NvSession::note_slices`]). `None` until that AU finished.
    slices_cut: Option<u32>,
    /// Armed by a successful RFI; the next submit tags that AU as the recovery anchor. Without
    /// the tag the client lifts only on an IDR, which session glue suppresses after RFI.
    pub pending_anchor: bool,
    /// Intra refresh wave in flight: a declined RFI's answer instead of the IDR. The start
    /// frame carries `forceIntraRefreshWithFrameCnt`; the driver sweeps from there.
    pub wave: Option<Wave>,
    /// Timestamps `[start, close)` of the latest wave. Nothing before the close is an RFI
    /// anchor: every earlier picture still in the DPB is damaged, the span's own part dirty.
    pub wave_span: Option<(i64, i64)>,
    /// A loss landed inside the wave in flight. The driver ignores a re-force mid-sweep, so the
    /// sweep runs on with damage behind it: its close carries no mark, and a fresh wave starts
    /// on the frame after it (`wave_queued`).
    pub wave_spoiled: bool,
    pub wave_queued: bool,
    /// The rest of a sweep an IDR cut short ([`Recovery::tail`]).
    wave_tail: Option<Wave>,
    /// The range the last anchor answered. Dedupes the client's resends of one loss.
    pub last_rfi_range: Option<(i64, i64)>,
    /// Nothing before this wire index is a short-term anchor. An IDR sets it, having flushed the
    /// DPB, and so does an anchor on a kept long-term picture: the driver still counts the
    /// damaged pictures before that one as valid.
    anchor_floor: i64,
    /// Wire index of the last IDR. It healed every loss before it.
    last_idr: i64,
    /// `distrust_references` latched, at this wire index: a resident reference may predict
    /// from a hole the client decoded against. No picture anchors a loss until an IDR
    /// flushes the DPB or the client confirms a frame from that index on.
    pub distrusted: Option<i64>,
    /// Wire index each long-term slot holds; an IDR or an invalidation empties it.
    ltr_slots: Vec<Option<i64>>,
    ltr_next: usize,
    /// The two long-term pictures kept for a late loss ([`crate::rfi::Kept`]).
    kept: crate::rfi::Kept,
    /// The long-term slot the next frame predicts from alone: the anchor of a loss the DPB no
    /// longer reaches ([`NvSession::force_kept`]).
    ltr_force: Option<usize>,
    /// The newest frame coded without a long-term mark, or the IDR. Only such a frame moves the
    /// short-term window on, and an HEVC slice can't name a picture more than 2^15 back.
    ltr_unmarked: i64,
    /// Slots marked since the last IDR, one bit each. The driver holds a marked picture until
    /// the next IDR whatever this table says, and each one takes a short-term DPB place.
    ltr_held: u32,
    /// Average quantizer of the frame last handed out by [`NvSession::poll`] or by the final
    /// chunk of [`NvSession::poll_chunk`].
    last_qp: Option<u32>,
}

impl Default for Live {
    /// No session: a null handle and nothing in flight.
    fn default() -> Self {
        Live {
            encoder: std::ptr::null_mut(),
            next: 0,
            bitstreams: Vec::new(),
            pending: VecDeque::new(),
            inited: false,
            session_async: false,
            async_rt: None,
            last_qp: None,
            subframe_chunks: false,
            chunk: None,
            slices_cut: None,
            pending_anchor: false,
            wave: None,
            wave_span: None,
            wave_spoiled: false,
            wave_queued: false,
            wave_tail: None,
            last_rfi_range: None,
            anchor_floor: 0,
            last_idr: 0,
            distrusted: None,
            ltr_slots: Vec::new(),
            ltr_next: 0,
            kept: crate::rfi::Kept::default(),
            ltr_force: None,
            ltr_unmarked: 0,
            ltr_held: 0,
        }
    }
}

/// The settings and the logic both direct-NVENC backends run, around the [`Live`] session.
/// See the module docs for the invariant its private fields carry.
pub struct NvSession {
    api: &'static EncodeApi,
    live: Live,
    pub codec: Codec,
    pub codec_guid: nv::GUID,
    /// `PUNKTFUNK_NVENC_PRESET` as P1..P7, latched so open and reconfigure present one preset.
    pub preset: u8,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// [`session_wave_cycle`] as the session opened. The recovery policy reads it every frame,
    /// and the open and every reconfigure present the same `intraRefreshCnt`.
    cycle: u32,
    /// `NV_ENC_CAPS_SUPPORT_INTRA_REFRESH`; assumed until `query_caps`. Without it the open
    /// refuses the intra refresh config as a bad parameter at every bitrate.
    intra_refresh: bool,
    /// Post-clamp target: the open ladder and reconfigure both write what the session runs at.
    pub bitrate_bps: u64,
    pub buffer_fmt: nv::NV_ENC_BUFFER_FORMAT,
    /// Encoded bit depth (8 or 10).
    pub bit_depth: u8,
    /// Effective HEVC 4:4:4 (FREXT). Cleared when the GPU or the input cannot carry it.
    pub chroma_444: bool,
    /// `NV_ENC_CAPS_SUPPORT_YUV444_ENCODE`.
    pub yuv444_supported: bool,
    /// Effective HDR (BT.2020 PQ 10-bit).
    pub hdr: bool,
    /// Source mastering metadata, emitted in-band on each HDR keyframe. `None` = VUI only.
    pub hdr_meta: Option<pf_frame::HdrMeta>,
    /// The session's range, which the VUI states; `false` is studio.
    pub full_range: bool,
    /// The minimum QP asked for. Set before the session opens.
    pub min_qp: MinQp,
    /// GPU identity keying the ceiling and split caches: the Windows render-adapter LUID, the
    /// Linux `CUcontext`. Advisory: a collision costs one failed open and a re-search.
    pub gpu: u64,
    /// Next `inputTimeStamp`. `submit_indexed` pins it to the wire index so RFI timestamps stay
    /// 1:1 across rebuilds.
    pub frame_idx: i64,
    pub force_kf: bool,
    /// From `query_caps`. Gates RFI instead of failing later as opaque `InvalidParam`.
    pub rfi_supported: bool,
    pub custom_vbv: bool,
    /// Split mode the live session opened with; reconfigure re-presents it.
    pub split_mode: u32,
    /// `NV_ENC_CAPS_SUPPORT_SUBFRAME_READBACK`: sub-frame is default-on only when advertised.
    pub subframe_cap: bool,
    /// Live sub-frame readback. Every `build_init_params` reads it, so open and reconfigure
    /// present identical init params.
    pub subframe_on: bool,
    /// `PUNKTFUNK_NVENC_SUBFRAME=1`, latched at open. Only log severity reads it.
    pub subframe_forced: bool,
    /// Sub-frame as opened. A return to non-forced split restores it; never turns it on.
    pub subframe_opened_with: bool,
    /// The finish-lock prefix check caught sub-frame bytes the finished AU disowns. Later opens
    /// on this encoder resolve sub-frame off; a fresh encoder retests.
    pub subframe_broken: bool,
    /// Slice count latched at open so reconfigure presents the same slicing.
    pub slices: u32,
    /// H.264/HEVC slices per frame the client takes, `1..=32`. 1 = single-slice: decoders that
    /// never asked can wedge on multi-slice AUs.
    pub client_slices: u32,
    /// [`crate::codec::OpenParams::single_reference`]: turns [`Self::rfi_supported`] off, and the
    /// long-term slots with it. Set before the first open.
    pub single_reference: bool,
    /// `NV_ENC_CAPS_NUM_ENCODER_ENGINES` (`0` = unprobed). The driver accepts a split wider
    /// than the hardware and silently encodes narrower; this is the only honest width.
    pub encoder_engines: u32,
    /// Submit stamp for the split arbiter (sync depth-1 only).
    pub last_submit_at: Option<Instant>,
    /// Whole-AU paced-send time (µs) the host reported; `0` keeps the arbiter out of the
    /// sub-frame trade it cannot price.
    pub send_spread_us: u32,
    pub arbiter: Option<SplitArbiter>,
    /// `sliceOffsets` for the doNotWait sampler, sized at open ([`slice_offsets_len`]).
    slice_offsets: Vec<u32>,
    /// Long-term slots the session opened with (`0` = none: AV1, or no GPU support).
    pub ltr_frames: u32,
    /// The newest frame the client confirmed, while the host holds confirmed references.
    pub reference_floor: Option<crate::codec::Acked>,
    /// What the client confirmed it decoded clean, whatever the link.
    pub confirmed: Option<crate::codec::Acked>,
    /// A wave heals this client's decoder ([`crate::codec::Encoder::set_wave_heals`]).
    pub wave_heals: bool,
    /// The loop's AU wake, which every retrieve thread rings. Outlives each session.
    pub au_wake: crate::AuWake,
}

impl std::ops::Deref for NvSession {
    type Target = Live;
    fn deref(&self) -> &Live {
        &self.live
    }
}

impl std::ops::DerefMut for NvSession {
    fn deref_mut(&mut self) -> &mut Live {
        &mut self.live
    }
}

impl NvSession {
    /// A closed session. The backend sets the input format, depth, chroma and GPU identity.
    pub fn new(
        api: &'static EncodeApi,
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        client_slices: u32,
    ) -> Self {
        Self {
            api,
            live: Live::default(),
            codec,
            codec_guid: super::nvenc_core::codec_guid(codec),
            preset: crate::knobs::get().nvenc_preset.max(1),
            width,
            height,
            fps,
            cycle: session_wave_cycle(codec, height, fps),
            intra_refresh: true,
            bitrate_bps,
            buffer_fmt: nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
            bit_depth: 8,
            chroma_444: false,
            yuv444_supported: false,
            hdr: false,
            hdr_meta: None,
            full_range: false,
            min_qp: MinQp::Off,
            gpu: 0,
            frame_idx: 0,
            force_kf: false,
            rfi_supported: false,
            custom_vbv: false,
            split_mode: DISABLE,
            subframe_cap: false,
            subframe_on: false,
            subframe_forced: false,
            subframe_opened_with: false,
            subframe_broken: false,
            slices: 1,
            // A zero caller is single-slice; 32 is the knob's top.
            client_slices: client_slices.clamp(1, 32),
            single_reference: false,
            encoder_engines: 0,
            last_submit_at: None,
            send_spread_us: 0,
            arbiter: None,
            slice_offsets: Vec::new(),
            ltr_frames: 0,
            reference_floor: None,
            confirmed: None,
            wave_heals: true,
            au_wake: Default::default(),
        }
    }

    /// The live session handle; null while closed.
    pub fn handle(&self) -> *mut c_void {
        self.encoder
    }

    /// Open, pooled and ready: [`Self::finish_open`] ran and no teardown since.
    pub fn inited(&self) -> bool {
        self.inited
    }

    pub fn bitstreams(&self) -> &[nv::NV_ENC_OUTPUT_PTR] {
        &self.bitstreams
    }

    /// In-flight encodes, oldest first.
    pub fn pending(&self) -> &VecDeque<PendingEncode> {
        &self.pending
    }

    /// The two-thread retrieve is running.
    pub fn retrieving(&self) -> bool {
        self.async_rt.is_some()
    }

    /// The bitstream slot the next submit fills; the backend fills its input slot to match.
    pub fn slot(&self) -> usize {
        self.next % POOL
    }

    /// The next submit opens the session: NVENC emits an IDR regardless of pic flags.
    pub fn opening(&self) -> bool {
        self.next == 0
    }

    /// Frames a forced intra refresh wave takes on this session ([`session_wave_cycle`]),
    /// latched when it opens. 0 on a GPU without intra refresh.
    pub fn wave_cycle(&self) -> u32 {
        if self.intra_refresh {
            self.cycle
        } else {
            0
        }
    }

    /// How this session recovers. The driver owns the sweep: it ignores a re-force mid-sweep,
    /// so a loss there queues a fresh wave, and nothing abandons the one in flight. A client
    /// no wave heals gets none.
    fn policy(&self) -> RecoveryPolicy {
        RecoveryPolicy {
            cycle: Some(self.wave_cycle()).filter(|&c| c != 0 && self.wave_heals),
            mid_wave: MidWave::Queue,
            abandons: false,
        }
    }

    /// The wave as [`plan_frame`] reads it. `wave_spoiled` outlives a spoiled close until the
    /// next start frame, which reads it for the span, so only a started wave is spoiled.
    fn recovery(&self) -> Recovery {
        Recovery {
            wave: self.wave,
            spoiled: self.wave_spoiled && self.wave.is_some_and(|w| w.index > 0),
            queued: self.wave_queued,
            tail: self.wave_tail,
        }
    }

    /// A real loss with no clean anchor: a wave heals without one ([`Recovery::lose`]). Its
    /// close still lifts unless a lost frame sits inside its sweep. Nonsense, a range past
    /// the head and a session that cannot wave stay the caller's keyframe.
    fn start_wave(&mut self, first: i64, last: i64) -> bool {
        if first < 0 || first > last || first >= self.frame_idx {
            return false;
        }
        let span_start = self.wave_span.map(|(start, _)| start);
        let spoils = self
            .wave
            .is_some_and(|w| w.spoiled_by(span_start, self.frame_idx, last));
        let Some(next) = self.recovery().lose(&self.policy(), spoils) else {
            return false;
        };
        tracing::debug!(
            first,
            last,
            mid_wave = self.wave.is_some(),
            spoiled = next.spoiled,
            "nvenc RFI: no clean anchor — intra refresh wave"
        );
        (self.wave, self.wave_queued) = (next.wave, next.queued);
        self.wave_tail = next.tail;
        self.wave_spoiled |= next.spoiled;
        true
    }

    /// Whether the picture at `ts` is one the driver must not anchor on: anything before the
    /// latest wave's close.
    fn wave_dirty(&self, ts: i64) -> bool {
        self.wave_span.is_some_and(|(_, close)| ts < close)
    }

    /// One `NV_ENC_CAPS` value for this codec on `enc`; 0 on error ([`encode_cap`]).
    ///
    /// # Safety
    /// `enc` is a live session.
    pub unsafe fn get_cap(&self, enc: *mut c_void, which: nv::NV_ENC_CAPS) -> i32 {
        // SAFETY: per the contract.
        unsafe { encode_cap(self.api, enc, self.codec_guid, which) }
    }

    /// Every cap in [`NvCaps`] from a throwaway session on `target`, and whether the driver
    /// answered them all. A cap it did not answer reads as unsupported.
    ///
    /// # Safety
    /// `target.device` is a live device of `target.device_type` for the call.
    unsafe fn probe_caps(&self, target: OpenTarget) -> Result<(NvCaps, bool)> {
        // SAFETY: per the contract.
        let enc = unsafe { open_session(self.api, target) }
            .map_err(|e| nvenc_status::call_err("open_encode_session_ex (caps probe)", e))?;
        let mut complete = true;
        let mut cap = |which| {
            // SAFETY: `enc` is the live probe session opened above, destroyed right after.
            match unsafe { try_encode_cap(self.api, enc, self.codec_guid, which) } {
                Ok(v) => v,
                Err(_) => {
                    complete = false;
                    0
                }
            }
        };
        use nv::NV_ENC_CAPS as C;
        let caps = NvCaps {
            max_width: cap(C::NV_ENC_CAPS_WIDTH_MAX),
            max_height: cap(C::NV_ENC_CAPS_HEIGHT_MAX),
            ten_bit: cap(C::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE) != 0,
            yuv444: cap(C::NV_ENC_CAPS_SUPPORT_YUV444_ENCODE) != 0,
            rfi: cap(C::NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION) != 0,
            custom_vbv: cap(C::NV_ENC_CAPS_SUPPORT_CUSTOM_VBV_BUF_SIZE) != 0,
            async_encode: cap(C::NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT) != 0,
            subframe: cap(C::NV_ENC_CAPS_SUPPORT_SUBFRAME_READBACK) != 0,
            dynamic_slice: cap(C::NV_ENC_CAPS_SUPPORT_DYNAMIC_SLICE_MODE) != 0,
            engines: cap(C::NV_ENC_CAPS_NUM_ENCODER_ENGINES).max(0) as u32,
            max_ltr: cap(C::NV_ENC_CAPS_NUM_MAX_LTR_FRAMES).max(0) as u32,
            intra_refresh: cap(C::NV_ENC_CAPS_SUPPORT_INTRA_REFRESH) != 0,
        };
        // SAFETY: the probe session opened above; this is its only destroy.
        let _ = unsafe { (self.api.destroy_encoder)(enc) };
        Ok((caps, complete))
    }

    /// The caps for the open ladder: an over-range mode fails here with a reason, not later as an
    /// opaque `InvalidParam` the ladder reads as "bitrate too high". Stores the caps every backend
    /// uses; returns them all. A D3D11 session on a known GPU reuses the first complete answer,
    /// so its open makes one driver session. The CUDA backend asks every time: a probe that
    /// fails there is how it finds a broken context.
    ///
    /// # Safety
    /// `target.device` is a live device of `target.device_type` for the call.
    pub unsafe fn query_caps(&mut self, target: OpenTarget) -> Result<NvCaps> {
        let directx = nv::NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_DIRECTX;
        let key = (self.gpu, self.codec);
        // `0` is an unresolved adapter, not an identity.
        let keep = target.device_type == directx && self.gpu != 0;
        let lock = || known_caps().lock().unwrap_or_else(|e| e.into_inner());
        let known = lock().get(&key).copied().filter(|_| keep);
        let caps = match known {
            Some(caps) => caps,
            None => {
                // SAFETY: per the contract.
                let (caps, complete) = unsafe { self.probe_caps(target) }?;
                if keep && complete {
                    lock().insert(key, caps);
                }
                caps
            }
        };
        let (wmax, hmax) = (caps.max_width, caps.max_height);
        if wmax > 0 && hmax > 0 && (self.width as i32 > wmax || self.height as i32 > hmax) {
            bail!(
                "this GPU's NVENC max encode size for {:?} is {wmax}x{hmax}; client requested \
                 {}x{} (lower the client resolution or use a codec/GPU that supports it)",
                self.codec,
                self.width,
                self.height
            );
        }
        self.yuv444_supported = caps.yuv444;
        if self.chroma_444 && !self.yuv444_supported {
            tracing::warn!("NVENC: this GPU can't 4:4:4 encode — falling back to 4:2:0");
            self.chroma_444 = false;
        }
        self.rfi_supported = caps.rfi && !self.single_reference;
        self.custom_vbv = caps.custom_vbv;
        self.subframe_cap = caps.subframe;
        self.encoder_engines = caps.engines;
        self.intra_refresh = caps.intra_refresh;
        let ltr_codec = matches!(self.codec, Codec::H264 | Codec::H265);
        self.ltr_frames = if self.rfi_supported && ltr_codec {
            caps.max_ltr.min(super::nvenc_core::LTR_FRAMES)
        } else {
            0
        };
        tracing::info!(
            rfi = self.rfi_supported,
            single_reference = self.single_reference,
            ltr_frames = self.ltr_frames,
            custom_vbv = self.custom_vbv,
            yuv444 = self.yuv444_supported,
            async_encode = caps.async_encode,
            subframe_readback = self.subframe_cap,
            dynamic_slice = caps.dynamic_slice,
            engines = self.encoder_engines,
            client_slices = self.client_slices,
            max = %format!("{wmax}x{hmax}"),
            ten_bit = caps.ten_bit,
            probed = known.is_none(),
            "NVENC capabilities"
        );
        Ok(caps)
    }

    /// Refuse a 10-bit stream this GPU can't encode. An 8-bit stream in its place would mislabel the
    /// input's colours, and nothing would tell the host.
    pub fn check_depth(&self, caps: &NvCaps) -> Result<()> {
        if self.bit_depth >= 10 && !caps.ten_bit {
            bail!("this GPU's NVENC has no 10-bit {:?} encode", self.codec);
        }
        Ok(())
    }

    /// Split mode, slice count and sub-frame for the next open, from the probed caps.
    /// The slice count is the client's, unless `PUNKTFUNK_NVENC_SLICES` overrides it.
    /// A measured split verdict beats the static rule ([`open_split_mode`]), except on a
    /// single-slice client: a verdict cached for a sliced session must not turn split on.
    /// A session with completion events (`session_async`, set before this) has no sub-frame
    /// readback; that and `subframe_broken` beat the operator's force.
    pub fn resolve_shape(&mut self) -> u32 {
        let pixel_rate = self.width as u64 * self.height as u64 * self.fps.max(1) as u64;
        let static_mode = resolve_split_mode(
            self.codec,
            self.bit_depth,
            pixel_rate,
            self.encoder_engines,
            self.client_slices,
        );
        let split_mode = if self.client_slices <= 1 {
            static_mode
        } else {
            open_split_mode(static_mode, &self.split_key())
        };
        self.slices = resolve_slices(self.codec, self.client_slices);
        let subframe = resolve_subframe(self.slices, self.subframe_cap)
            && !self.subframe_broken
            && !self.session_async;
        self.subframe_forced = subframe_env_forced();
        if self.subframe_forced && !subframe {
            tracing::warn!(
                slices = self.slices,
                completion_events = self.session_async,
                broken_readback = self.subframe_broken,
                "PUNKTFUNK_NVENC_SUBFRAME=1 has no effect: sub-frame readback needs two slices, no \
                 completion events and a driver whose early slices are right"
            );
        }
        // Before the ladder, the ceiling key and the chunked-poll latch: a drop inside
        // `build_init_params` would leave `poll_chunk` busy-polling.
        let (split_mode, subframe) =
            resolve_split_subframe(self.codec, split_mode, subframe, self.subframe_forced);
        self.subframe_on = subframe;
        self.subframe_opened_with = subframe;
        split_mode
    }

    /// Session `NV_ENC_CONFIG` at `bitrate`: the session's preset under ULL tuning plus the
    /// low-latency contract. Open and reconfigure both author it, so a retarget moves only
    /// bitrate and derived VBV.
    ///
    /// # Safety
    /// `enc` is a live session.
    unsafe fn build_config(&self, enc: *mut c_void, bitrate: u64) -> Result<nv::NV_ENC_CONFIG> {
        let mut preset = nv::NV_ENC_PRESET_CONFIG {
            version: nv::NV_ENC_PRESET_CONFIG_VER,
            presetCfg: nv::NV_ENC_CONFIG {
                version: nv::NV_ENC_CONFIG_VER,
                ..seed_config()
            },
            ..seed_preset_config()
        };
        // SAFETY: per the contract; `preset` is a live, version-set local.
        unsafe {
            (self.api.get_encode_preset_config_ex)(
                enc,
                self.codec_guid,
                preset_guid(self.preset),
                nv::NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                &mut preset,
            )
        }
        .nv_ok()
        .map_err(|e| nvenc_status::call_err("get_encode_preset_config_ex", e))?;
        // SAFETY: `presetCfg` is a live, writable field of the local above.
        unsafe { force_frame_mode(&raw mut preset.presetCfg) };
        let mut cfg = preset.presetCfg;
        apply_low_latency_config(
            &mut cfg,
            LowLatencyConfig {
                codec: self.codec,
                bitrate,
                fps: self.fps,
                custom_vbv: self.custom_vbv,
                chroma_444: self.chroma_444,
                full_chroma_input: full_chroma_input(self.buffer_fmt),
                bit_depth: self.bit_depth,
                av1_input_depth_minus8: if ten_bit_input(self.buffer_fmt) { 2 } else { 0 },
                hdr: self.hdr,
                full_range: self.full_range,
                rfi_supported: self.rfi_supported,
                single_reference: self.single_reference,
                intra_refresh_cnt: self.wave_cycle(),
                slices: self.slices,
                ltr_frames: self.ltr_frames,
                min_qp: self.least_qp(),
            },
        );
        Ok(cfg)
    }

    /// The minimum QP of this session's picture, on its codec's scale; 0 is none. NVENC refuses
    /// a session whose configuration it doesn't take, so an open one took it.
    pub fn least_qp(&self) -> u8 {
        let (api, vendor) = (EncoderApi::Nvenc, crate::min_qp::NVIDIA);
        (self.min_qp).limit(api, vendor, self.codec, self.bit_depth, self.hdr)
    }

    /// Identity in the process-lifetime bitrate-ceiling cache.
    pub fn ceiling_key(&self, split_mode: u32) -> CeilingKey {
        CeilingKey {
            gpu: self.gpu,
            codec: self.codec,
            width: self.width,
            height: self.height,
            fps: self.fps,
            bit_depth: self.bit_depth,
            chroma_444: self.chroma_444,
            split_mode,
        }
    }

    /// Identity in the split-verdict cache: the ceiling key minus the split being decided, plus
    /// the widest split this client takes.
    pub fn split_key(&self) -> SplitKey {
        SplitKey {
            gpu: self.gpu,
            codec: self.codec,
            width: self.width,
            height: self.height,
            fps: self.fps,
            bit_depth: self.bit_depth,
            chroma_444: self.chroma_444,
            widest: widest_split(self.codec, self.encoder_engines, self.client_slices),
        }
    }

    /// Open and initialize one session at `bitrate`/`split_mode`. Destroys the handle on
    /// failure: NVENC has no re-init after a failed `initialize_encoder`.
    ///
    /// # Safety
    /// `target.device` is a live device of `target.device_type` for the call.
    unsafe fn try_open_session(
        &self,
        target: OpenTarget,
        bitrate: u64,
        split_mode: u32,
    ) -> Result<*mut c_void> {
        // SAFETY: per the contract.
        let enc = unsafe { open_session(self.api, target) }
            .map_err(|e| nvenc_status::call_err("open_encode_session_ex", e))?;
        // SAFETY: `enc` is the live session opened above.
        let mut cfg = match unsafe { self.build_config(enc, bitrate) } {
            Ok(cfg) => cfg,
            Err(e) => {
                // SAFETY: the session opened above; nothing else holds it.
                let _ = unsafe { (self.api.destroy_encoder)(enc) };
                return Err(e);
            }
        };
        let mut init = build_init_params(
            self.codec_guid,
            preset_guid(self.preset),
            self.width,
            self.height,
            self.fps,
            &mut cfg,
            split_mode,
            self.session_async,
            self.subframe_on,
        );
        // SAFETY: `enc` is live; `init` and the `cfg` it points at outlive the sync call.
        match unsafe { (self.api.initialize_encoder)(enc, &mut init) }.nv_ok() {
            Ok(()) => {
                // The preset picks both. A first pass costs encode time on every frame, and
                // look-ahead holds frames back.
                tracing::info!(
                    two_pass = ?cfg.rcParams.multiPass,
                    look_ahead = cfg.rcParams.enableLookahead() != 0,
                    mbps = bitrate / 1_000_000,
                    min_qp = cfg.rcParams.enableMinQP() * cfg.rcParams.minQP.qpInterP,
                    "NVENC rate control"
                );
                Ok(enc)
            }
            Err(e) => {
                // SAFETY: the session opened above; nothing else holds it.
                let _ = unsafe { (self.api.destroy_encoder)(enc) };
                Err(nvenc_status::call_err("initialize_encoder", e))
            }
        }
    }

    /// Open the session through [`open_at_ceiling`] at `split_mode` ([`Self::resolve_shape`]).
    /// Publishes the handle, the rate and the split that opened, and caches a proven ceiling.
    ///
    /// # Safety
    /// The session is closed, and `target.device` is a live device of `target.device_type`
    /// for the call.
    pub unsafe fn open(&mut self, target: OpenTarget, split_mode: u32) -> Result<()> {
        self.cycle = session_wave_cycle(self.codec, self.height, self.fps);
        // Sized per session, never per frame: the doNotWait sampler hands it to the driver.
        self.slice_offsets
            .resize(slice_offsets_len(self.width, self.height), 0);
        let api = self.api;
        let try_open = |bps, split| {
            // SAFETY: per this fn's contract.
            unsafe { self.try_open_session(target, bps, split) }
        };
        let destroy = |enc| {
            // SAFETY: a session the ladder opened and let go; this is its only destroy.
            let _ = unsafe { (api.destroy_encoder)(enc) };
        };
        let cached = cached_ceiling(&self.ceiling_key(split_mode));
        let opened = open_at_ceiling(self.bitrate_bps, split_mode, cached, try_open, destroy)?;
        if let Some(ceiling) = opened.ceiling {
            store_ceiling(self.ceiling_key(opened.split_mode), ceiling);
        }
        self.encoder = opened.handle;
        self.bitrate_bps = opened.bps;
        self.split_mode = opened.split_mode;
        Ok(())
    }

    /// One output bitstream per pool slot on the session [`Self::open`] published.
    pub fn create_bitstreams(&mut self) -> Result<()> {
        for _ in 0..POOL {
            let mut cb = nv::NV_ENC_CREATE_BITSTREAM_BUFFER {
                version: nv::NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
                ..Default::default()
            };
            ensure_open(self.encoder)?;
            // SAFETY: `encoder` is live (checked); `cb` is a live, version-set local, and its
            // buffer is copied into `bitstreams` before `cb` drops.
            unsafe { (self.api.create_bitstream_buffer)(self.encoder, &mut cb) }
                .nv_ok()
                .map_err(|e| nvenc_status::call_err("create_bitstream_buffer", e))?;
            self.bitstreams.push(cb.bitstreamBuffer);
        }
        Ok(())
    }

    /// Run `run` on thread `name` as this session's two-thread retrieve. Each completion it
    /// sends rings [`Self::au_wake`].
    pub fn start_retrieve(&mut self, name: &str, run: RetrieveLoop) -> Result<()> {
        ensure_open(self.encoder)?;
        let (work_tx, work_rx) = mpsc::sync_channel::<RetrieveJob>(POOL);
        let (tx, done_rx) = mpsc::channel::<RetrieveDone>();
        let done_tx = DoneTx {
            tx,
            wake: self.au_wake.clone(),
        };
        let enc = self.encoder as usize;
        let join = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(enc, work_rx, done_tx))
            .context("spawn NVENC retrieve thread")?;
        self.async_rt = Some(AsyncRetrieve {
            work_tx: Some(work_tx),
            done_rx,
            join: Some(join),
            ready: VecDeque::new(),
        });
        Ok(())
    }

    /// The session is complete: latch chunked poll and arm the split arbiter.
    pub fn finish_open(&mut self) {
        self.inited = !self.encoder.is_null();
        self.subframe_chunks = self.chunks_armable(self.subframe_on);
        if self.subframe_chunks {
            tracing::info!(
                slices = self.slices,
                "NVENC sub-frame chunked poll armed (poll_chunk emits slice-boundary AU chunks)"
            );
        }
        self.arm_split_arbiter();
    }

    /// Chunked poll needs `slices ≥ 2`, sub-frame, and the bitstream lock on this thread: an
    /// async session hands it to the retrieve thread or the caller's event.
    fn chunks_armable(&self, subframe: bool) -> bool {
        self.slices >= 2 && subframe && !self.session_async && self.async_rt.is_none()
    }

    /// Arm a live split experiment (`PUNKTFUNK_NVENC_SPLIT_ARBITRATE=1`). An operator pin
    /// (`PUNKTFUNK_SPLIT_ENCODE`) wins and a cached verdict is not re-run. Sync depth-1 only:
    /// a pipelined or event-driven session keeps frames in flight, so `last_submit_at` names
    /// a newer submit than the AU it is measured against. Needs ≥ 2 engines; never H.264.
    /// Forced HEVC split drops sub-frame, so that trade is priced as a handicap
    /// (`spread × (slices−1)/slices`) or not arbitrated at all.
    fn arm_split_arbiter(&mut self) {
        let knobs = crate::knobs::get();
        if knobs.nvenc_split_arbitrate != 1 {
            return;
        }
        if knobs.split_encode != 0
            || cached_split_verdict(&self.split_key()).is_some()
            || self.session_async
            || self.async_rt.is_some()
            || self.encoder_engines < 2
            || self.codec == Codec::H264
        {
            return;
        }
        let handicap_us = if self.subframe_on && self.codec != Codec::Av1 {
            if self.send_spread_us == 0 || self.slices < 2 {
                tracing::debug!(
                    "NVENC split arbitration skipped: split would cost sub-frame readback and no \
                     send-spread has been reported, so the trade cannot be priced"
                );
                return;
            }
            let slices = self.slices as u64;
            self.send_spread_us as u64 * (slices - 1) / slices
        } else {
            0
        };
        // Challenge with the widest split the client takes unless already there (then DISABLE).
        // Do not challenge AUTO with DISABLE: that parks the session on the slow arm.
        let widest = widest_split(self.codec, self.encoder_engines, self.client_slices);
        let challenger = if self.split_mode == widest {
            DISABLE
        } else {
            widest
        };
        if challenger == self.split_mode {
            return;
        }
        tracing::info!(
            incumbent = self.split_mode,
            challenger,
            handicap_us,
            send_spread_us = self.send_spread_us,
            "NVENC split arbitration armed — measuring both arms on the live session (no IDR)"
        );
        self.arbiter = Some(SplitArbiter::with_handicap(
            self.split_mode,
            challenger,
            handicap_us,
        ));
    }

    /// Move the live session to `mode` without an IDR (`resetEncoder=0` at the current rate).
    /// A refusal restores every field, so the session's own idea of itself stays truthful.
    fn apply_split_mode(&mut self, mode: u32) -> bool {
        let (prev_mode, prev_sub, prev_chunks) =
            (self.split_mode, self.subframe_on, self.subframe_chunks);
        // HEVC cannot hold split and sub-frame. Restore only up to `subframe_opened_with`.
        let (mode, subframe) = resolve_split_subframe(
            self.codec,
            mode,
            self.subframe_opened_with,
            self.subframe_forced,
        );
        self.split_mode = mode;
        self.subframe_on = subframe;
        // `reconfigure_bitrate` does not recompute this latch; a stale true makes
        // `poll_chunk` busy-poll while `numSlices` never advances.
        self.subframe_chunks = self.chunks_armable(subframe);
        if self.reconfigure_bitrate(self.bitrate_bps) {
            true
        } else {
            tracing::warn!(
                from = prev_mode,
                to = mode,
                "NVENC: driver refused the in-place split change — staying put"
            );
            self.split_mode = prev_mode;
            self.subframe_on = prev_sub;
            self.subframe_chunks = prev_chunks;
            false
        }
    }

    /// Split the live session across the engines the client takes, for a caller whose encode is
    /// behind ([`crate::Encoder::widen`]). `No` under an operator pin or a running arbiter, for
    /// a single-slice client, on H.264, with one engine, and on a session that splits already.
    /// The next session of this config opens split ([`open_split_mode`]).
    pub fn widen(&mut self) -> Widened {
        let widest = widest_split(self.codec, self.encoder_engines, self.client_slices);
        let auto = nv::NV_ENC_SPLIT_ENCODE_MODE::NV_ENC_SPLIT_AUTO_MODE as u32;
        if !self.inited
            || crate::knobs::get().split_encode != 0
            || self.arbiter.is_some()
            || self.client_slices <= 1
            || self.codec == Codec::H264
            || self.encoder_engines < 2
            || widest == DISABLE
            || !(self.split_mode == DISABLE || self.split_mode == auto)
        {
            return Widened::No;
        }
        if !self.pending.is_empty() || self.chunk.is_some() {
            return Widened::NotYet;
        }
        let from = self.split_mode;
        if !self.apply_split_mode(widest) {
            return Widened::No;
        }
        store_split_verdict(self.split_key(), widest);
        tracing::info!(
            from,
            split_mode = widest,
            engines = self.encoder_engines,
            "NVENC: one engine was behind cadence — the session now splits each frame across \
             its engines (no IDR)"
        );
        Widened::Yes
    }

    /// Feed the arbiter the submit→AU time of the AU just retrieved.
    fn feed_split_arbiter(&mut self) {
        let Some(encode_us) = self
            .last_submit_at
            .take()
            .map(|t| t.elapsed().as_micros() as u64)
        else {
            return;
        };
        let Some(arb) = self.arbiter.as_mut() else {
            return;
        };
        let action = arb.on_frame(encode_us);
        let done = arb.is_done();
        match action {
            Some(ArbAction::SwitchTo(mode)) => {
                if !self.apply_split_mode(mode) {
                    // The session will not move: abandon rather than compare one arm twice.
                    self.arbiter = None;
                    return;
                }
            }
            Some(ArbAction::Settled(mode)) => store_split_verdict(self.split_key(), mode),
            None => {}
        }
        if done {
            // Switching back to the incumbent settles on the mode now live.
            store_split_verdict(self.split_key(), self.split_mode);
            self.arbiter = None;
        }
    }

    /// Two-thread backpressure: block on the oldest completion until fewer than `cap` encodes
    /// are in flight.
    pub fn wait_below(&mut self, cap: usize) -> Result<()> {
        while self.pending.len() >= cap {
            let Some(rt) = self.async_rt.as_mut() else {
                return Ok(());
            };
            let done = rt
                .done_rx
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| anyhow!("NVENC retrieve stalled (5s) — encoder wedged?"))?;
            self.absorb_done(done)?;
        }
        Ok(())
    }

    /// Map `input.reg`, author this frame's pic params (forced IDR, recovery anchor, wave
    /// start, HDR SEI on every IDR) and submit it into bitstream [`Self::slot`]. A busy engine
    /// gets the picture again, [`BUSY_RETRIES`] times. The frame's plan is spent only once the
    /// picture is queued ([`Self::spend`]): a failed encode leaves the session as it was, and
    /// the retry is the same frame.
    ///
    /// # Safety
    /// The session is open, `input.reg` is registered on it, and its surface holds this frame
    /// (filled, or ordered before the encode) until the AU is retrieved. `input.event` is the
    /// slot's registered completion event or null.
    pub unsafe fn encode(&mut self, input: EncodeInput) -> Result<EncodeTimes> {
        let opening = self.opening();
        let slot = self.slot();
        let mut mp = nv::NV_ENC_MAP_INPUT_RESOURCE {
            version: nv::NV_ENC_MAP_INPUT_RESOURCE_VER,
            registeredResource: input.reg,
            ..Default::default()
        };
        let tm = Instant::now();
        // SAFETY: per the contract; `mp` is a live, version-set local. The mapping is unmapped
        // once: here on a failed encode, else by whoever retires the `pending` entry.
        unsafe { (self.api.map_input_resource)(self.encoder, &mut mp) }
            .nv_ok()
            .map_err(|e| nvenc_status::call_err("map_input_resource", e))?;
        let t_map = tm.elapsed();

        let ts = self.frame_idx;
        let pts = ts as u64;
        let forced = self.force_kf;
        let ltr = self.ltr_peek(ts);
        // The opening frame is an IDR the driver emits unasked: only a forced one is planned
        // as an IDR, which drops the anchor and flushes the wave, queue and all.
        let pending = Pending {
            idr: forced,
            anchor: self.pending_anchor,
            acked: !opening && ltr.is_some_and(|(_, force)| force.is_some()),
            loss: false,
        };
        let plan = plan_frame(self.recovery(), pending, &self.policy());
        let flags = if forced {
            nv::NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR as u32
                | nv::NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS as u32
        } else {
            0
        };
        // The first frame after invalidation, or one that references a confirmed picture.
        let anchor = matches!(plan.refs, FrameRef::Anchor | FrameRef::Acked);
        let (wave, mark) = (plan.wave, plan.mark);
        // P-only + infinite GOP: IDRs are forced, or the opening frame NVENC emits as one.
        // Chunked poll flags early chunks from this before the driver reports `pictureType`.
        let idr = forced || opening;
        // An IDR empties the slots: it marks slot 0 and uses none, so a late loss on the next
        // P still finds it. A wave sits the long-term step out.
        let ltr = match ltr {
            Some(_) if idr => Some((Some(0), None)),
            ltr => ltr.filter(|_| wave.is_none()),
        };
        let mut pic = nv::NV_ENC_PIC_PARAMS {
            version: nv::NV_ENC_PIC_PARAMS_VER,
            inputWidth: self.width,
            inputHeight: self.height,
            inputPitch: input.pitch,
            inputBuffer: mp.mappedResource,
            bufferFmt: mp.mappedBufferFmt,
            outputBitstream: self.bitstreams[slot],
            pictureStruct: nv::NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
            inputTimeStamp: pts,
            encodePicFlags: flags,
            completionEvent: input.event,
            ..seed_pic_params()
        };

        // In-band HDR10 SEI on every IDR: ST.2086 mastering + CEA-861.3 CLL. AV1 carries them
        // as metadata OBUs instead. The scratch outlives `encode_picture`.
        let mastering_sei = self
            .hdr_meta
            .map(|m| pf_frame::hdr::hevc_mastering_display_sei(&m));
        let cll_sei = self
            .hdr_meta
            .map(|m| pf_frame::hdr::hevc_content_light_level_sei(&m));
        let mut sei: Vec<nv::NV_ENC_SEI_PAYLOAD> = Vec::new();
        if idr && self.hdr {
            if let Some(p) = mastering_sei.as_ref() {
                sei.push(nv::NV_ENC_SEI_PAYLOAD {
                    payloadSize: p.len() as u32,
                    payloadType: pf_frame::hdr::SEI_TYPE_MASTERING_DISPLAY_COLOUR_VOLUME,
                    payload: p.as_ptr().cast_mut(),
                });
            }
            if let Some(p) = cll_sei.as_ref() {
                sei.push(nv::NV_ENC_SEI_PAYLOAD {
                    payloadSize: p.len() as u32,
                    payloadType: pf_frame::hdr::SEI_TYPE_CONTENT_LIGHT_LEVEL_INFO,
                    payload: p.as_ptr().cast_mut(),
                });
            }
        }

        // The wave's start frame: the driver sweeps the picture over `cycle` frames from here.
        // Zero on every other frame. AV1 never waves. Union-arm writes are safe.
        let force_cnt = wave.filter(|w| w.index == 0).map_or(0, |w| w.cycle);
        match self.codec {
            Codec::H265 => {
                pic.codecPicParams
                    .hevcPicParams
                    .forceIntraRefreshWithFrameCnt = force_cnt;
            }
            Codec::H264 => {
                pic.codecPicParams
                    .h264PicParams
                    .forceIntraRefreshWithFrameCnt = force_cnt;
            }
            Codec::Av1 => {}
            Codec::PyroWave => unreachable!("PyroWave never opens the direct-NVENC backend"),
        }
        if let Some((mark, force)) = ltr {
            let bitmap = force.map_or(0, |(slot, _)| 1u32 << slot);
            let (mark, mark_idx) = mark.map_or((0, 0), |m| (1, m as u32));
            match self.codec {
                // SAFETY: H.264 session: `h264PicParams` is the active arm.
                Codec::H264 => unsafe {
                    let p = &mut pic.codecPicParams.h264PicParams;
                    p.set_ltrMarkFrame(mark);
                    p.ltrMarkFrameIdx = mark_idx;
                    p.set_ltrUseFrames(u32::from(bitmap != 0));
                    p.ltrUseFrameBitmap = bitmap;
                },
                // SAFETY: HEVC session: `hevcPicParams` is the active arm.
                Codec::H265 => unsafe {
                    let p = &mut pic.codecPicParams.hevcPicParams;
                    p.set_ltrMarkFrame(mark);
                    p.ltrMarkFrameIdx = mark_idx;
                    p.set_ltrUseFrames(u32::from(bitmap != 0));
                    p.ltrUseFrameBitmap = bitmap;
                },
                Codec::Av1 | Codec::PyroWave => {}
            }
        }
        if !sei.is_empty() {
            match self.codec {
                Codec::H265 => {
                    pic.codecPicParams.hevcPicParams.seiPayloadArray = sei.as_mut_ptr();
                    pic.codecPicParams.hevcPicParams.seiPayloadArrayCnt = sei.len() as u32;
                }
                Codec::H264 => {
                    pic.codecPicParams.h264PicParams.seiPayloadArray = sei.as_mut_ptr();
                    pic.codecPicParams.h264PicParams.seiPayloadArrayCnt = sei.len() as u32;
                }
                Codec::Av1 => {}
                Codec::PyroWave => unreachable!("PyroWave never opens the direct-NVENC backend"),
            }
        }
        let tp = Instant::now();
        let mut busy = 0;
        let status = loop {
            // SAFETY: the session is open; `pic` names the mapping above and a pool bitstream,
            // and the SEI scratch it points at lives until this sync call returns.
            let status = unsafe { (self.api.encode_picture)(self.encoder, &mut pic) };
            if status != nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY || busy == BUSY_RETRIES {
                break status;
            }
            busy += 1;
            std::thread::sleep(BUSY_WAIT);
        };
        if busy > 0 {
            tracing::debug!(busy, ?status, "NVENC engine busy at submit");
        }
        if let Err(e) = status.nv_ok() {
            // Nothing owns the mapping yet; left mapped, the slot's next map fails too.
            // SAFETY: the mapping made above on this session, unmapped once.
            let _ = unsafe { (self.api.unmap_input_resource)(self.encoder, mp.mappedResource) };
            return Err(nvenc_status::call_err("encode_picture", e));
        }
        let t_pic = tp.elapsed();
        self.spend(ts, idr, plan, ltr);
        self.next += 1;
        let bs = self.bitstreams[slot];
        self.pending.push_back(PendingEncode {
            bs,
            map: mp.mappedResource,
            pts_ns: input.pts_ns,
            anchor,
            idr_hint: idr,
            mark,
            _hold: input.hold,
        });
        // The arbiter's cost clock; meaningful only on the sync depth-1 path it arms on.
        self.last_submit_at = Some(Instant::now());
        // The channel holds POOL jobs and in-flight stays below it, so this send never blocks.
        // A dead thread would strand this AU: the caller rebuilds.
        if let Some(rt) = &self.async_rt {
            let job = RetrieveJob {
                bs: bs as usize,
                event: input.event as usize,
            };
            if rt.work_tx.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
                bail!("NVENC retrieve thread gone — rebuilding the session");
            }
        }
        Ok(EncodeTimes {
            map: t_map,
            pic: t_pic,
        })
    }

    /// Frame `ts` is queued: spend what its plan took. An IDR flushes the DPB, so no later
    /// anchor lies before it. A forced one also ends the distrust, and nothing before it stays
    /// in a wave's span.
    fn spend(&mut self, ts: i64, idr: bool, plan: FramePlan, ltr: Option<LtrStep>) {
        self.frame_idx = ts + 1;
        self.pending_anchor = false;
        if idr {
            (self.last_idr, self.anchor_floor) = (ts, ts);
        }
        if std::mem::take(&mut self.force_kf) {
            self.distrusted = None;
            self.wave_span = self.wave_span.map(|(s, close)| (s, close.min(ts)));
        }
        if let Some(w) = plan.wave.filter(|w| w.index == 0) {
            // A wave after a spoiled one keeps the spoiled pictures dirty too.
            let start = match self.wave_span {
                Some((s, _)) if self.wave_spoiled => s,
                _ => ts,
            };
            self.wave_span = Some((start, ts + i64::from(w.cycle) - 1));
        }
        (self.wave, self.wave_queued) = (plan.next.wave, plan.next.queued);
        self.wave_tail = plan.next.tail;
        let spoiled_close = plan.dirty && plan.wave.is_some_and(Wave::closes);
        self.wave_spoiled = plan.next.spoiled || spoiled_close;
        self.ltr_mark(ts, idr, ltr);
    }

    /// The long-term step frame `ts` would take: the slot it marks and the one it forces.
    /// Under confirmed references, the newest confirmed slot ([`crate::rfi::ltr_acked_step`]);
    /// otherwise the kept candidate's mark ([`crate::rfi::Kept`]) and a late loss's anchor.
    /// One frame in [`crate::rfi::KEEP_REACH`] takes no mark. `None` without long-term slots.
    fn ltr_peek(&mut self, ts: i64) -> Option<LtrStep> {
        let n = self.ltr_frames as usize;
        if self.ltr_slots.len() != n {
            self.ltr_slots = vec![None; n];
            self.ltr_next = 0;
        }
        if n == 0 {
            return None;
        }
        let slots = &self.live.ltr_slots;
        let force = self.live.ltr_force.and_then(|f| slots[f].map(|w| (f, w)));
        let markable = ts - self.live.ltr_unmarked < crate::rfi::KEEP_REACH;
        if let Some(acked) = self.reference_floor {
            // A kept anchor outranks the newest confirmed slot, which reaches back less far.
            let (mark, confirmed) = crate::rfi::ltr_acked_step(slots, &acked, ts, self.ltr_next);
            let mark = mark.filter(|&m| markable && force.is_none_or(|(f, _)| f != m));
            return Some((mark, force.or(confirmed)));
        }
        let mut kept = self.live.kept;
        let keep = kept.step(ts, markable, self.confirmed.as_ref(), |w| {
            slots.contains(&Some(w))
        });
        let free =
            |s: usize| slots[s].is_none_or(|w| !kept.holds(w)) && force.is_none_or(|(f, _)| f != s);
        let mark = keep
            .then(|| {
                (0..n)
                    .map(|k| (self.live.ltr_next + k) % n)
                    .find(|&s| free(s))
            })
            .flatten();
        Some((mark, force))
    }

    /// Record frame `ts` in the slot table: an IDR empties it, a step's mark fills its slot,
    /// and the kept pair follows what the slots hold.
    fn ltr_mark(&mut self, ts: i64, idr: bool, step: Option<LtrStep>) {
        let live = &mut self.live;
        if idr {
            live.ltr_slots.fill(None);
            live.ltr_held = 0;
            live.ltr_next = 0;
        }
        live.ltr_force = None;
        let marked = matches!(step, Some((Some(_), _)));
        if idr || !marked {
            live.ltr_unmarked = ts;
        }
        if let Some((Some(m), _)) = step {
            live.ltr_slots[m] = Some(ts);
            live.ltr_held |= 1 << m;
            live.ltr_next = (m + 1) % live.ltr_slots.len();
        }
        if self.reference_floor.is_none() {
            let slots = &live.ltr_slots;
            live.kept.step(ts, marked, self.confirmed.as_ref(), |w| {
                slots.contains(&Some(w))
            });
        }
    }

    /// Empty every long-term slot a loss from `first` reached: each later picture chains from
    /// the lost one.
    fn taint_ltr_from(&mut self, first: i64) {
        self.keep_ltr(|w| w < first);
    }

    /// Empty every long-term slot whose picture fails `clean`. Under confirmed references the
    /// slots stay: there the floor's own acks decide.
    fn keep_ltr(&mut self, clean: impl Fn(i64) -> bool) {
        if self.reference_floor.is_none() {
            for w in &mut self.live.ltr_slots {
                *w = w.filter(|&w| clean(w));
            }
        }
    }

    /// A loss the short-term window no longer reaches: the newest long-term picture before it
    /// becomes the next frame's only reference, which the client holds however late the report
    /// came. Under confirmed references only a confirmed one qualifies. `None` when none
    /// predates the loss, or `first` is not yet coded. The driver is not told about the damaged
    /// pictures, so the range and [`Live::anchor_floor`] keep the planner off them.
    fn force_kept(&mut self, first: i64) -> Option<bool> {
        if first < 0 || first >= self.frame_idx {
            return None;
        }
        let floor = self.reference_floor;
        let clean = |w: i64| w < first && floor.is_none_or(|a| a.contains(w));
        let (slot, wire) = self
            .ltr_slots
            .iter()
            .enumerate()
            .filter_map(|(s, w)| w.filter(|&w| clean(w)).map(|w| (s, w)))
            .max_by_key(|&(_, w)| w)?;
        self.live.ltr_force = Some(slot);
        self.pending_anchor = true;
        self.last_rfi_range = Some((first, self.frame_idx - 1));
        self.anchor_floor = self.frame_idx;
        tracing::debug!(
            first,
            slot,
            wire,
            "nvenc RFI: the DPB is past the loss — anchoring on a kept long-term picture"
        );
        Some(true)
    }

    /// Unmap one retired input.
    ///
    /// # Safety
    /// `map` is null or a mapping on the live session, not yet unmapped.
    unsafe fn unmap(&self, map: nv::NV_ENC_INPUT_PTR) {
        if !map.is_null() {
            // SAFETY: per the contract.
            let _ = unsafe { (self.api.unmap_input_resource)(self.encoder, map) };
        }
    }

    /// AV1 keyframes carry the HDR volume as metadata OBUs after the sequence header; NVENC
    /// writes none itself.
    fn av1_hdr_obus(&self, mut data: Vec<u8>, keyframe: bool) -> Vec<u8> {
        if let Some(m) = self
            .hdr_meta
            .filter(|_| keyframe && self.hdr && self.codec == Codec::Av1)
        {
            let obus = pf_frame::hdr::av1_hdr_metadata_obus(&m);
            pf_frame::hdr::av1_insert_before_frame(&mut data, &obus);
        }
        data
    }

    /// Fold one retrieve-thread completion in on the encode thread: pop the oldest `pending`,
    /// check the pairing, unmap, queue the AU. A retrieve error surfaces after the unmap so the
    /// rebuild starts from clean state.
    fn absorb_done(&mut self, done: RetrieveDone) -> Result<()> {
        let Some(p) = self.pending.pop_front() else {
            bail!("NVENC retrieve: completion with no in-flight frame (pairing bug)");
        };
        if p.bs as usize != done.bs {
            bail!("NVENC retrieve: completion out of order (pairing bug)");
        }
        // SAFETY: `p.map` is the mapping `encode` recorded for this completed encode on the live
        // session (`async_rt` exists only while it is open); unmapped once, here.
        unsafe { self.unmap(p.map) };
        let (data, keyframe, avg_qp) = done.result.map_err(|e| anyhow!("{e}"))?;
        self.note_slices(&[], &data);
        let data = self.av1_hdr_obus(data, keyframe);
        self.async_rt
            .as_mut()
            .expect("absorb_done is only reachable with a retrieve thread")
            .ready
            .push_back((
                EncodedFrame {
                    data,
                    pts_ns: p.pts_ns,
                    keyframe,
                    recovery_anchor: p.anchor,
                    recovery_point: p.mark.point(),
                    recovery_close: p.mark.close(),
                    chunk_aligned: false,
                },
                avg_qp,
            ));
        Ok(())
    }

    /// The oldest AU. Two-thread: a non-blocking drain, `None` while in flight. Otherwise a
    /// blocking lock on the oldest encode.
    pub fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        // A partially-chunked AU must finish through `poll_chunk`; a whole-AU poll would
        // double-emit.
        if self.chunk.is_some() {
            bail!("NVENC poll() called mid-chunked-AU — drain it via poll_chunk (caller bug)");
        }
        if self.async_rt.is_some() {
            while let Some(done) = self
                .async_rt
                .as_mut()
                .and_then(|rt| rt.done_rx.try_recv().ok())
            {
                self.absorb_done(done)?;
            }
            if let Some((au, qp)) = self.async_rt.as_mut().and_then(|rt| rt.ready.pop_front()) {
                self.last_qp = Some(qp);
                return Ok(Some(au));
            }
            self.last_qp = None;
            return Ok(None);
        }
        let Some(p) = self.pending.pop_front() else {
            self.last_qp = None;
            return Ok(None);
        };
        // SAFETY: a `pending` entry implies the live session and a submitted encode on `p.bs`.
        // The blocking lock copies, then unlocks.
        let lock = match unsafe { BitstreamLock::new(self.api, self.encoder, p.bs, false, None) } {
            Ok(lock) => lock,
            Err(e) => {
                // SAFETY: the mapping for this retired encode, unmapped once. As in
                // `absorb_done`, the error surfaces after it so the rebuild starts clean.
                unsafe { self.unmap(p.map) };
                return Err(nvenc_status::call_err("lock_bitstream", e));
            }
        };
        let data = crate::au_pool::copied(lock.bytes());
        let keyframe = lock.keyframe();
        self.last_qp = Some(lock.avg_qp());
        let unlocked = lock.unlock();
        // SAFETY: the mapping for this retired encode, unmapped once.
        unsafe { self.unmap(p.map) };
        unlocked.map_err(|e| nvenc_status::call_err("unlock_bitstream", e))?;
        self.note_slices(&[], &data);
        // Sync depth-1: the lock blocked until the ASIC finished.
        self.feed_split_arbiter();
        let data = self.av1_hdr_obus(data, keyframe);
        Ok(Some(EncodedFrame {
            data,
            pts_ns: p.pts_ns,
            keyframe,
            recovery_anchor: p.anchor,
            recovery_point: p.mark.point(),
            recovery_close: p.mark.close(),
            chunk_aligned: false,
        }))
    }

    /// Count the slices of this session's first finished AU, `head` then `tail`, and log them
    /// beside the count it was opened with. NAL-aligned halves, so no slice spans them.
    fn note_slices(&mut self, head: &[u8], tail: &[u8]) {
        if self.slices_cut.is_some() || self.codec == Codec::Av1 {
            return;
        }
        let cut = slice_count(self.codec, head) + slice_count(self.codec, tail);
        if cut == 0 {
            return;
        }
        self.slices_cut = Some(cut);
        tracing::info!(
            asked = self.slices,
            cut,
            codec = ?self.codec,
            width = self.width,
            height = self.height,
            "NVENC slices per picture"
        );
    }

    /// Average quantizer of the frame last handed out by [`Self::poll`] or by the final chunk of
    /// [`Self::poll_chunk`].
    pub fn last_avg_qp(&self) -> Option<u32> {
        self.last_qp
    }
    /// Chunked poll is live now. Dynamic: pipelined escalation and teardown both drop it.
    pub fn supports_chunked_poll(&self) -> bool {
        self.subframe_chunks && self.async_rt.is_none()
    }

    /// Slice-boundary chunks of the oldest AU: sample it with doNotWait locks for ~2 frame
    /// intervals, then finish through one blocking lock. The sample that sees the AU complete
    /// ([`sample_complete`]) ends the wait, and on a driver that hands a complete AU out once
    /// (R620) it is the finish. A finish that disowns the sampled bytes latches sub-frame off.
    /// A session that cannot chunk hands out one whole-AU chunk.
    pub fn poll_chunk(&mut self) -> Result<Option<AuChunk>> {
        if !self.supports_chunked_poll() && self.chunk.is_none() {
            return Ok(self.poll()?.map(AuChunk::whole));
        }
        let Some(front) = self.pending.front() else {
            self.last_qp = None;
            return Ok(None);
        };
        let (bs, pts_ns, anchor, idr_hint, mark) = (
            front.bs,
            front.pts_ns,
            front.anchor,
            front.idr_hint,
            front.mark,
        );
        // Bounds the wait on a picture that encodes slower than the stream runs.
        let budget = Duration::from_micros(2_000_000 / self.fps.max(1) as u64);
        let cut = self.slices_cut.unwrap_or(self.slices).min(self.slices);
        let t0 = Instant::now();
        // The most bytes this call's samples showed. An earlier call's ended in a chunk, which
        // `emitted` covers.
        let mut seen = 0;
        // The sample that showed the complete AU, as [`unsent_tail`] judges it, along with its
        // average quantizer. R620 hands a complete AU out once, to that sample.
        let mut complete: Option<(usize, Option<Vec<u8>>, u32)> = None;
        loop {
            let emitted = self.chunk.as_ref().map_or(0, |c| c.emitted);
            let slices_out = self.chunk.as_ref().map_or(0, |c| c.slices_out);
            // SAFETY: `bs` is the front `pending` bitstream on the live session. `open` sized
            // `slice_offsets` for this frame.
            let lock = unsafe {
                BitstreamLock::new(
                    self.api,
                    self.encoder,
                    bs,
                    true,
                    Some(&mut self.slice_offsets),
                )
            };
            // LOCK_BUSY = not ready. The finishing blocking lock owns real failures.
            if let Ok(lock) = lock {
                let n = lock.info().numSlices;
                let bytes = lock.bytes().len();
                seen = seen.max(bytes);
                if sample_complete(lock.info().hwEncodeStatus, n, cut) {
                    // Every slice readable: finish through the blocking lock (a sample alone is
                    // not trusted across driver branches), with this read in hand.
                    let shadow = self.chunk.as_ref().map_or(&[][..], |c| &c.shadow[..]);
                    let (total, tail) = unsent_tail(shadow, emitted, seen, lock.bytes());
                    complete = Some((total, tail, lock.avg_qp()));
                    drop(lock);
                    break;
                }
                if bytes > emitted && slice_ready(n, slices_out, &lock.bytes()[emitted..]) {
                    // New slice(s): cut `[emitted..bytes)`, contiguous Annex-B on a NAL boundary.
                    let data = crate::au_pool::copied(&lock.bytes()[emitted..]);
                    lock.unlock()
                        .map_err(|e| nvenc_status::call_err("unlock_bitstream (chunk)", e))?;
                    let cs = self.chunk.get_or_insert_with(ChunkState::new);
                    cs.shadow.extend_from_slice(&data);
                    let first = !cs.opened;
                    cs.opened = true;
                    cs.emitted = bytes;
                    cs.slices_out = n;
                    self.last_qp = None;
                    return Ok(Some(AuChunk {
                        data,
                        pts_ns,
                        keyframe: idr_hint,
                        recovery_anchor: anchor,
                        recovery_point: mark.point(),
                        recovery_close: mark.close(),
                        chunk_aligned: false,
                        first,
                        last: false,
                    }));
                }
            }
            if t0.elapsed() > budget {
                break;
            }
            std::thread::sleep(CHUNK_SAMPLE_INTERVAL);
        }

        // The AU tail must not ride a +1 tick (depth-1 pump contract).
        let p = self.pending.pop_front().expect("front() checked above");
        // This AU ends here however the finish goes: a stale cursor would cut the next one.
        let cs = self.chunk.take().unwrap_or_else(ChunkState::new);
        // SAFETY: as in `poll`: the popped encode on the live session. Every read of the locked
        // bytes happens before its unlock.
        let lock = match unsafe { BitstreamLock::new(self.api, self.encoder, p.bs, false, None) } {
            Ok(lock) => lock,
            Err(e) => {
                // SAFETY: the mapping for this retired encode, unmapped once, error or not.
                unsafe { self.unmap(p.map) };
                return Err(nvenc_status::call_err("lock_bitstream (chunk finish)", e));
            }
        };
        // An empty finish after a sample saw the AU complete: that sample took it.
        let (total, tail, avg_qp) = match (lock.bytes(), complete) {
            ([], Some((total, tail, qp))) => (total, tail, qp),
            (full, sampled) => {
                // The finish has the bytes: the sample's tail goes back unused.
                if let Some((_, Some(spare), _)) = sampled {
                    crate::au_pool::give(spare);
                }
                let (total, tail) = unsent_tail(&cs.shadow, cs.emitted, seen, full);
                (total, tail, lock.avg_qp())
            }
        };
        // The finished AU must start with the emitted bytes and must not be empty after a sample
        // saw bytes, or the wire carries undetectable corruption. Latch sub-frame off and bail
        // into stall recovery (rebuild without sub-frame, IDR).
        let Some(data) = tail else {
            drop(lock);
            // SAFETY: the mapping for this retired encode, unmapped once.
            unsafe { self.unmap(p.map) };
            self.subframe_broken = true;
            tracing::warn!(
                emitted = cs.emitted,
                seen,
                total,
                "NVENC sub-frame readback diverged from the finished AU — this driver's early \
                 slice publishes cannot be trusted; disarming sub-frame for every later session \
                 open and rebuilding the encoder"
            );
            bail!(
                "NVENC chunked poll: sub-frame readback diverged from the finished AU ({} bytes \
                 emitted, {} total) — sub-frame disarmed, rebuild required",
                cs.emitted,
                total
            );
        };
        let keyframe = lock.keyframe();
        self.last_qp = Some(avg_qp);
        let unlocked = lock.unlock();
        // SAFETY: the mapping for this retired encode, unmapped once.
        unsafe { self.unmap(p.map) };
        unlocked.map_err(|e| nvenc_status::call_err("unlock_bitstream (chunk finish)", e))?;
        self.note_slices(&cs.shadow, &data);
        if cs.opened && keyframe != p.idr_hint {
            // P-only + infinite GOP never diverges; if it did, earlier chunks had the wrong flag.
            tracing::warn!(
                predicted = p.idr_hint,
                actual = keyframe,
                "NVENC chunked poll: picture type diverged from the submit-time prediction"
            );
        }
        // A sub-frame session finishes here: without this feed its incumbent is invisible and
        // the experiment never concludes.
        self.feed_split_arbiter();
        Ok(Some(AuChunk {
            data,
            pts_ns: p.pts_ns,
            keyframe,
            recovery_anchor: p.anchor,
            recovery_point: p.mark.point(),
            recovery_close: p.mark.close(),
            chunk_aligned: false,
            first: !cs.opened,
            last: true,
        }))
    }

    /// The loop withdrew its trust in every resident reference
    /// ([`crate::codec::Encoder::distrust_references`]). An anchor not yet coded names one of
    /// them, so it is dropped. A long-term picture the client did not confirm may hold the
    /// damage, so its slot goes: the latch ends before the picture does.
    pub fn distrust(&mut self) {
        self.distrusted = Some(self.frame_idx);
        self.pending_anchor = false;
        self.live.ltr_force = None;
        let confirmed = self.confirmed;
        self.keep_ltr(|w| confirmed.is_some_and(|c| c.contains(w)));
    }

    /// Range RFI ([`plan_range_recovery`]) with the wave as the no-anchor answer: distrusted
    /// references anchor nothing, and a wave needs no anchor. A range that ends before the last
    /// IDR is healed, so it changes nothing. One that holds the IDR has no anchor: that IDR
    /// flushed every older picture. `false` = the caller forces an IDR: a nonsense range, no
    /// session, no GPU support, or no wave either.
    pub fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
        if self.encoder.is_null() || !self.rfi_supported || first < 0 || first > last {
            return false;
        }
        if last < self.last_idr {
            return true;
        }
        self.taint_ltr_from(first);
        // A frame coded since the distrust decoded clean at the client: its chain is whole. A
        // long-term picture marked between the two is not on that evidence.
        if let Some((at, c)) = self.distrusted.zip(self.confirmed) {
            if c.last >= at {
                self.distrusted = None;
                self.keep_ltr(|w| w < at || w > c.last || c.contains(w));
            }
        }
        // A sweep in flight answers every ask until it closes. The driver neither honours an
        // invalidation mid-sweep nor keeps sweeping after one, and an anchor tagged there
        // lifts the client onto damage that only the next IDR clears.
        if self.distrusted.is_some() || self.wave.is_some() || super::nvenc_core::wave_always() {
            return self.start_wave(first, last);
        }
        let short_term = super::nvenc_core::RFI_DPB.saturating_sub(self.ltr_held.count_ones());
        let since_floor = (self.frame_idx - self.anchor_floor).max(0);
        let short_term = i64::from(short_term).min(since_floor) as u32;
        match plan_range_recovery(first, last, self.frame_idx, self.last_rfi_range, short_term) {
            // Answered. An anchor still armed is that answer. Past it, the next frame is clean
            // only on a kept picture; with none it goes untagged, and an anchor the client lost
            // comes back as its own ask.
            RangePlan::Covered => {
                if !self.pending_anchor {
                    self.force_kept(first);
                }
                true
            }
            RangePlan::Decline => self
                .force_kept(first)
                .unwrap_or_else(|| self.start_wave(first, last)),
            RangePlan::Invalidate { first, last } => {
                // The driver would anchor on `first - 1`; a part-dirty wave picture there would
                // lift the client onto damage, so a kept picture or a wave answers instead.
                if self.wave_dirty(first - 1) {
                    return self
                        .force_kept(first)
                        .unwrap_or_else(|| self.start_wave(first, last));
                }
                // `inputTimeStamp` is the wire index, so the lost range maps 1:1 onto NVENC
                // timestamps across rebuilds.
                for ts in first..=last {
                    // SAFETY: the live session (checked non-null) on the encode thread; each
                    // `ts` lies in `[oldest_in_dpb, frame_idx - 1]`, a frame still in the DPB.
                    let st = unsafe { (self.api.invalidate_ref_frames)(self.encoder, ts as u64) };
                    if st.nv_ok().is_err() {
                        // H.264 refuses a range that leaves only long-term pictures, as a loss
                        // right behind an IDR does. It takes a frame forced onto one of them.
                        return self.force_kept(first).unwrap_or(false);
                    }
                }
                self.last_rfi_range = Some((first, last));
                self.pending_anchor = true;
                for slot in &mut self.ltr_slots {
                    if slot.is_some_and(|w| (first..=last).contains(&w)) {
                        *slot = None;
                    }
                }
                true
            }
        }
    }

    /// Retarget the live session in place, within the known codec-level ceiling. A raise the driver
    /// refuses ends at the highest rate it takes ([`Self::settle_below`]); `bitrate_bps` is what
    /// runs. `false` = any other failure: the rate is unchanged and the caller may rebuild.
    pub fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        if !self.inited {
            // No live session yet: the lazy open runs at the new rate.
            self.bitrate_bps = bps;
            return true;
        }
        let bps = match cached_ceiling(&self.ceiling_key(self.split_mode)) {
            Some(ceiling) => bps.min(ceiling),
            None => bps,
        };
        let refusal = match self.try_rate(bps) {
            Ok(()) => {
                self.bitrate_bps = bps;
                return true;
            }
            Err(e) => e,
        };
        let raise = bps > self.bitrate_bps && nvenc_status::is_param_rejection(&refusal);
        if raise && self.settle_below(bps) {
            return true;
        }
        tracing::warn!(
            error = %format!("{refusal:#}"),
            mbps = bps / 1_000_000,
            "NVENC refused the in-place rate"
        );
        false
    }

    /// One in-place retarget to `bps`: no reset, no IDR, same init params but the rate.
    fn try_rate(&self, bps: u64) -> Result<()> {
        ensure_open(self.encoder)?;
        // SAFETY: the live session (checked), on the encode thread between submit and poll.
        let mut cfg = unsafe { self.build_config(self.encoder, bps) }?;
        let mut params = nv::NV_ENC_RECONFIGURE_PARAMS {
            version: nv::NV_ENC_RECONFIGURE_PARAMS_VER,
            // The session's recorded state, never a fresh env read: an env re-read could flip
            // `enableSubFrameWrite` mid-session.
            reInitEncodeParams: build_init_params(
                self.codec_guid,
                preset_guid(self.preset),
                self.width,
                self.height,
                self.fps,
                &mut cfg,
                self.split_mode,
                self.session_async,
                self.subframe_on,
            ),
            ..Default::default()
        };
        // Keep RC state and the reference chain: no reset, no IDR.
        params.set_resetEncoder(0);
        params.set_forceIDR(0);
        // SAFETY: the live session (above); `params` and the `cfg` it points at outlive this
        // sync call. A submit-side call: the retrieve thread only locks bitstreams.
        unsafe { (self.api.reconfigure_encoder)(self.encoder, &mut params) }
            .nv_ok()
            .map_err(|e| nvenc_status::call_err("reconfigure_encoder", e))
    }

    /// The driver refused `refused`, above the running rate: search between the two in place and
    /// run at the highest rate it takes, to within 20 Mbps. That rate is the codec-level ceiling
    /// later asks and opens clamp to. `false` = the search found nothing out: the running rate is
    /// refused as well, or a failure that is not about the rate came first.
    fn settle_below(&mut self, refused: u64) -> bool {
        const TOL_BPS: u64 = 20_000_000;
        let from = self.bitrate_bps;
        let mut hi = refused;
        while hi > self.bitrate_bps + TOL_BPS {
            let mid = self.bitrate_bps + (hi - self.bitrate_bps) / 2;
            match self.try_rate(mid) {
                Ok(()) => self.bitrate_bps = mid,
                Err(e) if nvenc_status::is_param_rejection(&e) => hi = mid,
                // Unproven: keep what the search reached, and no ceiling.
                Err(_) => return self.bitrate_bps > from,
            }
        }
        if self.bitrate_bps == from && self.try_rate(from).is_err() {
            return false;
        }
        store_ceiling(self.ceiling_key(self.split_mode), self.bitrate_bps);
        tracing::warn!(
            asked_mbps = refused / 1_000_000,
            applied_mbps = self.bitrate_bps / 1_000_000,
            "NVENC takes no higher rate for this codec and mode — running at the most it accepts"
        );
        true
    }

    /// Wait for every encode in flight, oldest first: NVENC reads an input until the lock on its
    /// bitstream returned, so only then may it be unmapped. `signalled(slot, wait)` waits at most
    /// `wait` for the slot's completion event. `false` = one still runs at `deadline`. The
    /// two-thread retrieve drains itself in [`Self::stop_within`].
    pub fn finish_pending(
        &self,
        deadline: Instant,
        signalled: impl Fn(usize, Duration) -> bool,
    ) -> bool {
        // The caller may have consumed an auto-reset signal and stopped before its poll, so the
        // driver is asked too, this often.
        const STEP: Duration = Duration::from_millis(5);
        let lock = |bs, do_not_wait| {
            // SAFETY: a `pending` entry implies the live session and a submitted encode on `bs`.
            unsafe { BitstreamLock::new(self.api, self.encoder, bs, do_not_wait, None) }
        };
        let finished = |bs| {
            let slot = self.bitstreams.iter().position(|&b| b == bs);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if slot.is_some_and(|s| signalled(s, left.min(STEP))) {
                    // Done, so this returns at once.
                    drop(lock(bs, false));
                    return true;
                }
                if lock(bs, true).is_ok_and(|l| l.info().hwEncodeStatus == HW_ENCODE_DONE) {
                    return true;
                }
                if left.is_zero() {
                    return false;
                }
            }
        };
        self.async_rt.is_some() || self.pending.iter().all(|p| finished(p.bs))
    }

    /// Drop the open session without closing it: its handle, its pool and what is in flight leak.
    pub fn forget(&mut self) {
        self.live = Live::default();
    }

    /// First half of a teardown: join the retrieve thread (it finishes queued jobs against the
    /// still-live session), then unmap every in-flight input. The session stays open for the
    /// backend to unregister its inputs. Idempotent. `false` = the thread did not leave the
    /// driver within `limit`. It still holds the session and a pool bitstream, so nothing is
    /// unmapped or destroyed: the session is forgotten ([`Self::forget`]) and the thread leaks.
    /// The backend leaks the inputs it registered with them.
    pub fn stop_within(&mut self, limit: Duration) -> bool {
        if let Some(rt) = self.async_rt.take() {
            if !rt.stop(limit) {
                self.forget();
                return false;
            }
        }
        self.unmap_pending();
        true
    }

    /// Unmap every in-flight input. The session is live and no retrieve thread runs.
    fn unmap_pending(&mut self) {
        let (api, enc) = (self.api, self.encoder);
        for p in &mut self.pending {
            let map = std::mem::replace(&mut p.map, std::ptr::null_mut());
            if !map.is_null() {
                // SAFETY: the entry's mapping on the live session (a `pending` entry implies
                // it); nulled above, so no later retire unmaps it again.
                let _ = unsafe { (api.unmap_input_resource)(enc, map) };
            }
        }
    }

    /// Second half, once [`Self::stop_within`] returned `true` and the backend unregistered its
    /// inputs: destroy the bitstream pool, hand the session to `destroy`, and drop everything
    /// the session owned ([`Live`]). The next open starts with an IDR and an empty DPB, so
    /// RFI range, anchor, distrust and wave state go too.
    pub fn close(&mut self, destroy: impl FnOnce(*mut c_void)) {
        if self.encoder.is_null() {
            return;
        }
        debug_assert!(
            self.async_rt.is_none(),
            "a retrieve thread still locks the pool"
        );
        for &bs in &self.bitstreams {
            // SAFETY: a pool bitstream of the live session, destroyed once: dropped below.
            let _ = unsafe { (self.api.destroy_bitstream_buffer)(self.encoder, bs) };
        }
        destroy(self.encoder);
        self.live = Live::default();
    }
}

/// One frame's long-term step: the slot this frame marks, and the `(slot, wire)` it uses.
type LtrStep = (Option<usize>, Option<(usize, i64)>);

/// Session-side calls need an open session; a backend that skipped its open fails here.
fn ensure_open(enc: *mut c_void) -> Result<()> {
    if enc.is_null() {
        bail!("NVENC session call before the session opened");
    }
    Ok(())
}

#[cfg(test)]
mod ladder_tests {
    use super::{open_at_ceiling, Opened, DISABLE};
    use crate::nvenc_status::call_err;
    use nvidia_video_codec_sdk::sys::nvEncodeAPI::{NVENCSTATUS, NV_ENC_SPLIT_ENCODE_MODE as M};
    use std::cell::RefCell;

    const TWO: u32 = M::NV_ENC_SPLIT_TWO_FORCED_MODE as u32;

    /// What the driver returns above the codec level's bitrate.
    fn reject() -> anyhow::Error {
        call_err("initialize_encoder", NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM)
    }

    /// A fake driver that opens at or below `ceiling` bps and rejects any split unless
    /// `split_ok`. Checks the ladder leaves exactly the returned session live.
    fn run(ceiling: u64, split_ok: bool, requested: u64, cached: Option<u64>) -> Opened<u64> {
        let live = RefCell::new(Vec::new());
        let opened = open_at_ceiling(
            requested,
            TWO,
            cached,
            |bps, split| {
                if bps > ceiling || (split != DISABLE && !split_ok) {
                    return Err(reject());
                }
                live.borrow_mut().push(bps);
                Ok(bps)
            },
            |h| live.borrow_mut().retain(|&l| l != h),
        )
        .expect("the ladder opens");
        assert_eq!(
            *live.borrow(),
            [opened.handle],
            "one live session: the returned one"
        );
        opened
    }

    #[test]
    fn a_rate_the_gpu_accepts_opens_as_asked() {
        let o = run(800_000_000, true, 300_000_000, None);
        assert_eq!((o.bps, o.split_mode, o.ceiling), (300_000_000, TWO, None));
    }

    #[test]
    fn an_overshoot_bisects_to_a_proven_ceiling() {
        let o = run(300_000_000, true, 800_000_000, None);
        assert_eq!(o.split_mode, TWO);
        assert!((280_000_000..=300_000_000).contains(&o.bps), "{}", o.bps);
        assert_eq!(o.ceiling, Some(o.bps));
    }

    #[test]
    fn a_rejected_split_opens_split_disabled_at_the_request() {
        let o = run(800_000_000, false, 300_000_000, None);
        assert_eq!(
            (o.bps, o.split_mode, o.ceiling),
            (300_000_000, DISABLE, None)
        );
    }

    /// A driver that refuses the split refuses it at every rate, the floor included. The rate is
    /// then searched without split, so the ceiling is the GPU's and not the floor.
    #[test]
    fn a_refused_split_does_not_hide_the_ceiling() {
        let o = run(800_000_000, false, 1_000_000_000, None);
        assert_eq!(o.split_mode, DISABLE);
        assert!((780_000_000..=800_000_000).contains(&o.bps), "{}", o.bps);
        assert_eq!(o.ceiling, Some(o.bps));

        let floor = run(10_000_000, false, 800_000_000, None);
        assert_eq!((floor.bps, floor.split_mode), (10_000_000, DISABLE));
    }

    /// A failure that is not a rejection says nothing about the split: the open fails, and the
    /// next one asks for the split again.
    #[test]
    fn a_transient_failure_does_not_cost_the_split() {
        let asked = RefCell::new(Vec::new());
        let res = open_at_ceiling(
            300_000_000,
            TWO,
            None,
            |bps, split| {
                asked.borrow_mut().push((bps, split));
                Err::<(), _>(call_err(
                    "initialize_encoder",
                    NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY,
                ))
            },
            |()| {},
        );
        assert!(res.is_err());
        assert_eq!(*asked.borrow(), [(300_000_000, TWO)], "no open without it");
    }

    /// The cache is advisory: a stale ceiling that no longer opens retries the request.
    #[test]
    fn a_stale_cached_ceiling_retries_the_request() {
        let asked = RefCell::new(Vec::new());
        let o = open_at_ceiling(
            500_000_000,
            TWO,
            Some(100_000_000),
            |bps, _| {
                asked.borrow_mut().push(bps);
                if bps == 100_000_000 {
                    return Err(reject());
                }
                Ok(bps)
            },
            |_| {},
        )
        .expect("the request opens");
        assert_eq!(o.bps, 500_000_000);
        assert_eq!(*asked.borrow(), [100_000_000, 500_000_000]);
    }

    /// A driver that rejects above 300 Mbps and answers the session cap from `cap_from` up to
    /// there, so the search's first success is the only session it grants.
    fn capped(cap_from: u64) -> (anyhow::Result<Opened<u64>>, Vec<u64>) {
        let live = RefCell::new(Vec::new());
        let res = open_at_ceiling(
            800_000_000,
            DISABLE,
            None,
            |bps, _| match bps {
                b if b > 300_000_000 => Err(reject()),
                b if b >= cap_from => Err(call_err(
                    "initialize_encoder",
                    NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY,
                )),
                b => {
                    live.borrow_mut().push(b);
                    Ok(b)
                }
            },
            |h| live.borrow_mut().retain(|&l| l != h),
        );
        (res, live.into_inner())
    }

    /// Only a param rejection means "above the ceiling": anything else ends the search. The
    /// session the search holds is proven, so it opens the stream and caches no ceiling.
    #[test]
    fn a_transient_failure_mid_search_keeps_the_proven_session() {
        let (res, live) = capped(250_000_000);
        let o = res.expect("the held session opens");
        assert_eq!((o.bps, o.ceiling), (207_500_000, None));
        assert_eq!(live, [o.handle], "one live session: the returned one");
    }

    /// With nothing held, a transient failure is the open's error.
    #[test]
    fn a_transient_failure_with_no_session_held_propagates() {
        let (res, live) = capped(100_000_000);
        assert!(res.is_err());
        assert!(live.is_empty());
    }
}

/// The session's own arbitration (`invalidate_ref_frames`, `encode`, the long-term step) on a
/// driver that accepts every call, held to the NVENC table and model in `rfi::plan_tests`.
#[cfg(test)]
mod recovery_tests {
    use super::*;
    use crate::rfi::plan_tests::{check, nvenc, sweep, Au, Model, NVENC, NVENC_NO_WAVE};
    use crate::Acked;

    macro_rules! accept {
        ($($name:ident($($arg:ty),*);)*) => {$(
            unsafe extern "C" fn $name($(_: $arg),*) -> nv::NVENCSTATUS {
                nv::NVENCSTATUS::NV_ENC_SUCCESS
            }
        )*};
    }
    accept! {
        init(*mut c_void, *mut nv::NV_ENC_INITIALIZE_PARAMS);
        destroy(*mut c_void);
        guid_count(*mut c_void, *mut u32);
        guids(*mut c_void, *mut nv::GUID, u32, *mut u32);
        preset(
            *mut c_void, nv::GUID, nv::GUID, nv::NV_ENC_TUNING_INFO, *mut nv::NV_ENC_PRESET_CONFIG
        );
        create_bitstream(*mut c_void, *mut nv::NV_ENC_CREATE_BITSTREAM_BUFFER);
        release(*mut c_void, *mut c_void);
        register(*mut c_void, *mut nv::NV_ENC_REGISTER_RESOURCE);
        map(*mut c_void, *mut nv::NV_ENC_MAP_INPUT_RESOURCE);
    }
    #[cfg(windows)]
    accept! { event(*mut c_void, *mut nv::NV_ENC_EVENT_PARAMS); }
    #[cfg(target_os = "linux")]
    accept! { streams(*mut c_void, *mut c_void, *mut c_void); }

    thread_local! {
        /// Pictures the stub driver refuses before it takes one, on this test's thread.
        static REFUSE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// Submits it answers busy before that.
        static BUSY: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// Invalidations the stub driver took on this test's thread.
        static INVALIDATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// The stub driver refuses every invalidation.
        static REFUSE_INVALIDATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// The one capability the stub GPU lacks; every other cap reads 8192.
        static LACKS: std::cell::Cell<Option<nv::NV_ENC_CAPS>> = const { std::cell::Cell::new(None) };
        /// The one capability query the stub driver fails.
        static UNANSWERED: std::cell::Cell<Option<nv::NV_ENC_CAPS>> = const { std::cell::Cell::new(None) };
        /// Driver sessions opened on this test's thread.
        static OPENS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        /// The highest rate a reconfigure takes, and how many were asked.
        static RATES: std::cell::Cell<(u64, u32)> = const { std::cell::Cell::new((u64::MAX, 0)) };
    }

    unsafe extern "C" fn caps(
        _: *mut c_void,
        _: nv::GUID,
        param: *mut nv::NV_ENC_CAPS_PARAM,
        out: *mut core::ffi::c_int,
    ) -> nv::NVENCSTATUS {
        // SAFETY: the session passes a live, version-set param and a live value.
        let which = Some(unsafe { (*param).capsToQuery });
        if which == UNANSWERED.get() {
            return nv::NVENCSTATUS::NV_ENC_ERR_GENERIC;
        }
        // SAFETY: as above.
        unsafe { *out = i32::from(which != LACKS.get()) * 8192 };
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    unsafe extern "C" fn invalidate(_: *mut c_void, _: u64) -> nv::NVENCSTATUS {
        if REFUSE_INVALIDATION.get() {
            return nv::NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM;
        }
        INVALIDATED.set(INVALIDATED.get() + 1);
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    unsafe extern "C" fn picture(_: *mut c_void, _: *mut nv::NV_ENC_PIC_PARAMS) -> nv::NVENCSTATUS {
        if let Some(left) = BUSY.get().checked_sub(1) {
            BUSY.set(left);
            return nv::NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY;
        }
        match REFUSE.get() {
            0 => nv::NVENCSTATUS::NV_ENC_SUCCESS,
            n => {
                REFUSE.set(n - 1);
                nv::NVENCSTATUS::NV_ENC_ERR_GENERIC
            }
        }
    }

    unsafe extern "C" fn open(
        _: *mut nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
        _: *mut *mut c_void,
    ) -> nv::NVENCSTATUS {
        OPENS.set(OPENS.get() + 1);
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    unsafe extern "C" fn reconfigure(
        _: *mut c_void,
        params: *mut nv::NV_ENC_RECONFIGURE_PARAMS,
    ) -> nv::NVENCSTATUS {
        // SAFETY: the session passes live params whose config outlives the call.
        let bps = unsafe {
            (*(*params).reInitEncodeParams.encodeConfig)
                .rcParams
                .averageBitRate
        };
        let (most, asked) = RATES.get();
        RATES.set((most, asked + 1));
        if u64::from(bps) > most {
            return nv::NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM;
        }
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    /// What a sample answers: `(hwEncodeStatus, numSlices, bytes)`.
    type Sample = (u32, u32, &'static [u8]);

    thread_local! {
        /// The driver's answers to doNotWait locks, in order; the last one repeats.
        static SAMPLES: std::cell::RefCell<VecDeque<Sample>> = const {
            std::cell::RefCell::new(VecDeque::new())
        };
        /// The bytes a blocking lock hands out.
        static FINISH: std::cell::Cell<&'static [u8]> = const { std::cell::Cell::new(&[]) };
        /// `frameAvgQP` reported on blocking and doNotWait locks in stub tests.
        static FINISH_QP: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        static SAMPLE_QP: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "C" fn lock(
        _: *mut c_void,
        out: *mut nv::NV_ENC_LOCK_BITSTREAM,
    ) -> nv::NVENCSTATUS {
        // SAFETY: the session passes a live, version-set struct.
        let out = unsafe { &mut *out };
        let (status, slices, bytes, qp) = match out.doNotWait() {
            0 => (0, 0, FINISH.get(), FINISH_QP.get()),
            _ => {
                let (s, n, b) = SAMPLES.with_borrow_mut(|s| {
                    let next = if s.len() > 1 {
                        s.pop_front()
                    } else {
                        s.front().copied()
                    };
                    next.unwrap_or((0, 0, &[][..]))
                });
                (s, n, b, SAMPLE_QP.get())
            }
        };
        (out.hwEncodeStatus, out.numSlices) = (status, slices);
        out.frameAvgQP = qp;
        out.bitstreamSizeInBytes = bytes.len() as u32;
        out.bitstreamBufferPtr = bytes.as_ptr().cast_mut().cast();
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    static API: EncodeApi = EncodeApi {
        open_encode_session_ex: open,
        initialize_encoder: init,
        reconfigure_encoder: reconfigure,
        destroy_encoder: destroy,
        get_encode_caps: caps,
        get_encode_guid_count: guid_count,
        get_encode_guids: guids,
        get_encode_preset_config_ex: preset,
        create_bitstream_buffer: create_bitstream,
        destroy_bitstream_buffer: release,
        lock_bitstream: lock,
        unlock_bitstream: release,
        register_resource: register,
        unregister_resource: release,
        map_input_resource: map,
        unmap_input_resource: release,
        encode_picture: picture,
        #[cfg(windows)]
        register_async_event: event,
        #[cfg(windows)]
        unregister_async_event: event,
        invalidate_ref_frames: invalidate,
        #[cfg(target_os = "linux")]
        set_io_cuda_streams: streams,
    };

    /// A session open on the stub driver. `height` in 32-px rows is the wave's cycle at 60 fps.
    fn stub_session(codec: Codec, height: u32) -> NvSession {
        let mut s = NvSession::new(&API, codec, 128, height, 60, 1_000_000, 1);
        s.encoder = std::ptr::NonNull::dangling().as_ptr();
        s.bitstreams = vec![std::ptr::null_mut(); POOL];
        s.rfi_supported = true;
        s.ltr_frames = 2;
        s
    }

    /// [`stub_session`] on HEVC with `n` frames coded, the opening IDR first.
    fn coded(n: usize) -> NvSession {
        let mut s = stub_session(Codec::H265, 128);
        for _ in 0..n {
            encode(&mut s).expect("the stub driver accepts every picture");
        }
        s
    }

    /// Encode one frame and return what it was queued as.
    fn encode(s: &mut NvSession) -> Result<&PendingEncode> {
        let input = EncodeInput {
            reg: std::ptr::null_mut(),
            pitch: 0,
            event: std::ptr::null_mut(),
            pts_ns: 0,
            hold: None,
        };
        // SAFETY: the session is open on the stub driver, which reads none of its arguments.
        unsafe { s.encode(input) }?;
        Ok(s.pending.back().expect("the frame is queued"))
    }

    /// The real session behind the table's events. The range plan and the client's
    /// confirmations are the event, as in the model: `a` arms the anchor, `+` keeps a
    /// confirmed picture resident.
    struct Session {
        s: NvSession,
        floor: bool,
    }

    impl Model for Session {
        fn event(&mut self, e: u8) -> Option<Au> {
            let s = &mut self.s;
            match e {
                b'k' => s.force_kf = true,
                b'+' | b'-' => self.floor = e == b'+',
                // No session before the first frame: the caller keyframes.
                b'a' | b'l' if s.frame_idx == 0 => {}
                // Nothing older than the last IDR anchors its loss.
                b'l' => {
                    s.invalidate_ref_frames(s.last_idr, s.last_idr);
                }
                b'a' if s.wave.is_some() => {
                    s.invalidate_ref_frames(s.frame_idx - 1, s.frame_idx - 1);
                }
                b'a' => s.pending_anchor = true,
                _ => return Some(self.frame()),
            }
            None
        }
    }

    impl Session {
        fn frame(&mut self) -> Au {
            let s = &mut self.s;
            let last = s.frame_idx - 1;
            s.reference_floor = self.floor.then_some(Acked {
                last,
                mask: u16::MAX,
            });
            if self.floor {
                s.ltr_slots = vec![Some(last), None];
            }
            let (forced, armed, before) = (s.force_kf, s.pending_anchor, s.wave);
            let p = encode(s).expect("the stub driver accepts every picture");
            let wave = before.filter(|_| !forced);
            Au {
                refs: match (p.idr_hint, p.anchor, armed) {
                    (true, ..) => FrameRef::Idr,
                    (_, true, true) => FrameRef::Anchor,
                    (_, true, false) => FrameRef::Acked,
                    _ => FrameRef::Chain,
                },
                wave,
                mark: p.mark,
                // There is no per-picture bit; a close is clean when it carries its mark.
                dirty: wave.is_some_and(|w| !w.closes() || p.mark != WaveMark::Close),
            }
        }
    }

    /// Model and session at one cycle: the height in 32-px rows, or AV1 for no wave.
    fn pair(cycle: Option<u32>) -> (impl Model, Session) {
        let s = match cycle {
            Some(rows) => stub_session(Codec::H265, rows * 32),
            None => stub_session(Codec::Av1, 128),
        };
        assert_eq!(s.wave_cycle(), cycle.unwrap_or(0));
        (nvenc(cycle).0, Session { s, floor: false })
    }

    /// Losses `period` frames apart, `lost` frames each, against a client that acknowledges
    /// what it decoded clean, the anchor that ended a loss included. Its feedback arrives
    /// `delay` frames late. Returns the frames a wave or an IDR answered.
    fn close_losses(period: i64, lost: i64, delay: i64) -> Vec<i64> {
        let mut s = stub_session(Codec::H265, 128);
        s.ltr_frames = crate::nvenc_core::LTR_FRAMES;
        let (mut prev, mut clean, mut last, mut mask) = (None::<i64>, false, None::<i64>, 0u16);
        let mut acks: Vec<(i64, Acked)> = Vec::new();
        let mut asks: Vec<(i64, (i64, i64))> = Vec::new();
        let mut fell = Vec::new();
        for f in 0..120i64 {
            if let Some(&(_, a)) = acks.iter().rev().find(|(at, _)| *at <= f) {
                (s.confirmed, s.reference_floor) = (Some(a), Some(a));
            }
            for (_, (first, to)) in asks.iter().filter(|(at, _)| *at == f) {
                if !s.invalidate_ref_frames(*first, *to) {
                    s.force_kf = true;
                }
            }
            let p = encode(&mut s).expect("the stub driver accepts every picture");
            let fresh = p.idr_hint || p.anchor;
            if f > 0 && (p.idr_hint || p.mark != WaveMark::None) {
                fell.push(f);
            }
            if (40..100).contains(&f) && (f - 40) % period < lost {
                continue;
            }
            let follows = prev.is_some_and(|p| p + 1 == f);
            if let Some(p) = prev.filter(|_| !follows && !fresh) {
                asks.push((f + delay, (p + 1, f - 1)));
            }
            prev = Some(f);
            clean = fresh || (follows && clean);
            if !clean {
                continue;
            }
            mask = match last.map(|l| f - l) {
                Some(d @ 1..=16) => ((u32::from(mask) << d) | 1 << (d - 1)) as u16,
                _ => 0,
            };
            last = Some(f);
            acks.push((f + delay, Acked { last: f, mask }));
        }
        fell
    }

    /// A second of losses a few frames apart heals on anchors alone: each loss still finds a
    /// picture the client confirmed.
    #[test]
    fn a_run_of_close_losses_keeps_its_anchor() {
        for delay in 1..=2 {
            for (period, lost) in [(5, 2), (6, 2), (7, 2), (7, 3)] {
                let fell = close_losses(period, lost, delay);
                assert!(fell.is_empty(), "{period}/{lost} at {delay}: {fell:?}");
            }
        }
    }

    /// A client no wave heals: a loss with no anchor arms no wave and is the caller's keyframe.
    #[test]
    fn a_client_no_wave_heals_gets_the_keyframe() {
        let mut s = stub_session(Codec::H265, 128);
        encode(&mut s).expect("the opening IDR");
        s.wave_heals = false;
        assert!(!s.invalidate_ref_frames(0, 0), "no anchor and no wave");
        assert_eq!(s.wave, None);
        s.wave_heals = true;
        assert!(s.invalidate_ref_frames(0, 0), "a wave is armed");
    }

    /// A GPU without intra refresh opens without it, and a loss with no anchor is the caller's
    /// keyframe.
    #[test]
    fn a_gpu_without_intra_refresh_never_waves() {
        for (lacks, waves) in [
            (None, true),
            (
                Some(nv::NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_INTRA_REFRESH),
                false,
            ),
        ] {
            LACKS.set(lacks);
            let mut s = coded(1);
            let target = OpenTarget {
                device_type: nv::NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
                device: std::ptr::null_mut(),
            };
            // SAFETY: the stub driver never looks at the device.
            unsafe { s.query_caps(target) }.expect("probed");
            assert!(s.rfi_supported);
            // SAFETY: the stub driver never looks at the session.
            let mut cfg = unsafe { s.build_config(s.encoder, 1_000_000) }.expect("a config");
            // SAFETY: an HEVC session's union arm is `hevcConfig`.
            let hevc = unsafe { &mut cfg.encodeCodecConfig.hevcConfig };
            assert_eq!(hevc.enableIntraRefresh() != 0, waves);
            assert_eq!(s.wave_cycle() != 0, waves);
            assert_eq!(s.invalidate_ref_frames(0, 0), waves);
        }
        LACKS.set(None);
    }

    /// The limit follows the session's codec, depth and HDR.
    #[test]
    fn the_config_takes_the_minimum_qp_of_its_picture() {
        let [auto, at_18] = [MinQp::Auto, MinQp::At(18)];
        let least = [
            (Codec::H265, 10, false, at_18),
            (Codec::H264, 8, false, auto),
            (Codec::H265, 8, false, auto),
            (Codec::H265, 10, false, auto),
            (Codec::H265, 10, true, auto),
            (Codec::Av1, 10, false, auto),
            (Codec::Av1, 10, true, at_18),
            (Codec::Av1, 8, false, at_18),
        ]
        .map(|(codec, bit_depth, hdr, min_qp)| {
            let mut s = stub_session(codec, 128);
            (s.bit_depth, s.hdr, s.min_qp) = (bit_depth, hdr, min_qp);
            // SAFETY: the stub driver never looks at the session.
            let cfg = unsafe { s.build_config(s.encoder, 1_000_000) }.expect("a config");
            cfg.rcParams.enableMinQP() * cfg.rcParams.minQP.qpIntra
        });
        assert_eq!(least, [18, 7, 5, 14, 8, 26, 14, 0]);
    }

    /// Distrusted references anchor nothing, so a wave answers a loss, or the caller's
    /// keyframe where no wave heals. A frame the client confirms from the distrust on ends it.
    #[test]
    fn distrust_ends_when_the_client_confirms_a_later_frame() {
        let mut s = stub_session(Codec::H265, 128);
        for _ in 0..4 {
            encode(&mut s).expect("a frame");
        }
        s.distrust();
        s.wave_heals = false;
        assert!(!s.invalidate_ref_frames(3, 3), "no anchor and no wave");
        s.wave_heals = true;
        s.confirmed = Some(Acked { last: 3, mask: 0 });
        assert!(s.invalidate_ref_frames(3, 3));
        assert!(
            s.wave.is_some() && !s.pending_anchor,
            "a wave, not an anchor"
        );
        assert_eq!(
            s.distrusted,
            Some(4),
            "frame 3 was coded before the distrust"
        );
        s.confirmed = Some(Acked { last: 4, mask: 0 });
        s.invalidate_ref_frames(3, 3);
        assert_eq!(s.distrusted, None);
    }

    /// A later confirmation ends the distrust, not the damage in a long-term picture marked
    /// before it. Only a slot the client confirmed still anchors a loss.
    #[test]
    fn distrust_empties_the_slots_the_client_never_confirmed() {
        let ack = |last| Some(Acked { last, mask: 0 });
        let mut s = coded(1);
        s.confirmed = ack(0);
        for _ in 1..4 {
            encode(&mut s).expect("a frame");
        }
        assert_eq!(s.ltr_slots, [Some(0), Some(1)]);
        s.distrust();
        assert_eq!(s.ltr_slots, [Some(0), None], "1 may hold the damage");

        for _ in 4..8 {
            encode(&mut s).expect("a frame");
        }
        assert_eq!(s.ltr_slots, [Some(0), Some(4)], "marked on the damage");
        s.confirmed = ack(6);
        assert!(s.invalidate_ref_frames(7, 7));
        assert_eq!(s.distrusted, None);
        assert_eq!(s.ltr_slots, [Some(0), None], "6 decoded clean, not 4");
        assert!(s.pending_anchor && s.wave.is_none(), "6 anchors");
    }

    /// An anchor armed on the short-term window or on a kept picture, then a distrust before the
    /// next frame: that frame ships untagged.
    #[test]
    fn distrust_drops_an_anchor_not_yet_coded() {
        for lost in [6, 1] {
            let mut s = coded(7);
            assert!(s.invalidate_ref_frames(lost, lost));
            assert_eq!(s.live.ltr_force.is_some(), lost == 1);
            s.distrust();
            assert!(!encode(&mut s).expect("a frame").anchor, "loss {lost}");
        }
    }

    /// A wave's start frame the driver refuses: the wave must not move on without its sweep,
    /// and the forced IDR, the anchor and the long-term slots are not spent either.
    #[test]
    fn a_refused_picture_spends_nothing() {
        let mut s = stub_session(Codec::H265, 128);
        encode(&mut s).expect("the opening IDR");
        assert!(s.invalidate_ref_frames(0, 0), "no anchor: a wave is armed");
        let state = |s: &NvSession| (s.frame_idx, s.wave, s.force_kf, s.pending_anchor, s.next);
        let before = state(&s);
        REFUSE.set(1);
        assert!(encode(&mut s).is_err());
        assert_eq!(state(&s), before);
        let retry = encode(&mut s).expect("the driver takes the retry");
        assert_eq!(retry.mark, WaveMark::Start, "the retry starts the wave");

        s.distrust();
        s.force_kf = true;
        s.pending_anchor = true;
        REFUSE.set(1);
        assert!(encode(&mut s).is_err());
        assert!(s.force_kf && s.pending_anchor && s.distrusted.is_some());
        assert!(encode(&mut s).expect("the retry").idr_hint);
        assert!(!s.force_kf && !s.pending_anchor && s.distrusted.is_none());

        // A plain frame under confirmed references marks a long-term slot.
        s.reference_floor = Some(Acked {
            last: s.frame_idx - 1,
            mask: u16::MAX,
        });
        let held = s.ltr_slots.clone();
        assert_eq!(held[0], Some(s.frame_idx - 1), "the IDR holds slot 0");
        REFUSE.set(1);
        assert!(encode(&mut s).is_err());
        assert_eq!(
            s.ltr_slots, held,
            "no slot holds a picture that was never queued"
        );
    }

    /// A busy engine takes the same picture a moment later: one frame, spent once. One that
    /// stays busy fails the encode after a bounded wait, with nothing spent.
    #[test]
    fn a_busy_engine_gets_the_picture_again() {
        let mut s = coded(1);
        BUSY.set(BUSY_RETRIES);
        encode(&mut s).expect("taken on the last try");
        assert_eq!((s.frame_idx, s.next, s.pending.len()), (2, 2, 2));

        BUSY.set(u32::MAX);
        let e = encode(&mut s).map(|_| ()).expect_err("still busy");
        let tries = u32::MAX - BUSY.replace(0);
        assert!(format!("{e:#}").contains("ENCODER_BUSY"), "{e:#}");
        assert_eq!(tries, BUSY_RETRIES + 1);
        assert_eq!((s.frame_idx, s.next, s.pending.len()), (2, 2, 2));
    }

    /// Right after an IDR no long-term slot is held, so the short-term window still reaches
    /// the IDR, and a loss reported two frames late anchors there instead of waving.
    #[test]
    fn a_loss_after_the_idr_anchors_on_it() {
        let mut s = stub_session(Codec::H265, 128);
        for _ in 0..3 {
            encode(&mut s).expect("the stub driver accepts every picture");
        }
        assert!(s.invalidate_ref_frames(1, 1));
        assert!(
            s.wave.is_none() && s.pending_anchor,
            "an RFI anchor, not a wave"
        );
    }

    /// The first P is lost and reported past the short-term window: the IDR holds long-term
    /// slot 0, so it anchors the next frame instead of a wave.
    #[test]
    fn a_late_loss_after_the_idr_anchors_on_the_idr() {
        let mut s = stub_session(Codec::H265, 128);
        for _ in 0..7 {
            encode(&mut s).expect("the stub driver accepts every picture");
        }
        assert!(s.invalidate_ref_frames(1, 1));
        assert!(s.wave.is_none(), "the IDR answers, not a wave");
        assert_eq!(s.live.ltr_force, Some(0));
        assert!(encode(&mut s).expect("the anchor").anchor);
    }

    /// An ask repeated after its anchor shipped: the next frame predicts from that anchor, so
    /// it is tagged only when it is forced onto a long-term picture older than the loss.
    #[test]
    fn a_covered_ask_tags_only_a_kept_anchor() {
        for ltr_frames in [0, 2] {
            let mut s = stub_session(Codec::H265, 128);
            s.ltr_frames = ltr_frames;
            for _ in 0..4 {
                encode(&mut s).expect("the stub driver accepts every picture");
            }
            assert!(s.invalidate_ref_frames(2, 2));
            assert!(s.invalidate_ref_frames(2, 2), "the same tick");
            assert_eq!(s.live.ltr_force, None, "the armed anchor stands");
            assert!(encode(&mut s).expect("the anchor").anchor);
            assert!(s.invalidate_ref_frames(3, 3), "answered already");
            let kept = s.live.ltr_force;
            assert_eq!(kept, (ltr_frames > 0).then_some(0), "the IDR's slot");
            assert_eq!(encode(&mut s).expect("a frame").anchor, kept.is_some());
        }
    }

    /// The driver was never told about the pictures before a kept anchor. When that anchor is
    /// lost, the picture before it is damaged and must not anchor the next frame: past the
    /// short-term window, or right behind a wave whose close was lost.
    #[test]
    fn a_lost_kept_anchor_is_answered_from_a_kept_picture() {
        for (lost, wave_span) in [(1, None), (6, Some((2, 6)))] {
            let mut s = coded(7);
            s.wave_span = wave_span;
            assert!(s.invalidate_ref_frames(lost, lost));
            assert!(encode(&mut s).expect("the anchor").anchor);
            INVALIDATED.set(0);
            assert!(s.invalidate_ref_frames(7, 7), "the anchor was lost");
            assert_eq!((s.live.ltr_force, INVALIDATED.get()), (Some(0), 0));
            encode(&mut s).expect("the second anchor");
            encode(&mut s).expect("a frame on it");
            assert!(s.invalidate_ref_frames(9, 9));
            assert_eq!(
                (s.live.ltr_force, INVALIDATED.get()),
                (None, 1),
                "the second anchor is a clean picture"
            );
        }
    }

    /// [`coded`] up to a forced IDR at 10 and one frame after it.
    fn coded_past_an_idr() -> NvSession {
        let mut s = coded(10);
        s.force_kf = true;
        assert!(encode(&mut s).expect("the forced IDR").idr_hint);
        encode(&mut s).expect("a frame on the IDR");
        INVALIDATED.set(0);
        s
    }

    /// An ask that ends before the last IDR arrives late: the IDR healed that loss, and it stays
    /// the reference it is.
    #[test]
    fn an_ask_older_than_the_idr_is_healed() {
        for (first, last) in [(8, 9), (1, 2)] {
            let mut s = coded_past_an_idr();
            assert!(s.invalidate_ref_frames(first, last));
            assert_eq!(INVALIDATED.get(), 0);
            assert!(!s.pending_anchor && s.wave.is_none());
            assert_eq!(s.ltr_slots[0], Some(10), "the IDR keeps its slot");
        }
    }

    /// The IDR flushed every picture before it, so its own loss has no anchor: a wave answers,
    /// or the caller's keyframe where no wave heals. A loss after it anchors on it.
    #[test]
    fn a_lost_idr_has_no_anchor() {
        for (first, last) in [(10, 10), (9, 11)] {
            let mut s = coded_past_an_idr();
            s.wave_heals = false;
            assert!(!s.invalidate_ref_frames(first, last), "the keyframe");
            s.wave_heals = true;
            assert!(s.invalidate_ref_frames(first, last));
            assert_eq!(INVALIDATED.get(), 0);
            assert!(!s.pending_anchor && s.wave.is_some(), "a wave");
        }
        let mut s = coded_past_an_idr();
        assert!(s.invalidate_ref_frames(11, 11));
        assert!(s.pending_anchor && s.wave.is_none(), "the IDR anchors");
        assert_eq!(INVALIDATED.get(), 1);
    }

    /// The driver refuses the invalidation of a loss right behind an IDR: the IDR sits in a
    /// long-term slot and anchors the next frame. Without such slots the caller keyframes.
    #[test]
    fn a_refused_invalidation_anchors_on_a_kept_picture() {
        for ltr_frames in [0, 2] {
            let mut s = stub_session(Codec::H264, 128);
            s.ltr_frames = ltr_frames;
            for _ in 0..3 {
                encode(&mut s).expect("the stub driver accepts every picture");
            }
            REFUSE_INVALIDATION.set(true);
            let answered = s.invalidate_ref_frames(1, 1);
            REFUSE_INVALIDATION.set(false);
            assert_eq!(answered, ltr_frames > 0);
            assert_eq!(s.live.ltr_force, (ltr_frames > 0).then_some(0), "the IDR");
            assert_eq!(encode(&mut s).expect("a frame").anchor, ltr_frames > 0);
        }
    }

    /// Confirmations trail by six frames, and a loss is reported past the short-term window:
    /// the kept long-term picture the client confirmed anchors the next frame, not a wave.
    #[test]
    fn a_late_loss_anchors_on_the_kept_picture() {
        let mut s = stub_session(Codec::H265, 128);
        for _ in 0..40 {
            s.confirmed = Some(Acked {
                last: s.frame_idx - 6,
                mask: u16::MAX,
            });
            encode(&mut s).expect("the stub driver accepts every picture");
        }
        let lost = s.frame_idx - 4;
        assert!(s.invalidate_ref_frames(lost, lost));
        assert!(s.wave.is_none(), "a kept picture answers, not a wave");
        assert!(encode(&mut s).expect("the anchor").anchor);
        assert!(
            s.ltr_slots
                .iter()
                .flatten()
                .all(|&w| w < lost || w == s.frame_idx - 1),
            "no slot holds a picture that chained from the loss"
        );
    }

    /// Only a frame with no long-term mark moves the short-term window on. A client that confirms
    /// each frame at once lets every frame take a mark, with or without confirmed references.
    #[test]
    fn the_short_term_window_moves_on_while_every_frame_is_confirmed() {
        for floor in [false, true] {
            let mut s = stub_session(Codec::H265, 128);
            s.ltr_frames = crate::nvenc_core::LTR_FRAMES;
            encode(&mut s).expect("the opening IDR");
            let (mut run, mut longest) = (0, 0);
            for f in 1..1000 {
                s.confirmed = Some(Acked {
                    last: f - 1,
                    mask: u16::MAX,
                });
                s.reference_floor = s.confirmed.filter(|_| floor);
                encode(&mut s).expect("the stub driver accepts every picture");
                run = if s.ltr_slots.contains(&Some(f)) {
                    run + 1
                } else {
                    0
                };
                longest = longest.max(run);
            }
            assert_eq!(longest, crate::rfi::KEEP_REACH - 1, "floor: {floor}");
        }
    }

    /// A D3D11 session on a known GPU asks the driver for its caps once. An answer with a failed
    /// query in it, an unresolved adapter and a CUDA session are asked again.
    #[test]
    fn a_complete_caps_answer_is_kept() {
        use nv::NV_ENC_DEVICE_TYPE as D;
        const WAVES: Option<nv::NV_ENC_CAPS> =
            Some(nv::NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_INTRA_REFRESH);
        // Driver sessions two opens take, and whether the second can wave.
        let opens = |gpu, codec, device_type| {
            let mut s = stub_session(codec, 128);
            s.gpu = gpu;
            let target = OpenTarget {
                device_type,
                device: std::ptr::null_mut(),
            };
            let before = OPENS.get();
            for _ in 0..2 {
                // SAFETY: the stub driver never looks at the device.
                unsafe { s.query_caps(target) }.expect("probed");
            }
            (OPENS.get() - before, s.wave_cycle() != 0)
        };
        let (dx, cuda) = (D::NV_ENC_DEVICE_TYPE_DIRECTX, D::NV_ENC_DEVICE_TYPE_CUDA);
        UNANSWERED.set(WAVES);
        assert_eq!(opens(0xCA_01, Codec::H265, dx), (2, false));
        UNANSWERED.set(None);
        assert_eq!(opens(0xCA_01, Codec::H265, dx), (1, true), "not kept as no");
        assert_eq!(opens(0xCA_01, Codec::H265, dx), (0, true));
        assert_eq!(opens(0xCA_01, Codec::H264, dx), (1, true), "another codec");
        assert_eq!(opens(0, Codec::H265, dx), (2, true));
        assert_eq!(opens(0xCA_01, Codec::H265, cuda), (2, true));
        LACKS.set(WAVES);
        assert_eq!(opens(0xCA_02, Codec::H265, dx), (1, false), "another GPU");
        LACKS.set(None);
        assert_eq!(opens(0xCA_02, Codec::H265, dx), (0, false), "a no is kept");
    }

    /// A 10-bit stream on a GPU without 10-bit encode is refused, an 8-bit one is not.
    #[test]
    fn a_gpu_without_ten_bit_refuses_a_ten_bit_stream() {
        let ten_bit = nv::NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE;
        for (lacks, depth, taken) in [
            (None, 10, true),
            (Some(ten_bit), 10, false),
            (Some(ten_bit), 8, true),
        ] {
            LACKS.set(lacks);
            let mut s = stub_session(Codec::H265, 128);
            s.bit_depth = depth;
            let target = OpenTarget {
                device_type: nv::NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
                device: std::ptr::null_mut(),
            };
            // SAFETY: the stub driver never looks at the device.
            let caps = unsafe { s.query_caps(target) }.expect("probed");
            assert_eq!(s.check_depth(&caps).is_ok(), taken, "{lacks:?} at {depth}");
            assert_eq!(s.bit_depth, depth, "never quietly 8-bit");
        }
        LACKS.set(None);
    }

    /// An open session at 500 Mbps on a driver that takes at most `most`. `gpu` keys its ceiling.
    fn session_at_500(gpu: u64, most: u64) -> NvSession {
        let mut s = stub_session(Codec::H265, 128);
        (s.gpu, s.inited, s.bitrate_bps) = (gpu, true, 500_000_000);
        RATES.set((most, 0));
        s
    }

    /// A raise past the codec's ceiling ends at the most the driver takes, in place, and the next
    /// ask clamps there without a search.
    #[test]
    fn a_refused_raise_settles_at_the_ceiling() {
        let mut s = session_at_500(0xCE_01, 789_000_000);
        assert!(s.reconfigure_bitrate(1_500_000_000));
        let settled = s.bitrate_bps;
        assert!((769_000_000..=789_000_000).contains(&settled), "{settled}");
        RATES.set((789_000_000, 0));
        assert!(s.reconfigure_bitrate(1_500_000_000));
        assert_eq!((s.bitrate_bps, RATES.get().1), (settled, 1), "no search");
        assert!(s.reconfigure_bitrate(300_000_000));
        assert_eq!(s.bitrate_bps, 300_000_000, "a ceiling, not a pin");

        // Already at the most it takes: that is the ceiling too.
        let mut s = session_at_500(0xCE_02, 500_000_000);
        assert!(s.reconfigure_bitrate(510_000_000));
        assert_eq!(s.bitrate_bps, 500_000_000);
        assert_eq!(
            cached_ceiling(&s.ceiling_key(s.split_mode)),
            Some(500_000_000)
        );
    }

    /// A driver that refuses the running rate as well refused something else: no ceiling, and the
    /// caller hears the refusal. So does a refused cut.
    #[test]
    fn a_refusal_that_is_not_about_the_rate_caches_no_ceiling() {
        for ask in [900_000_000, 400_000_000] {
            let mut s = session_at_500(0xCE_03, 0);
            assert!(!s.reconfigure_bitrate(ask));
            assert_eq!(s.bitrate_bps, 500_000_000);
            assert_eq!(cached_ceiling(&s.ceiling_key(s.split_mode)), None);
        }
    }

    /// Two encodes in flight, `status` in every doNotWait lock and `event` for each slot's
    /// completion event: what the drain says after 30 ms at most, and the slots it waited on.
    fn drain(status: u32, event: bool) -> (bool, Vec<usize>) {
        let mut s = stub_session(Codec::H265, 128);
        s.bitstreams = (1..=POOL).map(|i| i as nv::NV_ENC_OUTPUT_PTR).collect();
        for _ in 0..2 {
            encode(&mut s).expect("queued");
        }
        SAMPLES.set([(status, 0, &[][..])].into());
        let waited = std::cell::RefCell::new(Vec::new());
        let done = s.finish_pending(Instant::now() + Duration::from_millis(30), |slot, wait| {
            waited.borrow_mut().push(slot);
            if !event {
                std::thread::sleep(wait);
            }
            event
        });
        let mut waited = waited.into_inner();
        waited.dedup();
        (done, waited)
    }

    /// A drain waits for the frames in flight in order. A signal the caller consumed is replaced
    /// by the driver's own answer, and an encode that never ends ends the drain at its deadline.
    #[test]
    fn a_drain_waits_for_each_encode_in_flight() {
        assert_eq!(drain(1, true), (true, vec![0, 1]));
        assert_eq!(drain(HW_ENCODE_DONE, false), (true, vec![0, 1]));
        let t0 = Instant::now();
        assert_eq!(drain(1, false), (false, vec![0]));
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    /// Two HEVC slices, as an AU grows.
    const TWO: &[u8] = &[0, 0, 1, 2, 1, 9, 0, 0, 1, 2, 1, 9];
    const ONE: &[u8] = TWO.split_at(6).0;

    /// A session that asked for eight slices and polls in chunks, with a budget no test reaches.
    fn chunked_session() -> NvSession {
        let mut s = stub_session(Codec::H265, 128);
        (s.slices, s.subframe_chunks, s.fps) = (8, true, 1);
        s
    }

    /// One frame through the chunked poll: its chunks' bytes, on this driver.
    fn chunks(s: &mut NvSession, samples: &[Sample], finish: &'static [u8]) -> Vec<Vec<u8>> {
        SAMPLES.set(samples.iter().copied().collect());
        FINISH.set(finish);
        encode(s).expect("queued");
        let mut out = Vec::new();
        loop {
            let c = s.poll_chunk().expect("polled").expect("in flight");
            out.push(c.data);
            if c.last {
                return out;
            }
        }
    }

    /// A picture with fewer slices than asked ends on the sample that saw it done. That sample
    /// consumes the AU on R620, so the finishing lock is empty and its bytes are the AU's tail.
    #[test]
    fn a_picture_short_of_the_asked_slices_ends_when_the_driver_is_done() {
        let mut s = chunked_session();
        let t0 = Instant::now();
        let gone = (0, 0, &[][..]);
        for _ in 0..2 {
            let au = chunks(&mut s, &[gone, (1, 0, ONE), (2, 2, TWO), gone], &[]);
            assert_eq!(au, [ONE, &TWO[6..]]);
        }
        // Done on the first look: one whole chunk.
        assert_eq!(chunks(&mut s, &[(2, 2, TWO), gone], &[]), [TWO]);
        assert!(t0.elapsed() < Duration::from_secs(1), "no picture waited");
        assert!(!s.subframe_broken);
    }

    /// A driver that only counts: the first AU teaches the real count, the next ends on it.
    #[test]
    fn a_driver_with_no_status_ends_on_the_count_of_the_first_picture() {
        let mut s = chunked_session();
        s.fps = 1_000;
        assert_eq!(
            chunks(&mut s, &[(0, 1, ONE), (0, 2, TWO)], TWO).concat(),
            TWO
        );
        assert_eq!(s.slices_cut, Some(2));
        s.fps = 1;
        let t0 = Instant::now();
        let au = chunks(&mut s, &[(0, 1, ONE), (0, 2, TWO)], TWO);
        assert_eq!(au, [ONE, &TWO[6..]]);
        assert!(t0.elapsed() < Duration::from_secs(1), "the picture waited");
    }

    /// A retrieve loop that takes a job and never answers: the blocking lock on a wedged driver.
    fn stuck(_: usize, jobs: mpsc::Receiver<RetrieveJob>, _done: DoneTx) {
        let _job = jobs.recv();
        loop {
            std::thread::park();
        }
    }

    fn answers(_: usize, jobs: mpsc::Receiver<RetrieveJob>, done: DoneTx) {
        for job in jobs {
            let result = Ok((Vec::new(), false, 29));
            let _ = done.send(RetrieveDone { bs: job.bs, result });
        }
    }

    /// Each completion the retrieve thread sends rings the loop's wake, and `poll` has the AU
    /// by then. The wake set before the thread started reaches it, and async completions carry
    /// their frame average quantizer through `last_avg_qp`.
    #[test]
    fn a_retrieve_completion_rings_the_loop() {
        let mut s = stub_session(Codec::H265, 128);
        let (tx, rang) = mpsc::channel::<()>();
        s.au_wake.set(Some(std::sync::Arc::new(move || {
            let _ = tx.send(());
        })));
        s.start_retrieve("pf-test-answers", answers).expect("spawn");
        for _ in 0..3 {
            encode(&mut s).expect("queued");
            rang.recv_timeout(Duration::from_secs(5)).expect("it rang");
            assert!(s.poll().expect("polled").is_some(), "the AU is there");
            assert_eq!(
                s.last_avg_qp(),
                Some(29),
                "async retrieve records frameAvgQP"
            );
        }
        assert!(s.poll().expect("empty poll").is_none());
        assert_eq!(s.last_avg_qp(), None, "an empty poll clears last_avg_qp");
        assert!(rang.try_recv().is_err(), "one ring per AU");
        assert!(s.stop_within(Duration::from_secs(5)));
    }

    /// Sync `poll` and chunked `poll_chunk` (including an empty R620 finishing lock where the
    /// `sample_complete` lock consumed the AU) both report `frameAvgQP` via `last_avg_qp`.
    #[test]
    fn sync_and_chunked_poll_record_frame_avg_qp() {
        let mut s = stub_session(Codec::H265, 128);
        FINISH.set(ONE);
        FINISH_QP.set(31);
        encode(&mut s).expect("queued");
        assert!(s.poll().expect("polled").is_some());
        assert_eq!(s.last_avg_qp(), Some(31));

        let mut c = chunked_session();
        FINISH_QP.set(0);
        SAMPLE_QP.set(37);
        let gone = (0, 0, &[][..]);
        assert_eq!(chunks(&mut c, &[(2, 2, TWO), gone], &[]), [TWO]);
        assert_eq!(
            c.last_avg_qp(),
            Some(37),
            "empty R620 finish keeps the sample's QP"
        );
        SAMPLE_QP.set(0);
    }

    /// A stuck retrieve thread costs the stop its limit, not the encode thread: the session
    /// is forgotten undestroyed. A thread that answers is joined and the session stays open.
    #[test]
    fn a_stuck_retrieve_thread_is_left_behind() {
        let mut s = stub_session(Codec::H265, 128);
        s.start_retrieve("pf-test-stuck", stuck).expect("spawn");
        encode(&mut s).expect("queued behind the stuck lock");
        let t0 = Instant::now();
        assert!(!s.stop_within(Duration::from_millis(50)));
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(s.handle().is_null() && s.pending().is_empty() && !s.retrieving());

        let mut s = stub_session(Codec::H265, 128);
        s.start_retrieve("pf-test-answers", answers).expect("spawn");
        encode(&mut s).expect("queued");
        assert!(s.stop_within(Duration::from_secs(5)));
        assert!(!s.handle().is_null() && !s.retrieving());
    }

    /// [`NvSession::close`] and [`NvSession::forget`] drop what the session owned and keep what
    /// the next open needs: the wire index, an owed IDR, the confirmed floor and the sub-frame
    /// verdict.
    #[test]
    fn both_ends_drop_the_session_and_keep_the_settings() {
        let close: fn(&mut NvSession) = |s| s.close(|_| ());
        for end in [close, NvSession::forget] {
            let mut s = stub_session(Codec::H265, 128);
            encode(&mut s).expect("the opening IDR");
            assert!(s.invalidate_ref_frames(0, 0), "a wave is armed");
            encode(&mut s).expect("the wave's start");
            (s.pending_anchor, s.distrusted, s.session_async) = (true, Some(1), true);
            (s.live.last_idr, s.live.anchor_floor) = (1, 1);
            (s.force_kf, s.subframe_broken) = (true, true);
            end(&mut s);
            assert!(s.handle().is_null() && !s.inited() && s.opening());
            assert!(s.pending().is_empty() && s.bitstreams().is_empty());
            assert!(s.wave.is_none() && s.wave_span.is_none() && s.ltr_slots.is_empty());
            assert!(!s.pending_anchor && s.distrusted.is_none() && !s.session_async);
            assert_eq!((s.last_idr, s.anchor_floor), (0, 0));
            assert_eq!(s.frame_idx, 2, "the next open continues the wire index");
            assert!(s.force_kf && s.subframe_broken);
        }
    }

    /// The client's slice count is the encoded count; AV1 has tiles, not slices. A
    /// single-slice client never gets split encode, which emits a slice per engine.
    #[test]
    fn the_session_slices_as_the_client_asked() {
        let shape = |codec, client| {
            let mut s = NvSession::new(&API, codec, 3840, 2160, 120, 80_000_000, client);
            let split = s.resolve_shape();
            (s.slices, split)
        };
        assert_eq!(shape(Codec::H265, 1), (1, DISABLE));
        assert_eq!(shape(Codec::H265, 8).0, 8);
        assert_eq!(shape(Codec::H264, 2).0, 2);
        assert_eq!(shape(Codec::Av1, 8).0, 1);
        assert_eq!(shape(Codec::H265, 0), (1, DISABLE));
        assert_eq!(shape(Codec::H265, 64).0, 32);
    }

    /// The arbiter tries no HEVC split that cuts more slices than the client takes, and runs
    /// no experiment for a single-slice client. AV1 cuts tiles.
    #[test]
    fn the_split_arbiter_stays_within_the_client_slices() {
        // Only `arm_split_arbiter` reads this knob.
        crate::knobs::set(crate::knobs::EncodeKnobs {
            nvenc_split_arbitrate: 1,
            ..Default::default()
        });
        let challenger = |codec, client| {
            let mut s = NvSession::new(&API, codec, 1920, 1080, 60, 20_000_000, client);
            s.encoder_engines = 3;
            s.split_mode = s.resolve_shape();
            s.arm_split_arbiter();
            let mut arb = s.arbiter.take()?;
            (0..64).find_map(|_| match arb.on_frame(1_000)? {
                ArbAction::SwitchTo(mode) => Some(mode),
                ArbAction::Settled(_) => None,
            })
        };
        assert_eq!(challenger(Codec::H265, 1), None);
        assert_eq!(challenger(Codec::H265, 2), Some(crate::SPLIT_TWO_FORCED));
        assert_eq!(challenger(Codec::H265, 3), Some(crate::SPLIT_THREE_FORCED));
        assert_eq!(challenger(Codec::Av1, 2), Some(crate::SPLIT_THREE_FORCED));
    }

    /// A session on one engine splits in place where a second engine is idle, once, and the
    /// next session of its config opens split. One engine, a single-slice client, H.264, a frame
    /// in flight and a driver that refuses keep it whole.
    #[test]
    fn a_session_widens_to_its_idle_engine() {
        let session = |gpu, codec, engines, client| {
            let mut s = NvSession::new(&API, codec, 3440, 1440, 175, 20_000_000, client);
            (s.gpu, s.encoder_engines, s.bit_depth) = (gpu, engines, 10);
            s.encoder = std::ptr::NonNull::dangling().as_ptr();
            s.bitstreams = vec![std::ptr::null_mut(); POOL];
            s.split_mode = s.resolve_shape();
            s.inited = true;
            s
        };
        let two = crate::SPLIT_TWO_FORCED;
        RATES.set((u64::MAX, 0));

        let mut s = session(0x71_01, Codec::H265, 2, 4);
        assert_eq!(
            s.split_mode, DISABLE,
            "10-bit HEVC under the pixel-rate bar"
        );
        assert_eq!(s.widen(), Widened::Yes);
        assert_eq!(
            (s.split_mode, s.subframe_on, RATES.get().1),
            (two, false, 1)
        );
        assert_eq!(s.widen(), Widened::No, "already split");
        assert_eq!(session(0x71_01, Codec::H265, 2, 4).split_mode, two);

        assert_eq!(
            session(0x71_02, Codec::H265, 1, 4).widen(),
            Widened::No,
            "one engine"
        );
        assert_eq!(
            session(0x71_03, Codec::H265, 2, 1).widen(),
            Widened::No,
            "one slice"
        );
        assert_eq!(
            session(0x71_04, Codec::Av1, 2, 1).widen(),
            Widened::No,
            "one slice, AV1"
        );
        assert_eq!(
            session(0x71_05, Codec::H264, 2, 4).widen(),
            Widened::No,
            "H.264"
        );
        assert_eq!(
            session(0x71_06, Codec::Av1, 2, 4).widen(),
            Widened::Yes,
            "AV1 cuts tiles"
        );

        let mut s = session(0x71_07, Codec::H265, 2, 4);
        encode(&mut s).expect("the stub driver accepts every picture");
        assert_eq!(s.widen(), Widened::NotYet, "a frame in flight");

        let mut s = session(0x71_08, Codec::H265, 2, 4);
        RATES.set((0, 0));
        assert_eq!(s.widen(), Widened::No, "the driver refused");
        assert_eq!(s.split_mode, DISABLE);
        assert_eq!(cached_split_verdict(&s.split_key()), None);
        RATES.set((u64::MAX, 0));
    }

    /// A three-way split measured for a four-slice client serves the next one, and not a client
    /// that takes two slices.
    #[test]
    fn a_split_verdict_stays_within_its_slice_limit() {
        let session = |client| {
            let mut s = NvSession::new(&API, Codec::H265, 1920, 1080, 60, 20_000_000, client);
            (s.gpu, s.encoder_engines) = (0x5B_01, 3);
            s
        };
        let three = crate::SPLIT_THREE_FORCED;
        store_split_verdict(session(4).split_key(), three);
        assert_eq!(session(2).resolve_shape(), crate::SPLIT_AUTO);
        assert_eq!(session(4).resolve_shape(), three);
    }

    /// A session with completion events never arms sub-frame, so its log and its split say what
    /// the driver runs.
    #[test]
    fn completion_events_keep_subframe_off() {
        for (events, subframe) in [(false, true), (true, false)] {
            let mut s = NvSession::new(&API, Codec::H265, 1920, 1080, 60, 20_000_000, 4);
            (s.subframe_cap, s.session_async) = (true, events);
            s.resolve_shape();
            assert_eq!((s.slices, s.subframe_on), (4, subframe));
        }
    }

    #[test]
    fn the_session_follows_the_nvenc_table() {
        check(NVENC, || pair(Some(4)));
        check(NVENC_NO_WAVE, || pair(None));
        for cycle in [None, Some(2), Some(3)] {
            sweep(|| pair(cycle));
        }
    }
}

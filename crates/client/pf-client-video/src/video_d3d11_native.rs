//! Native D3D11VA backend: pf-bitstream plans drive `ID3D11VideoDecoder` without FFmpeg.
//! H.264, H.265, and AV1 Profile 0 in NV12 or P010. This module enumerates, allocates,
//! and submits; [`pf_dxvadec`] owns the tested DXVA layouts, packing, conversion, sizing
//! and the surface ledger. Two outputs: ring mode copies each picture into the Vulkan
//! presenter's [`HandoffRing`]; slice mode decodes on the D3D11 presenter's device, which
//! samples the pool in place (`bind`) or a copy ring beside it (`copy`).
//!
//! [`NativeD3d11Decoder::new`] rejects unsupported codecs, shapes, profiles, or configs
//! so a caller can fall through before an AU is consumed. In-band shape changes rebuild
//! the whole [`Session`]. Ring mode's pool is one surface per DPB slot; a bind pool adds
//! `HOLD_HEADROOM` and binds slots to surfaces ([`pf_dxvadec::SurfaceLedger`]). Slots a
//! submission names stay live until [`NativeD3d11Decoder::release_deferred`].
//!
//! Slice mode syncs by two fences, GPU waits only: `written` after each delivered picture,
//! the presenter's `read` before a surface it read is written again; a WDDM 1.x driver has
//! no fences, and the shared immediate context's order stands in. Exclusive `&mut self`
//! (`Send`, not `Sync`). Busy `DecoderBeginFrame` retries on a bounded budget. Concealed
//! pictures are not submitted and raise [`NativeD3d11Decoder::take_recovery_request`];
//! skipped H.265 RASL pictures are `Ok(None)`; refusals stay demotion-eligible errors.

use anyhow::{anyhow, bail, Context as _, Result};
use pf_bitstream::BitstreamCodec;
use pf_dxvadec::{DxvaProfile, SurfaceLedger, Surfaces};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID};
use windows::Win32::d3d11::{
    ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4, ID3D11Fence,
    ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDecoder,
    ID3D11VideoDecoderOutputView, ID3D11VideoDevice, D3D11_BIND_SHADER_RESOURCE,
    D3D11_FENCE_FLAG_NONE, D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VDOV_DIMENSION_TEXTURE2D,
    D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, D3D11_VIDEO_DECODER_BUFFER_DESC,
    D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
    D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS, D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
    D3D11_VIDEO_DECODER_BUFFER_TYPE, D3D11_VIDEO_DECODER_CONFIG, D3D11_VIDEO_DECODER_DESC,
    D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC,
};
use windows::Win32::dxgi::{
    IDXGIResource1, DXGI_FORMAT, DXGI_SAMPLE_DESC, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};

use crate::video_color::ColorDesc;
use crate::video_d3d11::{
    create_device, nt_handle, D3d11Frame, HandoffRing, HandoffSource, PoolSlice, SliceGuard,
    SliceMode, SliceRelease, SlotFormat,
};
use crate::video_d3d11_upscale::DriverUpscaler;
use crate::video_types::{display_of, AnyPlanner, DecodeHealth, StreamFormat};
use crate::video_upscale::DrawnSize;

/// Decode-pool bind flag. A pool the presenter samples adds `SHADER_RESOURCE`.
const BIND_DECODER: u32 = 0x200;

/// `DecoderBeginFrame` returns `E_PENDING` while the driver's decode queue is full (Intel).
/// libavcodec's `ff_dxva2_common_end_frame` waits 50 × 2 ms; this waits the same 100 ms,
/// spinning for the first 500 µs — a queue that drains within a decode costs no sleep —
/// then in 1 ms sleeps. A shorter budget turns a busy 4K decode into a demotion strike.
const BEGIN_FRAME_BUDGET: Duration = Duration::from_millis(100);
const BEGIN_FRAME_SPIN: Duration = Duration::from_micros(500);
const BEGIN_FRAME_SLEEP: Duration = Duration::from_millis(1);
const E_PENDING: i32 = 0x8000_000A_u32 as i32;

/// Pin string for this rung.
pub const DECODER_PIN: &str = "native-d3d11va";

/// Copy-mode ring slices: the presenter's holds plus three in flight between decode and draw.
const COPY_RING: u32 = pf_bitstream::slots::HOLD_HEADROOM + 3;

/// Geometry and colour of a decoded picture, for the hand-off. Split from [`Submission`]
/// because AV1 `show_existing_frame` (5.9.2) carries none of its own: the shown frame's
/// state is loaded, so [`Session::held`] is the source.
#[derive(Debug, Clone, Copy)]
struct PictureFacts {
    colour: ColorDesc,
    keyframe: bool,
    /// Whole prediction chain was fully available — see
    /// [`crate::video_d3d11::D3d11Frame::references_clean`].
    references_clean: bool,
    /// Conformance-window crop (H.264/H.265) or render size (AV1) — the blit rectangle.
    width: u32,
    height: u32,
}

/// AV1 tile and bitstream inputs. H.264/H.265 have no counterpart.
struct Av1Buffers {
    bitstream: pf_dxvadec::Av1Bitstream,
    /// One `DXVA_Tile_AV1` per tile; packer rebases `DataOffset` into the driver mapping.
    tiles: Vec<pf_dxvadec::TileAv1>,
}

struct Submission {
    pic_params: Vec<u8>,
    /// Inverse-quantization matrix, or `None` when the buffer must not be submitted
    /// (HEVC with `scaling_list_enabled_flag` clear; see `DecodePlanDxvaH265::qmatrix`).
    qmatrix: Option<Vec<u8>>,
    /// `NumMBsInBuffer` on bitstream and slice-control: coded MBs on H.264, 0 on HEVC.
    /// Both are libavcodec's values (`dxva2_h264.c` / `dxva2_hevc.c`).
    mb_count: u32,
    slice_ranges: Vec<std::ops::Range<usize>>,
    setup_slot: u8,
    /// Pool surface the picture decodes into: `setup_slot` itself, or the slot's bound
    /// surface in a bind pool.
    target: u8,
    /// Picture id assigned to `setup_slot`. AV1 must return it to the ledger
    /// ([`NativeD3d11Decoder::frame_av1`]); without it the leak is invisible.
    setup_id: u64,
    /// Pictures this AU retires while the submission still names their surfaces.
    /// Released after the decode op ([`NativeD3d11Decoder::release_deferred`]).
    /// Dropping it decodes into a surface the picture also predicts from.
    /// Empty on H.265: `H265Planner` snapshots `dpb_refs` after `decode_rps`.
    release_after_decode: Vec<u64>,
    codec: BitstreamCodec,
    facts: PictureFacts,
    /// Integrity warning: a substitute reference. Never submitted — see [`NativeD3d11Decoder::decode`].
    concealed: bool,
    /// AV1 tile-control and bitstream set. `None` on H.264/H.265; [`NativeD3d11Decoder::fill_and_submit`] dispatches on it.
    av1: Option<Av1Buffers>,
    /// Whether this frame displays. AV1 may decode hidden references in the same unit;
    /// H.264/H.265 always true.
    show: bool,
}

/// Session identity, read from the SPS the planner just activated, not the negotiated
/// format. Every field sizes an object that cannot change after creation: coded size and
/// DPB depth size the decoder, pool, and slot map; chroma and luma depth pick the profile
/// GUID and `DXGI_FORMAT`. Any change rebuilds the session whole — a half rebuild hands
/// out missing surface indices or writes 10-bit samples into 8-bit surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StreamShape {
    coded_width: u32,
    coded_height: u32,
    max_dpb_frames: usize,
    chroma_format_idc: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
}

impl StreamShape {
    fn bit_depth(&self) -> u8 {
        8 + self.bit_depth_luma_minus8
    }

    /// Session shape one AV1 plan implies.
    ///
    /// Coded size is the sequence header's **maximum** frame size, not this frame's.
    /// AV1 lets every frame pick a size up to that max; `DXVA_PicParams_AV1` carries
    /// both so the decoder and pool are built once. Sizing from the frame would rebuild
    /// (and drop every reference) on a downward resize, which AV1 allows without a key.
    /// DPB is eight reference slots plus the current picture: nine surfaces.
    fn of_av1(plan: &pf_dxvadec::AuPlanAv1) -> StreamShape {
        let depth = plan.picture.bit_depth.saturating_sub(8);
        StreamShape {
            coded_width: u32::from(plan.sequence.max_frame_width_minus_1) + 1,
            coded_height: u32::from(plan.sequence.max_frame_height_minus_1) + 1,
            max_dpb_frames: pf_dxvadec::NUM_REF_SLOTS,
            chroma_format_idc: plan.picture.chroma_format_idc,
            // AV1 codes one bit depth for all planes, so luma and chroma match and
            // `Session::build`'s mixed-depth refusal cannot fire.
            bit_depth_luma_minus8: depth,
            bit_depth_chroma_minus8: depth,
        }
    }
}

/// Live decoder plus everything sized to this stream. Rebuilt whole on any
/// [`StreamShape`] change: a half rebuild is a corrupt reference.
struct Session {
    decoder: ID3D11VideoDecoder,
    /// One texture array: the blit source in ring mode, the sampled pool in bind mode.
    pool: ID3D11Texture2D,
    views: Vec<ID3D11VideoDecoderOutputView>,
    slots: pf_dxvadec::SlotMap,
    /// Per-surface facts for AV1 `show_existing_frame`. Stale entries are unreachable:
    /// a surface is only named through the slot map.
    held: Vec<Option<PictureFacts>>,
    shape: StreamShape,
    /// Profile chosen from this SPS chroma/depth, which may differ from the negotiated format.
    profile: DxvaProfile,
    /// Slice mode's pool facts; `None` in ring mode.
    sampled: Option<Sampled>,
}

/// What the D3D11 presenter samples from one session, and when it may be written again.
struct Sampled {
    mode: SliceMode,
    /// The copy ring in copy mode; bind mode samples `Session::pool`.
    ring: Option<ID3D11Texture2D>,
    /// Over the pool's surfaces (bind) or the ring's slices (copy).
    ledger: SurfaceLedger,
    /// The presenter signals it after each draw. Per session: its values restart with the
    /// pool generation the presenter counts them in. `None` without D3D11 fences.
    read: Option<ID3D11Fence>,
    format: SlotFormat,
    /// The sampled texture's extent: the aligned pool surface.
    width: u32,
    height: u32,
}

/// Where decoded pictures go.
enum Output {
    /// The Vulkan presenter imports a copy from the shared hand-off ring.
    Ring(Box<HandoffRing>),
    /// The D3D11 presenter samples pool slices on this decoder's device.
    Slices(SliceSync),
}

/// Slice mode's decoder-lifetime half: the `written` fence, the context that signals and
/// waits, and the channel the frames' guards return on.
struct SliceSync {
    device5: ID3D11Device5,
    context4: ID3D11DeviceContext4,
    /// `None` without D3D11 fences.
    written: Option<ID3D11Fence>,
    /// Last value signalled on `written`; monotonic for the decoder's life.
    written_value: u64,
    tx: mpsc::Sender<SliceRelease>,
    rx: mpsc::Receiver<SliceRelease>,
}

pub struct NativeD3d11Decoder {
    device: ID3D11Device,
    /// The device's immediate context: copy mode's copies; the hand-off holds its own clone.
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    /// Decoder, pool, and slot map. Declared before `out` so it drops first: the ring must
    /// outlive the decode surfaces it converted.
    session: Option<Session>,
    out: Output,
    /// Chosen once by codec. Session, pool and submission stay codec-agnostic.
    planner: AnyPlanner,
    codec: BitstreamCodec,
    /// `StatusReportFeedbackNumber`, monotonic from 1. 0 is an unwritten buffer; never a tag.
    status_id: u32,
    health: DecodeHealth,
    want_recovery: bool,
}

// SAFETY: every field is owned plain data, an mpsc endpoint, or a reference-counted COM
// interface with interlocked counts, so moving the whole struct to another thread and
// releasing it there is sound. D3D11's immediate context is thread-AGNOSTIC, not thread-safe:
// `&mut self` serialises this side's use. In ring mode the presenter reaches the shared
// textures through NT handles on its own device; in slice mode it shares this device, and
// `ID3D11Multithread` protection (set in `new`) serialises the two threads' context calls.
// Moved, never shared; deliberately NOT `Sync`.
unsafe impl Send for NativeD3d11Decoder {}

impl NativeD3d11Decoder {
    /// Build on the presenter's adapter: on `device`, the D3D11 presenter's own (slice
    /// mode), or on a new device for the Vulkan presenter's hand-off ring, synced by shared
    /// fences when `fenced` (the presenter imports them) and the device shares one.
    ///
    /// Refusals fail here, before an AU: codec, negotiated shape, profile list, decoder
    /// config. A construction miss falls through with a clean stream; a first-AU miss
    /// burns the opening IDR and only exits through demotion.
    ///
    /// The decoder object is not created here: `D3D11_VIDEO_DECODER_DESC` needs the coded
    /// size from the in-band SPS. The negotiated format only proves the adapter can host
    /// a profile; the session's profile comes from `StreamShape`.
    pub fn new(
        codec: BitstreamCodec,
        stream: StreamFormat,
        device: Option<ID3D11Device>,
        luid: Option<[u8; 8]>,
        hdr10_out: bool,
        fenced: bool,
    ) -> Result<NativeD3d11Decoder> {
        let profile = pf_dxvadec::profile_for(codec, stream.chroma_format_idc, stream.bit_depth)
            .ok_or_else(|| {
                anyhow!(
                    "no DXVA profile for {codec:?} chroma_format_idc {} at {} bits",
                    stream.chroma_format_idc,
                    stream.bit_depth
                )
            })?;
        let (device, context, out) = open_output(device, luid, hdr10_out, fenced)?;
        let video_device: ID3D11VideoDevice = device
            .cast()
            .context("device lacks ID3D11VideoDevice (created without VIDEO_SUPPORT)")?;
        let video_context: ID3D11VideoContext = context
            .cast()
            .context("context lacks ID3D11VideoContext (created without VIDEO_SUPPORT)")?;
        profile_supported(&video_device, profile)?;
        let planner = match codec {
            BitstreamCodec::H264 => AnyPlanner::H264(Box::new(pf_dxvadec::H264Planner::new())),
            BitstreamCodec::H265 => AnyPlanner::H265(Box::new(pf_dxvadec::H265Planner::new())),
            BitstreamCodec::Av1 => AnyPlanner::Av1(Box::new(pf_dxvadec::Av1Planner::new())),
        };
        tracing::info!(
            ?codec,
            negotiated_profile = profile.name,
            chroma = stream.chroma_format_idc,
            bits = stream.bit_depth,
            presenter_device = matches!(out, Output::Slices(_)),
            "native D3D11VA decoder built (pf-dxvadec)"
        );
        Ok(NativeD3d11Decoder {
            device,
            context,
            video_device,
            video_context,
            session: None,
            out,
            planner,
            codec,
            status_id: 0,
            // This decoder sends no DXVA status request (`DecoderExtension`, function 7),
            // so `failed` stays 0 and `status_queries` is false. Claiming query support
            // we do not have would report "clean" for unmeasured.
            health: DecodeHealth {
                status_queries: false,
                ..DecodeHealth::default()
            },
            want_recovery: false,
        })
    }

    pub fn name(&self) -> &'static str {
        DECODER_PIN
    }

    /// Hand NV12 / P010 pictures over as planar copies when the presenter imports them
    /// (`HandoffRing::set_planar`); RGB through the video processor otherwise. Slice mode
    /// hands every picture over planar already.
    pub fn with_planar(mut self, nv12: bool, p010: bool) -> Self {
        if let Output::Ring(handoff) = &mut self.out {
            handoff.set_planar(nv12, p010);
        }
        self
    }

    /// Scale 8-bit SDR pictures to the size the presenter draws them at, with the driver's
    /// video upscaler (`HandoffRing::set_upscale`). Slice mode has no video processor.
    pub fn with_upscale(mut self, drawn: Option<DrawnSize>, vendor_id: u32) -> Self {
        let which = DriverUpscaler::for_vendor(vendor_id);
        if let (Output::Ring(handoff), Some(drawn), Some(which)) = (&mut self.out, drawn, which) {
            handoff.set_upscale(which, drawn);
        }
        self
    }

    pub fn health(&self) -> DecodeHealth {
        self.health
    }

    /// Drain the keyframe request raised by concealment.
    pub fn take_recovery_request(&mut self) -> bool {
        std::mem::take(&mut self.want_recovery)
    }

    /// An intra refresh wave closed on an accepted picture: H.264 and H.265 drop that
    /// picture's mark, AV1 clears the whole ledger (`AnyPlanner::forgive_unclean`).
    pub fn forgive_unclean(&mut self) {
        self.planner.forgive_unclean();
    }

    /// Plan, convert, and submit one access unit.
    ///
    /// `Ok(Some)` is a picture in the hand-off. `Ok(None)` is not an error: concealment
    /// (drop, request recovery) or an HEVC RASL skip after an open-GOP join. Either as
    /// `Err` would demote on the lossy links this rung exists to handle. `Err` is a
    /// decoder that could not run — streak-eligible, counted as `refused`.
    pub fn decode(&mut self, au: &[u8]) -> Result<Option<D3d11Frame>> {
        self.drain_releases();
        if matches!(self.planner, AnyPlanner::Av1(_)) {
            return self.decode_av1(au);
        }
        let submission = match self.plan(au) {
            Ok(Some(submission)) => submission,
            // RASL skip: no plan, no health note — the decoder was never fed.
            Ok(None) => return Ok(None),
            Err(e) => {
                self.health.note(false, true, 0);
                tracing::warn!(error = %format!("{e:#}"), "native D3D11VA refused the access unit");
                return Err(e);
            }
        };
        if submission.concealed {
            // Substitute for a lost reference. Do not submit: a wrong DPB entry poisons
            // every AU after. Deferred releases still run — the planner assigned a slot.
            self.release_deferred(&submission);
            self.health.note(true, false, 0);
            self.want_recovery = true;
            return Ok(None);
        }
        let submitted = self.submit(au, &submission);
        // Surfaces conversion held back, freed now that the decode op has been issued
        // (or failed). See [`Self::release_deferred`].
        self.release_deferred(&submission);
        let frame = match submitted {
            Ok(frame) => frame,
            Err(e) => {
                self.health.note(false, true, 0);
                tracing::warn!(error = %format!("{e:#}"), "native D3D11VA submission failed");
                return Err(e);
            }
        };
        self.health.note(false, false, 0);
        Ok(Some(frame))
    }

    /// Release surfaces this submission still named. Safe only after the decode op
    /// has been issued (or will never be). Dropping the list holds a surface per AU
    /// and hits `SlotError::Full` within the ledger depth, so every `decode` exit
    /// runs this, concealed and failed included.
    fn release_deferred(&mut self, sub: &Submission) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        for &id in &sub.release_after_decode {
            if !session.slots.release(id) {
                // Misses after a renegotiation replace the slot map while the planner
                // still reports the old ids in `removed`. Outside a rebuild, conversion
                // and ledger disagree.
                tracing::debug!(id, "a deferred release named a picture holding no surface");
            }
        }
        session.sync_bindings();
    }

    /// Return the guards the presenter dropped or released since the last AU, then open
    /// this AU in the ledger. A guard of a rebuilt pool frees nothing.
    fn drain_releases(&mut self) {
        let Output::Slices(sync) = &self.out else {
            return;
        };
        let mut ledger = self
            .session
            .as_mut()
            .and_then(|s| s.sampled.as_mut())
            .map(|s| &mut s.ledger);
        while let Ok(r) = sync.rx.try_recv() {
            let freed = ledger
                .as_deref_mut()
                .is_some_and(|l| l.release(r.surface, r.generation, r.read));
            if !freed {
                tracing::trace!(?r, "a D3D11VA slice came back from a retired pool");
            }
        }
        if let Some(l) = ledger {
            l.end_au();
        }
    }

    /// One AV1 temporal unit: decode every frame, present at most one.
    ///
    /// A unit may carry several frame headers. Hidden frames (alt-refs) must decode —
    /// later pictures predict from them — and must not reach the presenter.
    ///
    /// Concealment is per unit, not per picture: a damaged frame is still converted
    /// (that assigns its DPB slot) but not submitted. Skipping conversion would
    /// desynchronise the slot map and turn later references into demotion-eligible
    /// `Err`. Nothing from the unit is presented.
    fn decode_av1(&mut self, au: &[u8]) -> Result<Option<D3d11Frame>> {
        let plans = match &mut self.planner {
            AnyPlanner::Av1(planner) => match planner.plan_au(au) {
                Ok(plans) => plans,
                Err(e) => {
                    self.health.note(false, true, 0);
                    tracing::warn!(
                        error = %format!("{e:?}"),
                        "native D3D11VA refused the AV1 temporal unit"
                    );
                    return Err(anyhow!("plan: {e:?}"));
                }
            },
            _ => bail!("decode_av1 on a non-AV1 planner"),
        };

        let mut shown = None;
        let mut concealed = false;
        for plan in &plans {
            let damaged = plan
                .warnings
                .iter()
                .any(pf_dxvadec::PlanWarningAv1::is_integrity);
            concealed |= damaged;
            match self.frame_av1(au, plan, damaged) {
                Ok(Some(frame)) => shown = Some(frame),
                Ok(None) => {}
                Err(e) => {
                    self.health.note(false, true, 0);
                    tracing::warn!(error = %format!("{e:#}"), "native D3D11VA AV1 frame failed");
                    return Err(e);
                }
            }
        }
        if concealed {
            // An earlier frame of this unit may already have been handed off. Dropping it
            // frees its slot: a ring slot's keyed mutex is released around the blit, a pool
            // slice's guard returns it unread. Deferring every hand-off to unit end would
            // read a surface after something else could claim it.
            self.health.note(true, false, 0);
            self.want_recovery = true;
            return Ok(None);
        }
        self.health.note(false, false, 0);
        Ok(shown)
    }

    /// One frame of a temporal unit: converted, submitted unless `damaged`, blitted
    /// only if the unit displays it.
    ///
    /// `refresh_frame_flags == 0` is legal AV1 (shown once, never referenced) and
    /// never enters the planner's store, so it is never reported removed. Conversion
    /// still assigned a ledger slot; leaving it held exhausts the nine-slot ledger.
    /// Released here on the concealed path too.
    ///
    /// AV1 applies `refresh_frame_flags` after decode (7.20), so a frame that reads a
    /// slot its own refresh overwrites is ordinary. `plan_to_dxva_av1` hands those
    /// pictures back rather than releasing: `SlotMap::assign` would return the vacated
    /// surface to `setup_slot` and the submission would name one surface as both
    /// current and reference. Release after the decode op.
    fn frame_av1(
        &mut self,
        au: &[u8],
        plan: &pf_dxvadec::AuPlanAv1,
        damaged: bool,
    ) -> Result<Option<D3d11Frame>> {
        // `show_existing_frame` decodes nothing: it re-displays a picture an earlier
        // hidden frame put in a reference slot.
        if plan.dpb.stored.is_none() {
            return self.show_existing_av1(plan);
        }
        let sub = self.plan_frame_av1(au, plan)?;
        // Hold the `Result` so the two slot releases below run on failure too:
        // `decode_av1` keeps the session (no slot-map rebuild), so an early return
        // would leak a surface per failed frame. Later frames of a failed unit are
        // abandoned: recovering a half-decoded unit is the pump's question.
        let shown = self.decode_and_present_av1(au, &sub, damaged);
        if shown.is_err() {
            // Slot map now names this picture while the surface still holds the previous
            // occupant's pixels. A later `show_existing_frame` would blit the old geometry
            // and colour. Clear `held` here as the `damaged` path does.
            if let Some(session) = self.session.as_mut() {
                if let Some(held) = session.held.get_mut(usize::from(sub.target)) {
                    *held = None;
                }
            }
        }

        // Surfaces this frame's refresh displaced while the submission still named them.
        // Safe now: the decode op has been issued, or there is no op (damaged/failed).
        self.release_deferred(&sub);

        // Slot nothing will ask for again. After the blit, so the surface is read first.
        if plan.header.refresh_frame_flags == 0 {
            if let Some(session) = self.session.as_mut() {
                if session.slots.release(sub.setup_id) {
                    tracing::trace!(
                        id = sub.setup_id,
                        slot = sub.setup_slot,
                        "AV1 frame refreshes no reference slot — returning its surface"
                    );
                }
                session.sync_bindings();
                if let Some(held) = session.held.get_mut(usize::from(sub.target)) {
                    *held = None;
                }
            }
        }
        shown
    }

    /// Submit one converted AV1 frame and blit it if it displays. Split from
    /// [`Self::frame_av1`] so the caller can run slot releases on the failure path.
    fn decode_and_present_av1(
        &mut self,
        au: &[u8],
        sub: &Submission,
        damaged: bool,
    ) -> Result<Option<D3d11Frame>> {
        let shown = if damaged {
            // Converted (slot map stays in step) but not submitted. Clear `held`: the
            // slot map names this picture while the surface still holds the previous
            // occupant's pixels. `None` makes `show_existing_frame` return `Ok(None)`.
            if let Some(session) = self.session.as_mut() {
                if let Some(held) = session.held.get_mut(usize::from(sub.target)) {
                    *held = None;
                }
            }
            None
        } else {
            self.decode_into(au, sub)?;
            if let Some(session) = self.session.as_mut() {
                if let Some(held) = session.held.get_mut(usize::from(sub.target)) {
                    *held = Some(sub.facts);
                }
            }
            if sub.show {
                Some(self.present(sub.target, sub.facts)?)
            } else {
                None
            }
        };
        Ok(shown)
    }

    /// Convert one AV1 frame, rebuilding the session when the sequence moved.
    ///
    /// `self.status_id` is not advanced. AV1 submissions carry a zero
    /// `StatusReportFeedbackNumber` — setting it breaks some NVIDIA drivers
    /// (libavcodec `dxva2_av1.c` comments the assignment out; Chromium ships 0) —
    /// so [`pf_dxvadec::plan_to_dxva_av1`] takes no id.
    fn plan_frame_av1(&mut self, au: &[u8], plan: &pf_dxvadec::AuPlanAv1) -> Result<Submission> {
        let session = ensure_session(
            &mut self.session,
            &self.device,
            &self.video_device,
            self.out.device5(),
            self.codec,
            StreamShape::of_av1(plan),
        )?;
        let bound = session.acquire_target()?;
        let surfaces = surfaces_for(&session.sampled, bound);
        let dxva = pf_dxvadec::plan_to_dxva_av1_on(au, plan, &mut session.slots, surfaces)
            .map_err(|e| anyhow!("plan → DXVA: {e}"))?;
        let target = session.bind_target(bound, dxva.setup_id, dxva.setup_slot);
        Ok(Submission {
            pic_params: pf_dxvadec::as_bytes(&dxva.pic_params).to_vec(),
            // AV1 selects matrices by index from tables the decoder already has.
            // `dxva2_av1_end_frame` passes `NULL, 0` and the generic layer skips the buffer.
            qmatrix: None,
            mb_count: 0,
            slice_ranges: Vec::new(),
            setup_slot: dxva.setup_slot,
            target,
            setup_id: dxva.setup_id,
            release_after_decode: dxva.release_after_decode,
            codec: BitstreamCodec::Av1,
            facts: PictureFacts {
                colour: ColorDesc::from(&plan.picture.colour),
                keyframe: plan.picture.is_key,
                references_clean: plan.picture.references_clean,
                // Render size: AV1 display region (conformance-window crop on the other
                // two). Not `upscaled_width` when superres is on. Treated as a crop to
                // match the Vulkan rung and the goldens; libavcodec uses sample aspect.
                // Clamped: 5.9.6 has no upper bound, and an unclamped crop overruns the surface.
                width: plan.picture.render_width.min(plan.picture.upscaled_width),
                height: plan.picture.render_height.min(plan.picture.frame_height),
            },
            concealed: false,
            av1: Some(Av1Buffers {
                bitstream: dxva.bitstream,
                tiles: dxva.tiles,
            }),
            show: plan.picture.show_frame,
        })
    }

    /// Blit a surface the pool already holds. Geometry and colour come from
    /// [`Session::held`]: a `show_existing_frame` header carries none (AV1 5.9.2).
    /// Empty slot is `Ok(None)`, not an error — already reported as
    /// `MissingShowExisting`, so the caller has concealed the unit.
    fn show_existing_av1(&mut self, plan: &pf_dxvadec::AuPlanAv1) -> Result<Option<D3d11Frame>> {
        let target = self.session.as_ref().and_then(|session| {
            let id = plan.dpb.outputs.first().copied()?;
            let surface = session.surface_of(session.slots.slot_of(id)?)?;
            let facts = (*session.held.get(usize::from(surface))?)?;
            Some((surface, facts))
        });
        // Showing a key this way resets the reference store (7.20). Follow the
        // plan's removals or the map fills and the next assignment fails.
        if let Some(session) = self.session.as_mut() {
            for &id in &plan.dpb.removed {
                session.slots.release(id);
            }
            session.sync_bindings();
        }
        match target {
            Some((slot, facts)) => self.present(slot, facts).map(Some),
            None => Ok(None),
        }
    }

    /// Plan one AU and convert it, rebuilding the session when shape moved.
    /// `Ok(None)` is a RASL skip or the idle wait for an IDR; neither feeds the decoder.
    /// A conformance window off (0,0) is an `Err`: the blit takes a size, not an origin.
    fn plan(&mut self, au: &[u8]) -> Result<Option<Submission>> {
        self.status_id = self.status_id.wrapping_add(1).max(1);
        let status_id = self.status_id;
        match &mut self.planner {
            AnyPlanner::H264(planner) => {
                let plan = match planner.plan_au(au) {
                    Ok(plan) => plan,
                    // Nothing to feed until the IDR and its parameter sets land — a
                    // decoder built mid-GOP sees slices first. Idle, not a refusal.
                    Err(e) if e.awaits_idr() => {
                        self.want_recovery = true;
                        tracing::debug!(error = %e, "native D3D11VA idle until the next IDR");
                        return Ok(None);
                    }
                    Err(e) => bail!("plan: {e}"),
                };
                let concealed = plan
                    .warnings
                    .iter()
                    .any(pf_dxvadec::PlanWarning::is_integrity);
                let (width, height) = display_of(plan.picture.display_crop)?;
                let session = ensure_session(
                    &mut self.session,
                    &self.device,
                    &self.video_device,
                    self.out.device5(),
                    self.codec,
                    StreamShape {
                        coded_width: plan.picture.coded_width,
                        coded_height: plan.picture.coded_height,
                        max_dpb_frames: plan.picture.max_dpb_frames,
                        chroma_format_idc: plan.picture.chroma_format_idc,
                        bit_depth_luma_minus8: plan.picture.bit_depth_luma_minus8,
                        bit_depth_chroma_minus8: plan.picture.bit_depth_chroma_minus8,
                    },
                )?;
                let bound = session.acquire_target()?;
                let surfaces = surfaces_for(&session.sampled, bound);
                let dxva =
                    pf_dxvadec::plan_to_dxva_on(&plan, &mut session.slots, status_id, surfaces)
                        .map_err(|e| anyhow!("plan → DXVA: {e}"))?;
                let target = session.bind_target(bound, dxva.setup_id, dxva.setup_slot);
                Ok(Some(Submission {
                    pic_params: pf_dxvadec::as_bytes(&dxva.pic_params).to_vec(),
                    // H.264 always carries matrices: libavcodec submits the buffer
                    // unconditionally; the PPS lists are always meaningful (Table 7-2).
                    qmatrix: Some(pf_dxvadec::as_bytes(&dxva.qmatrix).to_vec()),
                    mb_count: dxva.mb_count,
                    slice_ranges: dxva.slice_ranges,
                    setup_slot: dxva.setup_slot,
                    target,
                    setup_id: dxva.setup_id,
                    release_after_decode: dxva.release_after_decode,
                    codec: BitstreamCodec::H264,
                    facts: PictureFacts {
                        colour: ColorDesc::from(&plan.picture.colour),
                        keyframe: plan.picture.is_idr,
                        references_clean: plan.picture.references_clean,
                        width,
                        height,
                    },
                    concealed,
                    av1: None,
                    show: true,
                }))
            }
            AnyPlanner::H265(planner) => {
                let plan = match planner.plan_au(au) {
                    Ok(plan) => plan,
                    // Leading pictures after a CRA join: spec says decode and output
                    // nothing. Mapping to `Err` would beg the host for a keyframe.
                    Err(pf_dxvadec::PlanErrorH265::RaslSkipped { poc }) => {
                        tracing::debug!(poc, "RASL picture skipped after an open-GOP join");
                        return Ok(None);
                    }
                    // Same idle wait as the H.264 arm.
                    Err(e) if e.awaits_idr() => {
                        self.want_recovery = true;
                        tracing::debug!(error = %e, "native D3D11VA idle until the next IDR");
                        return Ok(None);
                    }
                    Err(e) => bail!("plan: {e}"),
                };
                let concealed = plan
                    .warnings
                    .iter()
                    .any(pf_dxvadec::PlanWarningH265::is_integrity);
                let (width, height) = display_of(plan.picture.display_crop)?;
                let session = ensure_session(
                    &mut self.session,
                    &self.device,
                    &self.video_device,
                    self.out.device5(),
                    self.codec,
                    StreamShape {
                        coded_width: plan.picture.coded_width,
                        coded_height: plan.picture.coded_height,
                        max_dpb_frames: plan.picture.max_dpb_frames,
                        chroma_format_idc: plan.picture.chroma_format_idc,
                        bit_depth_luma_minus8: plan.picture.bit_depth_luma_minus8,
                        bit_depth_chroma_minus8: plan.picture.bit_depth_chroma_minus8,
                    },
                )?;
                let bound = session.acquire_target()?;
                let surfaces = surfaces_for(&session.sampled, bound);
                let dxva = pf_dxvadec::plan_to_dxva_h265_on(
                    &plan,
                    &mut session.slots,
                    status_id,
                    surfaces,
                )
                .map_err(|e| anyhow!("plan → DXVA: {e}"))?;
                let target = session.bind_target(bound, dxva.setup_id, dxva.setup_slot);
                Ok(Some(Submission {
                    pic_params: pf_dxvadec::as_bytes(&dxva.pic_params).to_vec(),
                    // `None` unless scaling lists are enabled — then the buffer is not
                    // submitted, matching libavcodec.
                    qmatrix: dxva
                        .qmatrix
                        .as_ref()
                        .map(|qm| pf_dxvadec::as_bytes(qm).to_vec()),
                    // HEVC has no macroblocks; libavcodec leaves `NumMBsInBuffer` 0.
                    mb_count: 0,
                    slice_ranges: dxva.slice_ranges,
                    setup_slot: dxva.setup_slot,
                    target,
                    setup_id: dxva.setup_id,
                    // Empty: `H265Planner` snapshots `dpb_refs` after `decode_rps`, so
                    // an RPS-dropped picture is never in `RefPicList`. The other two
                    // snapshot before marking and need the deferral.
                    release_after_decode: Vec::new(),
                    codec: BitstreamCodec::H265,
                    facts: PictureFacts {
                        colour: ColorDesc::from(&plan.picture.colour),
                        // IDR only, as on every rung: a CRA's leading pictures may not decode.
                        keyframe: plan.picture.is_idr,
                        references_clean: plan.picture.references_clean,
                        width,
                        height,
                    },
                    concealed,
                    av1: None,
                    show: true,
                }))
            }
            // An AV1 AU is a temporal unit (`Vec` of plans). Walked by [`Self::decode_av1`].
            AnyPlanner::Av1(_) => bail!(
                "an AV1 temporal unit is planned frame by frame (decode_av1), not through plan()"
            ),
        }
    }

    /// Decode one picture and hand it off. H.264/H.265: one AU is one displayed picture.
    fn submit(&mut self, au: &[u8], sub: &Submission) -> Result<D3d11Frame> {
        self.decode_into(au, sub)?;
        self.present(sub.target, sub.facts)
    }

    /// `DecoderBeginFrame` → codec buffers → `SubmitDecoderBuffers` → `DecoderEndFrame`.
    /// Writes the decode surface only. Split from the hand-off because AV1 decodes
    /// hidden alt-refs that must not be blitted. Buffer order matches libavcodec
    /// (pic params, Q matrices, bitstream, slice control): a driver may care.
    fn decode_into(&mut self, au: &[u8], sub: &Submission) -> Result<()> {
        // A bind pool's surface may be one the presenter has read: order the decode after it.
        let sampled = self.session.as_mut().and_then(|s| s.sampled.as_mut());
        if let (Output::Slices(sync), Some(sampled)) = (&self.out, sampled) {
            if sampled.mode == SliceMode::Bind {
                sync.wait_read(sampled, sub.target)?;
            }
        }
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| anyhow!("no decode session (plan should have built one)"))?;
        let view = session
            .views
            .get(usize::from(sub.target))
            .ok_or_else(|| anyhow!("target surface {} is outside the pool", sub.target))?;

        let (retries, waited) = begin_frame(&self.video_context, &session.decoder, view)?;
        if let Output::Ring(handoff) = &mut self.out {
            handoff.note_begin_frame(retries, waited);
        }
        // Inside a frame from here; every exit must `DecoderEndFrame` or the next
        // `DecoderBeginFrame` fails and the session is wedged.
        let result = self.fill_and_submit(au, sub, session);
        // SAFETY: a COM call on the live video context, ending the frame this method began on
        // the live decoder. Its own failure is reported only when nothing worse happened.
        let ended = unsafe { self.video_context.DecoderEndFrame(&session.decoder) };
        result?;
        ended.ok().context("DecoderEndFrame")
    }

    /// Hand a pool surface over: through the shared ring in ring mode, as a pool slice in
    /// slice mode. Takes a surface index and [`PictureFacts`], not a [`Submission`]: AV1
    /// `show_existing_frame` presents a picture submitted several AUs ago.
    fn present(&mut self, surface: u8, facts: PictureFacts) -> Result<D3d11Frame> {
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| anyhow!("no decode session to present from"))?;
        match &mut self.out {
            Output::Ring(handoff) => handoff.present(HandoffSource {
                texture: &session.pool,
                array_slice: u32::from(surface),
                width: facts.width,
                height: facts.height,
                color: facts.colour,
                keyframe: facts.keyframe,
                references_clean: facts.references_clean,
                decoder: DECODER_PIN,
            }),
            Output::Slices(sync) => sync.present(&self.context, session, surface, facts),
        }
    }

    fn fill_and_submit(&self, au: &[u8], sub: &Submission, session: &Session) -> Result<()> {
        match &sub.av1 {
            Some(av1) => self.fill_and_submit_av1(au, av1, sub, session),
            None => self.fill_and_submit_slices(au, sub, session),
        }
    }

    /// AV1 buffer set: picture parameters, bitstream, tile control. Three, never
    /// four — AV1 transmits no quantization matrix (`dxva2_av1_end_frame` passes
    /// `NULL, 0`). Tile records go in the SLICE_CONTROL slot. `NumMBsInBuffer` is
    /// 0 on all three (`dxva2_av1.c`); inventing a tile-count spelling diverges.
    fn fill_and_submit_av1(
        &self,
        au: &[u8],
        av1: &Av1Buffers,
        sub: &Submission,
        session: &Session,
    ) -> Result<()> {
        // libavcodec's map/fill/release order: picture parameters, bitstream, tile control.
        let pp_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
            |dst| {
                copy_into(dst, &sub.pic_params)?;
                Ok(sub.pic_params.len())
            },
        )?;

        // Packed in the driver's mapping (no staging). Returns tile records with
        // `DataOffset` rebased into that mapping, so the two steps cannot merge.
        let mut packed = None;
        let bs_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_BITSTREAM,
            |dst| {
                let p = pf_dxvadec::pack_av1(au, &av1.bitstream, &av1.tiles, dst)
                    .map_err(|e| anyhow!("AV1 tile pack: {e}"))?;
                let size = p.data_size as usize;
                packed = Some(p);
                Ok(size)
            },
        )?;
        let packed = packed.expect("the writer above ran or returned an error");

        let tile_bytes = pf_dxvadec::slice_bytes(&packed.tiles);
        let tc_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
            |dst| {
                copy_into(dst, tile_bytes)?;
                Ok(tile_bytes.len())
            },
        )?;

        // Descriptor table is pf-dxvadec's (CPU-tested: types, order, sizes, zero
        // `NumMBsInBuffer`). This arm only checks the writers' byte counts against it.
        let descs = pf_dxvadec::descriptors_av1(&packed);
        let written = [
            (pf_dxvadec::BUFFER_PICTURE_PARAMETERS, pp_size),
            (pf_dxvadec::BUFFER_BITSTREAM, bs_size),
            (pf_dxvadec::BUFFER_SLICE_CONTROL, tc_size),
        ];
        let mut out: Vec<D3D11_VIDEO_DECODER_BUFFER_DESC> = Vec::with_capacity(descs.len());
        for desc in &descs {
            let wrote = written
                .iter()
                .find(|(kind, _)| *kind == desc.buffer_type)
                .map(|(_, size)| *size)
                .ok_or_else(|| anyhow!("no writer for AV1 buffer type {}", desc.buffer_type))?;
            if wrote != desc.data_size as usize {
                bail!(
                    "AV1 buffer type {} was written with {wrote} bytes, the descriptor \
                     declares {}",
                    desc.buffer_type,
                    desc.data_size
                );
            }
            out.push(buffer_desc(
                buffer_kind(desc.buffer_type)?,
                desc.data_size as usize,
                desc.num_mbs_in_buffer,
            ));
        }

        // SAFETY: a COM call on the live video context with the live decoder and a slice of
        // fully-initialized descriptors that outlives the call. Every buffer named by a
        // descriptor was released back to the driver by `write_buffer` before this runs,
        // which is what makes them submittable.
        unsafe {
            self.video_context
                .SubmitDecoderBuffers(&session.decoder, &out)
        }
        .ok()
        .context("SubmitDecoderBuffers (AV1)")
    }

    fn fill_and_submit_slices(&self, au: &[u8], sub: &Submission, session: &Session) -> Result<()> {
        let mut descs: Vec<D3D11_VIDEO_DECODER_BUFFER_DESC> = Vec::with_capacity(4);

        let pp_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
            |dst| {
                copy_into(dst, &sub.pic_params)?;
                Ok(sub.pic_params.len())
            },
        )?;
        descs.push(buffer_desc(
            D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
            pp_size,
            0,
        ));

        // HEVC with scaling lists disabled submits no such buffer — libavcodec's
        // condition. Picture parameters already told the driver to ignore the matrix.
        if let Some(qmatrix) = &sub.qmatrix {
            let qm_size = write_buffer(
                &self.video_context,
                &session.decoder,
                D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
                |dst| {
                    copy_into(dst, qmatrix)?;
                    Ok(qmatrix.len())
                },
            )?;
            descs.push(buffer_desc(
                D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
                qm_size,
                0,
            ));
        }

        // Packed in the driver's mapping. Returns slice locations the control
        // buffer below is built from, so the two steps cannot merge.
        let mut packed = None;
        let bs_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_BITSTREAM,
            |dst| {
                let p = pf_dxvadec::pack(au, &sub.slice_ranges, dst)
                    .map_err(|e| anyhow!("bitstream pack: {e}"))?;
                let size = p.data_size as usize;
                packed = Some(p);
                Ok(size)
            },
        )?;
        descs.push(buffer_desc(
            D3D11_VIDEO_DECODER_BUFFER_BITSTREAM,
            bs_size,
            sub.mb_count,
        ));
        let packed = packed.expect("the writer above ran or returned an error");

        let sc_size = write_buffer(
            &self.video_context,
            &session.decoder,
            D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
            |dst| match sub.codec {
                BitstreamCodec::H264 => {
                    let records = pf_dxvadec::slice_control(&packed.records);
                    let bytes = pf_dxvadec::slice_bytes(&records);
                    copy_into(dst, bytes)?;
                    Ok(bytes.len())
                }
                BitstreamCodec::H265 => {
                    let records = pf_dxvadec::slice_control_h265(&packed.records);
                    let bytes = pf_dxvadec::slice_bytes(&records);
                    copy_into(dst, bytes)?;
                    Ok(bytes.len())
                }
                // `fill_and_submit` dispatched AV1 to the other arm. A fourth codec
                // must fail to compile here rather than pack tiles as H.264 slices.
                BitstreamCodec::Av1 => bail!("AV1 does not submit slice-control records"),
            },
        )?;
        descs.push(buffer_desc(
            D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
            sc_size,
            sub.mb_count,
        ));

        // SAFETY: a COM call on the live video context with the live decoder and a slice of
        // fully-initialized descriptors that outlives the call. Every buffer named by a
        // descriptor was released back to the driver by `write_buffer` before this runs,
        // which is what makes them submittable.
        unsafe {
            self.video_context
                .SubmitDecoderBuffers(&session.decoder, &descs)
        }
        .ok()
        .context("SubmitDecoderBuffers")
    }
}

/// Does this adapter expose any HEVC decode profile? Asked before the codec caps go
/// on the wire; no decoder is built here.
pub fn adapter_decodes_hevc(luid: Option<[u8; 8]>) -> bool {
    let Ok((device, _)) = create_device(luid) else {
        return false;
    };
    let Ok(video) = device.cast::<ID3D11VideoDevice>() else {
        return false;
    };
    profile_supported(&video, pf_dxvadec::config::HEVC_VLD_MAIN).is_ok()
        || profile_supported(&video, pf_dxvadec::config::HEVC_VLD_MAIN10).is_ok()
}

/// Does the adapter expose this decode profile for this surface format?
///
/// Checked at construction, not first AU: discovering it mid-stream costs the
/// opening IDR and only exits through demotion.
fn profile_supported(video: &ID3D11VideoDevice, profile: DxvaProfile) -> Result<()> {
    let wanted = GUID::from_u128(profile.guid);
    // SAFETY: COM calls on the live video device; the count bounds the loop and each profile
    // is returned by value.
    let profiles: Vec<GUID> = unsafe {
        let n = video.GetVideoDecoderProfileCount();
        (0..n)
            .filter_map(|i| video.GetVideoDecoderProfile(i).ok())
            .collect()
    };
    if !profiles.contains(&wanted) {
        bail!("adapter exposes no {} decode profile", profile.name);
    }
    // SAFETY: same live device; the arguments are a borrowed local GUID and a plain format
    // enum.
    let ok = unsafe { video.CheckVideoDecoderFormat(&wanted, profile.dxgi_format as DXGI_FORMAT) }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    if !ok {
        bail!(
            "adapter's {} profile cannot decode into DXGI format {}",
            profile.name,
            profile.dxgi_format
        );
    }
    Ok(())
}

/// Build the session if none, or rebuild when shape moved.
///
/// Shape is the SPS, never the negotiated format. Decoder, pool, slot map, and
/// profile all derive from it ([`StreamShape`]). `CapacityMismatch` forces the
/// DPB-depth leg of the same rule. The old pool drops before the new one is
/// allocated: a 4K pool is ~100 MB of VRAM.
fn ensure_session<'a>(
    slot: &'a mut Option<Session>,
    device: &ID3D11Device,
    video_device: &ID3D11VideoDevice,
    sampled: Option<&ID3D11Device5>,
    codec: BitstreamCodec,
    shape: StreamShape,
) -> Result<&'a mut Session> {
    // Log the old profile: an in-band 8-bit → 10-bit flip is a rebuild that also
    // changes it.
    let retire = |old: Session| {
        tracing::info!(
            was = ?old.shape,
            was_profile = old.profile.name,
            now = ?shape,
            "stream renegotiated — rebuilding the native D3D11VA decode session"
        );
    };
    let build = || Session::build(device, video_device, sampled, codec, shape);
    crate::video_types::ensure_session(slot, shape, |s| s.shape, retire, build)
}

impl Session {
    /// `sampled` is the D3D11 presenter's device in slice mode: the pool is built for it to
    /// sample, or decoder-only beside a copy ring when the driver refuses that.
    fn build(
        device: &ID3D11Device,
        video_device: &ID3D11VideoDevice,
        sampled: Option<&ID3D11Device5>,
        codec: BitstreamCodec,
        shape: StreamShape,
    ) -> Result<Session> {
        // One `DXGI_FORMAT` is one sample width for both planes. Mixed luma/chroma
        // depth has no surface this backend can allocate. Refused, not approximated.
        if shape.bit_depth_chroma_minus8 != shape.bit_depth_luma_minus8 {
            bail!(
                "luma is {}-bit and chroma is {}-bit; no DXGI decode format carries both",
                shape.bit_depth(),
                8 + shape.bit_depth_chroma_minus8
            );
        }
        // From the SPS, not the negotiated format latched at construction.
        let profile = pf_dxvadec::profile_for(codec, shape.chroma_format_idc, shape.bit_depth())
            .ok_or_else(|| {
                anyhow!(
                    "no DXVA profile for {codec:?} chroma_format_idc {} at {} bits",
                    shape.chroma_format_idc,
                    shape.bit_depth()
                )
            })?;
        profile_supported(video_device, profile)?;
        let guid = GUID::from_u128(profile.guid);
        // `DXGI_FORMAT` is a type alias here; the profile's raw code point is the format.
        let format = profile.dxgi_format as DXGI_FORMAT;
        let coded_width = shape.coded_width;
        let coded_height = shape.coded_height;
        // Surfaces aligned to the codec granule; the decoder is told the coded size.
        // libavcodec's split. They are not interchangeable: a driver may reject an
        // over-large `SampleHeight` or return a different config list.
        let aligned_width = pf_dxvadec::align_surface(coded_width, codec);
        let aligned_height = pf_dxvadec::align_surface(coded_height, codec);
        let desc = D3D11_VIDEO_DECODER_DESC {
            Guid: guid,
            SampleWidth: coded_width,
            SampleHeight: coded_height,
            OutputFormat: format,
        };

        // Enumerate driver configs; `pick_config` (unit-tested) picks a short-format
        // one. Hand the driver's struct back untouched: re-synthesising from the three
        // fields selection reads would drop `Config*` members a driver may care about.

        // SAFETY: COM calls on the live video device with a borrowed local descriptor; the
        // count bounds the loop and each config is written into a local that outlives its
        // call.
        let configs: Vec<D3D11_VIDEO_DECODER_CONFIG> = unsafe {
            let count = video_device
                .GetVideoDecoderConfigCount(&desc)
                .context("GetVideoDecoderConfigCount")?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut config = D3D11_VIDEO_DECODER_CONFIG::default();
                if video_device
                    .GetVideoDecoderConfig(&desc, i, &mut config)
                    .ok()
                    .is_ok()
                {
                    out.push(config);
                }
            }
            out
        };
        let facts: Vec<pf_dxvadec::ConfigFacts> = configs
            .iter()
            .map(|c| pf_dxvadec::ConfigFacts {
                bitstream_raw: c.ConfigBitstreamRaw,
                no_encryption: c.guidConfigBitstreamEncryption == GUID::zeroed(),
                min_render_target_buffers: c.ConfigMinRenderTargetBuffCount,
            })
            .collect();
        let index = pf_dxvadec::pick_config(codec, &facts).ok_or_else(|| {
            anyhow!(
                "{} offers no short-format ({}) decoder config among {} — this rung \
                 implements the short slice format only, and this adapter offers none",
                profile.name,
                pf_dxvadec::short_slice_config(codec),
                facts.len()
            )
        })?;
        let config = configs[index];

        // SAFETY: a COM call on the live video device over two borrowed local descriptors;
        // the returned decoder is owned by this `Session`.
        let decoder = unsafe { video_device.CreateVideoDecoder(&desc, &config) }
            .context("CreateVideoDecoder")?;

        let slots = pf_dxvadec::SlotMap::new(shape.max_dpb_frames);
        let driver_min = facts[index].min_render_target_buffers;
        let shape_of_pool = PoolShape {
            width: aligned_width,
            height: aligned_height,
            format,
        };
        let (pool, pool_size, sampled) = match sampled {
            None => {
                let (pool, size) = ring_pool(device, shape_of_pool, slots.capacity(), driver_min)?;
                (pool, size, None)
            }
            Some(device5) => {
                let (pool, size, sampled) =
                    sampled_pool(device, device5, shape_of_pool, slots.capacity(), driver_min)?;
                (pool, size, Some(sampled))
            }
        };

        // One output view per array slice. `DecoderBeginFrame` targets the view;
        // `ArraySlice` is the DXVA surface index, so `views[i]` is surface i.
        let mut views = Vec::with_capacity(pool_size as usize);
        for slice in 0..pool_size {
            let mut view_desc = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
                DecodeProfile: guid,
                ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            view_desc.Anonymous.Texture2D.ArraySlice = slice;
            let mut view = None;
            // SAFETY: COM calls on the live video device with the pool texture just created
            // and a borrowed local descriptor; the out-param is checked before use.
            unsafe {
                video_device.CreateVideoDecoderOutputView(&pool, &view_desc, Some(&mut view))
            }
            .ok()
            .context("CreateVideoDecoderOutputView")?;
            views.push(view.expect("output view created"));
        }

        tracing::info!(
            profile = profile.name,
            coded_width,
            coded_height,
            aligned_width,
            aligned_height,
            bit_depth = shape.bit_depth(),
            chroma_format_idc = shape.chroma_format_idc,
            pool_size,
            dpb_slots = slots.capacity(),
            config_bitstream_raw = config.ConfigBitstreamRaw,
            "native D3D11VA decode session built"
        );
        Ok(Session {
            decoder,
            pool,
            views,
            slots,
            held: vec![None; pool_size as usize],
            shape,
            profile,
            sampled,
        })
    }

    /// The surface this picture decodes into when a bind pool picks it; `None` decodes
    /// into the setup slot's own surface.
    fn acquire_target(&mut self) -> Result<Option<u8>> {
        match self.sampled.as_mut() {
            Some(s) if s.mode == SliceMode::Bind => s.ledger.acquire().map(Some).ok_or_else(|| {
                anyhow!(
                    "D3D11VA surface pool exhausted ({} surfaces)",
                    self.views.len()
                )
            }),
            _ => Ok(None),
        }
    }

    /// Bind the setup picture's slot to its surface; returns the surface it decodes into.
    fn bind_target(&mut self, bound: Option<u8>, setup_id: u64, setup_slot: u8) -> u8 {
        match (bound, self.sampled.as_mut()) {
            (Some(target), Some(s)) => {
                s.ledger.bind_setup(&self.slots, setup_id, target);
                target
            }
            _ => setup_slot,
        }
    }

    /// The surface a slot's picture lives in.
    fn surface_of(&self, slot: u8) -> Option<u8> {
        match &self.sampled {
            Some(s) if s.mode == SliceMode::Bind => s.ledger.surface_of(slot),
            _ => Some(slot),
        }
    }

    /// Drop the bindings of slots the slot map released.
    fn sync_bindings(&mut self) {
        if let Some(s) = self.sampled.as_mut().filter(|s| s.mode == SliceMode::Bind) {
            s.ledger.sync_slot_bindings(&self.slots);
        }
    }
}

/// The conversion's slot → surface view: the bind ledger's with `bound` as the target, or
/// the identity. A free fn so the conversion can borrow the slot map beside it.
fn surfaces_for(sampled: &Option<Sampled>, bound: Option<u8>) -> Surfaces<'_> {
    match (bound, sampled) {
        (Some(target), Some(s)) => s.ledger.surfaces(target),
        _ => Surfaces::Identity,
    }
}

impl Output {
    /// The presenter's device in slice mode; sessions build a sampled pool on it.
    fn device5(&self) -> Option<&ID3D11Device5> {
        match self {
            Output::Slices(sync) => Some(&sync.device5),
            Output::Ring(_) => None,
        }
    }
}

impl SliceSync {
    /// GPU-wait the presenter's last read of `surface` on the decode context, once per value.
    /// Without a `read` fence the shared context's order is the wait.
    fn wait_read(&self, sampled: &mut Sampled, surface: u8) -> Result<()> {
        let read = sampled.ledger.wait_before_write(surface);
        if let (Some(read), Some(fence)) = (read, &sampled.read) {
            // SAFETY: a COM call on the live immediate context over the session's live fence.
            unsafe { self.context4.Wait(fence, read) }
                .ok()
                .context("wait the D3D11VA read fence")?;
        }
        Ok(())
    }

    /// One delivered picture as a pool slice: the surface itself in bind mode, a copy into
    /// the next free ring slice in copy mode. `written`, if any, is signalled after either.
    fn present(
        &mut self,
        context: &ID3D11DeviceContext,
        session: &mut Session,
        surface: u8,
        facts: PictureFacts,
    ) -> Result<D3d11Frame> {
        let sampled = session
            .sampled
            .as_mut()
            .context("slice mode without a sampled pool")?;
        let (texture, slice) = match (sampled.mode, sampled.ring.clone()) {
            (SliceMode::Copy, Some(ring)) => {
                let slice = sampled
                    .ledger
                    .acquire()
                    .context("D3D11VA copy ring exhausted")?;
                self.wait_read(sampled, slice)?;
                // SAFETY: a COM call on the live immediate context. Ring and pool are this
                // session's textures of one format and extent, `slice` is inside the ring,
                // and `surface` is a pool slice the decoder wrote.
                unsafe {
                    context.CopySubresourceRegion(
                        &ring,
                        u32::from(slice),
                        0,
                        0,
                        0,
                        &session.pool,
                        u32::from(surface),
                        None,
                    );
                }
                (ring, slice)
            }
            _ => (session.pool.clone(), surface),
        };
        self.written_value += 1;
        if let Some(written) = &self.written {
            // SAFETY: a COM call on the live immediate context over the decoder's live fence.
            unsafe { self.context4.Signal(written, self.written_value) }
                .ok()
                .context("signal the D3D11VA written fence")?;
        }
        sampled.ledger.hold(slice);
        let generation = sampled.ledger.generation();
        Ok(D3d11Frame::Slice(PoolSlice {
            texture,
            slice: u32::from(slice),
            width: facts.width,
            height: facts.height,
            coded_width: sampled.width,
            coded_height: sampled.height,
            format: sampled.format,
            color: facts.colour,
            keyframe: facts.keyframe,
            references_clean: facts.references_clean,
            generation,
            written: self.written_value,
            written_fence: self.written.clone(),
            read_fence: sampled.read.clone(),
            mode: sampled.mode,
            guard: SliceGuard::new(self.tx.clone(), u32::from(slice), generation),
        }))
    }
}

/// Slice mode on the presenter's `device` when there is one; else a new device on the
/// adapter `luid` names, with the hand-off ring the Vulkan presenter imports (`fenced`:
/// [`HandoffRing::new`]).
fn open_output(
    device: Option<ID3D11Device>,
    luid: Option<[u8; 8]>,
    hdr10_out: bool,
    fenced: bool,
) -> Result<(ID3D11Device, ID3D11DeviceContext, Output)> {
    Ok(match device {
        Some(device) => {
            let (context, sync) = slice_sync(&device)?;
            (device, context, Output::Slices(sync))
        }
        None => {
            let (device, context) = create_device(luid)?;
            let handoff = HandoffRing::new(device.clone(), context.clone(), hdr10_out, fenced)?;
            (device, context, Output::Ring(Box::new(handoff)))
        }
    })
}

/// Slice mode on the presenter's `device`: its immediate context, multithread protection
/// on (the presenter draws on that context from its own thread), and the `written` fence
/// where the driver has one.
fn slice_sync(device: &ID3D11Device) -> Result<(ID3D11DeviceContext, SliceSync)> {
    // SAFETY: a COM call on the live device; the context comes back owned.
    let context = unsafe { device.GetImmediateContext() }.context("GetImmediateContext")?;
    let mt: ID3D11Multithread = context.cast().context("context lacks ID3D11Multithread")?;
    // SAFETY: a COM call on the live interface just cast; the previous state is ignored.
    let _ = unsafe { mt.SetMultithreadProtected(true) };
    let device5: ID3D11Device5 = device
        .cast()
        .context("device lacks ID3D11Device5 (pre-1703 Windows?)")?;
    let context4: ID3D11DeviceContext4 = context
        .cast()
        .context("context lacks ID3D11DeviceContext4 (pre-1703 Windows?)")?;
    let written = create_fence(&device5);
    let (tx, rx) = mpsc::channel();
    let sync = SliceSync {
        device5,
        context4,
        written,
        written_value: 0,
        tx,
        rx,
    };
    Ok((context, sync))
}

/// An unshared fence at 0; `None` where the driver has no D3D11 fences (WDDM 1.x).
fn create_fence(device5: &ID3D11Device5) -> Option<ID3D11Fence> {
    let mut fence: Option<ID3D11Fence> = None;
    // SAFETY: a COM call on the live device writing a local `Option` out-param.
    if let Err(e) = unsafe { device5.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) } {
        tracing::debug!(error = %e, "D3D11VA slices sync by context order");
    }
    fence
}

/// One texture on the live device.
fn create_texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: a `?`-checked `CreateTexture2D` on the live device, over the caller's
    // fully-initialized descriptor and a live `Option` out-param.
    unsafe { device.CreateTexture2D(desc, None, Some(&mut texture)) }
        .ok()
        .context("CreateTexture2D")?;
    texture.context("CreateTexture2D returned no texture")
}

/// Extent and format of a session's surfaces; every texture the session makes shares them.
#[derive(Clone, Copy)]
struct PoolShape {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

impl PoolShape {
    fn desc(self, array: u32, bind: u32, misc: u32) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Width: self.width,
            Height: self.height,
            MipLevels: 1,
            ArraySize: array,
            Format: self.format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            CPUAccessFlags: 0,
            MiscFlags: misc,
        }
    }
}

/// Ring mode's pool: one surface per DPB slot, decoder-only unless the share probe asks.
fn ring_pool(
    device: &ID3D11Device,
    shape: PoolShape,
    dpb_slots: usize,
    driver_min: u16,
) -> Result<(ID3D11Texture2D, u32)> {
    let pool_size = pf_dxvadec::pool_size(dpb_slots, driver_min);
    // `PUNKTFUNK_DXVA_SHARED_POOL=1` shares the pool by NT handle; `=srv` also binds it for
    // sampling. A probe for a zero-copy pool: nothing imports it.
    let shared_pool = std::env::var("PUNKTFUNK_DXVA_SHARED_POOL").ok();
    let shared = (D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE) as u32;
    let (bind_extra, misc): (u32, u32) = match shared_pool.as_deref() {
        Some("1") => (0, shared),
        Some("srv") => (D3D11_BIND_SHADER_RESOURCE as u32, shared),
        _ => (0, 0),
    };
    let pool = create_texture(
        device,
        &shape.desc(pool_size, BIND_DECODER | bind_extra, misc),
    )
    .context("create the D3D11VA decode surface pool")?;
    if misc != 0 {
        log_pool_share(&pool, shared_pool.as_deref().unwrap_or_default());
    }
    Ok((pool, pool_size))
}

/// Slice mode's pool: bound for sampling with `HOLD_HEADROOM` spare surfaces, or, where the
/// driver refuses a sampled decode pool, ring mode's size beside a copy ring.
fn sampled_pool(
    device: &ID3D11Device,
    device5: &ID3D11Device5,
    shape: PoolShape,
    dpb_slots: usize,
    driver_min: u16,
) -> Result<(ID3D11Texture2D, u32, Sampled)> {
    let srv = D3D11_BIND_SHADER_RESOURCE as u32;
    let bind_size = pf_dxvadec::sampled_pool_size(dpb_slots, driver_min);
    let (pool, pool_size, mode) =
        match create_texture(device, &shape.desc(bind_size, BIND_DECODER | srv, 0)) {
            Ok(pool) => (pool, bind_size, SliceMode::Bind),
            Err(e) => {
                tracing::info!(error = %format!("{e:#}"),
                    "D3D11VA refuses a sampled decode pool — copying each picture");
                let pool_size = pf_dxvadec::pool_size(dpb_slots, driver_min);
                let pool = create_texture(device, &shape.desc(pool_size, BIND_DECODER, 0))
                    .context("create the D3D11VA decode surface pool")?;
                (pool, pool_size, SliceMode::Copy)
            }
        };
    let (ring, ledger_slots, surfaces) = match mode {
        SliceMode::Bind => (None, dpb_slots, pool_size),
        SliceMode::Copy => {
            let ring = create_texture(device, &shape.desc(COPY_RING, srv, 0))
                .context("create the D3D11VA copy ring")?;
            (Some(ring), 0, COPY_RING)
        }
    };
    let generation = u64::from(crate::video_types::next_pool_generation());
    tracing::info!(
        ?mode,
        surfaces,
        generation,
        "D3D11VA pool sampled by the presenter"
    );
    let sampled = Sampled {
        mode,
        ring,
        ledger: SurfaceLedger::new(ledger_slots, surfaces as usize, generation),
        read: create_fence(device5),
        format: if shape.format == pf_dxvadec::DXGI_FORMAT_P010 as DXGI_FORMAT {
            SlotFormat::P010
        } else {
            SlotFormat::Nv12
        },
        width: shape.width,
        height: shape.height,
    };
    Ok((pool, pool_size, sampled))
}

/// Probe log for a shared pool: whether the NT handle a presenter would import exists.
fn log_pool_share(pool: &ID3D11Texture2D, mode: &str) {
    let handle = pool
        .cast::<IDXGIResource1>()
        .context("pool lacks IDXGIResource1")
        .and_then(|r| {
            // SAFETY: a COM call on the live pool; the returned NT handle is closed below.
            nt_handle(|out| unsafe {
                r.CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE as u32,
                    windows::core::PCWSTR::null(),
                    out,
                )
            })
            .context("CreateSharedHandle")
        });
    match handle {
        Ok(h) => {
            // SAFETY: `h` was returned above and is closed exactly once here.
            unsafe {
                let _ = windows::Win32::handleapi::CloseHandle(h);
            }
            tracing::info!(mode, "D3D11VA decode pool shared by NT handle (probe)");
        }
        Err(e) => tracing::warn!(mode, error = %format!("{e:#}"),
            "D3D11VA decode pool not shareable (probe)"),
    }
}

/// What a busy `DecoderBeginFrame` waits for next, `elapsed` into its budget.
#[derive(Debug, PartialEq, Eq)]
enum BusyWait {
    Yield,
    Sleep(Duration),
    GiveUp,
}

fn busy_wait_after(elapsed: Duration) -> BusyWait {
    if elapsed >= BEGIN_FRAME_BUDGET {
        BusyWait::GiveUp
    } else if elapsed < BEGIN_FRAME_SPIN {
        BusyWait::Yield
    } else {
        BusyWait::Sleep(BEGIN_FRAME_SLEEP)
    }
}

/// `DecoderBeginFrame` with the `E_PENDING` retry: hardware busy, not a failure. Returns
/// the retry count and the time they cost, for the hand-off window log.
fn begin_frame(
    context: &ID3D11VideoContext,
    decoder: &ID3D11VideoDecoder,
    view: &ID3D11VideoDecoderOutputView,
) -> Result<(u32, Duration)> {
    let start = Instant::now();
    let mut retries = 0u32;
    loop {
        // SAFETY: a COM call on the live video context with the live decoder and output view;
        // the content-key arguments are the "no protected content" pair (size 0, null).
        let hr = unsafe { context.DecoderBeginFrame(decoder, view, 0, None) };
        if hr.0 != E_PENDING {
            return hr
                .ok()
                .with_context(|| format!("DecoderBeginFrame (after {retries} pending retries)"))
                .map(|()| (retries, start.elapsed()));
        }
        retries += 1;
        match busy_wait_after(start.elapsed()) {
            BusyWait::Yield => std::thread::yield_now(),
            BusyWait::Sleep(d) => std::thread::sleep(d),
            BusyWait::GiveUp => bail!(
                "DecoderBeginFrame stayed E_PENDING for {retries} attempts over {:?}",
                start.elapsed()
            ),
        }
    }
}

/// Map one decoder buffer, let `write` fill it, release it back.
///
/// Release is unconditional: a buffer left mapped wedges later `GetDecoderBuffer`
/// of the same type. Returns bytes written, for `DataSize`.
fn write_buffer(
    context: &ID3D11VideoContext,
    decoder: &ID3D11VideoDecoder,
    kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
    write: impl FnOnce(&mut [u8]) -> Result<usize>,
) -> Result<usize> {
    let mut size = 0u32;
    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: a COM call on the live video context and decoder; both out-params are locals
    // that outlive the call, and neither is read before the HRESULT is checked.
    unsafe { context.GetDecoderBuffer(decoder, kind, &mut size, &mut ptr) }
        .ok()
        .with_context(|| format!("GetDecoderBuffer({kind:?})"))?;
    if ptr.is_null() {
        bail!("GetDecoderBuffer({kind:?}) returned a null mapping");
    }
    // SAFETY: `GetDecoderBuffer` succeeded and reported a non-null pointer to a mapping of
    // `size` bytes that the driver keeps valid until the matching `ReleaseDecoderBuffer`
    // below — which runs before this borrow can escape, because the slice is confined to
    // `write`'s call. Write-only, so uninitialized driver memory is never read; `u8` has no
    // alignment requirement, and a decoder buffer never approaches `isize::MAX`.
    let dst = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<u8>(), size as usize) };
    let written = write(dst);
    // SAFETY: releases exactly the buffer mapped above, on the same live context and decoder.
    let released = unsafe { context.ReleaseDecoderBuffer(decoder, kind) };
    let written = written.with_context(|| format!("filling the {kind:?} decoder buffer"))?;
    released
        .ok()
        .with_context(|| format!("ReleaseDecoderBuffer({kind:?})"))?;
    Ok(written)
}

/// pf-dxvadec `BUFFER_*` as the windows-rs constant of the same name.
///
/// A match on the four constants, not a numeric cast: the code points are
/// asserted in `pf_dxvadec::descriptors`, and named constants here never assume
/// the Windows type's representation.
fn buffer_kind(code: u32) -> Result<D3D11_VIDEO_DECODER_BUFFER_TYPE> {
    Ok(match code {
        pf_dxvadec::BUFFER_PICTURE_PARAMETERS => D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
        pf_dxvadec::BUFFER_INVERSE_QUANTIZATION_MATRIX => {
            D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX
        }
        pf_dxvadec::BUFFER_SLICE_CONTROL => D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
        pf_dxvadec::BUFFER_BITSTREAM => D3D11_VIDEO_DECODER_BUFFER_BITSTREAM,
        other => bail!("unknown DXVA buffer type {other}"),
    })
}

/// Submission descriptor for one filled buffer.
///
/// `mb_count` is `NumMBsInBuffer` and is not uniformly 0. libavcodec writes
/// `mb_width * mb_height` on H.264 bitstream and slice-control; HEVC writes 0
/// on those two; AV1 writes 0 on all three. Pic params and Q matrices take 0.
fn buffer_desc(
    kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
    size: usize,
    mb_count: u32,
) -> D3D11_VIDEO_DECODER_BUFFER_DESC {
    D3D11_VIDEO_DECODER_BUFFER_DESC {
        BufferType: kind,
        DataSize: size as u32,
        NumMBsInBuffer: mb_count,
        ..Default::default()
    }
}

fn copy_into(dst: &mut [u8], src: &[u8]) -> Result<()> {
    if src.len() > dst.len() {
        bail!(
            "a {}-byte DXVA buffer does not fit the driver's {}-byte mapping",
            src.len(),
            dst.len()
        );
    }
    dst[..src.len()].copy_from_slice(src);
    Ok(())
}

#[cfg(test)]
mod busy_wait {
    use super::*;

    /// Spin first, 1 ms sleeps after, give up at the libavcodec budget.
    #[test]
    fn busy_wait_spins_then_sleeps_then_gives_up() {
        let us = Duration::from_micros;
        assert_eq!(busy_wait_after(Duration::ZERO), BusyWait::Yield);
        assert_eq!(busy_wait_after(BEGIN_FRAME_SPIN - us(1)), BusyWait::Yield);
        assert_eq!(
            busy_wait_after(BEGIN_FRAME_SPIN),
            BusyWait::Sleep(BEGIN_FRAME_SLEEP)
        );
        assert_eq!(
            busy_wait_after(BEGIN_FRAME_BUDGET - us(1)),
            BusyWait::Sleep(BEGIN_FRAME_SLEEP)
        );
        assert_eq!(busy_wait_after(BEGIN_FRAME_BUDGET), BusyWait::GiveUp);
    }
}

#[cfg(test)]
mod parity {
    //! Frame-hash parity against libavcodec software decode.
    //!
    //! `#[ignore]`d: needs a real D3D11 video device. On Windows:
    //! `cargo test -p pf-client-video --lib video_d3d11_native -- --ignored --nocapture`
    //! Pin a GPU with `PF_DXVA_ADAPTER=<adapter description substring>`.
    //!
    //! Hashes the decode surface before `VideoProcessorBlt`. Goldens are libavcodec's
    //! software decode (same files as `pf-vkdecode`'s `gpu_parity`).
    //! This rung presents at decode time and never consults display order; the harness
    //! reorders by `PicId` against the planner's output list. Hosts emit zero-reorder
    //! low-delay, so production does not see this; the vendored vectors do reorder.
    //!
    //! Crop at the aligned pool height: chroma starts at `RowPitch * texture_height`,
    //! not display height. Reading at display height smears the chroma plane.

    use std::collections::HashMap;

    use pf_bitstream::testing::parity;
    use pf_bitstream::testing::parity::Fixture;
    use sha2::Digest;
    use windows::Win32::d3d11::ID3D11Resource;
    use windows::Win32::d3d11::D3D11_CPU_ACCESS_READ;
    use windows::Win32::d3d11::D3D11_MAPPED_SUBRESOURCE;
    use windows::Win32::d3d11::D3D11_MAP_READ;
    use windows::Win32::d3d11::D3D11_USAGE_STAGING;
    use windows::Win32::dxgi::CreateDXGIFactory1;
    use windows::Win32::dxgi::IDXGIFactory1;

    use super::*;

    fn sha256_hex(data: &[u8]) -> String {
        use std::fmt::Write as _;
        sha2::Sha256::digest(data)
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _ = write!(out, "{byte:02x}");
                out
            })
    }

    /// LUID of the adapter whose description contains `PF_DXVA_ADAPTER`. Prints
    /// every enumerated description so a run always says which GPU answered.
    fn pinned_adapter() -> Option<[u8; 8]> {
        let want = std::env::var("PF_DXVA_ADAPTER").ok();
        // SAFETY: DXGI factory creation takes no pointer and returns an owned factory
        // or an error; the `Ok` binding is what proves one came back.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            eprintln!("adapters: CreateDXGIFactory1 failed");
            return None;
        };
        let mut chosen = None;
        for (i, (_, desc)) in crate::video_d3d11::adapters(&factory).enumerate() {
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end]);
            let mut luid = [0u8; 8];
            luid[..4].copy_from_slice(&desc.AdapterLuid.LowPart.to_le_bytes());
            luid[4..].copy_from_slice(&desc.AdapterLuid.HighPart.to_le_bytes());
            let hit = want
                .as_deref()
                .is_some_and(|w| name.to_lowercase().contains(&w.to_lowercase()));
            eprintln!(
                "adapter {i}: {name}{}",
                if hit { "  <= pinned" } else { "" }
            );
            if hit && chosen.is_none() {
                chosen = Some(luid);
            }
        }
        if want.is_some() && chosen.is_none() {
            panic!("PF_DXVA_ADAPTER matched no adapter (see the list above)");
        }
        chosen
    }

    /// GPU→CPU readback of one decode-pool slice, cropped to `display` and packed
    /// tightly as NV12/P010 — the layout the goldens hash.
    struct Readback {
        ctx: ID3D11DeviceContext,
        staging: Option<ID3D11Texture2D>,
    }

    impl Readback {
        fn read(
            &mut self,
            device: &ID3D11Device,
            pool: &ID3D11Texture2D,
            slice: u32,
            display: (u32, u32),
        ) -> Vec<u8> {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: `GetDesc` fills a plain-old-data descriptor through an out-param
            // on a live texture and returns nothing to check.
            unsafe { pool.GetDesc(&mut desc) };

            if self.staging.is_none() {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ as u32,
                    MiscFlags: 0,
                };
                let mut t: Option<ID3D11Texture2D> = None;
                // SAFETY: one `?`-checked call on the live device over a fully
                // initialised stack descriptor and a live `Option` out-param.
                unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut t)) }
                    .ok()
                    .expect("create the readback staging texture");
                self.staging = t;
            }
            let staging = self.staging.clone().expect("staging texture");

            let (width, height) = display;
            assert!(
                width <= desc.Width && height <= desc.Height,
                "the display region {width}x{height} does not fit the {}x{} pool surface",
                desc.Width,
                desc.Height
            );
            let ten_bit = desc.Format == pf_dxvadec::DXGI_FORMAT_P010;
            let bytes_per_sample = if ten_bit { 2 } else { 1 };
            let row_bytes = width as usize * bytes_per_sample;

            // SAFETY: `src` and `dst` are the same device's textures of identical
            // format and dimensions, so the single-subresource copy on the immediate
            // context is valid; `slice` is the array slice the decoder just wrote and
            // `MipLevels == 1` makes it the subresource index. `Map(D3D11_MAP_READ)`
            // on a STAGING texture blocks until that copy has retired and yields
            // `pData` valid for the whole resource: for NV12/P010 the luma plane is
            // `desc.Height` rows at `RowPitch` and the chroma plane follows at byte
            // offset `RowPitch * desc.Height`, so `total` below is exactly the mapped
            // extent and every sub-slice read is inside it. `Unmap` pairs the `Map`.
            unsafe {
                let src: ID3D11Resource = pool.cast().expect("pool -> resource");
                let dst: ID3D11Resource = staging.cast().expect("staging -> resource");
                self.ctx
                    .CopySubresourceRegion(&dst, 0, 0, 0, 0, &src, slice, None);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
                    .ok()
                    .expect("Map the readback staging texture");
                let pitch = map.RowPitch as usize;
                let aligned_h = desc.Height as usize;
                let total = pitch * (aligned_h + aligned_h.div_ceil(2));
                let mapped = std::slice::from_raw_parts(map.pData as *const u8, total);
                // Chroma starts at the aligned height, never the display height —
                // the pool surface is taller than the picture.
                let chroma_off = pitch * aligned_h;
                let mut out = Vec::with_capacity(row_bytes * (height as usize).div_ceil(2) * 3);
                for y in 0..height as usize {
                    out.extend_from_slice(&mapped[y * pitch..y * pitch + row_bytes]);
                }
                for y in 0..(height as usize).div_ceil(2) {
                    let row = chroma_off + y * pitch;
                    out.extend_from_slice(&mapped[row..row + row_bytes]);
                }
                self.ctx.Unmap(&staging, 0);
                out
            }
        }
    }

    /// Hashes in `by_id` that differ from `goldens` along `order`'s display order, the
    /// first ten printed. A display id nothing decoded panics.
    fn count_mismatches(
        by_id: &HashMap<u64, String>,
        order: &parity::Order,
        goldens: &[&str],
        label: &str,
    ) -> usize {
        let mut mismatches = 0usize;
        for (n, (id, golden)) in order.display.iter().zip(goldens.iter()).enumerate() {
            let got = by_id
                .get(id)
                .unwrap_or_else(|| panic!("display frame {n} names PicId {id}, never decoded"));
            if got != golden {
                if mismatches < 10 {
                    eprintln!("{label}: display frame {n} (PicId {id}): {got} != {golden}");
                }
                mismatches += 1;
            }
        }
        mismatches
    }

    /// Decode `f` through a real `NativeD3d11Decoder` and compare the planner's display
    /// order against libavcodec's goldens.
    fn parity_run(codec: BitstreamCodec, stream: StreamFormat, f: &Fixture) {
        let (aus, order, goldens, label) = (f.split(), f.order(), f.goldens(), f.label);

        let luid = pinned_adapter();
        let mut decoder = NativeD3d11Decoder::new(codec, stream, None, luid, false, false)
            .unwrap_or_else(|e| panic!("{label}: the box must host this profile — {e:#}"));
        let mut readback = Readback {
            ctx: decoder.context.clone(),
            staging: None,
        };

        let mut by_id: HashMap<u64, String> = HashMap::new();
        for (index, au) in aus.iter().enumerate() {
            let sub = decoder
                .plan(au)
                .unwrap_or_else(|e| panic!("AU {index}: plan failed — {e:#}"))
                .unwrap_or_else(|| panic!("AU {index}: this vector has no skipped pictures"));
            assert!(
                !sub.concealed,
                "AU {index}: a clean vector must need no concealment"
            );
            let display = (sub.facts.width, sub.facts.height);
            let slice = u32::from(sub.target);
            decoder
                .submit(au, &sub)
                .unwrap_or_else(|e| panic!("AU {index}: submit failed — {e:#}"));
            // This harness drives `plan` + `submit`, so it must apply the deferred
            // releases `decode` would. On a low-delay stream nearly every AU defers;
            // dropping them exhausts the ledger within DPB depth.
            decoder.release_deferred(&sub);
            let session = decoder.session.as_ref().expect("submit built a session");
            let pool = session.pool.clone();
            let bytes = readback.read(&decoder.device, &pool, slice, display);
            by_id.insert(order.decode[index], sha256_hex(&bytes));
        }

        let mismatches = count_mismatches(&by_id, &order, &goldens, label);
        assert_eq!(
            mismatches,
            0,
            "{label}: {mismatches}/{} frames diverge from libavcodec (first 10 above; \
             frame 0 is intra-only — if IT mismatches suspect the readback geometry \
             (pitch/crop/plane offset) rather than the decode)",
            goldens.len()
        );
        eprintln!(
            "{label}: {} frames bit-identical to libavcodec software decode",
            goldens.len()
        );
    }

    /// AV1 leg of [`parity_run`]. A temporal unit is not a picture.
    ///
    /// Drives [`NativeD3d11Decoder::decode_av1`] (the production entry) so the unit
    /// loop, slot-map bookkeeping, `show` suppression, and [`Session::held`] run.
    /// Every decoded surface is hashed (including hidden); comparison walks the
    /// planner's output list, so hidden pictures are never looked up — a golden of
    /// what libavcodec delivers cannot contain them. Hidden-frame pixels are
    /// reached through production state (`per_unit` / slot map / `held`), the same
    /// pair `show_existing_frame` reads. The fixture's three counts are never derived
    /// from each other, so one harness serves both AV1 shapes.
    ///
    /// The vendored vector has no `show_existing_frame`; that path stays unexercised.
    fn av1_parity_run(f: &Fixture) {
        let (units, order, goldens, label) = (f.split(), f.order(), f.goldens(), f.label);

        let luid = pinned_adapter();
        let mut decoder = NativeD3d11Decoder::new(
            BitstreamCodec::Av1,
            StreamFormat::SDR_420_8,
            None,
            luid,
            false,
            false,
        )
        .unwrap_or_else(|e| panic!("{label}: the box must host AV1 Profile 0 — {e:#}"));
        let mut readback = Readback {
            ctx: decoder.context.clone(),
            staging: None,
        };

        let mut by_id: HashMap<u64, String> = HashMap::new();
        let mut decoded = 0usize;
        let mut presented = 0usize;
        for (index, unit) in units.iter().enumerate() {
            let frame = decoder
                .decode_av1(unit)
                .unwrap_or_else(|e| panic!("unit {index}: decode failed — {e:#}"));
            if frame.is_some() {
                presented += 1;
            }

            // Everything the unit decoded, including withheld pictures.
            // Cannot hash `frame` — that is only the shown one.
            for &id in &order.per_unit[index] {
                let (slot, facts, pool) = {
                    let session = decoder
                        .session
                        .as_ref()
                        .expect("the first unit built a session");
                    let slot = session.slots.slot_of(id).unwrap_or_else(|| {
                        panic!("unit {index}: picture {id} holds no surface after its own unit")
                    });
                    let facts = session.held[usize::from(slot)].unwrap_or_else(|| {
                        panic!(
                            "unit {index}: surface {slot} holds picture {id} and no facts — \
                             `show_existing_frame` would have nothing to blit"
                        )
                    });
                    (slot, facts, session.pool.clone())
                };
                let bytes = readback.read(
                    &decoder.device,
                    &pool,
                    u32::from(slot),
                    (facts.width, facts.height),
                );
                by_id.insert(id, sha256_hex(&bytes));
                decoded += 1;
            }
        }
        assert_eq!(decoded, f.decoded);
        assert_eq!(
            presented, f.shown,
            "{label}: every unit of this stream shows exactly one frame, so the \
             production path must have handed back {} pictures",
            f.shown
        );
        let hidden = f.decoded - presented;
        assert_eq!(
            hidden,
            f.decoded - f.shown,
            "{label}: the rung must have decoded {} frames it never handed back — this \
             counts what `decode_av1` RETURNED against what it decoded, so a mismatch \
             on the vendored vector means the `!sub.show` suppression is not working \
             (or it stopped hiding frames, which `the_av1_vector_hides_frames…` would \
             catch first). On a stream with no hidden frames both sides are zero and \
             this is a tautology — deliberately, so one harness serves both shapes",
            f.decoded - f.shown
        );

        let mismatches = count_mismatches(&by_id, &order, &goldens, label);
        assert_eq!(
            mismatches,
            0,
            "{label}: {mismatches}/{} frames diverge from libavcodec (first 10 above; frame \
             0 is a key frame — if IT mismatches suspect the readback geometry \
             (pitch/crop/plane offset) or the tile records rather than the reference \
             handling)",
            goldens.len()
        );
        eprintln!(
            "{label}: {} delivered frames bit-identical to libavcodec, {hidden} hidden \
             frames decoded and withheld",
            goldens.len()
        );
    }

    /// Diagnostic: one line per display frame, verdict beside plan facts.
    /// Asserts nothing. Set `PF_AV1_DUMP=<tag>` to write a few frames' raw NV12
    /// to the temp directory (surfaces are recycled, so capture inside the loop).
    #[test]
    #[ignore = "diagnostic, needs a Windows D3D11 video device (see module docs)"]
    fn av1_divergence_map() {
        let f = parity::AV1;
        let (units, order, goldens) = (f.split(), f.order(), f.goldens());

        let mut facts: HashMap<u64, String> = HashMap::new();
        let mut hidden: std::collections::HashSet<u64> = std::collections::HashSet::new();
        {
            let mut planner = pf_dxvadec::Av1Planner::new();
            for unit in &units {
                for plan in planner.plan_au(unit).expect("the clean vector plans") {
                    let Some(id) = plan.dpb.stored else { continue };
                    let h = &*plan.header;
                    if !h.show_frame {
                        hidden.insert(id);
                    }
                    let mut refs = String::new();
                    for r in plan.refs.iter() {
                        match r {
                            Some(r) => {
                                refs.push_str(&format!("{}/{} ", r.slot, r.id));
                            }
                            None => refs.push_str("-/- "),
                        }
                    }
                    facts.insert(
                        id,
                        format!(
                            "ft={} show={} oh={:3} pri={} refresh={:#06x} grain={} seg={} \
                             sr={} warp={} refmvs={} skip={} refsel={} tiles={}x{} \
                             lf={:?} lfsharp={} lfdelta={}{} refd={:?} moded={:?} \
                             cdefbits={} lr={:?} refs=[{}]",
                            h.frame_type as u8,
                            u8::from(h.show_frame),
                            h.order_hint,
                            h.primary_ref_frame,
                            h.refresh_frame_flags,
                            u8::from(h.film_grain_params.apply_grain),
                            u8::from(h.segmentation_params.segmentation_enabled),
                            u8::from(h.use_superres),
                            u8::from(h.allow_warped_motion),
                            u8::from(h.use_ref_frame_mvs),
                            u8::from(h.skip_mode_present),
                            u8::from(h.reference_select),
                            h.tile_info.tile_cols,
                            h.tile_info.tile_rows,
                            h.loop_filter_params.loop_filter_level,
                            h.loop_filter_params.loop_filter_sharpness,
                            u8::from(h.loop_filter_params.loop_filter_delta_enabled),
                            u8::from(h.loop_filter_params.loop_filter_delta_update),
                            h.loop_filter_params.loop_filter_ref_deltas,
                            h.loop_filter_params.loop_filter_mode_deltas,
                            h.cdef_params.cdef_bits,
                            h.loop_restoration_params.frame_restoration_type,
                            refs.trim_end(),
                        ),
                    );
                }
            }
        }

        let luid = pinned_adapter();
        let mut decoder = NativeD3d11Decoder::new(
            BitstreamCodec::Av1,
            StreamFormat::SDR_420_8,
            None,
            luid,
            false,
            false,
        )
        .expect("the box must host AV1 Profile 0");
        let mut readback = Readback {
            ctx: decoder.context.clone(),
            staging: None,
        };
        // Surfaces are recycled; capture dumps inside the loop or early pictures
        // are gone by the end of the run.
        let dump_tag = std::env::var("PF_AV1_DUMP").ok();
        let wanted: Vec<u64> = if dump_tag.is_some() {
            [3usize, 4, 10, 63, 64]
                .iter()
                .filter_map(|&n| order.display.get(n).copied())
                .collect()
        } else {
            Vec::new()
        };
        let mut by_id: HashMap<u64, String> = HashMap::new();
        for (index, unit) in units.iter().enumerate() {
            decoder.decode_av1(unit).expect("decode");
            for &id in &order.per_unit[index] {
                let (slot, f, pool) = {
                    let session = decoder.session.as_ref().expect("session");
                    let slot = session.slots.slot_of(id).expect("slot");
                    let f = session.held[usize::from(slot)].expect("facts");
                    (slot, f, session.pool.clone())
                };
                let bytes =
                    readback.read(&decoder.device, &pool, u32::from(slot), (f.width, f.height));
                if wanted.contains(&id) {
                    let tag = dump_tag.as_deref().unwrap_or("x");
                    let path = std::env::temp_dir().join(format!("pf-nv12-{tag}-pic{id}.bin"));
                    std::fs::write(&path, &bytes).expect("write the dump");
                    eprintln!("dumped pic {id} -> {}", path.display());
                }
                by_id.insert(id, sha256_hex(&bytes));
            }
        }

        eprintln!("=== MAP BEGIN ===");
        for (n, (id, golden)) in order.display.iter().zip(goldens.iter()).enumerate() {
            let got = by_id.get(id).expect("decoded");
            eprintln!(
                "disp {n:3} pic {id:3} {} | {}",
                if got == golden { "OK " } else { "BAD" },
                facts.get(id).map(String::as_str).unwrap_or("?")
            );
        }
        eprintln!("=== HIDDEN ===");
        let mut h: Vec<u64> = hidden.into_iter().collect();
        h.sort_unstable();
        for id in h {
            eprintln!(
                "hidden  pic {id:3}     | {}",
                facts.get(&id).map(String::as_str).unwrap_or("?")
            );
        }
        eprintln!("=== MAP END ===");
    }

    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn av1_every_delivered_frame_hashes_bit_identical_to_libavcodec() {
        av1_parity_run(&parity::AV1);
    }

    /// Host AV1 at the only resolution that emits more than one tile (`tile_rows = 2`).
    /// The vendored vector is 1×1 tiles. See [`parity::AV1_LOWDELAY`].
    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn low_delay_host_av1_every_frame_hashes_bit_identical_to_libavcodec() {
        av1_parity_run(&parity::AV1_LOWDELAY);
    }

    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn h264_every_frame_hashes_bit_identical_to_libavcodec() {
        parity_run(BitstreamCodec::H264, StreamFormat::SDR_420_8, &parity::H264);
    }

    /// Host low-delay H.264. The vendored vector cannot reach CurrPic/RefFrameList
    /// aliasing; this stream does. See [`parity::H264_LOWDELAY`].
    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn low_delay_host_h264_every_frame_hashes_bit_identical_to_libavcodec() {
        parity_run(
            BitstreamCodec::H264,
            StreamFormat::SDR_420_8,
            &parity::H264_LOWDELAY,
        );
    }

    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn h265_every_frame_hashes_bit_identical_to_libavcodec() {
        parity_run(BitstreamCodec::H265, StreamFormat::SDR_420_8, &parity::H265);
    }

    /// Host low-delay HEVC. The vendored vector reorders, so it never puts an RPS
    /// drop and its eviction in one AU. This stream does; `H265Planner` snapshots
    /// `dpb_refs` after `decode_rps`, so `plan_to_dxva_h265` still releases inline.
    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn low_delay_host_h265_every_frame_hashes_bit_identical_to_libavcodec() {
        parity_run(
            BitstreamCodec::H265,
            StreamFormat::SDR_420_8,
            &parity::H265_LOWDELAY,
        );
    }

    /// Ten-bit path. D3D11VA has no per-picture status, so a Main10 stream decoding
    /// to garbage logs as clean as a correct one. P010 rows are `width * 2`; HEVC's
    /// 128-line granule pads 240 to 256, so chroma does not start at display height.
    #[test]
    #[ignore = "needs a Windows D3D11 video device (see module docs)"]
    fn main10_every_frame_hashes_bit_identical_to_libavcodec() {
        let ten_bit = StreamFormat {
            chroma_format_idc: 1,
            bit_depth: 10,
        };
        parity_run(BitstreamCodec::H265, ten_bit, &parity::MAIN10);
    }
}

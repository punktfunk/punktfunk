//! An encode session over libva: config, context, surfaces, and a short pending
//! queue between enqueue and collect — H.264 or HEVC, chosen at open.
//!
//! The unsafe half of the native VAAPI encoder. What a picture *is* — the parameter
//! sets, the parameter buffers — comes from [`pf_vaapi`], which is pure and tested
//! anywhere; this drives libva with it.
//!
//! Deliberately narrow: CBR, one reference per picture. One is not a simplification
//! we chose — `VAConfigAttribEncMaxRefFrames` is `l0=1` on radeonsi, so a second list
//! entry would be advertised and ignored. Which one is the point: every reference
//! lives in a slot, and a loss is answered by predicting from a slot the client still
//! has, not by an IDR. H.264 keeps the slots as long-term pictures; HEVC lists them
//! in every slice header's reference picture set. A session of one slot is for a client
//! that holds one reference: H.264's is then a plain short-term picture.
//!
//! A picture is cut into the slices the client asks for, as far as the driver takes
//! them. Every slice names the picture's one reference, so slices change no recovery.

use std::collections::VecDeque;
use std::os::raw::c_int;
use std::os::raw::c_void;

use anyhow::anyhow;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use pf_vaapi::config::VA_CONFIG_ATTRIB_RT_FORMAT;
use pf_vaapi::config::VA_PROFILE_H264_HIGH;
use pf_vaapi::config::VA_RT_FORMAT_YUV420;
use pf_vaapi::config::VA_RT_FORMAT_YUV420_10;
use pf_vaapi::enc_h264 as vah;
use pf_vaapi::enc_h265 as vahevc;
use pf_vaapi::enc_h265::HevcFeatures;
use pf_vaapi::enc_params::packed_slice_header;
use pf_vaapi::enc_params::unescaped_long_header;
use pf_vaapi::enc_params::va_pic_fields;
use pf_vaapi::enc_params::PictureSlice;
use pf_vaapi::enc_params::SessionParams;
use pf_vaapi::hevc::HdrStatic;
use pf_vaapi::hevc::HevcParams;
use pf_vaapi::hevc::HevcSlice;
use pf_vaapi::slices::cut_slices;
use pf_vaapi::slices::SliceSpan;
use pf_vaapi::slices::VA_CONFIG_ATTRIB_ENC_MAX_SLICES;
use pf_vaapi::slices::VA_CONFIG_ATTRIB_ENC_SLICE_STRUCTURE;
use pf_vaapi::vpp::rt_format_for;
use pf_vaapi::vpp::VA_RT_FORMAT_RGB32;
use pf_vaapi::vpp::VA_RT_FORMAT_RGB32_10;

use crate::vpp::Vpp;
use crate::Display;
use crate::DmabufSource;
use crate::VaBufferId;
use crate::VaConfigAttrib;
use crate::VaContextId;
use crate::VaObject;
use crate::VaSurfaceId;
use crate::SYNC_LIMIT_NS;
use crate::VA_INVALID_ID;
use crate::VA_STATUS_ERROR_UNIMPLEMENTED;

const VA_CONFIG_ATTRIB_RATE_CONTROL: u32 = 5;
const VA_CONFIG_ATTRIB_ENC_PACKED_HEADERS: u32 = 10;
const VA_CONFIG_ATTRIB_ENC_QUALITY_RANGE: u32 = 21;
const PCI_VENDOR_INTEL: u32 = 0x8086;
/// `VASurfaceStatus`: work is still queued against the surface.
const VA_SURFACE_RENDERING: c_int = 1;
/// `VASurfaceStatus`: a display pipeline holds the surface.
const VA_SURFACE_DISPLAYING: c_int = 2;
/// `vaSyncBuffer`: the exact coded output is not complete at the requested deadline.
const VA_STATUS_ERROR_TIMEDOUT: c_int = 0x0000_0026;
const VA_TIMEOUT_INFINITE: u64 = u64::MAX;

/// Which codec a session opens, and the facts only that codec needs.
#[derive(Clone, Copy, Debug)]
pub enum CodecParams {
    H264,
    /// Main, or Main 10 with P010 surfaces; `colour` is the VUI's H.273 triple.
    Hevc {
        ten_bit: bool,
        colour: [u8; 3],
    },
}

/// The codec as opened: HEVC carries what the driver said it can do.
#[derive(Clone, Copy, Debug)]
enum Codec {
    H264,
    Hevc(HevcParams),
}

/// What one encoded picture came out as.
#[derive(Debug)]
pub struct EncodedPicture {
    pub bytes: Vec<u8>,
    /// `true` when this picture opened a GOP: it carries SPS, PPS and an IDR slice.
    pub is_idr: bool,
    /// Predicted from a pre-loss slot on request: the wire's recovery anchor.
    pub recovery_anchor: bool,
    /// This picture's index in the session, the number a slot remembers it by.
    pub wire: i64,
}

/// One reference the session still holds.
#[derive(Clone, Copy, Debug)]
struct Slot {
    surface: VaSurfaceId,
    wire: i64,
    /// Pictures since the IDR: HEVC's picture order count, what its reference picture set
    /// names it by, and what H.264's `frame_num` counts.
    poc: i32,
    /// The client may not hold this picture: [`Encoder::distrust`] cleared it, or the
    /// picture was built on an untrusted one. Never an anchor, and predicted from only
    /// while no trusted slot is held ([`chain_reference`]).
    trusted: bool,
    /// Part-refreshed picture of an intra refresh wave: resident and predicted from by
    /// the next wave frame, never an RFI anchor. The close is stored clean.
    dirty: bool,
}

/// The intra stripe one wave picture carries, in the driver's row unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stripe {
    pub first_row: u16,
    pub rows: u16,
}

/// One picture the driver is still encoding. Slot bookkeeping ran at enqueue —
/// the queue is in-order, so a later picture may already name this one as its
/// reference; [`Encoder::collect`] owes only the sync, the read-back and the
/// per-picture releases.
struct Pending {
    /// The picture's source surface — what `vaSyncSurface` names.
    surface: VaSurfaceId,
    /// A producer-direct import, destroyed at collect; session inputs are not.
    direct: Option<VaSurfaceId>,
    /// Its coded buffer, returned to the free pool once read.
    coded: VaBufferId,
    is_idr: bool,
    anchor: bool,
    wire: i64,
}

/// Non-owning handle for waiting on a coded output buffer (`vaSyncBuffer`) from a
/// background waiter thread while the owning [`Encoder`] submits on the encode thread.
#[derive(Clone, Copy)]
pub struct CodedSync {
    display: crate::VaDisplay,
    sync_buffer: unsafe extern "C" fn(crate::VaDisplay, VaBufferId, u64) -> crate::VaStatus,
}

// SAFETY: `CodedSync` exists only for the drivers `vendor_supports_concurrent_sync_buffer`
// admits. Their `vaSyncBuffer` finds the buffer under the driver's own mutex and takes calls
// from any thread, so one waiter thread may call it while the encode thread submits. The
// caller keeps the buffer and the display alive: [`CodedSync::wait_slice`].
unsafe impl Send for CodedSync {}

impl CodedSync {
    /// Block up to `slice_ns` waiting for `coded` to finish on the GPU. Returns `None` when
    /// `slice_ns` elapsed (`VA_STATUS_ERROR_TIMEDOUT`), or `Some(status)` on completion/error.
    ///
    /// # Safety
    /// - The owning [`Encoder`] (its `VaDisplay`, render-node fd, and loaded `libva.so.2`)
    ///   must remain alive for the entire call.
    /// - `coded` must be a live coded buffer on that encoder and must not be mapped
    ///   (`vaMapBuffer`), reused (`vaRenderPicture`/`vaEndPicture`), or destroyed concurrently.
    pub unsafe fn wait_slice(&self, coded: VaBufferId, slice_ns: u64) -> Option<crate::VaStatus> {
        // SAFETY: caller guarantees `display` and `coded` outlive the call and no concurrent
        // map, reuse (`vaRenderPicture`/`vaEndPicture`) or destroy runs on `coded`.
        let status = unsafe { (self.sync_buffer)(self.display, coded, slice_ns) };
        (status != VA_STATUS_ERROR_TIMEDOUT).then_some(status)
    }
}

/// Drivers whose `vaSyncBuffer` waits without holding a display mutex against concurrent
/// encode submits (`vaBeginPicture`..`vaEndPicture` / `vaMapBuffer`): Intel `iHD` and
/// Mesa Gallium VA 25.0+.
pub fn vendor_supports_concurrent_sync_buffer(vendor: &str) -> bool {
    vendor.starts_with("Intel iHD driver") || mesa_version(vendor).is_some_and(|v| v >= (25, 0))
}

/// Whether the driver tells a picture still in the encoder from a finished one without waiting.
/// Mesa before 24.3 calls every picture unfinished until somebody waits for it.
fn vendor_answers_a_probe(vendor: &str) -> bool {
    mesa_version(vendor).is_none_or(|v| v >= (24, 3))
}

/// The version in a Gallium driver's vendor string, as (major, minor); `None` for another
/// driver or a string without one.
fn mesa_version(vendor: &str) -> Option<(u32, u32)> {
    let rest = vendor.strip_prefix("Mesa Gallium driver ")?;
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// A live encode session. Owns its config, context, surfaces and coded buffers,
/// and releases them in the order libva requires.
pub struct Encoder {
    display: Display,
    codec: Codec,
    /// `VAEntrypointEncSliceLP` where the driver has it: Intel's fixed-function
    /// VDEnc, the only path under the frame budget there. AMD has only `EncSlice`.
    entrypoint: c_int,
    /// The session runs on Intel's VDEnc, whatever entrypoint leads there ([`runs_vdenc`]).
    vdenc: bool,
    /// The preset every picture asks for; `None` keeps the driver's default.
    quality_level: Option<u32>,
    /// The driver codes an intra stripe of rows ([`refreshes_rows`]).
    row_refresh: bool,
    /// HDR10 static metadata, written as an SEI with every HEVC IDR.
    hdr: Option<HdrStatic>,
    /// HEVC picture order count of the next picture; an IDR's is 0.
    poc: i32,
    config: u32,
    context: VaContextId,
    /// Pictures the caller fills and `vaBeginPicture` reads.
    input: Vec<VaSurfaceId>,
    /// Where the driver writes each reconstruction — what `CurrPic` names and what a
    /// later `ReferenceFrames` entry points at. Distinct from the input: the driver
    /// writes these while it is still reading that, and a surface cannot be both.
    /// One more than there are slots, so the picture being written never shares a
    /// surface with a reference being read.
    recon: Vec<VaSurfaceId>,
    /// Reconstruction surfaces no slot holds.
    free: Vec<VaSurfaceId>,
    /// The references: H.264's by `LongTermFrameIdx`, unless there is one slot.
    slots: Vec<Option<Slot>>,
    /// Wires a P-frame never replaces ([`Self::keep`]).
    kept: [Option<i64>; 2],
    /// Pictures queued so far; the next one's `wire`.
    wire: i64,
    /// The whole pool — one per pending encode, so a picture drains while the
    /// next is written. `coded_free` is the submit-side bound: empty means the
    /// pitch is full and a collect runs first.
    coded: Vec<VaBufferId>,
    coded_free: Vec<VaBufferId>,
    /// Pictures submitted to the driver and not yet collected, in encode order.
    pending: VecDeque<Pending>,
    /// Collected early because a submit needed the coded buffer back.
    ready: VecDeque<EncodedPicture>,
    /// Ingest: RGB captures are converted — a larger one scaled — into the input
    /// surface here. A producer's own NV12/P010 skips it (`direct`). `None` only
    /// once `Drop` has destroyed it.
    vpp: Option<Vpp>,
    /// A pass failed with the pointer in it and ran without.
    pointer_failed: bool,
    /// Where CPU RGB lands before conversion, and the (fourcc, width, height) it
    /// was made for.
    staging: Option<(VaSurfaceId, (u32, u32, u32))>,
    /// A producer's own NV12/P010 at the session's size: the next picture is encoded
    /// straight from this import, no VPP pass. Moves into `pending` at enqueue and
    /// is destroyed at collect.
    direct: Option<VaSurfaceId>,
    /// The first direct picture has been logged; a field log, not a per-frame one.
    direct_seen: bool,
    /// `PF_ENC_DEBUG` is set: print each coded segment. Read once at open.
    debug_segments: bool,
    /// Where a picture's bytes land: a spare buffer, its contents stale ([`Self::set_au_buffers`]).
    au_buffer: fn() -> Vec<u8>,
    params: SessionParams,
    /// Where each picture is cut, first slice first; never empty.
    slices: Vec<SliceSpan>,
    /// Frames encoded since the last IDR; `frame_num` in the slice header.
    frame_num: u16,
    /// Toggled on every IDR, so two in a row are told apart.
    idr_pic_id: u16,
    /// Rolling index for the picture being queued.
    next_surface: usize,
    /// `vaSyncBuffer` probed supported at open and the driver is audited lock-free across waits.
    concurrent_sync_buffer: bool,
    /// [`vendor_answers_a_probe`] of this driver.
    answers_a_probe: bool,
}

impl Encoder {
    /// Input surfaces rotate one past the four-picture encode pitch, so the surface a
    /// submit fills is never one an in-flight encode still reads.
    const SURFACES: usize = 5;

    /// Coded buffers — the pending pitch, matching NVENC's default asynchronous depth.
    /// Four lets VideoProc for the next frame overlap prior encode work under contention.
    const CODED_BUFS: usize = 4;

    /// Open a session on `display`. An error destroys everything made here, in libva's
    /// teardown order: Mesa's `vaTerminate` frees no surface and no buffer.
    pub fn new(display: Display, params: SessionParams, codec: CodecParams) -> Result<Self> {
        let coded_w = i32::from(params.width_in_mbs()) * 16;
        let coded_h = i32::from(params.height_in_mbs()) * 16;
        let Offer {
            profile,
            rt_format,
            entrypoint,
            vendor,
            vdenc,
            rate_control,
            packed,
            probe,
        } = offer(&display, codec)?;
        tracing::info!(profile, entrypoint, "VAAPI encode entrypoint");
        let hevc = matches!(codec, CodecParams::Hevc { .. });
        let quality_level = preset(hevc, vdenc, vendor, probe[6].value);
        if let Some(level) = quality_level {
            tracing::info!(level, "VAAPI: Intel's encoder runs its fastest preset");
        }
        tracing::info!(
            vbr = rate_control == vah::VA_RC_VBR,
            "VAAPI rate control (VBR peaked at the target on Intel H.264, CBR elsewhere)"
        );
        // The driver dictates HEVC's block sizes and which tools it has; the SPS is
        // written from its word, as ffmpeg does, and a silent driver gets ffmpeg's
        // guess.
        let codec = match codec {
            CodecParams::H264 => Codec::H264,
            CodecParams::Hevc { ten_bit, colour } => {
                let features = HevcFeatures::for_driver(
                    probe[3].value,
                    probe[4].value,
                    probe[5].value,
                    vendor == Some(PCI_VENDOR_INTEL),
                );
                Codec::Hevc(HevcParams {
                    common: params,
                    ten_bit,
                    colour,
                    features,
                })
            }
        };
        let (width, rows) = match codec {
            Codec::H264 => (
                u32::from(params.width_in_mbs()),
                u32::from(params.height_in_mbs()),
            ),
            Codec::Hevc(hevc) => hevc.ctu_grid(),
        };
        let (max_slices, structure) = (probe[7].value, probe[8].value);
        let slices = cut_slices(width, rows, params.slices, max_slices, structure);
        if params.slices > 1 {
            tracing::info!(
                asked = params.slices,
                cut = slices.len(),
                rows,
                max_slices,
                structure = format_args!("{structure:#x}"),
                "VAAPI slices per picture"
            );
        }
        let attribs = [
            VaConfigAttrib {
                kind: VA_CONFIG_ATTRIB_RT_FORMAT,
                value: rt_format,
            },
            VaConfigAttrib {
                kind: VA_CONFIG_ATTRIB_RATE_CONTROL,
                value: rate_control,
            },
            VaConfigAttrib {
                kind: VA_CONFIG_ATTRIB_ENC_PACKED_HEADERS,
                value: packed,
            },
        ];
        let config = display.create_config(profile, entrypoint, &attribs)?;

        let slot_count = usize::from(params.slots.max(1));
        let surface_count = Self::SURFACES + slot_count + 1;
        let mut surfaces = NewSurfaces {
            display: &display,
            ids: Vec::new(),
        };
        let mut ids = vec![VA_INVALID_ID; surface_count];
        // SAFETY: `ids` is a live array of exactly `surface_count` ids the call
        // writes through; no surface attributes are passed, so the null is correct.
        let status = unsafe {
            (display.va.create_surfaces)(
                display.display,
                rt_format,
                coded_w as u32,
                coded_h as u32,
                ids.as_mut_ptr(),
                surface_count as u32,
                std::ptr::null_mut(),
                0,
            )
        };
        display.va.check("vaCreateSurfaces", status)?;
        surfaces.ids = ids;
        let (w, h) = (coded_w as u32, coded_h as u32);
        let context = display.create_context(config.id(), w, h, &mut surfaces.ids)?;

        // A coded buffer must hold the largest picture the session can emit. 1.5 bytes a
        // pixel is an uncompressed eight-bit picture and half a ten-bit one. The rate control
        // holds every picture, an IDR too, to about one frame's budget, far below either.
        let coded_size = (coded_w as u32 * coded_h as u32 * 3 / 2).max(1 << 20);
        let mut coded = Vec::with_capacity(Self::CODED_BUFS);
        for _ in 0..Self::CODED_BUFS {
            let mut buf = VA_INVALID_ID;
            // SAFETY: `context` is live, the size is non-zero, one element, and no
            // initial data — which is what a coded (output) buffer takes.
            let status = unsafe {
                (display.va.create_buffer)(
                    display.display,
                    context.id(),
                    vah::VA_ENC_CODED_BUFFER_TYPE,
                    coded_size,
                    1,
                    std::ptr::null_mut(),
                    &mut buf,
                )
            };
            display.va.check("vaCreateBuffer(coded)", status)?;
            coded.push(VaObject {
                display: &display,
                id: buf,
                destroy: display.va.destroy_buffer,
            });
        }
        let driver = display.vendor_string().unwrap_or_default();
        let concurrent_sync_buffer = vendor_supports_concurrent_sync_buffer(&driver)
            && display.va.sync_buffer.is_some_and(|sync| {
                // SAFETY: `coded[0]` is a live idle coded buffer on `display`; timeout 0
                // probes `vaSyncBuffer` without blocking.
                let status = unsafe { sync(display.display, coded[0].id(), 0) };
                matches!(status, crate::VA_STATUS_SUCCESS | VA_STATUS_ERROR_TIMEDOUT)
            });

        let vpp = Vpp::new(&display, params.width, params.height, params.full_range)?;

        let mut input = surfaces.keep();
        let recon = input.split_off(Self::SURFACES);
        let coded: Vec<VaBufferId> = coded.into_iter().map(VaObject::keep).collect();
        let (config, context) = (config.keep(), context.keep());
        Ok(Self {
            display,
            codec,
            entrypoint,
            vdenc,
            quality_level,
            row_refresh: refreshes_rows(probe[9].value),
            hdr: None,
            poc: 0,
            config,
            context,
            input,
            free: recon.clone(),
            recon,
            slots: vec![None; slot_count],
            kept: [None; 2],
            wire: 0,
            coded_free: coded.clone(),
            coded,
            pending: VecDeque::new(),
            ready: VecDeque::new(),
            vpp: Some(vpp),
            pointer_failed: false,
            staging: None,
            direct: None,
            direct_seen: false,
            debug_segments: std::env::var_os("PF_ENC_DEBUG").is_some(),
            au_buffer: Vec::new,
            params,
            slices,
            frame_num: 0,
            idr_pic_id: 0,
            next_surface: 0,
            concurrent_sync_buffer,
            answers_a_probe: vendor_answers_a_probe(&driver),
        })
    }

    /// The `wire` the next picture will carry.
    pub fn next_wire(&self) -> i64 {
        self.wire
    }

    /// Pictures by `wire` that no later P-frame replaces: the anchors a late loss report needs
    /// once the ring has moved past it. An IDR empties every slot regardless.
    pub fn keep(&mut self, wires: [Option<i64>; 2]) {
        self.kept = wires;
    }

    /// The slot a P-frame's picture replaces ([`pick_slot`]).
    fn next_slot(&self, reference: Option<usize>) -> u8 {
        let held = self.slots.iter().map(|s| s.map(|s| s.wire));
        pick_slot(held, self.kept, reference, self.wire) as u8
    }

    /// Slices in every picture: what the client asked for, as far as the driver takes it.
    pub fn slice_count(&self) -> usize {
        self.slices.len()
    }

    /// Whether the session runs on the driver's low-power entrypoint.
    pub fn low_power(&self) -> bool {
        self.entrypoint == vah::VA_ENTRYPOINT_ENC_SLICE_LP
    }

    /// Whether Intel's fixed-function encoder codes the session, on either entrypoint. It reads
    /// a LINEAR source where it lies; the shader encoder takes a LINEAR P010 for a tiled one.
    pub fn vdenc(&self) -> bool {
        self.vdenc
    }

    /// Picture height in the driver's intra refresh row unit ([`refresh_row_px`]). `None` where
    /// the driver refreshes no rows: it ignores the stripe or places it elsewhere, so a wave
    /// there heals nothing.
    pub fn wave_rows(&self) -> Option<u32> {
        let ctb = match self.codec {
            Codec::H264 => None,
            Codec::Hevc(hevc) => Some(8u32 << hevc.features.log2_ctb_minus3),
        };
        let unit = refresh_row_px(ctb, self.vdenc);
        self.row_refresh.then(|| self.params.height.div_ceil(unit))
    }

    /// The anchor candidates, as `(slot, wire)` — what `rfi::plan_slot_recovery`
    /// takes: trusted and fully refreshed.
    pub fn slots(&self) -> Vec<(usize, i64)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.filter(|s| s.trusted && !s.dirty).map(|s| (i, s.wire)))
            .collect()
    }

    /// Stop predicting from these slots: the plan's `tainted` mask.
    pub fn distrust(&mut self, mask: u32) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                if let Some(s) = slot {
                    s.trusted = false;
                }
            }
        }
    }

    /// The surface a caller writes its picture into before [`Self::encode`].
    pub fn input_surface(&self) -> VaSurfaceId {
        self.input[self.next_surface]
    }

    /// Retarget in place: the next picture is rate-controlled to `bps`, with no IDR
    /// and no rebuild — the ABR step that would otherwise cost a full rebuild.
    pub fn set_bitrate(&mut self, bps: u32) {
        self.params.bitrate_bps = bps;
    }

    /// What the next picture is rate-controlled to.
    pub fn bitrate_bps(&self) -> u32 {
        self.params.bitrate_bps
    }

    /// Take each picture's buffer from `take`, which may hand back a spent one; its old bytes
    /// are cleared first. A fresh `Vec` by default.
    pub fn set_au_buffers(&mut self, take: fn() -> Vec<u8>) {
        self.au_buffer = take;
    }

    /// HDR10 static metadata to carry as an SEI on every HEVC IDR; `None` stops.
    pub fn set_hdr(&mut self, hdr: Option<HdrStatic>) {
        self.hdr = hdr;
    }

    /// Whether the session encodes ten-bit pictures, and so converts into P010.
    fn ten_bit(&self) -> bool {
        matches!(self.codec, Codec::Hevc(h) if h.ten_bit)
    }

    /// The VUI colour triple this session emits (`[1,1,1]` BT.709, `[9,16,9]` BT.2020 PQ). The
    /// VPP RGB→YUV matrix follows it, so a 10-bit SDR session converts as BT.709, not BT.2020.
    fn colour(&self) -> [u8; 3] {
        match self.codec {
            Codec::Hevc(h) => h.colour,
            Codec::H264 => pf_vaapi::hevc::COLOUR_BT709,
        }
    }

    /// Drop a pending direct picture: its encode synced, or a later submit replaced it.
    fn clear_direct(&mut self) {
        if let Some(surface) = self.direct.take() {
            self.display.destroy_surface(surface);
        }
    }

    /// Fill the next input surface with NV12 from `y` and `uv`, for tests. Capture
    /// goes through [`Self::submit_packed`] or [`Self::submit_dmabuf`].
    pub fn write_nv12(&self, y: &[u8], uv: &[u8]) -> Result<()> {
        self.display.map_image(self.input_surface(), |image, ptr| {
            if image.num_planes < 2 {
                bail!("expected NV12 (2 planes), got {}", image.num_planes);
            }
            let rows = usize::from(image.height);
            let cols = usize::from(image.width);
            if y.len() < rows * cols || uv.len() < rows / 2 * cols {
                bail!("source planes are smaller than the surface");
            }
            for (plane, src, plane_rows) in [(0, y, rows), (1, uv, rows / 2)] {
                let pitch = image.pitches[plane] as usize;
                for row in 0..plane_rows {
                    // SAFETY: the mapped image is at least `data_size` bytes and
                    // the driver's own pitches and offsets bound every row written;
                    // the sources were length-checked above.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(row * cols),
                            ptr.add(image.offsets[plane] as usize + row * pitch),
                            cols,
                        );
                    }
                }
            }
            Ok(())
        })
    }

    fn vpp(&self) -> &Vpp {
        self.vpp.as_ref().expect("the VPP context lives until drop")
    }

    fn vpp_mut(&mut self) -> &mut Vpp {
        self.vpp.as_mut().expect("the VPP context lives until drop")
    }

    /// Take only `crop` (`x, y, width, height`) of every later picture; `None` is the whole.
    pub fn set_source_crop(&mut self, crop: Option<[u32; 4]>) {
        self.vpp_mut().crop = crop;
    }

    /// Hold `rgba`, a `size` bitmap with straight alpha, as the pointer. A driver that doesn't
    /// blend ([`crate::vpp::blends_pointer`]) would draw it as an opaque box.
    pub fn upload_pointer(&mut self, rgba: &[u8], size: (u32, u32)) -> Result<()> {
        let vpp = self.vpp.as_mut().expect("the VPP context lives until drop");
        vpp.upload_pointer(&self.display, rgba, size)
    }

    /// Draw the held pointer with its top-left `at` in every later source picture; `None`
    /// draws none.
    pub fn place_pointer(&mut self, at: Option<(i32, i32)>) {
        self.vpp_mut().pointer_at = at;
    }

    /// Whether a pass failed with the pointer in it. That picture went on without one, and the
    /// caller places no other.
    pub fn pointer_failed(&self) -> bool {
        self.pointer_failed
    }

    /// Convert `source` into the next input surface. A pass that fails with a pointer runs again
    /// without: the picture matters more.
    fn convert(&mut self, source: VaSurfaceId, size: (u32, u32), is_rgb: bool) -> Result<()> {
        let pass = |s: &Self| {
            let (colour, target) = (s.colour(), s.input_surface());
            s.vpp()
                .convert(&s.display, source, size, is_rgb, colour, target)
        };
        let Err(e) = pass(self) else {
            return Ok(());
        };
        if self.vpp_mut().pointer_at.take().is_none() {
            return Err(e);
        }
        pass(self)?;
        self.pointer_failed = true;
        tracing::warn!(error = %format!("{e:#}"), "VAAPI conversion with a pointer failed");
        Ok(())
    }

    /// Ingest a `width`×`height` packed RGB picture from the CPU — eight-bit or
    /// ten-bit, by `fourcc` — uploaded to a staging surface and converted on the
    /// GPU into the next input surface at the session's depth. A picture larger
    /// than the session is scaled down on the way.
    pub fn submit_packed(
        &mut self,
        bytes: &[u8],
        fourcc: u32,
        width: u32,
        height: u32,
        row_bytes: usize,
    ) -> Result<()> {
        let rt_format = match rt_format_for(fourcc) {
            Some(rt @ (VA_RT_FORMAT_RGB32 | VA_RT_FORMAT_RGB32_10)) => rt,
            _ => bail!("no packed RGB ingest for fourcc {fourcc:#x}"),
        };
        self.clear_direct();
        let shape = (fourcc, width, height);
        let staging = match self.staging {
            Some((surface, s)) if s == shape => surface,
            _ => {
                if let Some((old, _)) = self.staging.take() {
                    self.display.destroy_surface(old);
                }
                let surface =
                    self.display
                        .create_surface(rt_format, Some(fourcc), width, height)?;
                self.staging = Some((surface, shape));
                surface
            }
        };
        self.display.write_packed(staging, bytes, row_bytes)?;
        self.convert(staging, (width, height), true)
    }

    /// Ingest a capture dmabuf, imported for this picture. A producer's own NV12/P010
    /// at the session's size and depth is encoded as imported; anything else is
    /// converted — and scaled down when larger — into the next input surface.
    /// `true` = the direct import was retained for encode (its producer hold must
    /// outlive GPU completion); `false` = VPP already consumed the source.
    pub fn submit_dmabuf(&mut self, source: &DmabufSource) -> Result<bool> {
        let rt_format = pf_vaapi::vpp::import_format(source.drm_fourcc)
            .map(|(_, rt)| rt)
            .ok_or_else(|| anyhow!("no ingest for DRM fourcc {:#x}", source.drm_fourcc))?;
        let is_rgb = rt_format == VA_RT_FORMAT_RGB32 || rt_format == VA_RT_FORMAT_RGB32_10;
        // Imported once per picture; a cache keyed on the fd would save the ioctl.
        let surface = self.display.import_dmabuf(source)?;
        if direct_ingest(
            rt_format,
            (source.width, source.height),
            (self.params.width, self.params.height),
            self.ten_bit(),
            self.vpp().crop.is_some() || self.vpp().pointer_at.is_some(),
        ) {
            self.clear_direct();
            self.direct = Some(surface);
            if !self.direct_seen {
                self.direct_seen = true;
                tracing::info!(
                    fourcc = format_args!("{:#010x}", source.drm_fourcc),
                    ten_bit = self.ten_bit(),
                    "VAAPI: encoding the producer's own picture direct (no conversion pass)"
                );
            }
            return Ok(true);
        }
        let converted = self.convert(surface, (source.width, source.height), is_rgb);
        self.display.destroy_surface(surface);
        converted.map(|()| false)
    }

    /// Queue the picture currently in [`Self::input_surface`]; [`Self::collect`]
    /// hands the finished picture back.
    ///
    /// `force_idr` opens a GOP: SPS and PPS are packed ahead of the slice, so a
    /// client that joins here has parameter sets. Every other picture is a P on
    /// [`chain_reference`]. Only the caller opens a GOP: with no trusted slot the chain
    /// goes on untrusted, and an IDR comes unasked only when no picture is held at all.
    pub fn encode(&mut self, force_idr: bool) -> Result<()> {
        let reference = chain_reference(&self.slots)
            .filter(|_| !force_idr)
            .map(|(slot, _)| slot);
        self.encode_with(reference, false, None, false)
    }

    /// Queue the picture predicting from `slot` — the recovery anchor a loss plan
    /// picked. Refuses a slot that is empty or distrusted.
    pub fn encode_anchored(&mut self, slot: usize) -> Result<()> {
        match self.slots.get(slot) {
            Some(Some(s)) if s.trusted => self.encode_with(Some(slot), true, None, false),
            _ => bail!("slot {slot} holds no trusted reference"),
        }
    }

    /// Queue one frame of an intra refresh wave: `stripe` is coded intra, the rest
    /// predicts from the previous picture whatever its trust, and the result is
    /// stored `dirty` until the wave's close. An IDR when the session holds no
    /// picture at all.
    pub fn encode_wave(&mut self, stripe: Stripe, dirty: bool) -> Result<()> {
        let previous = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.map(|s| (i, s.wire)))
            .max_by_key(|&(_, wire)| wire)
            .map(|(slot, _)| slot);
        self.encode_with(previous, false, Some(stripe), dirty)
    }

    /// A coded buffer for the next picture. Every one spoken for means the pitch
    /// is full of pendings — collect the oldest first; that wait is the
    /// submit-side bound, not caller latency.
    fn acquire_coded(&mut self) -> Result<VaBufferId> {
        if self.coded_free.is_empty() {
            // `collect_pending`, not `collect`: a `ready` hit would hand back a picture
            // without releasing a coded buffer, leaving none free below.
            if let Some(picture) = self.collect_pending(true)? {
                self.ready.push_back(picture);
            }
        }
        self.coded_free
            .pop()
            .ok_or_else(|| anyhow!("no coded buffer free after a collect"))
    }

    /// What an `encode_with` that queued nothing returns to the pools: the coded buffer,
    /// the reconstruction surface if one was taken and not already freed, and a
    /// direct import, which is destroyed.
    fn give_back(
        &mut self,
        coded: VaBufferId,
        recon: Option<VaSurfaceId>,
        direct: Option<VaSurfaceId>,
    ) {
        if let Some(recon) = recon.filter(|r| !self.free.contains(r)) {
            self.free.push(recon);
        }
        self.coded_free.push(coded);
        if let Some(direct) = direct {
            self.display.destroy_surface(direct);
        }
    }

    /// Queue one picture: parameter buffers rendered, the encode submitted, the
    /// slot bookkeeping done — the queue is in-order, so a later picture may
    /// already name this one as its reference. [`Self::collect`] owes only the
    /// sync, the read-back and the per-picture releases. An error queues nothing and
    /// hands back the coded buffer, the reconstruction surface and a direct import.
    fn encode_with(
        &mut self,
        reference: Option<usize>,
        anchor: bool,
        stripe: Option<Stripe>,
        dirty: bool,
    ) -> Result<()> {
        let coded = self.acquire_coded()?;
        let is_idr = reference.is_none();
        // A picture built on one the client may not hold is no anchor either. A wave
        // heals as it sweeps: its pictures are held back by `dirty`, not by trust.
        let trusted = stripe.is_some()
            || reference.is_none_or(|r| self.slots[r].is_some_and(|s| s.trusted && !s.dirty));
        let slot_count = self.slots.len();
        // HEVC names the kept pictures in every slice header, so a distrusted
        // picture is dropped by both sides. H.264's long-term indices stay in
        // step by replacement instead. A wave's first frame still predicts from the
        // distrusted picture before it, so that one stays.
        if matches!(self.codec, Codec::Hevc(_)) {
            for (i, slot) in self.slots.iter_mut().enumerate() {
                if slot.is_some_and(|s| !s.trusted) && reference != Some(i) {
                    self.free.push(slot.take().expect("checked").surface);
                }
            }
        }
        let poc = if is_idr { 0 } else { self.poc };
        let slice = PictureSlice {
            is_idr,
            // An IDR restarts frame_num at 0, wherever the count stood.
            frame_num: if is_idr { 0 } else { self.frame_num },
            idr_pic_id: self.idr_pic_id ^ u16::from(is_idr),
            slot: if is_idr { 0 } else { self.next_slot(reference) },
            max_slots: slot_count as u8,
            reference_slot: reference.map(|s| s as u8),
        };
        let direct = self.direct.take();
        let surface = direct.unwrap_or(self.input[self.next_surface]);
        let Some(recon) = self.free.pop() else {
            self.give_back(coded, None, direct);
            bail!("no free reconstruction surface");
        };
        let sps = self.params.sps();
        let pps = self.params.pps(std::rc::Rc::clone(&sps));

        // SAFETY: `context` and `surface` are live on this display; the call takes
        // both by value and starts a picture that `end_picture` below closes.
        let status =
            unsafe { (self.display.va.begin_picture)(self.display.display, self.context, surface) };
        if let Err(e) = self.display.va.check("vaBeginPicture", status) {
            self.give_back(coded, Some(recon), direct);
            return Err(e);
        }

        let mut owned: Vec<VaBufferId> = Vec::new();
        let result = match self.codec {
            Codec::H264 => {
                let owns_source = direct.is_none();
                self.render_picture(
                    &mut owned,
                    &sps,
                    &pps,
                    recon,
                    coded,
                    poc,
                    slice,
                    stripe,
                    owns_source,
                )
            }
            Codec::Hevc(hevc) => {
                self.render_picture_hevc(&mut owned, &hevc, recon, coded, poc, slice, stripe)
            }
        }
        .and_then(|()| self.render_ids(&mut owned.clone()));
        if result.is_err() {
            self.free.push(recon);
        }

        // SAFETY: `context` is live; `end_picture` closes the picture `begin_picture`
        // opened, and must run even if a render failed or the driver keeps the
        // context open forever.
        let end = unsafe { (self.display.va.end_picture)(self.display.display, self.context) };
        for buf in owned {
            // SAFETY: every id here came from `vaCreateBuffer` on this display and
            // is destroyed exactly once; the driver has consumed them by end_picture.
            unsafe { (self.display.va.destroy_buffer)(self.display.display, buf) };
        }
        if let Err(e) = result.and_then(|()| self.display.va.check("vaEndPicture", end)) {
            self.give_back(coded, Some(recon), direct);
            return Err(e);
        }

        // The picture is the long-term reference in its slot from here — the encode
        // may still run, but the queue is in-order so nothing later overtakes it.
        // An IDR also emptied the decoder's DPB: every other slot goes with it.
        if is_idr {
            for slot in self.slots.iter_mut() {
                if let Some(old) = slot.take() {
                    self.free.push(old.surface);
                }
            }
        }
        let held = Slot {
            surface: recon,
            wire: self.wire,
            poc,
            trusted,
            dirty,
        };
        if let Some(old) = self.slots[usize::from(slice.slot)].replace(held) {
            self.free.push(old.surface);
        }
        let wire = self.wire;
        self.wire += 1;
        self.poc = poc + 1;
        self.next_surface = (self.next_surface + 1) % Self::SURFACES;
        let max_frame_num = 1u16 << (sps.log2_max_frame_num_minus4 + 4);
        self.frame_num = (slice.frame_num + 1) % max_frame_num;
        self.idr_pic_id = slice.idr_pic_id;
        self.pending.push_back(Pending {
            surface,
            direct,
            coded,
            is_idr,
            anchor,
            wire,
        });
        Ok(())
    }

    /// Handle for a background waiter thread when this driver supports lock-free
    /// `vaSyncBuffer`. Drop and join the waiter before dropping `self`, and settle each
    /// buffer before mapping or reusing it.
    pub fn coded_sync(&self) -> Option<CodedSync> {
        if !self.concurrent_sync_buffer {
            return None;
        }
        Some(CodedSync {
            display: self.display.display,
            sync_buffer: self.display.va.sync_buffer?,
        })
    }

    /// Whether [`Self::collect`] without `block` ever finds a picture finished on this driver.
    pub fn answers_a_probe(&self) -> bool {
        self.answers_a_probe
    }

    /// Coded buffer of the oldest pending picture.
    pub fn oldest_pending_coded(&self) -> Option<VaBufferId> {
        self.pending.front().map(|p| p.coded)
    }

    /// Coded buffer of the most recently queued pending picture.
    pub fn newest_pending_coded(&self) -> Option<VaBufferId> {
        self.pending.back().map(|p| p.coded)
    }

    /// Number of pictures parked in `ready` ahead of `pending`.
    pub fn ready_len(&self) -> usize {
        self.ready.len()
    }

    /// Turn a `vaSyncBuffer` status captured on the waiter thread into a libva `Result`.
    pub fn check_sync_status(&self, status: crate::VaStatus) -> Result<()> {
        self.display.va.check("vaSyncBuffer", status)
    }

    /// `true` when every coded buffer is pending, so the next submit would evict the oldest.
    pub fn coded_pool_full(&self) -> bool {
        self.coded_free.is_empty()
    }

    /// Pop a picture already collected and settled into `ready`.
    pub fn take_ready(&mut self) -> Option<EncodedPicture> {
        self.ready.pop_front()
    }

    /// Check or wait for the oldest pending picture without mapping or releasing its coded
    /// buffer, returning that buffer so a waiter thread can settle it before [`Self::finish_pending`].
    pub fn poll_pending_coded(&self, block: bool) -> Result<Option<VaBufferId>> {
        let Some(pending) = self.pending.front() else {
            return Ok(None);
        };
        if !self.pending_complete(pending, block)? {
            return Ok(None);
        }
        Ok(Some(pending.coded))
    }

    /// Map, read, and release the oldest pending picture after [`Self::poll_pending_coded`]
    /// observed completion and any background waiter settled its coded buffer.
    pub fn finish_pending(&mut self) -> Result<EncodedPicture> {
        let pending = self
            .pending
            .pop_front()
            .ok_or_else(|| anyhow!("finish_pending with no pending picture"))?;
        let bytes = self.read_coded(pending.coded);
        self.coded_free.push(pending.coded);
        if let Some(direct) = pending.direct {
            self.display.destroy_surface(direct);
        }
        Ok(EncodedPicture {
            bytes: bytes?,
            is_idr: pending.is_idr,
            recovery_anchor: pending.anchor,
            wire: pending.wire,
        })
    }

    /// Finish the oldest pending picture into `ready`, freeing its coded buffer ahead of a submit.
    pub fn finish_pending_to_ready(&mut self) -> Result<()> {
        let pic = self.finish_pending()?;
        self.ready.push_back(pic);
        Ok(())
    }

    /// The next finished picture, in encode order — first anything collected
    /// early, then the pending queue. `block` waits out the driver's surface;
    /// without it a `vaQuerySurfaceStatus` probe decides and `None` means the
    /// oldest is still rendering.
    pub fn collect(&mut self, block: bool) -> Result<Option<EncodedPicture>> {
        if let Some(picture) = self.ready.pop_front() {
            return Ok(Some(picture));
        }
        self.collect_pending(block)
    }

    /// `true` when this picture's coded output is complete. New libva synchronizes the exact
    /// output buffer; older runtimes retain the input-surface compatibility path. A `block`
    /// that runs into [`SYNC_LIMIT_NS`] is an error: the GPU stopped answering.
    fn pending_complete(&self, pending: &Pending, block: bool) -> Result<bool> {
        if let Some(sync) = self.display.va.sync_buffer {
            // SAFETY: `coded` is a live output buffer on this display; the call only waits or
            // probes it and retains no pointer.
            let ask = |limit| unsafe { sync(self.display.display, pending.coded, limit) };
            if let Some(status) = sync_coded(block, ask) {
                if !block && status == VA_STATUS_ERROR_TIMEDOUT {
                    return Ok(false);
                }
                self.display.va.check("vaSyncBuffer", status)?;
                return Ok(true);
            }
        }
        if !block {
            let mut status = 0;
            // SAFETY: `surface` is live on this display and `status` is written through; the
            // result is read only on `VA_STATUS_SUCCESS`.
            let queried = unsafe {
                (self.display.va.query_surface_status)(
                    self.display.display,
                    pending.surface,
                    &mut status,
                )
            };
            self.display.va.check("vaQuerySurfaceStatus", queried)?;
            return Ok(status != VA_SURFACE_RENDERING && status != VA_SURFACE_DISPLAYING);
        }
        // The input surface uniquely names this queued picture on the compatibility path.
        self.display.sync_surface(pending.surface)?;
        Ok(true)
    }

    /// The pending queue half of [`Self::collect`], with `ready` untouched: the only shape
    /// that guarantees a coded buffer comes back, so [`Self::acquire_coded`] calls it directly.
    fn collect_pending(&mut self, block: bool) -> Result<Option<EncodedPicture>> {
        if self.poll_pending_coded(block)?.is_none() {
            return Ok(None);
        }
        self.finish_pending().map(Some)
    }

    /// Build and hand over every buffer this picture needs, in the order the
    /// drivers parse them: sequence, packed parameter sets, picture, then each slice
    /// with its packed header — which Mesa reads against the sequence and picture
    /// state the earlier buffers set. `owns_source` is false for a producer's own picture.
    #[allow(clippy::too_many_arguments)]
    fn render_picture(
        &self,
        owned: &mut Vec<VaBufferId>,
        sps: &cros_codecs::codec::h264::parser::Sps,
        pps: &cros_codecs::codec::h264::parser::Pps,
        recon: VaSurfaceId,
        coded: VaBufferId,
        poc: i32,
        slice: PictureSlice,
        stripe: Option<Stripe>,
        owns_source: bool,
    ) -> Result<()> {
        let is_idr = slice.is_idr;
        self.render_preset(owned)?;
        let mut seq = self.params.va_sequence(sps);
        // For a cropped picture VDEnc's driver writes the rows up to the 16-row grid into the
        // surface it encodes. A producer's buffer may end before them. The decoder's crop is in
        // the packed SPS either way.
        if self.vdenc && !owns_source {
            seq.frame_cropping_flag = 0;
        }
        self.render(owned, vah::VA_ENC_SEQUENCE_PARAMETER_BUFFER_TYPE, &seq)?;
        let (rc, hrd, frame_rate) = self.params.rate_control();
        self.render_misc(owned, vah::VA_ENC_MISC_PARAMETER_TYPE_RATE_CONTROL, &rc)?;
        self.render_misc(owned, vah::VA_ENC_MISC_PARAMETER_TYPE_HRD, &hrd)?;
        self.render_misc(
            owned,
            vah::VA_ENC_MISC_PARAMETER_TYPE_FRAME_RATE,
            &frame_rate,
        )?;

        if is_idr {
            let (packed_sps, packed_pps) = pf_vaapi::enc_params::packed_parameter_sets(sps, pps);
            let mut sets = packed_sps;
            sets.extend_from_slice(&packed_pps);
            let bits = (sets.len() * 8) as u32;
            self.render_packed(owned, vah::VA_ENC_PACKED_HEADER_TYPE_SEQUENCE, &sets, bits)?;
        }

        let mut pic = vah::VaEncPictureParameterBufferH264 {
            coded_buf: coded,
            frame_num: slice.frame_num,
            pic_init_qp: self.params.initial_qp,
            ..Default::default()
        };
        // For a long-term picture `frame_idx` is its `LongTermFrameIdx` — the slot — and for a
        // short-term one its `frame_num`. Every picture is a reference, so the order count of
        // type 2 is twice the pictures since the IDR.
        let max_frame_num = 1 << (sps.log2_max_frame_num_minus4 + 4);
        let entry = |surface: VaSurfaceId, slot: u8, poc: i32| {
            let (frame_idx, order, flags) = if slice.max_slots > 1 {
                let flags = pf_vaapi::va::VA_PICTURE_H264_LONG_TERM_REFERENCE;
                (u32::from(slot), 0, flags)
            } else {
                let flags = pf_vaapi::va::VA_PICTURE_H264_SHORT_TERM_REFERENCE;
                (poc as u32 % max_frame_num, 2 * poc, flags)
            };
            pf_vaapi::va::VaPictureH264 {
                picture_id: surface,
                frame_idx,
                flags,
                top_field_order_cnt: order,
                bottom_field_order_cnt: order,
                va_reserved: [0; 4],
            }
        };
        pic.curr_pic = entry(recon, slice.slot, poc);
        pic.pic_fields = va_pic_fields(pps, is_idr);
        // The whole DPB, trusted or not: the driver's eviction must match the
        // decoder's, and a distrusted slot is still a picture the decoder holds.
        let mut reference_list_entry = None;
        if !is_idr {
            let live = self
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| s.map(|s| (i as u8, s.surface, s.poc)));
            for (n, (slot, surface, poc)) in live.enumerate() {
                pic.reference_frames[n] = entry(surface, slot, poc);
                if Some(slot) == slice.reference_slot {
                    reference_list_entry = Some(pic.reference_frames[n]);
                }
            }
        }
        self.render(owned, vah::VA_ENC_PICTURE_PARAMETER_BUFFER_TYPE, &pic)?;

        let mut va_slice = vah::VaEncSliceParameterBufferH264 {
            slice_type: if is_idr { 2 } else { 0 },
            idr_pic_id: slice.idr_pic_id,
            num_ref_idx_active_override_flag: u8::from(!is_idr),
            ..Default::default()
        };
        if let Some(entry) = reference_list_entry {
            va_slice.ref_pic_list_0[0] = entry;
        } else if !is_idr {
            bail!("reference slot {:?} is not held", slice.reference_slot);
        }
        for span in &self.slices {
            va_slice.macroblock_address = span.first;
            va_slice.num_macroblocks = span.count;
            self.render(owned, vah::VA_ENC_SLICE_PARAMETER_BUFFER_TYPE, &va_slice)?;
            // After the first slice: iHD parses buffers in order and its picture parser zeroes
            // the picture parameters a rolling refresh writes into; Mesa stores it whenever it
            // arrives.
            if span.first == 0 {
                self.render_stripe(owned, stripe)?;
            }
            // Neither driver writes a slice header of its own: iHD copies each one, radeonsi
            // templates every slice's from the first.
            let (header, bits) = packed_slice_header(sps, pps, slice, span.first);
            self.render_packed(owned, vah::VA_ENC_PACKED_HEADER_TYPE_SLICE, &header, bits)?;
        }
        Ok(())
    }

    /// The HEVC picture: sequence, rate control, the packed VPS/SPS/PPS (and HDR SEI)
    /// on an IDR, then picture, and each slice with its packed header, whose reference
    /// picture set is every held slot, closest first, the reference marked used.
    #[allow(clippy::too_many_arguments)]
    fn render_picture_hevc(
        &self,
        owned: &mut Vec<VaBufferId>,
        hevc: &HevcParams,
        recon: VaSurfaceId,
        coded: VaBufferId,
        poc: i32,
        slice: PictureSlice,
        stripe: Option<Stripe>,
    ) -> Result<()> {
        let is_idr = slice.is_idr;
        self.render_preset(owned)?;
        let seq = hevc.va_sequence();
        self.render(owned, vah::VA_ENC_SEQUENCE_PARAMETER_BUFFER_TYPE, &seq)?;
        let (rc, hrd, frame_rate) = self.params.rate_control();
        self.render_misc(owned, vah::VA_ENC_MISC_PARAMETER_TYPE_RATE_CONTROL, &rc)?;
        self.render_misc(owned, vah::VA_ENC_MISC_PARAMETER_TYPE_HRD, &hrd)?;
        self.render_misc(
            owned,
            vah::VA_ENC_MISC_PARAMETER_TYPE_FRAME_RATE,
            &frame_rate,
        )?;

        if is_idr {
            let mut sets = hevc.vps();
            sets.extend(hevc.sps());
            sets.extend(hevc.pps());
            if let Some(hdr) = &self.hdr {
                sets.extend(hevc.hdr_sei(hdr));
            }
            let bits = (sets.len() * 8) as u32;
            self.render_packed(owned, vah::VA_ENC_PACKED_HEADER_TYPE_SEQUENCE, &sets, bits)?;
        }

        // The DPB the decoder keeps, closest first; `encode_with` has dropped every
        // distrusted slot except a wave's reference.
        let mut kept: Vec<(u8, VaSurfaceId, i32)> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.map(|s| (i as u8, s.surface, s.poc)))
            .collect();
        kept.sort_by_key(|&(_, _, p)| std::cmp::Reverse(p));
        if is_idr {
            kept.clear();
        }
        let entry = |surface: VaSurfaceId, poc: i32, used: bool| vahevc::VaPictureHEVC {
            picture_id: surface,
            pic_order_cnt: poc,
            flags: if used {
                vahevc::VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE
            } else {
                0
            },
            va_reserved: [0; 4],
        };
        let mut pic = vahevc::VaEncPictureParameterBufferHEVC {
            decoded_curr_pic: entry(recon, poc, false),
            coded_buf: coded,
            pic_init_qp: self.params.initial_qp,
            diff_cu_qp_delta_depth: hevc.diff_cu_qp_delta_depth(),
            nal_unit_type: if is_idr {
                vahevc::NAL_IDR_W_RADL
            } else {
                vahevc::NAL_TRAIL_R
            },
            pic_fields: vahevc::pic_fields(is_idr, &hevc.features),
            ..Default::default()
        };
        let mut rps = Vec::with_capacity(kept.len());
        let mut reference_entry = None;
        for (n, &(slot, surface, kept_poc)) in kept.iter().enumerate() {
            let used = Some(slot) == slice.reference_slot;
            pic.reference_frames[n] = entry(surface, kept_poc, used);
            if used {
                reference_entry = Some(pic.reference_frames[n]);
            }
            rps.push((kept_poc, used));
        }
        pic.collocated_ref_pic_index = collocated_index(&rps, hevc.features.temporal_mvp);
        self.render(owned, vah::VA_ENC_PICTURE_PARAMETER_BUFFER_TYPE, &pic)?;

        let b_slice = !is_idr && hevc.features.gpb;
        let mut va_slice = vahevc::VaEncSliceParameterBufferHEVC {
            slice_type: if is_idr {
                2
            } else if b_slice {
                0
            } else {
                1
            },
            ..Default::default()
        };
        if let Some(entry) = reference_entry {
            va_slice.ref_pic_list0[0] = entry;
            if b_slice {
                va_slice.ref_pic_list1[0] = entry;
            }
        } else if !is_idr {
            bail!("reference slot {:?} is not held", slice.reference_slot);
        }
        let header = HevcSlice {
            is_idr,
            poc,
            rps: &rps,
        };
        for (k, span) in self.slices.iter().enumerate() {
            va_slice.slice_segment_address = span.first;
            va_slice.num_ctu_in_slice = span.count;
            let last = k + 1 == self.slices.len();
            va_slice.slice_fields = vahevc::slice_fields(is_idr, last, &hevc.features);
            self.render(owned, vah::VA_ENC_SLICE_PARAMETER_BUFFER_TYPE, &va_slice)?;
            // After the first slice: iHD parses buffers in order and its picture parser zeroes
            // the picture parameters a rolling refresh writes into; Mesa stores it whenever it
            // arrives.
            if k == 0 {
                self.render_stripe(owned, stripe)?;
            }
            let packed = hevc.slice_header(header, span.first);
            let bits = (packed.len() * 8) as u32;
            self.render_packed(owned, vah::VA_ENC_PACKED_HEADER_TYPE_SLICE, &packed, bits)?;
        }
        Ok(())
    }

    /// The wave's intra stripe for this picture, when it carries one. Both drivers
    /// constrain the clean rows' prediction to clean rows themselves.
    fn render_stripe(&self, owned: &mut Vec<VaBufferId>, stripe: Option<Stripe>) -> Result<()> {
        let Some(stripe) = stripe.filter(|s| s.rows > 0) else {
            return Ok(());
        };
        let rir = vah::VaEncMiscParameterRir {
            rir_flags: vah::VA_RIR_ROW,
            intra_insertion_location: stripe.first_row,
            intra_insert_size: stripe.rows,
            ..Default::default()
        };
        self.render_misc(owned, vah::VA_ENC_MISC_PARAMETER_TYPE_RIR, &rir)
    }

    /// The session's preset, if it asks for one. Ahead of the sequence, which takes the
    /// preset as it is parsed.
    fn render_preset(&self, owned: &mut Vec<VaBufferId>) -> Result<()> {
        let Some(quality_level) = self.quality_level else {
            return Ok(());
        };
        let preset = vah::VaEncMiscParameterQualityLevel {
            quality_level,
            ..Default::default()
        };
        self.render_misc(
            owned,
            vah::VA_ENC_MISC_PARAMETER_TYPE_QUALITY_LEVEL,
            &preset,
        )
    }

    /// A misc buffer is a four-byte type tag with the payload inline after it, in
    /// one allocation.
    fn render_misc<T: Copy>(
        &self,
        owned: &mut Vec<VaBufferId>,
        kind: u32,
        value: &T,
    ) -> Result<()> {
        let mut bytes = Vec::with_capacity(4 + std::mem::size_of::<T>());
        bytes.extend_from_slice(&kind.to_ne_bytes());
        // SAFETY: every `T` here is a `repr(C)` struct without implicit padding (the
        // RIR struct pads itself), so all `size_of::<T>()` bytes are initialised.
        bytes.extend_from_slice(unsafe {
            std::slice::from_raw_parts((value as *const T).cast::<u8>(), std::mem::size_of::<T>())
        });
        let buf = self.create(
            vah::VA_ENC_MISC_PARAMETER_BUFFER_TYPE,
            bytes.len() as u32,
            bytes.as_ptr().cast::<c_void>(),
        )?;
        owned.push(buf);
        Ok(())
    }

    /// One `vaCreateBuffer` for a plain parameter struct; [`Self::render_ids`] renders
    /// the batch.
    fn render<T>(&self, owned: &mut Vec<VaBufferId>, kind: u32, value: &T) -> Result<()> {
        let buf = self.create(
            kind,
            std::mem::size_of::<T>() as u32,
            (value as *const T).cast::<c_void>(),
        )?;
        owned.push(buf);
        Ok(())
    }

    /// A packed header is a descriptor and its bytes, and the two must reach the
    /// driver in **one** `vaRenderPicture` call. Rendered as separate calls they are
    /// silently dropped: the picture still encodes, the driver still reports success,
    /// and the header simply is not in the stream.
    ///
    /// `bit_length` is exact, not `bytes.len() * 8`: a slice header ends mid-byte
    /// and the driver writes slice data from the very next bit.
    ///
    /// The bytes carry their emulation prevention, except a slice header too long for the
    /// driver to take escaped ([`unescaped_long_header`]).
    fn render_packed(
        &self,
        owned: &mut Vec<VaBufferId>,
        kind: u32,
        bytes: &[u8],
        bit_length: u32,
    ) -> Result<()> {
        let raw = (kind == vah::VA_ENC_PACKED_HEADER_TYPE_SLICE)
            .then(|| unescaped_long_header(bytes, bit_length))
            .flatten();
        let desc = vah::VaEncPackedHeaderParameterBuffer {
            kind,
            bit_length: raw.as_ref().map_or(bit_length, |(_, bits)| *bits),
            has_emulation_bytes: u8::from(raw.is_none()),
            va_reserved: [0; 4],
        };
        let bytes = raw.as_ref().map_or(bytes, |(raw, _)| raw);
        let desc_buf = self.create(
            vah::VA_ENC_PACKED_HEADER_PARAMETER_BUFFER_TYPE,
            std::mem::size_of_val(&desc) as u32,
            (&raw const desc).cast::<c_void>(),
        )?;
        owned.push(desc_buf);
        let data_buf = self.create(
            vah::VA_ENC_PACKED_HEADER_DATA_BUFFER_TYPE,
            bytes.len() as u32,
            bytes.as_ptr().cast::<c_void>(),
        )?;
        owned.push(data_buf);
        Ok(())
    }

    /// One `vaCreateBuffer`, returning the id. The caller owns it.
    fn create(&self, kind: u32, size: u32, data: *const c_void) -> Result<VaBufferId> {
        let mut buf = VA_INVALID_ID;
        // SAFETY: `data` points at `size` bytes libva copies out before returning,
        // or is null for an output buffer; `buf` is a local written through.
        let status = unsafe {
            (self.display.va.create_buffer)(
                self.display.display,
                self.context,
                kind,
                size,
                1,
                data.cast_mut(),
                &mut buf,
            )
        };
        self.display
            .va
            .check("vaCreateBuffer", status)
            .with_context(|| format!("buffer type {kind}"))?;
        Ok(buf)
    }

    fn render_ids(&self, ids: &mut [VaBufferId]) -> Result<()> {
        // SAFETY: `ids` is a live array of exactly `ids.len()` buffer ids created on
        // this context; `vaRenderPicture` reads them and does not retain the array.
        let status = unsafe {
            (self.display.va.render_picture)(
                self.display.display,
                self.context,
                ids.as_mut_ptr(),
                ids.len() as c_int,
            )
        };
        self.display.va.check("vaRenderPicture", status)
    }

    /// Copy the picture out of `coded`, into a buffer from [`Self::set_au_buffers`].
    fn read_coded(&self, coded: VaBufferId) -> Result<Vec<u8>> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `coded` is live on this display and `ptr` is written through.
        let status = unsafe { (self.display.va.map_buffer)(self.display.display, coded, &mut ptr) };
        self.display.va.check("vaMapBuffer(coded)", status)?;
        if ptr.is_null() {
            bail!("vaMapBuffer(coded) returned success with a null pointer");
        }

        let collected = (|| -> Result<Vec<u8>> {
            let mut out = (self.au_buffer)();
            out.clear();
            let mut seg = ptr.cast::<vah::VaCodedBufferSegment>();
            while !seg.is_null() {
                // SAFETY: libva guarantees the mapped coded buffer begins with a
                // `VACodedBufferSegment` and that `next` is either null or another.
                let s = unsafe { *seg };
                if s.buf.is_null() {
                    bail!("coded segment has no data pointer");
                }
                if self.debug_segments {
                    eprintln!(
                        "  segment: size={} bit_offset={} status={:#x}",
                        s.size, s.bit_offset, s.status
                    );
                }
                // SAFETY: `s.buf` points at `s.size` bytes inside the mapping the
                // driver just filled, valid until `vaUnmapBuffer`.
                let bytes =
                    unsafe { std::slice::from_raw_parts(s.buf.cast::<u8>(), s.size as usize) };
                out.extend_from_slice(bytes);
                seg = s.next.cast::<vah::VaCodedBufferSegment>();
            }
            if out.is_empty() {
                bail!("the encoder produced no bytes");
            }
            Ok(out)
        })();

        // SAFETY: the buffer that was mapped, unmapped once, on every path.
        let unmap = unsafe { (self.display.va.unmap_buffer)(self.display.display, coded) };
        let out = collected?;
        self.display.va.check("vaUnmapBuffer(coded)", unmap)?;
        Ok(out)
    }
}

impl Drop for Encoder {
    /// libva's teardown order: buffers, then context, then surfaces, then config.
    /// Pending output is synchronized before the coded buffers are destroyed —
    /// the driver may still be writing one — and each pending direct import goes
    /// with its picture. A GPU that let one wait run out is not waited for again.
    /// The display is dropped last, by its own `Drop`.
    fn drop(&mut self) {
        if let Some(vpp) = self.vpp.take() {
            vpp.destroy(&self.display);
        }
        self.clear_direct();
        if let Some((staging, _)) = self.staging.take() {
            self.display.destroy_surface(staging);
        }
        let mut answers = true;
        while let Some(pending) = self.pending.pop_front() {
            // Best effort: teardown has no error path, but output storage stays live until this
            // exact picture has been given a completion opportunity.
            answers = answers && self.pending_complete(&pending, true).is_ok();
            if let Some(direct) = pending.direct {
                self.display.destroy_surface(direct);
            }
        }
        // SAFETY: every id was created on this display and is destroyed once.
        unsafe {
            for &coded in &self.coded {
                (self.display.va.destroy_buffer)(self.display.display, coded);
            }
            (self.display.va.destroy_context)(self.display.display, self.context);
            (self.display.va.destroy_surfaces)(
                self.display.display,
                self.input.as_mut_ptr(),
                self.input.len() as c_int,
            );
            (self.display.va.destroy_surfaces)(
                self.display.display,
                self.recon.as_mut_ptr(),
                self.recon.len() as c_int,
            );
            (self.display.va.destroy_config)(self.display.display, self.config);
        }
    }
}

/// The surfaces of a session still opening: destroyed on drop, the session's own after `keep`.
struct NewSurfaces<'d> {
    display: &'d Display,
    ids: Vec<VaSurfaceId>,
}

impl NewSurfaces<'_> {
    fn keep(mut self) -> Vec<VaSurfaceId> {
        std::mem::take(&mut self.ids)
    }
}

impl Drop for NewSurfaces<'_> {
    fn drop(&mut self) {
        for &id in &self.ids {
            self.display.destroy_surface(id);
        }
    }
}

/// What a driver offers a session of one codec and depth: the choices an open makes before it
/// creates anything.
struct Offer {
    profile: c_int,
    rt_format: u32,
    entrypoint: c_int,
    vendor: Option<u32>,
    vdenc: bool,
    rate_control: u32,
    packed: u32,
    /// The driver's answers, in the order [`offer`] asks.
    probe: [VaConfigAttrib; 10],
}

/// Whether a session for `codec` opens on `display`, or why the driver can't serve one. It asks
/// what [`Encoder::new`] asks, so an advertised codec is one the open takes.
pub fn can_encode(display: &Display, codec: CodecParams) -> Result<()> {
    offer(display, codec).map(|_| ())
}

/// Settle the entrypoint, the rate control and the packed headers of a session for `codec`, or
/// say what the driver lacks. The one source for an open and for [`can_encode`].
fn offer(display: &Display, codec: CodecParams) -> Result<Offer> {
    let (profile, rt_format) = match codec {
        CodecParams::H264 => (VA_PROFILE_H264_HIGH, VA_RT_FORMAT_YUV420),
        CodecParams::Hevc { ten_bit: false, .. } => {
            (vahevc::VA_PROFILE_HEVC_MAIN, VA_RT_FORMAT_YUV420)
        }
        CodecParams::Hevc { ten_bit: true, .. } => {
            (vahevc::VA_PROFILE_HEVC_MAIN10, VA_RT_FORMAT_YUV420_10)
        }
    };
    let entrypoints = display.entrypoints(profile)?;
    let lp_rate_controls = || {
        let allowed = std::env::var("PUNKTFUNK_VAAPI_LOW_POWER").map_or(true, |v| v != "0");
        let lp = vah::VA_ENTRYPOINT_ENC_SLICE_LP;
        let mut rc = [attribute(VA_CONFIG_ATTRIB_RATE_CONTROL)];
        allowed
            && display.config_attributes(profile, lp, &mut rc).is_ok()
            && rc[0].value & vah::VA_RC_CBR != 0
    };
    let Some(entrypoint) = pick_entrypoint(&entrypoints, lp_rate_controls) else {
        bail!("no rate-controlled encode entrypoint for profile {profile} ({entrypoints:?})");
    };

    // Ask the driver what it supports before telling it what we want. `vaCreateConfig` drops an
    // attribute it dislikes and returns success, and without the packed-header attribute every
    // header the session supplies is discarded while the encode still reports fine.
    let mut probe = [
        VA_CONFIG_ATTRIB_RT_FORMAT,
        VA_CONFIG_ATTRIB_RATE_CONTROL,
        VA_CONFIG_ATTRIB_ENC_PACKED_HEADERS,
        vahevc::VA_CONFIG_ATTRIB_ENC_HEVC_FEATURES,
        vahevc::VA_CONFIG_ATTRIB_ENC_HEVC_BLOCK_SIZES,
        vahevc::VA_CONFIG_ATTRIB_PREDICTION_DIRECTION,
        VA_CONFIG_ATTRIB_ENC_QUALITY_RANGE,
        VA_CONFIG_ATTRIB_ENC_MAX_SLICES,
        VA_CONFIG_ATTRIB_ENC_SLICE_STRUCTURE,
        vah::VA_CONFIG_ATTRIB_ENC_INTRA_REFRESH,
    ]
    .map(attribute);
    display.config_attributes(profile, entrypoint, &mut probe)?;

    let vendor = crate::node_vendor_id(std::path::Path::new(&display.path));
    let vdenc = runs_vdenc(vendor, entrypoint, || {
        let mut refresh = [attribute(vah::VA_CONFIG_ATTRIB_ENC_INTRA_REFRESH)];
        let (profile, full) = (vahevc::VA_PROFILE_HEVC_MAIN, vah::VA_ENTRYPOINT_ENC_SLICE);
        display
            .config_attributes(profile, full, &mut refresh)
            .is_ok()
            && refreshes_rows(refresh[0].value)
    });
    let hevc = matches!(codec, CodecParams::Hevc { .. });
    let Some(rate_control) = rate_control_mode(hevc, vendor, probe[1].value) else {
        bail!("this driver offers no CBR rate control for profile {profile}");
    };
    // Both kinds are required: the session writes every header itself, and radeonsi drops the
    // packed SPS and PPS of a picture that brings no slice header.
    let supported = probe[2].value;
    let packed = supported
        & (vah::VA_ENC_PACKED_HEADER_FLAG_SEQUENCE | vah::VA_ENC_PACKED_HEADER_FLAG_SLICE);
    if packed & vah::VA_ENC_PACKED_HEADER_FLAG_SEQUENCE == 0 {
        bail!("this driver will not take a packed sequence header ({supported:#x})");
    }
    if packed & vah::VA_ENC_PACKED_HEADER_FLAG_SLICE == 0 {
        bail!("this driver will not take a packed slice header ({supported:#x})");
    }
    Ok(Offer {
        profile,
        rt_format,
        entrypoint,
        vendor,
        vdenc,
        rate_control,
        packed,
        probe,
    })
}

/// An attribute to ask a driver for.
fn attribute(kind: u32) -> VaConfigAttrib {
    VaConfigAttrib { kind, value: 0 }
}

/// The entrypoint a session opens on, from those the profile has: low power where
/// `lp_rate_controls`, else the full one, else none. VDEnc's bitrate control is HuC firmware; a
/// box without it offers CQP only there.
fn pick_entrypoint(offered: &[c_int], lp_rate_controls: impl FnOnce() -> bool) -> Option<c_int> {
    let (lp, full) = (
        vah::VA_ENTRYPOINT_ENC_SLICE_LP,
        vah::VA_ENTRYPOINT_ENC_SLICE,
    );
    if offered.contains(&lp) && lp_rate_controls() {
        Some(lp)
    } else {
        offered.contains(&full).then_some(full)
    }
}

/// `sync`, `vaSyncBuffer` with a limit, on one coded buffer: now, or within [`SYNC_LIMIT_NS`]
/// where `block`. `None` where the driver doesn't implement it. Mesa before 24.3 knows no limit
/// but none, so there a `block` waits as long as it takes.
fn sync_coded(block: bool, sync: impl FnMut(u64) -> crate::VaStatus) -> Option<crate::VaStatus> {
    let limits: &[u64] = if block {
        &[SYNC_LIMIT_NS, VA_TIMEOUT_INFINITE]
    } else {
        &[0]
    };
    let mut answers = limits.iter().copied().map(sync);
    answers.find(|&status| status != VA_STATUS_ERROR_UNIMPLEMENTED)
}

/// Whether a driver that answers `attribute` for `VAConfigAttribEncIntraRefresh` codes an intra
/// stripe of rows where it is told to. Intel's shader HEVC encoder answers columns or nothing;
/// Mesa answers "not supported" in every version that drops the stripe. The exception is AMD's
/// VCE: from Mesa 25.0 on it answers rows for H.264 and drops the stripe's position.
fn refreshes_rows(attribute: u32) -> bool {
    attribute != vahevc::VA_ATTRIB_NOT_SUPPORTED
        && attribute & vah::VA_ENC_INTRA_REFRESH_ROLLING_ROW != 0
}

/// Whether a session on `entrypoint` runs on Intel's fixed-function encoder, VDEnc. Low power
/// always leads there. From Meteor Lake on the driver has no low-power entrypoint and no shader
/// encoder, and the full one is VDEnc too. `full_hevc_refreshes_rows` tells the two full ones
/// apart: VDEnc refreshes HEVC in rows, the shader encoder never does.
fn runs_vdenc(
    vendor: Option<u32>,
    entrypoint: c_int,
    full_hevc_refreshes_rows: impl FnOnce() -> bool,
) -> bool {
    vendor == Some(PCI_VENDOR_INTEL)
        && (entrypoint == vah::VA_ENTRYPOINT_ENC_SLICE_LP || full_hevc_refreshes_rows())
}

/// The height in pixels of the row a driver counts an intra stripe in: a macroblock for H.264
/// (no `hevc_ctb`), 32 for HEVC on Intel's VDEnc whatever its CTB, and the CTB on AMD, whose
/// firmware takes the stripe in CTBs.
fn refresh_row_px(hevc_ctb: Option<u32>, vdenc: bool) -> u32 {
    match hevc_ctb {
        None => 16,
        Some(_) if vdenc => 32,
        Some(ctb) => ctb,
    }
}

/// The preset a session asks for, given the driver's `range`: the fastest, on Intel's shader
/// HEVC encoder and on H.264 in VDEnc. Shader HEVC searches motion in render-engine kernels, and
/// its fastest preset halves them at the same PSNR. H.264 in VDEnc takes a sixth to a fifth off
/// the encode for about 0.1 dB. Elsewhere a faster preset costs picture for little speed.
fn preset(hevc: bool, vdenc: bool, vendor: Option<u32>, range: u32) -> Option<u32> {
    (hevc != vdenc
        && vendor == Some(PCI_VENDOR_INTEL)
        && range != vahevc::VA_ATTRIB_NOT_SUPPORTED
        && range > 1)
        .then_some(range)
}

/// The rate control a session asks for, from what the driver `supported`: VBR peaked at the
/// target for Intel H.264, CBR everywhere else, `None` when the driver offers neither.
///
/// iHD's CBR pads every picture to the one-frame buffer whatever `disable_bit_stuffing` says,
/// and its bitrate control then starves the picture: about a tenth of the rate is picture, at a
/// quantizer near 48. Its VBR holds the same buffer with no padding. radeonsi is the other way
/// round: its VBR overshoots the buffer, and its CBR holds it.
fn rate_control_mode(hevc: bool, vendor: Option<u32>, supported: u32) -> Option<u32> {
    let vbr = !hevc && vendor == Some(PCI_VENDOR_INTEL) && supported & vah::VA_RC_VBR != 0;
    if vbr {
        Some(vah::VA_RC_VBR)
    } else {
        (supported & vah::VA_RC_CBR != 0).then_some(vah::VA_RC_CBR)
    }
}

/// Open a display and an encoder on it, for callers with no display of their own.
pub fn open(params: SessionParams, codec: CodecParams) -> Result<Encoder> {
    let va = crate::Libva::load().context("libva")?;
    let display = Display::open(va).context("no VAAPI display")?;
    Encoder::new(display, params, codec).map_err(|e| anyhow!("{e:#}"))
}

/// The slot a plain P-frame predicts from, and whether its picture is trusted: the newest
/// trusted, fully refreshed slot, else the newest of any kind, which the client may not
/// hold. `None` with no picture held.
fn chain_reference(slots: &[Option<Slot>]) -> Option<(usize, bool)> {
    let newest = |trusted: bool| {
        slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                s.filter(|s| !trusted || (s.trusted && !s.dirty))
                    .map(|s| (i, s.wire))
            })
            .max_by_key(|&(_, wire)| wire)
            .map(|(slot, _)| (slot, trusted))
    };
    newest(true).or_else(|| newest(false))
}

/// Where the picture that lends its motion vectors sits in the driver's reference array, given
/// the reference picture set in the same order. The slice names one picture, so it is the one
/// marked used: iHD refuses an index that names a picture the slice does not use. 0xff, the
/// API's "none", on an IDR or without temporal motion vector prediction.
fn collocated_index(rps: &[(i32, bool)], temporal_mvp: bool) -> u8 {
    rps.iter()
        .position(|&(_, used)| used && temporal_mvp)
        .map_or(0xff, |n| n as u8)
}

/// The slot the next P-frame's picture replaces, given the wire each slot holds. Round robin
/// from `wire`, taking the first slot of the cheapest class: empty or unkept, then the
/// candidate, then the pin, then `reference`. A ring under four slots cannot hold the
/// reference, both kept pictures and a free slot, so the candidate gives way, then the pin.
/// The reference goes only in a ring of one, where the new picture's long-term marking
/// retires it. Total for any slot count.
fn pick_slot(
    held: impl ExactSizeIterator<Item = Option<i64>>,
    kept: [Option<i64>; 2],
    reference: Option<usize>,
    wire: i64,
) -> usize {
    let n = held.len().max(1);
    let start = wire as usize % n;
    let [pin, candidate] = kept;
    let is = |w: Option<i64>, kept: Option<i64>| w.is_some() && w == kept;
    held.enumerate()
        .min_by_key(|&(s, w)| {
            let class = if Some(s) == reference {
                3
            } else if is(w, pin) {
                2
            } else {
                u8::from(is(w, candidate))
            };
            (class, (s + n - start) % n)
        })
        .map_or(0, |(s, _)| s)
}

/// A dmabuf already in the session's format and size needs no VPP pass. A picture that is
/// `changed` still needs one: the encoder reads the whole surface, so a crop (a mirrored head)
/// and a pointer happen in the pass.
fn direct_ingest(
    rt_format: u32,
    source: (u32, u32),
    session: (u32, u32),
    ten_bit: bool,
    changed: bool,
) -> bool {
    let session_rt = if ten_bit {
        VA_RT_FORMAT_YUV420_10
    } else {
        VA_RT_FORMAT_YUV420
    };
    rt_format == session_rt && source == session && !changed
}

#[cfg(test)]
mod direct_ingest_tests {
    use super::*;

    /// A driver that refuses the pointer's layer keeps the picture: the pass runs again without,
    /// and the session says so. A surface id nobody made is that refusal.
    #[test]
    #[ignore = "needs a VAAPI encode device"]
    fn a_failed_pointer_keeps_the_picture() {
        let params = SessionParams {
            width: 640,
            height: 480,
            fps_num: 60,
            fps_den: 1,
            bitrate_bps: 10_000_000,
            slots: 2,
            max_num_reorder_frames: 0,
            initial_qp: 26,
            vbv_frames: 1.0,
            full_range: true,
            slices: 1,
        };
        let mut enc = open(params, CodecParams::H264).expect("a session");
        let picture = vec![96; 640 * 480 * 4];
        let fourcc = pf_vaapi::vpp::VA_FOURCC_BGRA;
        enc.submit_packed(&picture, fourcc, 640, 480, 640 * 4)
            .expect("a picture without a pointer");
        assert!(!enc.pointer_failed());
        enc.vpp_mut().lose_pointer_surface();
        enc.place_pointer(Some((10, 10)));
        enc.submit_packed(&picture, fourcc, 640, 480, 640 * 4)
            .expect("the picture goes on without its pointer");
        assert!(enc.pointer_failed());
        enc.encode(true).expect("the picture encodes");
    }

    /// A low-power entrypoint without rate control serves no session: alone it is no encoder,
    /// beside a full one the session opens there.
    #[test]
    fn an_entrypoint_without_rate_control_is_not_an_encoder() {
        let (lp, full, decode) = (
            vah::VA_ENTRYPOINT_ENC_SLICE_LP,
            vah::VA_ENTRYPOINT_ENC_SLICE,
            1,
        );
        assert_eq!(pick_entrypoint(&[decode, lp], || false), None);
        assert_eq!(pick_entrypoint(&[decode, lp, full], || false), Some(full));
        assert_eq!(pick_entrypoint(&[decode, full, lp], || true), Some(lp));
        assert_eq!(pick_entrypoint(&[decode, full], || true), Some(full));
        assert_eq!(pick_entrypoint(&[decode], || true), None);
    }

    /// Columns alone, no rolling refresh and an unknown attribute are each no row refresh.
    #[test]
    fn only_a_reported_row_refresh_is_one() {
        let (column, row, p_frame) = (0x1, 0x2, 0x10000);
        assert!(refreshes_rows(column | row));
        assert!(refreshes_rows(column | row | p_frame));
        assert!(!refreshes_rows(column));
        assert!(!refreshes_rows(0));
        assert!(!refreshes_rows(vahevc::VA_ATTRIB_NOT_SUPPORTED));
    }

    /// Low power is VDEnc on every Intel part. The full entrypoint is VDEnc only where it
    /// refreshes HEVC in rows, and then the stripe counts 32-px rows under a 64-px CTB.
    #[test]
    fn a_full_entrypoint_on_vdenc_counts_its_rows() {
        let (full, lp) = (
            vah::VA_ENTRYPOINT_ENC_SLICE,
            vah::VA_ENTRYPOINT_ENC_SLICE_LP,
        );
        let intel = Some(PCI_VENDOR_INTEL);
        assert!(runs_vdenc(intel, lp, || false));
        assert!(runs_vdenc(intel, full, || true));
        assert!(!runs_vdenc(intel, full, || false));
        assert!(!runs_vdenc(Some(0x1002), full, || true));
        assert!(!runs_vdenc(None, full, || true));

        assert_eq!(1080u32.div_ceil(refresh_row_px(Some(64), true)), 34);
        assert_eq!(1080u32.div_ceil(refresh_row_px(Some(64), false)), 17);
        assert_eq!(1080u32.div_ceil(refresh_row_px(None, true)), 68);
        assert_eq!(1080u32.div_ceil(refresh_row_px(None, false)), 68);
    }

    #[test]
    fn only_intels_shader_hevc_and_vdenc_h264_run_the_fastest_preset() {
        let (vdenc, shader) = (true, false);
        let intel = Some(PCI_VENDOR_INTEL);
        assert_eq!(preset(true, shader, intel, 7), Some(7));
        assert_eq!(preset(false, vdenc, intel, 7), Some(7));
        assert_eq!(preset(true, vdenc, intel, 7), None);
        assert_eq!(preset(false, shader, intel, 7), None);
        assert_eq!(preset(true, false, Some(0x1002), 7), None);
        assert_eq!(preset(true, false, None, 7), None);
        let unknown = vahevc::VA_ATTRIB_NOT_SUPPORTED;
        assert_eq!(preset(true, shader, intel, unknown), None);
        assert_eq!(preset(false, vdenc, intel, 1), None);
    }

    #[test]
    fn only_intel_h264_runs_vbr() {
        let (cbr, vbr, both) = (
            vah::VA_RC_CBR,
            vah::VA_RC_VBR,
            vah::VA_RC_CBR | vah::VA_RC_VBR,
        );
        let (intel, amd) = (Some(PCI_VENDOR_INTEL), Some(0x1002));
        assert_eq!(rate_control_mode(false, intel, both), Some(vbr));
        assert_eq!(rate_control_mode(false, intel, vbr), Some(vbr));
        assert_eq!(rate_control_mode(false, intel, cbr), Some(cbr));
        assert_eq!(rate_control_mode(true, intel, both), Some(cbr));
        assert_eq!(rate_control_mode(false, amd, both), Some(cbr));
        assert_eq!(rate_control_mode(false, None, both), Some(cbr));
        assert_eq!(rate_control_mode(false, amd, vbr), None);
    }

    #[test]
    fn only_a_matching_yuv_source_skips_the_vpp_pass() {
        let s = (1920, 1080);
        assert!(direct_ingest(VA_RT_FORMAT_YUV420, s, s, false, false));
        assert!(direct_ingest(VA_RT_FORMAT_YUV420_10, s, s, true, false));
        // Depth, size, RGB and a crop each keep the conversion.
        assert!(!direct_ingest(VA_RT_FORMAT_YUV420, s, s, true, false));
        assert!(!direct_ingest(
            VA_RT_FORMAT_YUV420,
            (3840, 2160),
            s,
            false,
            false
        ));
        assert!(!direct_ingest(VA_RT_FORMAT_RGB32, s, s, false, false));
        assert!(!direct_ingest(VA_RT_FORMAT_YUV420, s, s, false, true));
    }
}

#[cfg(test)]
mod pick_slot_tests {
    use super::*;

    #[test]
    fn the_motion_vectors_come_from_the_picture_the_slice_uses() {
        let rps = [(9, false), (8, false), (7, true), (4, false)];
        assert_eq!(collocated_index(&rps, true), 2);
        assert_eq!(collocated_index(&[(9, true), (8, false)], true), 0);
        assert_eq!(collocated_index(&rps, false), 0xff);
        assert_eq!(collocated_index(&[], true), 0xff, "an IDR");
    }

    fn pick(
        held: &[Option<i64>],
        kept: [Option<i64>; 2],
        reference: Option<usize>,
        wire: i64,
    ) -> usize {
        pick_slot(held.iter().copied(), kept, reference, wire)
    }

    /// A plain P-frame takes the newest trusted, fully refreshed slot. With none the chain
    /// goes on from the newest picture of any kind, untrusted, and no IDR comes unasked.
    #[test]
    fn the_chain_goes_on_untrusted_when_no_slot_is_trusted() {
        let slot = |wire, trusted, dirty| {
            Some(Slot {
                surface: 0,
                wire,
                poc: 0,
                trusted,
                dirty,
            })
        };
        assert_eq!(chain_reference(&[None, None]), None);
        let ring = [
            slot(5, true, false),
            slot(7, false, false),
            slot(6, true, true),
        ];
        assert_eq!(chain_reference(&ring), Some((0, true)));
        let ring = [slot(5, false, false), None, slot(6, true, true)];
        assert_eq!(chain_reference(&ring), Some((2, false)));
    }

    /// A ring of three slots, no acks: wire 0 is the candidate, rotates to the
    /// pin at wire 8, and wire 10 finds the reference, the pin and the candidate in all three.
    #[test]
    fn three_slots_give_up_the_candidate_and_keep_the_pin() {
        let mut ring = vec![Some(0), None, None];
        for wire in 1..=10 {
            let kept = if wire <= 8 {
                [None, Some(0)]
            } else {
                [Some(0), Some(8)]
            };
            let newest = ring
                .iter()
                .enumerate()
                .max_by_key(|&(_, w)| *w)
                .map(|(s, _)| s);
            let slot = pick(&ring, kept, newest, wire);
            assert_ne!(Some(slot), newest, "wire {wire} replaced its reference");
            ring[slot] = Some(wire);
            if wire == 9 {
                assert_eq!(ring, [Some(0), Some(9), Some(8)]);
            }
        }
        // Wire 10 took the candidate's slot; the pin stayed.
        assert_eq!(ring, [Some(0), Some(9), Some(10)]);
    }

    #[test]
    fn two_slots_always_replace_the_one_that_is_not_the_reference() {
        let ring = [Some(5), Some(6)];
        // Both kept: the pin gives way when it is the only slot left.
        assert_eq!(pick(&ring, [Some(5), Some(6)], Some(1), 7), 0);
        assert_eq!(pick(&ring, [Some(6), Some(5)], Some(0), 7), 1);
        // The candidate goes before the pin.
        assert_eq!(
            pick(&[Some(5), Some(6), Some(7)], [Some(5), Some(6)], Some(2), 8),
            1
        );
    }

    #[test]
    fn one_slot_replaces_its_reference_rather_than_panic() {
        assert_eq!(pick(&[Some(3)], [Some(3), None], Some(0), 4), 0);
    }

    #[test]
    fn a_free_slot_wins_and_the_reference_is_a_last_resort() {
        const WIRES: usize = 5; // empty, or wire 0..=3
        let wire_of = |d: usize| d.checked_sub(1).map(|w| w as i64);
        for n in 1..=4usize {
            for code in 0..WIRES.pow(n as u32) {
                let ring: Vec<Option<i64>> = (0..n)
                    .map(|s| wire_of(code / WIRES.pow(s as u32) % WIRES))
                    .collect();
                for pin in (0..WIRES).map(wire_of) {
                    for candidate in (0..WIRES).map(wire_of) {
                        let kept = [pin, candidate];
                        for reference in std::iter::once(None).chain((0..n).map(Some)) {
                            for wire in 0..n as i64 {
                                let slot = pick(&ring, kept, reference, wire);
                                assert!(slot < n);
                                if n > 1 {
                                    assert_ne!(Some(slot), reference);
                                }
                                let free = |s: usize| {
                                    Some(s) != reference
                                        && !ring[s].is_some_and(|w| kept.contains(&Some(w)))
                                };
                                if (0..n).any(free) {
                                    assert!(
                                        free(slot),
                                        "{ring:?} {kept:?} {reference:?} -> {slot}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod sync_gate_tests {
    use super::*;

    /// A GPU that never finishes answers a blocking wait with the timeout, after the limit
    /// alone. Mesa before 24.3 refuses every limit but none, and is then asked without one.
    #[test]
    fn a_blocking_wait_has_a_limit() {
        let mut asked = Vec::new();
        let hung = |limit| {
            asked.push(limit);
            VA_STATUS_ERROR_TIMEDOUT
        };
        assert_eq!(sync_coded(true, hung), Some(VA_STATUS_ERROR_TIMEDOUT));
        assert_eq!(asked, [SYNC_LIMIT_NS]);

        let old_mesa = |limit| match limit {
            0 => VA_STATUS_ERROR_TIMEDOUT,
            VA_TIMEOUT_INFINITE => crate::VA_STATUS_SUCCESS,
            _ => VA_STATUS_ERROR_UNIMPLEMENTED,
        };
        assert_eq!(sync_coded(true, old_mesa), Some(crate::VA_STATUS_SUCCESS));
        assert_eq!(sync_coded(false, old_mesa), Some(VA_STATUS_ERROR_TIMEDOUT));
        assert_eq!(sync_coded(true, |_| VA_STATUS_ERROR_UNIMPLEMENTED), None);
        assert_eq!(sync_coded(false, |_| VA_STATUS_ERROR_UNIMPLEMENTED), None);
    }

    #[test]
    fn concurrent_sync_buffer_gate_allows_mesa_25_and_ihd_only() {
        for (vendor, want) in [
            (
                "Mesa Gallium driver 26.3.2 for AMD Radeon RX 580 Series (radeonsi)",
                true,
            ),
            ("Mesa Gallium driver 25.0.0-devel for AMD Radeon", true),
            ("Mesa Gallium driver 24.3.4 for AMD Radeon", false),
            ("Mesa Gallium driver 24.2.0 for AMD Radeon", false),
            ("Mesa Gallium driver unknown", false),
            (
                "Intel iHD driver for Intel(R) Gen Graphics - 24.3.4 ()",
                true,
            ),
            ("Intel i965 driver for Intel(R) Gen Graphics", false),
            ("", false),
        ] {
            assert_eq!(
                vendor_supports_concurrent_sync_buffer(vendor),
                want,
                "{vendor:?}"
            );
        }
    }

    #[test]
    fn only_mesa_before_24_3_can_not_answer_a_probe() {
        for (vendor, want) in [
            (
                "Mesa Gallium driver 23.2.1-1ubuntu3.1 for AMD Radeon",
                false,
            ),
            ("Mesa Gallium driver 24.2.8 for AMD Radeon", false),
            ("Mesa Gallium driver 24.3.0 for AMD Radeon", true),
            ("Mesa Gallium driver 26.1.0-devel for AMD Radeon", true),
            ("Mesa Gallium driver unknown", true),
            (
                "Intel iHD driver for Intel(R) Gen Graphics - 24.1.0 ()",
                true,
            ),
            ("", true),
        ] {
            assert_eq!(vendor_answers_a_probe(vendor), want, "{vendor:?}");
        }
    }
}

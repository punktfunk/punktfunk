//! Backend resolution: which encoder a session opens and what it can encode. The host calls
//! [`resolve`] once per entry and asks the [`Resolved`] it returns; [`crate::open_video`] opens
//! the backend that value names, so the open and the advertisement read the same answer.
//! `linux.rs`, `windows.rs` and `macos.rs` answer per OS; any other target answers from the stub
//! arm below. The rules: `docs/adr/0002-encode-backend-resolution.md`.

use crate::*;
use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::time::{Duration, Instant};

// One module per OS, each answering the same `pub(crate)` questions; Linux's free public
// functions re-export from here.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

pub(crate) use imp::open;
#[cfg(target_os = "linux")]
pub use imp::{anv_video_encode_flag, open_software_h264};

/// No GPU encode backend on this target: nothing is probed and nothing opens.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod imp {
    use super::*;
    use crate::env_knobs::Knobs;

    /// Nothing to probe here.
    #[derive(Debug, Default)]
    pub(crate) struct Probes;

    pub(crate) fn open(
        _: &Resolved,
        _: &OpenParams,
        _: &Knobs,
    ) -> Result<(Box<dyn Encoder>, &'static str)> {
        anyhow::bail!("video encode requires Linux or Windows")
    }

    /// The unprobed advertisement: H.264 for a software pin, else HEVC.
    pub(crate) fn wire_caps(r: &Resolved) -> u8 {
        if is_software(&r.inputs.pref) {
            punktfunk_core::quic::CODEC_H264
        } else {
            punktfunk_core::quic::CODEC_HEVC
        }
    }

    pub(crate) fn advertised(_: &Resolved) -> Option<CodecSupport> {
        None
    }

    pub(crate) fn hevc_444(_: &Resolved) -> Option<bool> {
        Some(false)
    }

    pub(crate) fn ten_bit(_: &Resolved, _codec: Codec) -> Option<bool> {
        Some(false)
    }

    pub(crate) fn sdr10(_: &Resolved, _codec: Codec) -> bool {
        false
    }

    pub(crate) fn anchors_a_loss(_: &Resolved, _codec: Codec) -> bool {
        false
    }

    pub(crate) fn rgb_full_range(_: &Resolved, _codec: Codec) -> RgbFullRange {
        RgbFullRange::BOTH
    }

    pub(crate) fn vcn_firmware(_: &Resolved) -> Option<VcnFirmware> {
        None
    }

    /// No resolver: only a software pin is a CPU path.
    pub(crate) fn is_gpu(r: &Resolved) -> bool {
        !is_software(&r.inputs.pref)
    }

    pub(crate) fn ingests_rgb_444(_: &Resolved) -> bool {
        false
    }

    fn is_software(pref: &str) -> bool {
        matches!(pref, "software" | "sw" | "openh264")
    }
}

/// The colours a backend's own RGB→YUV conversion writes at full range when asked to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RgbFullRange {
    pub sdr: bool,
    pub hdr: bool,
}

impl RgbFullRange {
    pub const BOTH: Self = RgbFullRange {
        sdr: true,
        hdr: true,
    };

    /// The answer for a session at `hdr`.
    pub fn at(self, hdr: bool) -> bool {
        if hdr {
            self.hdr
        } else {
            self.sdr
        }
    }
}

/// The encode features this build compiled in, as data, so a table row can take one out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Features {
    pub(crate) nvenc: bool,
    pub(crate) vulkan_encode: bool,
    pub(crate) pyrowave: bool,
    pub(crate) qsv: bool,
}

impl Features {
    pub(crate) const BUILT: Features = Features {
        nvenc: cfg!(feature = "nvenc"),
        vulkan_encode: cfg!(feature = "vulkan-encode"),
        pyrowave: cfg!(feature = "pyrowave"),
        qsv: cfg!(feature = "qsv"),
    };
}

/// A Windows graphics adapter, as a probe and the backend choice need it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct Adapter {
    /// The LUID, packed as [`pf_frame::dxgi::pack_luid`] does.
    pub(crate) luid: i64,
    pub(crate) vendor_id: u32,
}

/// Everything a resolution depends on. The cache key is the whole value, so a change to any
/// field resolves afresh and no answer outlives its inputs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ResolveInputs {
    /// The Encoder row (`PUNKTFUNK_ENCODER`, lower-cased) as the host config holds it.
    pub(crate) pref: String,
    /// [`pf_gpu::GpuInfo::id`] of the GPU that encodes: the selected one, a manual pick included,
    /// or the session's own ([`resolve_on`] on Linux, [`resolve_on_adapter`] on Windows).
    pub(crate) gpu: String,
    /// The adapter `gpu` names in this boot, which every Windows probe opens. `None` on a box
    /// with no GPU. Windows only.
    pub(crate) adapter: Option<Adapter>,
    /// The session GPU's render node, which every Linux encoder and probe opens. Linux only.
    pub(crate) node: PathBuf,
    /// The Vulkan encoding row (`PUNKTFUNK_VULKAN_ENCODE`, default on). Linux only.
    pub(crate) vulkan_row: bool,
    /// The session GPU is NVIDIA's and its driver's device nodes exist, which `auto` reads.
    /// Linux only.
    pub(crate) nvidia: bool,
    /// The session GPU is Intel's. Linux only.
    pub(crate) intel: bool,
    pub(crate) features: Features,
}

impl ResolveInputs {
    /// The inputs in force now, on the box GPU. Probes nothing.
    #[cfg(not(target_os = "linux"))]
    fn current() -> ResolveInputs {
        ResolveInputs::on(pf_gpu::selected_gpu().map(|s| s.info).as_ref())
    }

    /// The inputs in force now, on `gpu`. `None` is a box with no GPU.
    #[cfg(not(target_os = "linux"))]
    fn on(gpu: Option<&pf_gpu::GpuInfo>) -> ResolveInputs {
        #[cfg(target_os = "windows")]
        let adapter = gpu.map(|g| Adapter {
            luid: pf_frame::dxgi::pack_luid(g.luid()),
            vendor_id: g.vendor_id,
        });
        // The host's tests need codecs to offer on a box with no GPU too. Their build has no
        // `nvenc`, so this adapter is never probed and offers what an unprobed one does.
        #[cfg(all(target_os = "windows", feature = "test-support"))]
        let adapter = adapter.or(Some(Adapter {
            luid: 0,
            vendor_id: pf_gpu::VENDOR_NVIDIA,
        }));
        #[cfg(not(target_os = "windows"))]
        let adapter = None;
        ResolveInputs {
            pref: pf_host_config::config().encoder_pref.clone(),
            gpu: gpu.map(|g| g.id.clone()).unwrap_or_default(),
            adapter,
            node: PathBuf::new(),
            vulkan_row: false,
            nvidia: false,
            intel: false,
            features: Features::BUILT,
        }
    }

    /// The inputs in force now, on the box GPU. Probes nothing.
    #[cfg(target_os = "linux")]
    fn current() -> ResolveInputs {
        ResolveInputs::on(pf_gpu::session::box_gpu().as_ref())
    }

    /// The inputs in force now, on `gpu`. `None` is a box with no GPU.
    #[cfg(target_os = "linux")]
    fn on(gpu: Option<&pf_gpu::session::SessionGpu>) -> ResolveInputs {
        let vendor = gpu.map_or(0, |g| g.info.vendor_id);
        ResolveInputs {
            pref: pin_on(&pf_host_config::config().encoder_pref, vendor).to_string(),
            gpu: gpu.map(|g| g.info.id.clone()).unwrap_or_default(),
            adapter: None,
            node: gpu.map(|g| g.node().to_path_buf()).unwrap_or_default(),
            vulkan_row: pf_host_config::row_bool("PUNKTFUNK_VULKAN_ENCODE"),
            nvidia: vendor == pf_gpu::VENDOR_NVIDIA && pf_gpu::nvidia_present(),
            intel: vendor == pf_gpu::VENDOR_INTEL,
            features: Features::BUILT,
        }
    }
}

impl Resolved {
    /// The GPU this resolution encodes on.
    pub(crate) fn gpu_info(&self) -> Option<pf_gpu::GpuInfo> {
        pf_gpu::enumerate()
            .into_iter()
            .find(|g| g.id == self.inputs.gpu)
    }

    /// [`crate::validate_dimensions`], and the largest `codec` picture the GPU itself names. A
    /// GPU that names none, or could not be asked, leaves the codec's own limit.
    pub fn validate_dimensions(&self, codec: Codec, width: u32, height: u32) -> Result<()> {
        validate_dimensions(codec, width, height)?;
        #[cfg(target_os = "windows")]
        if let Some((w, h)) = windows::max_size(self, codec) {
            anyhow::ensure!(
                width <= w && height <= h,
                "this GPU encodes {codec:?} up to {w}x{h}; requested {width}x{height}"
            );
        }
        Ok(())
    }
}

/// One backend resolution and what its probes found. A probe runs the first time a method needs
/// it and is kept for these inputs; building the value runs none. Get one from [`resolve`].
#[derive(Debug)]
pub struct Resolved {
    inputs: ResolveInputs,
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
        allow(dead_code)
    )]
    probes: imp::Probes,
    /// [`Resolved::can_encode_444`]'s verdict, so its line logs once per inputs.
    hevc_444: OnceLock<bool>,
    /// [`Resolved::can_encode_10bit`]'s, HEVC then AV1.
    ten_bit: [OnceLock<bool>; 2],
}

/// The HEVC/AV1 slot of a per-codec cell; `None` for a codec no cell holds.
fn codec_slot(codec: Codec) -> Option<usize> {
    match codec {
        Codec::H265 => Some(0),
        Codec::Av1 => Some(1),
        Codec::H264 | Codec::PyroWave => None,
    }
}

impl Resolved {
    /// A resolution of `inputs` with every probe still to run.
    pub(crate) fn new(inputs: ResolveInputs) -> Resolved {
        Resolved {
            inputs,
            probes: Default::default(),
            hevc_444: OnceLock::new(),
            ten_bit: Default::default(),
        }
    }

    /// `quic::CODEC_*` bits this host can emit on the native path, fed to
    /// [`punktfunk_core::quic::resolve_codec`]. Software is H.264 only, and no codec at all on
    /// Windows, which has no software encoder; probed backends advertise what the GPU encodes.
    /// An empty probe means the GPU was unusable at probe time, not that it encodes nothing, so
    /// it falls back to the superset.
    pub fn wire_caps(&self) -> u8 {
        imp::wire_caps(self)
    }

    /// The codec the Encoder row names, as a `quic::CODEC_*` bit, for a client that states no
    /// preference. `0` when the row names a backend; only `pyrowave` names a codec.
    pub fn pinned_codec(&self) -> u8 {
        if self.inputs.pref == "pyrowave" {
            punktfunk_core::quic::CODEC_PYROWAVE
        } else {
            0
        }
    }

    /// The probed codec set the GameStream advertisement narrows to, the one [`Self::wire_caps`]
    /// reads. `None` when the backend is not probed: the caller keeps its static superset.
    pub fn advertised(&self) -> Option<CodecSupport> {
        imp::advertised(self)
    }

    /// Whether the backend can emit 4:4:4 for `codec`, asked before Welcome. 4:4:4 is HEVC and
    /// PyroWave only; VAAPI/AMF/QSV/VideoToolbox are probed, never assumed. A verdict whose probe
    /// could not ask is `false` for this call, and asked again once [`RETRY_AFTER`] has passed.
    pub fn can_encode_444(&self, codec: Codec) -> bool {
        match codec {
            // Own RGB→YCbCr CSC from a full-chroma source — no GPU encode probe.
            // See `design/pyrowave-444-hdr.md`.
            Codec::PyroWave => cfg!(any(target_os = "linux", target_os = "windows")),
            Codec::H265
                if cfg!(any(
                    target_os = "linux",
                    target_os = "windows",
                    target_os = "macos"
                )) =>
            {
                if let Some(v) = self.hevc_444.get() {
                    return *v;
                }
                imp::hevc_444(self).is_some_and(|supported| {
                    *self.hevc_444.get_or_init(|| {
                        tracing::info!(supported, "HEVC 4:4:4 encode capability probed");
                        supported
                    })
                })
            }
            Codec::H264 | Codec::H265 | Codec::Av1 => false,
        }
    }

    /// Whether the backend can emit 4:4:4 for `codec` at `bit_depth`. VideoToolbox asks its
    /// 10-bit profile on its own; elsewhere [`Self::can_encode_444`] answers for both depths. A
    /// probe that could not ask is `false` for this call.
    pub fn can_encode_444_at_depth(&self, codec: Codec, bit_depth: u8) -> bool {
        #[cfg(target_os = "macos")]
        if bit_depth == 10 {
            return codec == Codec::H265 && imp::hevc_444_10(self).unwrap_or(false);
        }
        let _ = bit_depth;
        self.can_encode_444(codec)
    }

    /// Whether the backend can emit 10-bit for `codec` (HEVC Main10 / AV1), asked before
    /// Welcome. Without this gate `PUNKTFUNK_10BIT` would negotiate 10-bit and then emit 8-bit
    /// (label HDR / stream SDR). A verdict whose probe could not ask is `false` for this call,
    /// and asked again once [`RETRY_AFTER`] has passed.
    pub fn can_encode_10bit(&self, codec: Codec) -> bool {
        if !supports_10bit(codec)
            || !cfg!(any(
                target_os = "linux",
                target_os = "windows",
                target_os = "macos"
            ))
        {
            return false;
        }
        if codec == Codec::PyroWave {
            // Wavelet is depth-agnostic; the CSC runs on the encoder's own Vulkan device, so
            // 10-bit needs no encode-profile probe — just the `pyrowave` backend existing on
            // this OS. See `design/pyrowave-444-hdr.md`.
            return cfg!(target_os = "windows")
                || (cfg!(target_os = "linux") && self.inputs.features.pyrowave);
        }
        let Some(slot) = codec_slot(codec) else {
            return false;
        };
        if let Some(v) = self.ten_bit[slot].get() {
            return *v;
        }
        imp::ten_bit(self, codec).is_some_and(|supported| {
            *self.ten_bit[slot].get_or_init(|| {
                tracing::info!(codec = ?codec, supported, "10-bit encode capability probed");
                supported
            })
        })
    }

    /// Whether the backend can answer a lost frame of `codec` with one that references an older
    /// picture, so a client that confirms no frame needs no keyframe. Asked before the encoder
    /// opens; `EncoderCaps::supports_rfi` also covers a backend that needs the confirmations.
    /// PyroWave is all intra and has nothing to answer. A probe that could not ask is `false`
    /// for this call.
    pub fn anchors_a_loss(&self, codec: Codec) -> bool {
        codec != Codec::PyroWave && imp::anchors_a_loss(self, codec)
    }

    /// GPU-resident frames (software is the only CPU path). Single source for
    /// [`pf_frame::OutputFormat`]'s `gpu` bit — capture must not re-derive it.
    pub fn is_gpu(&self) -> bool {
        imp::is_gpu(self)
    }

    /// Encoder half of the 4:4:4 capture gate: ingest RGB and CSC to 4:4:4.
    /// Windows NVENC and macOS VideoToolbox. Linux 4:4:4 is capture-side (portal RGB → `yuv444p`).
    pub fn ingests_rgb_444(&self) -> bool {
        imp::ingests_rgb_444(self)
    }

    /// Encoder half of the 10-bit SDR gate: this backend writes a 10-bit stream from the 8-bit
    /// surface an SDR desktop captures. The GPU still has to pass [`Self::can_encode_10bit`].
    ///
    /// Windows NVENC widens the driver's BGRA itself; Windows AMF and QSV take a BT.709 P010 the
    /// driver produces, for HEVC and AV1. Linux direct-NVENC takes the plain 8-bit surface
    /// and asks NVENC for 10-bit output. Linux VAAPI carries HEVC and Vulkan Video carries AV1,
    /// both with the RGB→YUV matrix following the BT.709 colour, not depth. macOS VideoToolbox
    /// carries HEVC from the 10-bit buffer ScreenCaptureKit writes.
    pub fn carries_sdr10(&self, codec: Codec) -> bool {
        imp::sdr10(self, codec)
    }

    /// The colours the backend's own RGB→YUV conversion writes at full range for `codec`.
    /// Short of both on Windows AMF where the GPU writes studio whatever is asked (RDNA4),
    /// measured once per adapter, and on Linux where the VCN firmware converts BT.709 at
    /// narrow range only ([`VcnFirmware::efc_two_pairs`]). Every other conversion is ours or
    /// follows the request.
    pub fn rgb_full_range(&self, codec: Codec) -> RgbFullRange {
        imp::rgb_full_range(self, codec)
    }

    /// The firmware of the video chip Vulkan Video encodes on. `None` off AMD, and where
    /// another backend encodes.
    pub fn vcn_firmware(&self) -> Option<VcnFirmware> {
        imp::vcn_firmware(self)
    }

    /// Ask now what a session start asks of each codec this resolution offers, so the first
    /// session reads kept answers. The first question opens the driver, so a blocking thread
    /// calls this. A probe that can't ask here starts no [`RETRY_AFTER`] window: the driver may
    /// still be starting, and the session that follows asks again.
    pub fn warm(&self) {
        WARMING.set(true);
        let caps = self.wire_caps();
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            if caps & codec.bit() == 0 {
                continue;
            }
            self.can_encode_10bit(codec);
            self.can_encode_444_at_depth(codec, 8);
            self.can_encode_444_at_depth(codec, 10);
            self.anchors_a_loss(codec);
            self.rgb_full_range(codec);
            // Only the GPU's own limit is wanted, so the size is one every codec takes.
            let _ = self.validate_dimensions(codec, 1920, 1080);
        }
        #[cfg(target_os = "linux")]
        self.warm_cursor_blend();
        WARMING.set(false);
    }
}

thread_local! {
    /// Set on a thread while it runs [`Resolved::warm`].
    static WARMING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The Encoder row `pref` on a session GPU of `vendor`: a pin naming another vendor's encoder
/// resolves as `auto`, as on Windows, where the adapter wins.
#[cfg(target_os = "linux")]
fn pin_on(pref: &str, vendor: u32) -> &str {
    let nvidia = vendor == pf_gpu::VENDOR_NVIDIA;
    match pref {
        "nvenc" | "nvidia" | "cuda" if !nvidia => "auto",
        "vaapi" | "amd" | "intel" | "vaapi-native" if nvidia => "auto",
        _ => pref,
    }
}

/// Whether NVENC's CUDA context, which runs on CUDA device 0, runs on the GPU behind `node`.
/// Asked only where two NVIDIA GPUs make it a question. Device 0 is kept for the process once
/// CUDA names it.
#[cfg(target_os = "linux")]
pub(crate) fn cuda_runs_on(node: &std::path::Path) -> bool {
    let nvidia = pf_gpu::enumerate()
        .iter()
        .filter(|g| g.vendor_id == pf_gpu::VENDOR_NVIDIA)
        .count();
    if nvidia < 2 {
        return true;
    }
    static DEVICE0: LazyLock<Probed<String>> = LazyLock::new(Default::default);
    let device0 = DEVICE0.ask(|| pf_zerocopy::cuda::device_pci_bus_id().ok());
    let slot = pf_gpu::session::pci_slot(node);
    matches!((device0, slot), (Some(a), Some(b)) if a.eq_ignore_ascii_case(&b))
}

static CACHE: LazyLock<Mutex<HashMap<ResolveInputs, Arc<Resolved>>>> =
    LazyLock::new(Default::default);

/// The resolution for the inputs in force now, on the box GPU. One value per inputs for the
/// process: a change to the Encoder row, the GPU or the Vulkan row resolves afresh.
pub fn resolve() -> Arc<Resolved> {
    resolve_in(&CACHE, ResolveInputs::current())
}

/// [`resolve`] on a Linux session's own GPU.
#[cfg(target_os = "linux")]
pub fn resolve_on(gpu: &pf_gpu::session::SessionGpu) -> Arc<Resolved> {
    resolve_in(&CACHE, ResolveInputs::on(Some(gpu)))
}

/// [`resolve`] on the Windows GPU `luid` (packed, as the display inventory holds it), for a
/// session whose screen runs on that GPU. An adapter that is not in the GPU inventory, such as a
/// virtual display's own, resolves the selected GPU.
#[cfg(target_os = "windows")]
pub fn resolve_on_adapter(luid: i64) -> Arc<Resolved> {
    let gpus = pf_gpu::enumerate();
    match gpus
        .iter()
        .find(|g| pf_frame::dxgi::pack_luid(g.luid()) == luid)
    {
        Some(gpu) => resolve_in(&CACHE, ResolveInputs::on(Some(gpu))),
        None => resolve(),
    }
}

/// The codecs a session may be offered before its GPU is known: those every candidate GPU
/// encodes ([`pf_gpu::session::candidate_gpus`]), as `quic::CODEC_*` bits.
pub fn offer_caps() -> u8 {
    #[cfg(target_os = "linux")]
    {
        let gpus = pf_gpu::session::candidate_gpus();
        if !gpus.is_empty() {
            return gpus
                .iter()
                .map(|g| resolve_on(g).wire_caps())
                .fold(u8::MAX, |all, caps| all & caps);
        }
    }
    resolve().wire_caps()
}

/// Whether every GPU a session may land on before its route is known encodes `codec` at 10 bits.
pub fn offer_10bit(codec: Codec) -> bool {
    #[cfg(target_os = "linux")]
    {
        let gpus = pf_gpu::session::candidate_gpus();
        if !gpus.is_empty() {
            return gpus.iter().all(|g| resolve_on(g).can_encode_10bit(codec));
        }
    }
    resolve().can_encode_10bit(codec)
}

/// [`Resolved::advertised`] over every candidate GPU, as [`offer_caps`] narrows the wire bits.
pub fn offer_advertised() -> Option<CodecSupport> {
    #[cfg(target_os = "linux")]
    {
        let gpus = pf_gpu::session::candidate_gpus();
        if gpus.len() > 1 {
            return gpus
                .iter()
                .map(|g| resolve_on(g).advertised())
                .reduce(|a, b| {
                    let (a, b) = (a?, b?);
                    Some(CodecSupport {
                        h264: a.h264 && b.h264,
                        h265: a.h265 && b.h265,
                        av1: a.av1 && b.av1,
                    })
                })
                .flatten();
        }
    }
    resolve().advertised()
}

/// [`Resolved::warm`] on every GPU a session may land on before its route is known.
pub fn warm() {
    #[cfg(target_os = "linux")]
    {
        let gpus = pf_gpu::session::candidate_gpus();
        if !gpus.is_empty() {
            return gpus.iter().for_each(|g| resolve_on(g).warm());
        }
    }
    resolve().warm()
}

/// [`resolve`] over `cache`. Building probes nothing, so it runs under the lock.
fn resolve_in(
    cache: &Mutex<HashMap<ResolveInputs, Arc<Resolved>>>,
    inputs: ResolveInputs,
) -> Arc<Resolved> {
    let mut cache = cache.lock().unwrap();
    if let Some(r) = cache.get(&inputs) {
        return r.clone();
    }
    let r = Arc::new(Resolved::new(inputs.clone()));
    cache.insert(inputs, r.clone());
    r
}

/// How long a probe that could not ask stays unasked. A driver still starting is up within a
/// few seconds; a box that never answers costs one probe per half minute, not one per handshake
/// ask and `/serverinfo` poll.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// One probe's kept answer. A probe that could not ask (`None`) leaves the cell empty and is not
/// run again for [`RETRY_AFTER`]: asks inside that window answer "unanswered" without probing,
/// so asks made together get the same answer. A warm-up ([`Resolved::warm`]) that could not ask
/// starts no window. The probe runs under the cell's lock, one at a time, and must not ask its
/// own cell.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[derive(Debug)]
pub(crate) struct Probed<T> {
    answer: OnceLock<T>,
    missed_at: Mutex<Option<Instant>>,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl<T> Default for Probed<T> {
    fn default() -> Self {
        Probed {
            answer: OnceLock::new(),
            missed_at: Mutex::new(None),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl<T: Clone> Probed<T> {
    /// The kept answer; `None` until a probe has answered.
    pub(crate) fn get(&self) -> Option<T> {
        self.answer.get().cloned()
    }

    /// The kept answer, else what `probe` finds, unless one missed inside [`RETRY_AFTER`]. A
    /// `None` from `probe` starts the window, except on a thread that is warming up.
    pub(crate) fn ask(&self, probe: impl FnOnce() -> Option<T>) -> Option<T> {
        self.ask_at(Instant::now(), probe)
    }

    /// [`Self::ask`] at `now`, so a test crosses the window without sleeping.
    fn ask_at(&self, now: Instant, probe: impl FnOnce() -> Option<T>) -> Option<T> {
        if let Some(v) = self.get() {
            return Some(v);
        }
        let mut missed_at = self.missed_at.lock().unwrap_or_else(|e| e.into_inner());
        // An ask that waited on the lock reads the answer, or the miss, the first one left.
        if let Some(v) = self.get() {
            return Some(v);
        }
        if missed_at.is_some_and(|at| now.saturating_duration_since(at) < RETRY_AFTER) {
            return None;
        }
        match probe() {
            Some(v) => Some(self.answer.get_or_init(|| v).clone()),
            None if WARMING.get() => None,
            None => {
                *missed_at = Some(now);
                None
            }
        }
    }

    /// Hand-fill the cell, as a resolution-table row does.
    #[cfg(test)]
    pub(crate) fn fill(&self, v: T) {
        assert!(self.answer.set(v).is_ok(), "a row fills each cell once");
    }

    /// Hand-miss the cell: asks inside [`RETRY_AFTER`] answer `None` and run no probe.
    #[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
    pub(crate) fn miss(&self) {
        *self.missed_at.lock().unwrap() = Some(Instant::now());
    }

    /// End a miss's window: the next ask probes again.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn expire(&self) {
        *self.missed_at.lock().unwrap() = None;
    }
}

/// `probe`'s codec set once it finds a codec; `None` while it finds none, warning once per
/// `missed`. The caller advertises its superset meanwhile.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn codec_found(
    missed: &OnceLock<()>,
    what: &'static str,
    probe: impl FnOnce() -> CodecSupport,
) -> Option<CodecSupport> {
    let caps = probe();
    if caps.h264 || caps.h265 || caps.av1 {
        return Some(caps);
    }
    missed.get_or_init(|| {
        tracing::warn!(
            probe = what,
            retry_after_secs = RETRY_AFTER.as_secs(),
            "encode probe found no codec — advertising the superset and probing again later"
        );
    });
    None
}

/// `quic::CODEC_*` bits of a [`CodecSupport`] probe, or `None` when it found
/// nothing — GPU unusable at probe time, not "zero codecs". Caller falls back
/// to the static superset.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(crate) fn codec_support_wire_mask(caps: CodecSupport) -> Option<u8> {
    let mut m = 0u8;
    if caps.h264 {
        m |= punktfunk_core::quic::CODEC_H264;
    }
    if caps.h265 {
        m |= punktfunk_core::quic::CODEC_HEVC;
    }
    if caps.av1 {
        m |= punktfunk_core::quic::CODEC_AV1;
    }
    (m != 0).then_some(m)
}

// Ungated: the pure reconciliation table is tested on every CI leg, not just Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsBackend {
    Nvenc,
    Amf,
    Qsv,
    /// Media Foundation: any vendor's hardware MFT. Second rung under the native SDKs on
    /// x64, and the only hardware encoder on an Adreno adapter.
    MediaFoundation,
    Software,
}

/// PCI vendor a Windows hardware backend can open on (`None` for software and Media Foundation).
/// Capture, virtual display, and encoder share one adapter.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn windows_backend_vendor_id(backend: WindowsBackend) -> Option<u32> {
    match backend {
        WindowsBackend::Nvenc => Some(pf_gpu::VENDOR_NVIDIA),
        WindowsBackend::Amf => Some(pf_gpu::VENDOR_AMD),
        WindowsBackend::Qsv => Some(pf_gpu::VENDOR_INTEL),
        // Vendor-agnostic: every x64 vendor and Adreno ship an MFT, so an `mf` pin is
        // never contradicted by the selected adapter.
        WindowsBackend::MediaFoundation | WindowsBackend::Software => None,
    }
}

/// The Windows backend for an adapter of `vendor` under an explicit `PUNKTFUNK_ENCODER` pin. A
/// pin whose vendor contradicts the adapter gives way to `auto`, since it can only fail. `auto`
/// is the vendor's own encoder, and on any other vendor Media Foundation where the adapter has a
/// hardware one (`has_mft`, asked only then). With no adapter nothing encodes, pinned or not.
/// Compiled everywhere so its table runs on every CI leg.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn resolve_windows_backend(
    pinned: Option<WindowsBackend>,
    vendor: Option<u32>,
    has_mft: impl FnOnce() -> bool,
) -> WindowsBackend {
    let Some(vendor) = vendor else {
        return WindowsBackend::Software;
    };
    let fits = |pin: &WindowsBackend| windows_backend_vendor_id(*pin).is_none_or(|v| v == vendor);
    if let Some(pin) = pinned.filter(fits) {
        return pin;
    }
    match vendor {
        pf_gpu::VENDOR_NVIDIA => WindowsBackend::Nvenc,
        pf_gpu::VENDOR_AMD => WindowsBackend::Amf,
        pf_gpu::VENDOR_INTEL => WindowsBackend::Qsv,
        _ if has_mft() => WindowsBackend::MediaFoundation,
        _ => WindowsBackend::Software,
    }
}

#[cfg(test)]
mod tests {

    /// A pin naming another vendor's encoder resolves as `auto` on Linux; a fitting one holds.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pin_for_another_vendor_resolves_as_auto() {
        use pf_gpu::{VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA};
        assert_eq!(super::pin_on("nvenc", VENDOR_INTEL), "auto");
        assert_eq!(super::pin_on("nvenc", VENDOR_NVIDIA), "nvenc");
        assert_eq!(super::pin_on("vaapi", VENDOR_NVIDIA), "auto");
        assert_eq!(super::pin_on("vaapi", VENDOR_AMD), "vaapi");
        assert_eq!(super::pin_on("vulkan", VENDOR_NVIDIA), "vulkan");
        assert_eq!(super::pin_on("software", VENDOR_INTEL), "software");
    }
    use super::*;

    /// A pin holds on an adapter it can open on, and gives way to the adapter's own encoder on
    /// any other. A vendor with no encoder of ours takes its Media Foundation encoder or none,
    /// never another card's, and no adapter is no encoder.
    #[test]
    fn encoder_pin_reconciles_against_the_selected_adapter() {
        use pf_gpu::{VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA, VENDOR_QUALCOMM};
        use WindowsBackend::*;
        let not_asked = || -> bool { panic!("the MFT walk must not run") };
        for (pin, vendor, want) in [
            (Some(Qsv), VENDOR_NVIDIA, Nvenc),
            (Some(Qsv), VENDOR_INTEL, Qsv),
            (None, VENDOR_NVIDIA, Nvenc),
            (None, VENDOR_AMD, Amf),
            (None, VENDOR_INTEL, Qsv),
            // Media Foundation opens on any vendor, so no adapter contradicts its pin.
            (Some(MediaFoundation), VENDOR_NVIDIA, MediaFoundation),
            (Some(MediaFoundation), VENDOR_QUALCOMM, MediaFoundation),
        ] {
            let got = resolve_windows_backend(pin, Some(vendor), not_asked);
            assert_eq!(got, want, "{pin:?} on {vendor:#x}");
        }
        for pin in [None, Some(Nvenc)] {
            let on = |mft| resolve_windows_backend(pin, Some(VENDOR_QUALCOMM), || mft);
            assert_eq!(on(true), MediaFoundation);
            assert_eq!(on(false), Software);
            assert_eq!(resolve_windows_backend(pin, None, not_asked), Software);
        }
    }

    /// The cache key is the whole input: the same inputs share one resolution, and a change to
    /// the Encoder row or the selected GPU resolves afresh.
    #[test]
    fn the_same_inputs_share_one_resolution() {
        let cache = Mutex::new(HashMap::new());
        let inputs = |pref: &str| ResolveInputs {
            pref: pref.into(),
            gpu: "card0".into(),
            adapter: None,
            node: PathBuf::new(),
            vulkan_row: true,
            nvidia: false,
            intel: false,
            features: Features::BUILT,
        };
        let auto = resolve_in(&cache, inputs("auto"));
        assert!(Arc::ptr_eq(&auto, &resolve_in(&cache, inputs("auto"))));
        assert!(!Arc::ptr_eq(&auto, &resolve_in(&cache, inputs("vaapi"))));
        let other_gpu = ResolveInputs {
            gpu: "card1".into(),
            ..inputs("auto")
        };
        assert!(!Arc::ptr_eq(&auto, &resolve_in(&cache, other_gpu)));
        // The same card under a new LUID, as a driver restart leaves it.
        let restarted = ResolveInputs {
            adapter: Some(Adapter {
                luid: 1,
                vendor_id: 0,
            }),
            ..inputs("auto")
        };
        assert!(!Arc::ptr_eq(&auto, &resolve_in(&cache, restarted)));
    }

    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    #[test]
    fn codec_support_wire_mask_maps_the_probe_to_bits() {
        use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let all = CodecSupport {
            h264: true,
            h265: true,
            av1: true,
        };
        assert_eq!(
            codec_support_wire_mask(all),
            Some(CODEC_H264 | CODEC_HEVC | CODEC_AV1)
        );
        let hevc_only = CodecSupport {
            h264: false,
            h265: true,
            av1: false,
        };
        assert_eq!(codec_support_wire_mask(hevc_only), Some(CODEC_HEVC));
        // All-false = GPU unusable, not "zero codecs" — `None` → static superset.
        let none = CodecSupport {
            h264: false,
            h265: false,
            av1: false,
        };
        assert_eq!(codec_support_wire_mask(none), None);
    }

    /// A codec set that found nothing is unanswered, and warns once; a found set is the answer.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    #[test]
    fn a_codec_set_that_found_nothing_is_unanswered() {
        let missed = OnceLock::new();
        let nothing = CodecSupport {
            h264: false,
            h265: false,
            av1: false,
        };
        let hevc = CodecSupport {
            h264: false,
            h265: true,
            av1: false,
        };
        assert!(codec_found(&missed, "test", || nothing).is_none());
        assert!(missed.get().is_some());
        let found = codec_found(&missed, "test", || hevc).expect("found");
        assert!(found.h265 && !found.h264);
    }

    /// An unanswered probe is not run again inside the window, runs again once it has passed,
    /// and an answer is kept for good.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    #[test]
    fn an_unanswered_probe_waits_out_the_window() {
        let cell = Probed::<bool>::default();
        let t0 = Instant::now();
        let count = std::cell::Cell::new(0u32);
        let runs = &count;
        let counted = |v| {
            move || {
                runs.set(runs.get() + 1);
                v
            }
        };
        assert_eq!(cell.ask_at(t0, counted(None)), None);
        let inside = t0 + RETRY_AFTER - Duration::from_secs(1);
        assert_eq!(cell.ask_at(inside, counted(Some(true))), None);
        assert_eq!(runs.get(), 1, "a held-off ask does not probe");
        // A second miss opens a new window from where it missed.
        assert_eq!(cell.ask_at(t0 + RETRY_AFTER, counted(None)), None);
        assert_eq!(cell.ask_at(inside + RETRY_AFTER, counted(Some(true))), None);
        assert_eq!(runs.get(), 2);
        let after = t0 + RETRY_AFTER * 2;
        assert_eq!(cell.ask_at(after, counted(Some(true))), Some(true));
        assert_eq!(runs.get(), 3);
        assert_eq!(cell.ask_at(t0, counted(Some(false))), Some(true));
        assert_eq!(runs.get(), 3, "an answer is kept");
    }

    /// A warm-up that could not ask starts no window: the next ask probes.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    #[test]
    fn a_warm_up_that_could_not_ask_starts_no_window() {
        let cell = Probed::<bool>::default();
        let t0 = Instant::now();
        WARMING.set(true);
        assert_eq!(cell.ask_at(t0, || None), None);
        WARMING.set(false);
        assert_eq!(cell.ask_at(t0, || Some(true)), Some(true));
    }
}

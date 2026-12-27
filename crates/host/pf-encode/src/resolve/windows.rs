//! Windows backend selection: NVIDIA → NVENC, AMD → AMF, Intel → QSV, and an adapter with only
//! a hardware MFT → Media Foundation. `auto` uses the selected render adapter so encode matches
//! capture. The encoder opens out of process, in the pf-vdisplay driver or a capture worker;
//! the host asks these questions to negotiate and to plan capture.

use super::*;
use crate::env_knobs::Knobs;
use ::windows::Win32::Foundation::LUID;
use anyhow::Context;
use pf_driver_proto::encode::VULKAN_LAYER_SWITCHES;
use pf_driver_proto::worker;
use std::io::Read;

/// What resolution found on Windows. Each cell is filled the first time an answer needs it.
#[derive(Debug, Default)]
pub(crate) struct Probes {
    /// [`Resolved::backend`], kept only once an encoder is found.
    pub(crate) backend: Probed<WindowsBackend>,
    /// Set when no encoder was found, so the miss warns once.
    pub(crate) backend_missed: OnceLock<()>,
    /// The resolved backend's codec probe ([`probe_codec_support`]), kept only once it finds a
    /// codec.
    pub(crate) codecs: Probed<CodecSupport>,
    /// Set when the `codecs` probe found nothing, so the miss warns once.
    pub(crate) codecs_missed: OnceLock<()>,
    /// HEVC 4:4:4, which NVENC alone probes.
    #[cfg(feature = "nvenc")]
    pub(crate) hevc_444: Probed<bool>,
    /// 10-bit, HEVC then AV1.
    pub(crate) ten_bit: [Probed<bool>; 2],
    /// The largest picture as `(width, height)`: H.264, HEVC, AV1.
    pub(crate) max_size: [Probed<(u32, u32)>; 3],
    /// Whether a loss gets an anchor: H.264, HEVC, AV1.
    pub(crate) anchors: [Probed<bool>; 3],
    /// Whether the adapter opens PyroWave ([`probe_pyrowave`]).
    pub(crate) pyrowave: Probed<bool>,
}

/// `codec`'s cell of a three-codec probe; `None` for PyroWave, which none holds.
fn gpu_codec_slot(codec: Codec) -> Option<usize> {
    match codec {
        Codec::H264 => Some(0),
        Codec::H265 => Some(1),
        Codec::Av1 => Some(2),
        Codec::PyroWave => None,
    }
}

/// A Windows encoder runs in another process, the pf-vdisplay driver's WUDFHost (IDD-push) or a
/// capture worker (WGC), and publishes access units into the session's AU section, which the
/// source's `pf_capture::RemoteEncoder` wraps as the loop's `Encoder`. Reaching here means a
/// session took a capture source with no remote encoder.
pub(crate) fn open(
    _: &Resolved,
    _: &OpenParams,
    _: &Knobs,
) -> Result<(Box<dyn Encoder>, &'static str)> {
    anyhow::bail!(
        "on Windows the pf-vdisplay driver encodes; the host opens no local video encoder \
         (the session must come from the IDD-push capture source)"
    )
}

/// GameStream `SERVER_CODEC_MODE_SUPPORT` for an unprobed backend.
const GPU_SUPERSET: u8 = punktfunk_core::quic::CODEC_H264
    | punktfunk_core::quic::CODEC_HEVC
    | punktfunk_core::quic::CODEC_AV1;

/// [`Resolved::wire_caps`] on Windows, over one resolution of the backend.
pub(crate) fn wire_caps(r: &Resolved) -> u8 {
    let backend = r.backend();
    // No GPU here encodes, and Windows has no software encoder.
    if backend == WindowsBackend::Software {
        return 0;
    }
    // PyroWave opens its own Vulkan device on the adapter, whatever the H.26x backend is. A
    // refusal at the session's open ends the session, so the adapter is asked first.
    let pyro = if r.inputs.features.pyrowave && r.opens_pyrowave() {
        punktfunk_core::quic::CODEC_PYROWAVE
    } else {
        0
    };
    let base = if r.is_probed() {
        r.codecs()
            .and_then(codec_support_wire_mask)
            .unwrap_or(GPU_SUPERSET)
    } else {
        GPU_SUPERSET
    };
    base | pyro
}

/// [`Resolved::advertised`] on Windows: the probe, where the backend has one.
pub(crate) fn advertised(r: &Resolved) -> Option<CodecSupport> {
    r.is_probed().then(|| r.codecs()).flatten()
}

/// HEVC 4:4:4 on the resolved backend. Only NVENC probes: VCN has no 4:4:4 encode
/// (`design/native-amf-encoder.md`), VPL has no 4:4:4 query wired, and no MFT encodes it. `None`
/// while no encoder is found or the probe could not ask.
pub(crate) fn hevc_444(r: &Resolved) -> Option<bool> {
    match r.backend() {
        #[cfg(feature = "nvenc")]
        WindowsBackend::Nvenc => (r.probes.hevc_444)
            .ask(|| nvenc::probe_can_encode_444(Codec::H265, r.inputs.adapter_luid())),
        WindowsBackend::Software => None,
        _ => Some(false),
    }
}

/// 10-bit `codec` on the resolved backend. A backend compiled out of this build answers
/// `false`, and Media Foundation is 8-bit 4:2:0 only: it rejects P010 at open. `None` while no
/// encoder is found or the probe could not ask.
pub(crate) fn ten_bit(r: &Resolved, codec: Codec) -> Option<bool> {
    let cell = &r.probes.ten_bit[codec_slot(codec)?];
    let on = r.inputs.adapter_luid();
    match r.backend() {
        #[cfg(feature = "nvenc")]
        WindowsBackend::Nvenc => cell.ask(|| nvenc::probe_can_encode_10bit(codec, on)),
        WindowsBackend::Amf => cell.ask(|| amf::probe_can_encode_10bit(codec, on)),
        #[cfg(feature = "qsv")]
        WindowsBackend::Qsv => cell.ask(|| qsv::probe_can_encode_10bit(codec, on)),
        WindowsBackend::Software => None,
        _ => Some(false),
    }
}

/// The largest `codec` picture the GPU names, as `(width, height)`. NVENC and AMF name one;
/// `None` on every other backend, and while the probe could not ask.
pub(crate) fn max_size(r: &Resolved, codec: Codec) -> Option<(u32, u32)> {
    let on = r.inputs.adapter_luid();
    r.probes.max_size[gpu_codec_slot(codec)?].ask(|| match r.backend() {
        #[cfg(feature = "nvenc")]
        WindowsBackend::Nvenc => nvenc::probe_max_size(codec, on),
        WindowsBackend::Amf => amf::probe_max_size(codec, on),
        _ => None,
    })
}

/// [`Resolved::anchors_a_loss`] on Windows: NVENC invalidates references, AMF and QSV force a
/// long-term one, each by what its driver takes. Media Foundation does neither.
pub(crate) fn anchors_a_loss(r: &Resolved, codec: Codec) -> bool {
    let Some(slot) = gpu_codec_slot(codec) else {
        return false;
    };
    let cell = &r.probes.anchors[slot];
    let on = r.inputs.adapter_luid();
    let answer = match r.backend() {
        #[cfg(feature = "nvenc")]
        WindowsBackend::Nvenc => cell.ask(|| nvenc::probe_can_anchor(codec, on)),
        WindowsBackend::Amf => cell.ask(|| amf::probe_can_anchor(codec, on)),
        #[cfg(feature = "qsv")]
        WindowsBackend::Qsv => cell.ask(|| qsv::probe_can_anchor(codec, on)),
        _ => None,
    };
    answer.unwrap_or(false)
}

/// [`Resolved::is_gpu`] on Windows.
pub(crate) fn is_gpu(r: &Resolved) -> bool {
    !matches!(r.backend(), WindowsBackend::Software)
}

/// Only NVENC ingests RGB and converts to 4:4:4 itself.
pub(crate) fn ingests_rgb_444(r: &Resolved) -> bool {
    r.backend() == WindowsBackend::Nvenc
}

/// [`Resolved::carries_sdr10`] on Windows.
pub(crate) fn sdr10(r: &Resolved, codec: Codec) -> bool {
    // The driver's PyroWave writes 16-bit planes from the FP16 SDR wide-colour desktop; the
    // handshake admits it only with that source.
    if codec == Codec::PyroWave {
        return true;
    }
    // NVENC widens 8→10 from packed RGB. AMF and QSV take a BT.709 P010 the driver produces
    // (`EncodeInput::P010Sdr`, or `P010Wcg` from wide colour). HEVC Main10 and AV1 alike;
    // `can_encode_10bit` still gates on the real probe.
    match r.backend() {
        WindowsBackend::Nvenc => true,
        WindowsBackend::Amf | WindowsBackend::Qsv => matches!(codec, Codec::H265 | Codec::Av1),
        _ => false,
    }
}

/// [`Resolved::rgb_full_range`] on Windows: AMF's conversion, measured on the render adapter
/// unless `PUNKTFUNK_AMF_FULL_RANGE` says.
pub(crate) fn rgb_full_range(r: &Resolved, _codec: Codec) -> RgbFullRange {
    if r.backend() != WindowsBackend::Amf {
        return RgbFullRange::BOTH;
    }
    let sdr = Knobs::from_env().amf_full_range.unwrap_or_else(|| {
        pf_encode_win::amf_range::rgb_writes_full_range(r.inputs.adapter_luid())
    });
    // AMF converts an HDR session's FP16 desktop too. `hdr` is not measured here because the
    // encoder keeps to the range asked: its open takes FP16 at studio range only where it
    // measured the GPU writing it, and our converter's P010 everywhere else.
    RgbFullRange { sdr, hdr: true }
}

/// [`Resolved::vcn_firmware`] on Windows: AMF keeps its firmware to itself.
pub(crate) fn vcn_firmware(_: &Resolved) -> Option<VcnFirmware> {
    None
}

impl Resolved {
    /// The Windows backend: `auto` → the adapter's vendor; a contradicting pin is overridden
    /// ([`resolve_windows_backend`]). Resolved once per inputs; the session plan and the driver
    /// encoder read it. [`WindowsBackend::Software`] means no encoder was found and nothing
    /// opens: a driver may still be starting, so it is asked again after [`RETRY_AFTER`].
    pub fn backend(&self) -> WindowsBackend {
        let found = self.probes.backend.ask(|| {
            let pinned = windows_pinned_backend(&self.inputs.pref);
            let vendor = self.inputs.adapter.map(|a| a.vendor_id);
            let has_mft = || mf::probe_has_hardware_encoder(self.inputs.adapter_luid());
            let backend = resolve_windows_backend(pinned, vendor, has_mft);
            if backend == WindowsBackend::Software {
                self.probes.backend_missed.get_or_init(|| {
                    tracing::warn!(
                        gpu = self.inputs.gpu,
                        "no hardware video encoder: this host offers no codec"
                    );
                });
                return None;
            }
            if pinned.is_some_and(|pin| pin != backend) {
                tracing::warn!(
                    pinned = self.inputs.pref,
                    gpu = self.inputs.gpu,
                    ?backend,
                    "the pinned encoder is another vendor's: the GPU's own encoder runs instead"
                );
            }
            Some(backend)
        });
        found.unwrap_or(WindowsBackend::Software)
    }

    /// True if the codec advertisement comes from a real GPU probe ([`Self::codecs`]) rather
    /// than the static superset. AMF and Media Foundation always; QSV with `qsv`; NVENC with
    /// `nvenc`.
    fn is_probed(&self) -> bool {
        match self.backend() {
            WindowsBackend::Amf => true,
            WindowsBackend::Qsv => self.inputs.features.qsv,
            WindowsBackend::Nvenc => self.inputs.features.nvenc,
            // MFT enumeration is the probe, and it needs no feature.
            WindowsBackend::MediaFoundation => true,
            WindowsBackend::Software => false,
        }
    }

    /// Whether the adapter opens PyroWave. The answer is kept ([`kept_pyrowave`]): an adapter
    /// whose driver restarts has another LUID, and so another resolution.
    fn opens_pyrowave(&self) -> bool {
        let probe = || {
            let verdict = probe_pyrowave(self.inputs.adapter?.luid);
            kept_pyrowave(verdict, super::WARMING.get())
        };
        self.probes.pyrowave.ask(probe).unwrap_or(true)
    }

    /// The resolved backend's codec probe. Ask only when [`Self::is_probed`]. AV1 and HEVC must
    /// be probed, not assumed. `None` while the probe finds nothing; it runs again after
    /// [`RETRY_AFTER`].
    fn codecs(&self) -> Option<CodecSupport> {
        self.probes.codecs.ask(|| {
            codec_found(&self.probes.codecs_missed, "Windows", || {
                probe_codec_support(self.backend(), self.inputs.adapter_luid())
            })
        })
    }
}

impl ResolveInputs {
    /// The adapter as the probes take it.
    fn adapter_luid(&self) -> Option<LUID> {
        self.adapter.map(|a| LUID {
            LowPart: a.luid as u32,
            HighPart: (a.luid >> 32) as i32,
        })
    }
}

/// How long a PyroWave probe may take. Opening the device takes well under a second.
const PYROWAVE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// What a PyroWave probe's `verdict` leaves as the kept answer. A probe that could not ask is
/// kept as a yes: the session's own open then decides. A warm-up keeps only a yes: it may ask
/// before a host that has just started can open the device, and the next session asks again.
fn kept_pyrowave(verdict: Option<bool>, warming: bool) -> Option<bool> {
    match verdict {
        Some(true) => Some(true),
        _ if warming => None,
        verdict => Some(verdict.unwrap_or(true)),
    }
}

/// Whether the adapter with `luid` opens PyroWave, asked in a process of its own
/// ([`worker::PROBE_PYROWAVE`]) under the display driver's Vulkan environment. `None` when the
/// probe could not ask.
fn probe_pyrowave(luid: i64) -> Option<bool> {
    let (verdict, said) = match run_pyrowave_probe(luid) {
        Ok((ended, said)) => (pyrowave_verdict(ended, &said), said),
        Err(e) => (None, format!("{e:#}")),
    };
    let detail = said.trim_start_matches(worker::PROBE_ASKED).trim();
    match verdict {
        Some(true) => tracing::info!("PyroWave probed: the GPU opens it"),
        Some(false) => tracing::warn!(
            detail,
            "the GPU doesn't open PyroWave: this host doesn't offer it"
        ),
        None => tracing::warn!(
            detail,
            "the PyroWave probe did not answer: it stays offered"
        ),
    }
    verdict
}

/// What a probe's end says. `ended` is whether it exited with success, `None` past the time
/// limit. A refusal, or a crash inside the open, is a no; an end before the open, or none at all,
/// says nothing about the GPU.
fn pyrowave_verdict(ended: Option<bool>, said: &str) -> Option<bool> {
    match ended {
        Some(true) => Some(true),
        Some(false) if said.starts_with(worker::PROBE_ASKED) => Some(false),
        _ => None,
    }
}

/// Run the probe; whether it exited with success (`None` if it was ended at
/// [`PYROWAVE_PROBE_TIMEOUT`]) and what it wrote.
fn run_pyrowave_probe(luid: i64) -> Result<(Option<bool>, String)> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = std::env::current_exe()
        .context("locate the host executable")?
        .with_file_name(worker::WORKER_EXE);
    let mut child = Command::new(&exe)
        .args([worker::PROBE_PYROWAVE, &luid.to_string()])
        .envs(VULKAN_LAYER_SWITCHES.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .with_context(|| format!("start {}", exe.display()))?;
    let started = Instant::now();
    let ended = loop {
        if let Some(status) = child.try_wait().context("wait for the PyroWave probe")? {
            break Some(status.success());
        }
        if started.elapsed() >= PYROWAVE_PROBE_TIMEOUT {
            child.kill().context("end the PyroWave probe")?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // Two short lines at most, which the pipe holds until here.
    let mut said = String::new();
    if ended.is_some()
        && let Some(mut out) = child.stdout.take()
    {
        out.read_to_string(&mut said)
            .context("read the PyroWave probe")?;
    }
    Ok((ended, said))
}

/// Explicit `PUNKTFUNK_ENCODER` pin. `None` for `auto`, unset, and unknown.
fn windows_pinned_backend(pref: &str) -> Option<WindowsBackend> {
    match pref {
        "nvenc" | "hw" | "nvidia" | "cuda" => Some(WindowsBackend::Nvenc),
        "amf" | "amd" => Some(WindowsBackend::Amf),
        "qsv" | "intel" => Some(WindowsBackend::Qsv),
        "mf" | "mediafoundation" => Some(WindowsBackend::MediaFoundation),
        "sw" | "software" | "openh264" => Some(WindowsBackend::Software),
        _ => None,
    }
}

/// The probe behind [`Resolved::codecs`], for the backend it resolved.
///
/// AMD: native factory probe (the path the session opens). QSV: native VPL
/// Query. NVIDIA: the driver's GUID list.
fn probe_codec_support(backend: WindowsBackend, on: Option<LUID>) -> CodecSupport {
    let probe_one = |codec: Codec| -> bool {
        match backend {
            WindowsBackend::Amf => amf::probe_can_encode(codec, on),
            #[cfg(feature = "qsv")]
            WindowsBackend::Qsv => qsv::probe_can_encode(codec, on),
            WindowsBackend::MediaFoundation => mf::probe_can_encode(codec, on),
            // NVENC answers from one GUID-list session below; the rest are never probed.
            _ => false,
        }
    };
    let caps = match backend {
        // One throwaway session lists every GUID. Featureless builds fall
        // through to `probe_one`'s all-false (= static superset).
        #[cfg(feature = "nvenc")]
        WindowsBackend::Nvenc => nvenc::probe_codec_support(on),
        _ => CodecSupport {
            h264: probe_one(Codec::H264),
            h265: probe_one(Codec::H265),
            av1: probe_one(Codec::Av1),
        },
    };
    if caps.h264 || caps.h265 || caps.av1 {
        tracing::info!(
            ?backend,
            h264 = caps.h264,
            h265 = caps.h265,
            av1 = caps.av1,
            "Windows encode capabilities probed"
        );
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE};

    const FULL: Features = Features {
        nvenc: true,
        vulkan_encode: false,
        pyrowave: true,
        qsv: true,
    };

    /// A resolution on an adapter of `vendor` that no box has, so a probe of it finds nothing.
    fn on(vendor: Option<u32>, features: Features) -> Resolved {
        Resolved::new(ResolveInputs {
            pref: String::new(),
            gpu: String::new(),
            adapter: vendor.map(|vendor_id| Adapter {
                luid: -1,
                vendor_id,
            }),
            node: std::path::PathBuf::new(),
            vulkan_row: false,
            nvidia: false,
            intel: false,
            features,
        })
    }

    /// `wire_caps` reads one resolution: no encoder is no codec, PyroWave included, a probed set
    /// is its mask, and a backend this build has no probe for is the superset.
    #[test]
    fn wire_caps_reads_one_resolution() {
        let none = on(None, FULL);
        assert_eq!((none.wire_caps(), none.is_gpu()), (0, false));
        assert!(none.advertised().is_none());
        let amf = on(Some(pf_gpu::VENDOR_AMD), FULL);
        amf.probes.codecs.fill(CodecSupport {
            h264: true,
            h265: true,
            av1: false,
        });
        amf.probes.pyrowave.fill(true);
        assert_eq!(amf.wire_caps(), CODEC_H264 | CODEC_HEVC | CODEC_PYROWAVE);
        let bare = Features {
            qsv: false,
            pyrowave: false,
            ..FULL
        };
        let qsv = on(Some(pf_gpu::VENDOR_INTEL), bare);
        assert_eq!(qsv.wire_caps(), CODEC_H264 | CODEC_HEVC | CODEC_AV1);
        assert!(qsv.advertised().is_none());
    }

    /// An adapter that refuses PyroWave keeps its other codecs.
    #[test]
    fn a_refused_pyrowave_is_not_offered() {
        let r = on(Some(pf_gpu::VENDOR_INTEL), Features { qsv: false, ..FULL });
        r.probes.pyrowave.fill(false);
        assert_eq!(r.wire_caps(), CODEC_H264 | CODEC_HEVC | CODEC_AV1);
    }

    /// Only a probe that got as far as the open can say no. One that never started, had no such
    /// adapter or ran out of time leaves PyroWave offered.
    #[test]
    fn only_a_probe_that_asked_refuses_pyrowave() {
        assert_eq!(pyrowave_verdict(Some(true), "asked\r\n"), Some(true));
        assert_eq!(
            pyrowave_verdict(Some(false), "asked\r\nno device"),
            Some(false)
        );
        assert_eq!(
            pyrowave_verdict(Some(false), "asked\r\n"),
            Some(false),
            "a crash"
        );
        assert_eq!(pyrowave_verdict(Some(false), ""), None);
        assert_eq!(pyrowave_verdict(None, ""), None);
        // This test binary has no worker beside it.
        assert!(run_pyrowave_probe(-1).is_err() && probe_pyrowave(-1).is_none());
    }

    /// A warm-up keeps only a yes. Any other ask also keeps a no, and no answer as a yes.
    #[test]
    fn a_warm_up_keeps_only_a_pyrowave_yes() {
        assert_eq!(kept_pyrowave(Some(true), true), Some(true));
        assert_eq!(kept_pyrowave(Some(false), true), None);
        assert_eq!(kept_pyrowave(None, true), None);
        assert_eq!(kept_pyrowave(Some(true), false), Some(true));
        assert_eq!(kept_pyrowave(Some(false), false), Some(false));
        assert_eq!(kept_pyrowave(None, false), Some(true));
    }

    /// An adapter whose encoder is not found is asked again: the miss is not kept as an answer.
    #[test]
    fn a_missing_encoder_is_not_kept() {
        let r = on(Some(pf_gpu::VENDOR_QUALCOMM), FULL);
        r.probes.backend.miss();
        assert_eq!(r.backend(), WindowsBackend::Software);
        assert!(!r.can_encode_10bit(Codec::H265) && !r.can_encode_444(Codec::H265));
        assert!(r.probes.backend.get().is_none());
        assert!(r.ten_bit[0].get().is_none() && r.hevc_444.get().is_none());
    }

    /// A 10-bit probe that could not ask is `false` for the call and keeps no verdict; one that
    /// answered is kept.
    #[test]
    fn an_unanswered_10bit_probe_keeps_no_verdict() {
        let r = on(Some(pf_gpu::VENDOR_AMD), FULL);
        r.probes.ten_bit[0].miss();
        r.probes.ten_bit[1].fill(false);
        assert!(!r.can_encode_10bit(Codec::H265) && !r.can_encode_10bit(Codec::Av1));
        assert_eq!(
            (r.ten_bit[0].get(), r.ten_bit[1].get()),
            (None, Some(&false))
        );
    }

    /// A loss gets an anchor where the GPU's own probe says so, codec by codec. A probe that could
    /// not ask, PyroWave and a box with no encoder say no.
    #[test]
    fn a_loss_is_anchored_by_the_gpus_own_probe() {
        let r = on(Some(pf_gpu::VENDOR_AMD), FULL);
        r.probes.anchors[0].fill(true);
        r.probes.anchors[1].fill(false);
        r.probes.anchors[2].miss();
        assert!(r.anchors_a_loss(Codec::H264) && !r.anchors_a_loss(Codec::H265));
        assert!(!r.anchors_a_loss(Codec::Av1) && !r.anchors_a_loss(Codec::PyroWave));
        assert!(!on(None, FULL).anchors_a_loss(Codec::H264));
    }

    /// The GPU's own limit narrows the codec's, on either axis; a GPU that names none leaves it.
    #[test]
    fn a_picture_past_the_gpus_own_limit_is_refused() {
        let r = on(Some(pf_gpu::VENDOR_AMD), FULL);
        r.probes.max_size[1].fill((4096, 2304));
        r.probes.max_size[2].miss();
        assert!(r.validate_dimensions(Codec::H265, 4096, 2304).is_ok());
        assert!(r.validate_dimensions(Codec::H265, 5120, 1440).is_err());
        assert!(r.validate_dimensions(Codec::H265, 3840, 2400).is_err());
        assert!(r.validate_dimensions(Codec::Av1, 7680, 4320).is_ok());
        assert!(r.validate_dimensions(Codec::Av1, 8194, 4320).is_err());
    }
}
